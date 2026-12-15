//! Stream registry: one WebRTC track per stream, fed by RTP on a localhost UDP port.
//!
//! Names follow `py_modules/prysm/config.py` `STREAM_NAME`: `screen` is the
//! whole display, `p1`..`p8` are per-player views (PartyDeck).

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

use tokio::net::UdpSocket;
use tokio::task::JoinHandle;
use webrtc::api::media_engine::{MIME_TYPE_H264, MIME_TYPE_OPUS};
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

/// Opus as FFmpeg's libopus sends it: 48 kHz stereo. The payload type is
/// rewritten per viewer, like video.
pub fn audio_codec() -> RTCRtpCodecCapability {
    RTCRtpCodecCapability {
        mime_type: MIME_TYPE_OPUS.to_string(),
        clock_rate: 48000,
        channels: 2,
        sdp_fmtp_line: "minptime=10;useinbandfec=1".to_string(),
        rtcp_feedback: vec![],
    }
}

/// A stream's sound: Opus RTP on its own localhost port. Only `screen` has
/// one (the device has one audio output; per-player streams are video only).
pub struct AudioIn {
    pub port: u16,
    pub track: Arc<TrackLocalStaticRTP>,
    bytes: AtomicU64,
}

impl AudioIn {
    pub fn bytes(&self) -> u64 {
        self.bytes.load(Ordering::Relaxed)
    }
}

