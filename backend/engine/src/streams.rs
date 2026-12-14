//! Stream registry: one WebRTC track per stream, fed by RTP on a localhost UDP port.
//!
//! Names follow `py_modules/prysm/config.py` `STREAM_NAME`: `screen` is the
//! whole display, `p1`..`p8` are per-player views (PartyDeck).

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tokio::net::UdpSocket;
use webrtc::api::media_engine::MIME_TYPE_H264;
use webrtc::rtp_transceiver::rtp_codec::RTCRtpCodecCapability;
use webrtc::track::track_local::track_local_static_rtp::TrackLocalStaticRTP;
use webrtc::track::track_local::TrackLocalWriter;
use webrtc::util::Unmarshal;

/// A stream is `ready` when RTP for it arrived within this window.
pub const READY_WINDOW: Duration = Duration::from_secs(2);

/// `screen` or `p1`..`p8`, the same rule as `config.STREAM_NAME`.
pub fn is_valid_name(name: &str) -> bool {
    match name.as_bytes() {
        b"screen" => true,
        [b'p', n] => (b'1'..=b'8').contains(n),
        _ => false,
    }
}

/// "Screen" or "Player N", as `stream_label` in `server/stream_server.py`.
pub fn label(name: &str) -> String {
    if name == "screen" {
        "Screen".to_string()
    } else {
        format!("Player {}", &name[1..])
    }
}

/// Parses one `--stream name=port` argument.
pub fn parse_stream_spec(spec: &str) -> Result<(String, u16), String> {
    let (name, port) = spec
        .split_once('=')
        .ok_or_else(|| format!("expected name=port, got {spec:?}"))?;
    if !is_valid_name(name) {
        return Err(format!("stream name {name:?} must be screen or p1..p8"));
    }
    let port: u16 = port
        .parse()
        .map_err(|_| format!("bad UDP port {port:?} for stream {name}"))?;
    Ok((name.to_string(), port))
}

/// The capability the track advertises. High profile, like the encoders we
/// use (libx264 `-profile:v high`, `h264_vaapi`); webrtc-rs falls back to any
/// H.264 the browser accepted when it did not negotiate this exact profile.
pub fn track_codec() -> RTCRtpCodecCapability {
    RTCRtpCodecCapability {
        mime_type: MIME_TYPE_H264.to_string(),
        clock_rate: 90000,
        channels: 0,
        sdp_fmtp_line: "level-asymmetry-allowed=1;packetization-mode=1;profile-level-id=64001f"
            .to_string(),
        rtcp_feedback: vec![],
    }
}

pub struct Stream {
    pub name: String,
    pub port: u16,
    pub track: Arc<TrackLocalStaticRTP>,
    last_packet: Mutex<Option<Instant>>,
    bytes: AtomicU64,
}

impl Stream {
    pub fn new(name: &str, port: u16) -> Self {
        Self {
            name: name.to_string(),
            port,
            track: Arc::new(TrackLocalStaticRTP::new(
                track_codec(),
                name.to_string(),
                format!("prysm-{name}"),
            )),
            last_packet: Mutex::new(None),
            bytes: AtomicU64::new(0),
        }
    }

    /// Records `len` bytes of RTP received at `at` (callers pass `Instant::now()`;
    /// tests pass other times).
    pub fn record_packet(&self, len: usize, at: Instant) {
        self.bytes.fetch_add(len as u64, Ordering::Relaxed);
        *self.last_packet.lock().unwrap() = Some(at);
    }

    pub fn is_ready_at(&self, now: Instant) -> bool {
        match *self.last_packet.lock().unwrap() {
            Some(at) => now.saturating_duration_since(at) < READY_WINDOW,
            None => false,
        }
    }

    pub fn is_ready(&self) -> bool {
        self.is_ready_at(Instant::now())
    }

    pub fn bytes(&self) -> u64 {
        self.bytes.load(Ordering::Relaxed)
    }
}

/// The streams given with `--stream`, Screen first, then p1..p8.
pub struct StreamRegistry {
    streams: Vec<Arc<Stream>>,
}

impl StreamRegistry {
    pub fn new(specs: &[(String, u16)]) -> anyhow::Result<Self> {
        let mut streams: Vec<Arc<Stream>> = Vec::new();
        for (name, port) in specs {
            anyhow::ensure!(is_valid_name(name), "invalid stream name {name:?}");
            anyhow::ensure!(
                !streams.iter().any(|s| &s.name == name),
                "stream {name} given twice"
            );
            anyhow::ensure!(
                *port == 0 || !streams.iter().any(|s| s.port == *port),
                "UDP port {port} given twice"
            );
            streams.push(Arc::new(Stream::new(name, *port)));
        }
        streams.sort_by(|a, b| (a.name != "screen", &a.name).cmp(&(b.name != "screen", &b.name)));
        Ok(Self { streams })
    }

    pub fn get(&self, name: &str) -> Option<&Arc<Stream>> {
        self.streams.iter().find(|s| s.name == name)
    }

    pub fn iter(&self) -> impl Iterator<Item = &Arc<Stream>> {
        self.streams.iter()
    }
}

