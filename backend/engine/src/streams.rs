//! Stream registry: one WebRTC track per stream, fed by RTP on a localhost UDP port.
//!
//! Names follow `py_modules/prysm/config.py` `STREAM_NAME`: `screen` is the
//! whole display, `p1`..`p8` are per-player views (PartyDeck).

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

use tokio::net::UdpSocket;
use tokio::task::JoinHandle;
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

/// The streams, Screen first, then p1..p8: those given with `--stream`, plus
/// the per-player streams added and removed while the engine runs.
pub struct StreamRegistry {
    entries: RwLock<Vec<Entry>>,
}

struct Entry {
    stream: Arc<Stream>,
    /// The ingest task of a stream added with `add`; `None` for streams the
    /// caller feeds itself (those given at startup).
    ingest: Option<JoinHandle<()>>,
}

fn order(a: &Stream, b: &Stream) -> std::cmp::Ordering {
    (a.name != "screen", &a.name).cmp(&(b.name != "screen", &b.name))
}

impl StreamRegistry {
    pub fn new(specs: &[(String, u16)]) -> anyhow::Result<Self> {
        let reg = Self {
            entries: RwLock::new(Vec::new()),
        };
        for (name, port) in specs {
            reg.insert(Arc::new(Stream::new(name, *port)), None)?;
        }
        Ok(reg)
    }

    fn check(entries: &[Entry], name: &str, port: u16) -> anyhow::Result<()> {
        anyhow::ensure!(is_valid_name(name), "invalid stream name {name:?}");
        anyhow::ensure!(
            !entries.iter().any(|e| e.stream.name == name),
            "stream {name} given twice"
        );
        anyhow::ensure!(
            port == 0 || !entries.iter().any(|e| e.stream.port == port),
            "UDP port {port} given twice"
        );
        Ok(())
    }

    fn insert(&self, stream: Arc<Stream>, ingest: Option<JoinHandle<()>>) -> anyhow::Result<()> {
        let mut entries = self.entries.write().unwrap();
        if let Err(e) = Self::check(&entries, &stream.name, stream.port) {
            if let Some(task) = ingest {
                task.abort();
            }
            return Err(e);
        }
        entries.push(Entry { stream, ingest });
        entries.sort_by(|a, b| order(&a.stream, &b.stream));
        Ok(())
    }

    /// Adds a stream while the engine runs: binds its RTP port on localhost
    /// and starts its ingest. Fails on a bad or duplicate name or port, or
    /// when the port cannot be bound.
    pub async fn add(&self, name: &str, port: u16) -> anyhow::Result<Arc<Stream>> {
        Self::check(&self.entries.read().unwrap(), name, port)?;
        let stream = Arc::new(Stream::new(name, port));
        let sock = bind_ingest(&stream)
            .await
            .map_err(|e| anyhow::anyhow!("{name}: cannot bind 127.0.0.1:{port}: {e}"))?;
        let task = tokio::spawn(run_ingest(stream.clone(), sock));
        self.insert(stream.clone(), Some(task))?;
        Ok(stream)
    }

    /// Removes a stream. If the registry runs its ingest, this waits until
    /// the ingest has stopped, so its UDP port is free again on return.
    pub async fn remove(&self, name: &str) -> Option<Arc<Stream>> {
        let entry = {
            let mut entries = self.entries.write().unwrap();
            let i = entries.iter().position(|e| e.stream.name == name)?;
            entries.remove(i)
        };
        if let Some(task) = entry.ingest {
            task.abort();
            let _ = task.await;
        }
        Some(entry.stream)
    }

    pub fn get(&self, name: &str) -> Option<Arc<Stream>> {
        let entries = self.entries.read().unwrap();
        entries
            .iter()
            .find(|e| e.stream.name == name)
            .map(|e| e.stream.clone())
    }

    /// A snapshot of the streams, in order.
    pub fn list(&self) -> Vec<Arc<Stream>> {
        let entries = self.entries.read().unwrap();
        entries.iter().map(|e| e.stream.clone()).collect()
    }
}

/// Kernel receive buffer each RTP input asks for. A hardware-encoded keyframe
/// reaches the engine as one burst of several hundred packets; at the Linux
/// default (208 KiB, about 90 packets of 1200 bytes) the kernel drops most of
/// it, and the viewer never gets a whole keyframe to start from.
pub const INGEST_RECV_BUFFER: usize = 4 * 1024 * 1024;

/// Binds the stream's RTP port on localhost only, so nobody on the LAN can
/// inject video, with a receive buffer big enough for a keyframe burst.
pub async fn bind_ingest(stream: &Stream) -> std::io::Result<UdpSocket> {
    let sock = std::net::UdpSocket::bind(("127.0.0.1", stream.port))?;
    sock.set_nonblocking(true)?;
    let sock = UdpSocket::from_std(sock)?;
    let got = grow_recv_buffer(&sock, INGEST_RECV_BUFFER);
    if got < INGEST_RECV_BUFFER {
        tracing::warn!(
            "{}: RTP receive buffer is {} KiB, below the {} KiB asked for; keyframes \
             may be lost. Run as root or raise net.core.rmem_max.",
            stream.name,
            got / 1024,
            INGEST_RECV_BUFFER / 1024
        );
    }
    Ok(sock)
}