pub struct Stream {
    pub name: String,
    pub port: u16,
    pub track: Arc<TrackLocalStaticRTP>,
    pub audio: Option<AudioIn>,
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
            audio: None,
            last_packet: Mutex::new(None),
            bytes: AtomicU64::new(0),
        }
    }

    /// A stream with sound on `audio_port`. Both tracks share the stream id
    /// `prysm-{name}`, so the browser plays them as one, in sync.
    pub fn with_audio(name: &str, port: u16, audio_port: u16) -> Self {
        let mut stream = Self::new(name, port);
        stream.audio = Some(AudioIn {
            port: audio_port,
            track: Arc::new(TrackLocalStaticRTP::new(
                audio_codec(),
                format!("{name}-audio"),
                format!("prysm-{name}"),
            )),
            bytes: AtomicU64::new(0),
        });
        stream
    }

    /// Every track a viewer of this stream receives: video, then audio.
    pub fn tracks(&self) -> Vec<Arc<TrackLocalStaticRTP>> {
        let mut tracks = vec![self.track.clone()];
        if let Some(audio) = &self.audio {
            tracks.push(audio.track.clone());
        }
        tracks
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
        Self::with_audio(specs, &[])
    }

    /// Like `new`, with sound for the streams named in `audio` (name, port).
    pub fn with_audio(specs: &[(String, u16)], audio: &[(String, u16)]) -> anyhow::Result<Self> {
        for (name, port) in audio {
            anyhow::ensure!(
                specs.iter().any(|(n, _)| n == name),
                "--audio {name}: no such --stream"
            );
            anyhow::ensure!(
                *port == 0 || !specs.iter().any(|(_, p)| p == port),
                "--audio {name}: UDP port {port} is a video port"
            );
        }
        let reg = Self {
            entries: RwLock::new(Vec::new()),
        };
        for (name, port) in specs {
            let stream = match audio.iter().find(|(n, _)| n == name) {
                Some((_, audio_port)) => Stream::with_audio(name, *port, *audio_port),
                None => Stream::new(name, *port),
            };
            reg.insert(Arc::new(stream), None)?;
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
    bind_port(&stream.name, stream.port).await
}

/// `bind_ingest` for any localhost port (`what` names it in warnings).
pub async fn bind_port(what: &str, port: u16) -> std::io::Result<UdpSocket> {
    let sock = std::net::UdpSocket::bind(("127.0.0.1", port))?;
    sock.set_nonblocking(true)?;
    let sock = UdpSocket::from_std(sock)?;
    let got = grow_recv_buffer(&sock, INGEST_RECV_BUFFER);
    if got < INGEST_RECV_BUFFER {
        tracing::warn!(
            "{}: RTP receive buffer is {} KiB, below the {} KiB asked for; keyframes \
             may be lost. Run as root or raise net.core.rmem_max.",
            what,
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
    let s = stream.clone();
    ingest_loop(&stream.name, &stream.track, 90_000, sock, move |n| {
        s.record_packet(n, Instant::now())
    })
    .await
}

/// `run_ingest` for the stream's sound. Does nothing for a stream without one.
pub async fn run_audio_ingest(stream: Arc<Stream>, sock: UdpSocket) {
    let Some(audio) = &stream.audio else { return };
    let what = format!("{} audio", stream.name);
    ingest_loop(&what, &audio.track, 48_000, sock, |n| {
        audio.bytes.fetch_add(n as u64, Ordering::Relaxed);
    })
    .await
}

/// Keeps a track's RTP continuous for viewers when its source restarts.
///
/// Every FFmpeg starts with random sequence numbers and timestamps. Viewers'
/// jitter buffers would see the numbers jump back and drop every packet, so a
/// new source (a quality change, or FFmpeg restarted by recovery) froze the
/// picture although the connection stayed up. When the source SSRC changes,
/// its packets are shifted to continue from the last ones sent, with the
/// timestamp moved on by the time that passed.
pub struct Continuity {
    clock_rate: u32,
    last: Option<Last>,
    seq_offset: u16,
    ts_offset: u32,
}

struct Last {
    src_ssrc: u32,
    seq: u16,
    ts: u32,
    at: Instant,
}

impl Continuity {
    pub fn new(clock_rate: u32) -> Self {
        Self {
            clock_rate,
            last: None,
            seq_offset: 0,
            ts_offset: 0,
        }
    }

    /// Rewrites `header`'s sequence number and timestamp in place.
    pub fn apply(&mut self, header: &mut webrtc::rtp::header::Header, now: Instant) {
        if let Some(last) = &self.last {
            if header.ssrc != last.src_ssrc {
                let elapsed = now.saturating_duration_since(last.at).as_secs_f64();
                let ticks = ((elapsed * f64::from(self.clock_rate)) as u32).max(1);
                self.seq_offset = last
                    .seq
                    .wrapping_add(1)
                    .wrapping_sub(header.sequence_number);
                self.ts_offset = last.ts.wrapping_add(ticks).wrapping_sub(header.timestamp);
            }
        }
        header.sequence_number = header.sequence_number.wrapping_add(self.seq_offset);
        header.timestamp = header.timestamp.wrapping_add(self.ts_offset);
        self.last = Some(Last {
            src_ssrc: header.ssrc,
            seq: header.sequence_number,
            ts: header.timestamp,
            at: now,
        });
    }
}

async fn ingest_loop(
    what: &str,
    track: &TrackLocalStaticRTP,
    clock_rate: u32,
    sock: UdpSocket,
    mut on_packet: impl FnMut(usize),
) {
    let mut buf = vec![0u8; 65536];
    let mut first = true;
    let mut continuity = Continuity::new(clock_rate);
    let mut source = None;
    loop {
        let n = match sock.recv(&mut buf).await {
            Ok(n) => n,
            Err(e) => {
                tracing::warn!("{what}: RTP recv error: {e}");
                tokio::time::sleep(Duration::from_millis(100)).await;
                continue;
            }
        };
        let mut packet = match webrtc::rtp::packet::Packet::unmarshal(&mut &buf[..n]) {
            Ok(p) => p,
            Err(e) => {
                tracing::debug!("{what}: not RTP ({n} bytes): {e}");
                continue;
            }
        };
        on_packet(n);
        if source.is_some_and(|s| s != packet.header.ssrc) {
            tracing::info!(
                "{what}: new source (ssrc={}), continuing for viewers",
                packet.header.ssrc
            );
        }
        source = Some(packet.header.ssrc);
        continuity.apply(&mut packet.header, Instant::now());
        if first {
            tracing::info!(
                "{what}: first RTP packet (pt={}, ssrc={})",
                packet.header.payload_type,
                packet.header.ssrc
            );
            first = false;
        }
        if let Err(e) = track.write_rtp(&packet).await {
            tracing::debug!("{what}: track write error: {e}");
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

    #[test]
    fn audio_goes_with_an_existing_stream_on_its_own_port() {
        let specs = [("screen".to_string(), 5004), ("p1".to_string(), 5006)];
        let reg = StreamRegistry::with_audio(&specs, &[("screen".to_string(), 5002)]).unwrap();
        let screen = reg.get("screen").unwrap();
        assert_eq!(screen.audio.as_ref().map(|a| a.port), Some(5002));
        assert_eq!(screen.tracks().len(), 2);
        assert_eq!(screen.tracks()[1].stream_id(), "prysm-screen"); // played in sync with video
        assert!(reg.get("p1").unwrap().audio.is_none());
        assert_eq!(reg.get("p1").unwrap().tracks().len(), 1);

        let unknown = StreamRegistry::with_audio(&specs, &[("p3".to_string(), 5002)]);
        assert!(unknown.is_err());
        let clash = StreamRegistry::with_audio(&specs, &[("screen".to_string(), 5006)]);
        assert!(clash.is_err());
    }

    #[tokio::test]
    async fn audio_ingest_counts_its_own_bytes() {
        let stream = Arc::new(Stream::with_audio("screen", 0, 0));
        let sock = bind_port("screen audio", 0).await.unwrap();
        let addr = sock.local_addr().unwrap();
        tokio::spawn(run_audio_ingest(stream.clone(), sock));
        let tx = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        // RTP v2, pt 111, seq 1, ts 0, ssrc 2, 3-byte Opus payload
        let rtp = [0x80, 111, 0, 1, 0, 0, 0, 0, 0, 0, 0, 2, 0xf8, 0xff, 0xfe];
        tx.send_to(&rtp, addr).await.unwrap();
        for _ in 0..100 {
            if stream.audio.as_ref().unwrap().bytes() > 0 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert_eq!(stream.audio.as_ref().unwrap().bytes(), rtp.len() as u64);
        assert_eq!(stream.bytes(), 0, "audio does not count as video");
    }

    fn header(ssrc: u32, seq: u16, ts: u32) -> webrtc::rtp::header::Header {
        webrtc::rtp::header::Header {
            ssrc,
            sequence_number: seq,
            timestamp: ts,
            ..Default::default()
        }
    }

    #[test]
    fn one_source_passes_through_unchanged() {
        let mut c = Continuity::new(90_000);
        let t = Instant::now();
        for (seq, ts) in [(100u16, 5000u32), (101, 6500), (102, 8000)] {
            let mut h = header(7, seq, ts);
            c.apply(&mut h, t);
            assert_eq!((h.sequence_number, h.timestamp), (seq, ts));
        }
    }

    #[test]
    fn a_new_source_continues_where_the_old_one_stopped() {
        let mut c = Continuity::new(90_000);
        let t = Instant::now();
        let mut h = header(7, 60_000, 1_000_000);
        c.apply(&mut h, t);
        // New FFmpeg: other SSRC, random numbers far behind; 0.5 s later.
        let mut h = header(9, 12, 33);
        c.apply(&mut h, t + Duration::from_millis(500));
        assert_eq!(h.sequence_number, 60_001);
        assert_eq!(h.timestamp, 1_000_000 + 45_000);
        // and the source's own steps are kept after that
        let mut h = header(9, 13, 33 + 1500);
        c.apply(&mut h, t + Duration::from_millis(517));
        assert_eq!((h.sequence_number, h.timestamp), (60_002, 1_045_000 + 1500));
    }

    #[test]
    fn numbers_wrap_around() {
        let mut c = Continuity::new(48_000);
        let t = Instant::now();
        let mut h = header(1, u16::MAX, u32::MAX - 10);
        c.apply(&mut h, t);
        let mut h = header(2, 500, 7);
        c.apply(&mut h, t + Duration::from_millis(20));
        assert_eq!(h.sequence_number, 0);
        assert_eq!(h.timestamp, (u32::MAX - 10).wrapping_add(960));
    }
}