/// Binds the stream's RTP port on localhost only, so nobody on the LAN can
/// inject video.
pub async fn bind_ingest(stream: &Stream) -> std::io::Result<UdpSocket> {
    UdpSocket::bind(("127.0.0.1", stream.port)).await
}

/// Reads RTP from `sock` and writes it to the stream's track, which fans it
/// out to every viewer (rewriting SSRC and payload type per viewer).
pub async fn run_ingest(stream: Arc<Stream>, sock: UdpSocket) {
    let mut buf = vec![0u8; 65536];
    let mut first = true;
    loop {
        let n = match sock.recv(&mut buf).await {
            Ok(n) => n,
            Err(e) => {
                tracing::warn!("{}: RTP recv error: {e}", stream.name);
                tokio::time::sleep(Duration::from_millis(100)).await;
                continue;
            }
        };
        let packet = match webrtc::rtp::packet::Packet::unmarshal(&mut &buf[..n]) {
            Ok(p) => p,
            Err(e) => {
                tracing::debug!("{}: not RTP ({n} bytes): {e}", stream.name);
                continue;
            }
        };
        stream.record_packet(n, Instant::now());
        if first {
            tracing::info!(
                "{}: first RTP packet (pt={}, ssrc={})",
                stream.name,
                packet.header.payload_type,
                packet.header.ssrc
            );
            first = false;
        }
        if let Err(e) = stream.track.write_rtp(&packet).await {
            tracing::debug!("{}: track write error: {e}", stream.name);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use webrtc::track::track_local::TrackLocal;

    #[test]
    fn names_follow_the_python_rule() {
        for ok in ["screen", "p1", "p5", "p8"] {
            assert!(is_valid_name(ok), "{ok}");
        }
        for bad in [
            "", "p0", "p9", "p10", "P1", "Screen", "screen ", "../x", "p", "all", "screen/x",
        ] {
            assert!(!is_valid_name(bad), "{bad:?}");
        }
    }

    #[test]
    fn labels() {
        assert_eq!(label("screen"), "Screen");
        assert_eq!(label("p1"), "Player 1");
        assert_eq!(label("p8"), "Player 8");
    }

    #[test]
    fn stream_specs() {
        assert_eq!(
            parse_stream_spec("screen=5004"),
            Ok(("screen".into(), 5004))
        );
        assert_eq!(parse_stream_spec("p2=5008"), Ok(("p2".into(), 5008)));
        assert!(parse_stream_spec("p9=5004").is_err());
        assert!(parse_stream_spec("screen").is_err());
        assert!(parse_stream_spec("screen=x").is_err());
        assert!(parse_stream_spec("screen=70000").is_err());
    }

    #[test]
    fn registry_puts_screen_first_and_rejects_duplicates() {
        let specs = [("p2", 5008), ("screen", 5004), ("p1", 5006)].map(|(n, p)| (n.to_string(), p));
        let reg = StreamRegistry::new(&specs).unwrap();
        let names: Vec<_> = reg.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(names, ["screen", "p1", "p2"]);
        assert_eq!(reg.get("p1").unwrap().track.id(), "p1");
        assert_eq!(reg.get("p1").unwrap().track.stream_id(), "prysm-p1");

        let dup_name = [("p1".to_string(), 1), ("p1".to_string(), 2)];
        assert!(StreamRegistry::new(&dup_name).is_err());
        let dup_port = [("p1".to_string(), 1), ("p2".to_string(), 1)];
        assert!(StreamRegistry::new(&dup_port).is_err());
    }

    #[test]
    fn ready_means_a_packet_in_the_last_two_seconds() {
        let s = Stream::new("screen", 5004);
        let now = Instant::now();
        assert!(!s.is_ready_at(now), "no packet yet");

        s.record_packet(100, now);
        assert!(s.is_ready_at(now));
        assert!(s.is_ready_at(now + Duration::from_millis(1999)));
        assert!(!s.is_ready_at(now + Duration::from_secs(2)));
        assert!(!s.is_ready_at(now + Duration::from_secs(10)));

        s.record_packet(50, now + Duration::from_secs(10));
        assert!(s.is_ready_at(now + Duration::from_secs(11)));
        assert_eq!(s.bytes(), 150);
    }

    #[tokio::test]
    async fn ingest_counts_rtp_and_ignores_junk() {
        let stream = Arc::new(Stream::new("p1", 0));
        let sock = bind_ingest(&stream).await.unwrap();
        let addr = sock.local_addr().unwrap();
        tokio::spawn(run_ingest(stream.clone(), sock));

        let tx = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        tx.send_to(b"junk", addr).await.unwrap();
        // RTP v2, pt 96, seq 1, ts 0, ssrc 1, 4-byte payload
        let rtp = [0x80, 96, 0, 1, 0, 0, 0, 0, 0, 0, 0, 1, 0x65, 0, 0, 0];
        tx.send_to(&rtp, addr).await.unwrap();

        for _ in 0..100 {
            if stream.bytes() > 0 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert_eq!(stream.bytes(), rtp.len() as u64);
        assert!(stream.is_ready());
    }
}