/// Asks for a `want`-byte receive buffer and returns the size the kernel
/// reports afterwards (Linux reports double the bytes asked for).
/// `SO_RCVBUFFORCE` ignores `net.core.rmem_max` but needs `CAP_NET_ADMIN`,
/// which the plugin has as root; anyone else gets plain `SO_RCVBUF`, capped
/// at `rmem_max`.
pub fn grow_recv_buffer(sock: &UdpSocket, want: usize) -> usize {
    let want_c = libc::c_int::try_from(want).unwrap_or(libc::c_int::MAX);
    #[cfg(target_os = "linux")]
    let forced = set_int_sockopt(sock, libc::SO_RCVBUFFORCE, want_c);
    #[cfg(not(target_os = "linux"))]
    let forced = false;
    if !forced {
        set_int_sockopt(sock, libc::SO_RCVBUF, want_c);
    }
    let mut got: libc::c_int = 0;
    let mut len = std::mem::size_of::<libc::c_int>() as libc::socklen_t;
    // SAFETY: the fd stays open for the borrow of `sock`; `got` and `len`
    // are valid for writes and `len` holds `got`'s size.
    let rc = unsafe {
        libc::getsockopt(
            std::os::fd::AsRawFd::as_raw_fd(sock),
            libc::SOL_SOCKET,
            libc::SO_RCVBUF,
            (&mut got as *mut libc::c_int).cast(),
            &mut len,
        )
    };
    if rc == 0 {
        usize::try_from(got).unwrap_or(0)
    } else {
        0
    }
}

fn set_int_sockopt(sock: &UdpSocket, opt: libc::c_int, value: libc::c_int) -> bool {
    // SAFETY: the fd stays open for the borrow of `sock`; `value` lives for
    // the call and the length passed is its size.
    let rc = unsafe {
        libc::setsockopt(
            std::os::fd::AsRawFd::as_raw_fd(sock),
            libc::SOL_SOCKET,
            opt,
            (&value as *const libc::c_int).cast(),
            std::mem::size_of::<libc::c_int>() as libc::socklen_t,
        )
    };
    rc == 0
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
        let names: Vec<_> = reg.list().iter().map(|s| s.name.clone()).collect();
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

    /// A keyframe from the GPU encoder arrives as one burst. Before the
    /// receive buffer was enlarged, the Deck's kernel dropped 5108 packets
    /// in 30 s on this socket and no browser ever decoded a frame.
    #[tokio::test]
    async fn ingest_holds_a_keyframe_burst() {
        const PACKETS: usize = 2000; // 2.4 MB, over the Linux and macOS defaults
        let probe = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let allowed = grow_recv_buffer(&probe, INGEST_RECV_BUFFER);
        if allowed < INGEST_RECV_BUFFER {
            // Unprivileged, with a small net.core.rmem_max: the engine warns at
            // startup, and there is nothing this test can check.
            eprintln!("skipped: receive buffers capped at {allowed} bytes");
            return;
        }
        let stream = Stream::new("p1", 0);
        let sock = bind_ingest(&stream).await.unwrap();
        let addr = sock.local_addr().unwrap();
        let tx = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
        let packet = [0u8; 1200];
        for _ in 0..PACKETS {
            tx.send_to(&packet, addr).unwrap();
        }
        let mut buf = [0u8; 2048];
        let mut got = 0;
        while let Ok(Ok(_)) =
            tokio::time::timeout(Duration::from_millis(200), sock.recv(&mut buf)).await
        {
            got += 1;
        }
        assert_eq!(got, PACKETS, "packets lost from a {PACKETS}-packet burst");
    }

    #[tokio::test]
    async fn streams_are_added_and_removed_while_running() {
        let reg = StreamRegistry::new(&[("screen".to_string(), 0)]).unwrap();
        let p2 = reg.add("p2", 0).await.unwrap();
        let p1 = reg.add("p1", 0).await.unwrap();
        let names: Vec<_> = reg.list().iter().map(|s| s.name.clone()).collect();
        assert_eq!(names, ["screen", "p1", "p2"]);
        assert!(reg.add("p1", 0).await.is_err(), "duplicate name");
        assert!(reg.add("p9", 0).await.is_err(), "bad name");

        // A removed stream's port is free again as soon as remove() returns.
        let probe = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let port = probe.local_addr().unwrap().port();
        drop(probe);
        reg.add("p3", port).await.unwrap();
        assert!(reg.add("p4", port).await.is_err(), "duplicate port");
        assert!(reg.remove("p3").await.is_some());
        reg.add("p3", port).await.unwrap();

        assert_eq!(reg.remove("p2").await.unwrap().name, p2.name);
        assert!(reg.remove("p2").await.is_none());
        assert!(reg.get("p2").is_none());
        assert_eq!(reg.get("p1").unwrap().name, p1.name);
        let names: Vec<_> = reg.list().iter().map(|s| s.name.clone()).collect();
        assert_eq!(names, ["screen", "p1", "p3"]);
    }
}
