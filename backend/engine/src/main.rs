//! `prysm-engine`: see `lib.rs` and docs/specs/rust-engine-parity.md.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use clap::Parser;
use tracing_subscriber::EnvFilter;

use prysm_engine::capture::{self, CaptureMode};
use prysm_engine::pair::{Encoder, PairConfig};
use prysm_engine::players::{self, PlayerConfig, Players};
use prysm_engine::rtc;
use prysm_engine::server::{self, AppState};
use prysm_engine::sessions::{Sessions, DEFAULT_EXPIRY};
use prysm_engine::streams::{self, StreamRegistry};

#[derive(Parser, Debug)]
#[command(name = "prysm-engine", about = "Steam Deck screen streaming engine")]
struct Args {
    /// HTTP port (viewer page, /api/streams, WHEP, /stats)
    #[arg(short, long, default_value_t = 7770)]
    port: u16,

    /// The viewer page served at / (server/viewer.html)
    #[arg(long, default_value = "server/viewer.html")]
    viewer: PathBuf,

    /// A stream and the localhost UDP port its RTP arrives on, e.g.
    /// screen=5004 (repeatable; names: screen, p1..p8). Default: screen=5004
    #[arg(long = "stream", value_name = "NAME=PORT", value_parser = streams::parse_stream_spec)]
    streams: Vec<(String, u16)>,

    /// Sound for a stream: the localhost UDP port its Opus RTP arrives on,
    /// e.g. --audio screen=5002
    #[arg(long = "audio", value_name = "NAME=PORT", value_parser = streams::parse_stream_spec)]
    audio: Vec<(String, u16)>,

    /// UDP port for all WebRTC media (ICE for every viewer is muxed on it)
    #[arg(long, default_value_t = 18189)]
    webrtc_udp_port: u16,

    /// Most WHEP sessions at once, over all streams
    #[arg(long, default_value_t = 16)]
    max_sessions: usize,

    /// Run FFmpeg here (dev/test) and send its RTP to the first stream's port
    #[arg(long, value_enum, default_value_t = CaptureMode::None)]
    capture: CaptureMode,

    /// Quality preset for --capture
    #[arg(short, long, default_value = "720p30")]
    quality: String,

    /// Log a stats line every N seconds (0 to disable)
    #[arg(long, default_value_t = 30)]
    stats_interval: u64,

    /// Per-player streams: find PartyDeck's gamescope nodes and publish each
    /// as p1..p8 (docs/specs/native-pipewire-capture.md)
    #[arg(long)]
    per_player: bool,

    /// The prysm-pwcapture helper. Default: next to this binary
    #[arg(long, value_name = "PATH")]
    pwcapture: Option<PathBuf>,

    /// Frame rate of each player stream
    #[arg(long, default_value_t = 30, value_parser = clap::value_parser!(u32).range(1..=120))]
    player_fps: u32,

    /// Bitrate of each player stream, in kbit/s
    #[arg(long, default_value_t = 6000, value_parser = clap::value_parser!(u32).range(100..=50000))]
    player_kbps: u32,

    /// VA-API render node for the player encoders
    #[arg(long, default_value = "/dev/dri/renderD128")]
    render: String,

    /// Player encoder: vaapi (h264_vaapi), or x264 for CI and dev
    #[arg(long, value_enum, default_value_t = Encoder::Vaapi)]
    player_encoder: Encoder,

    /// Only PipeWire nodes whose node.name starts with this (list --name-prefix)
    #[arg(long, default_value = "gamescope")]
    player_prefix: String,

    /// A node is a player if its process has an ancestor with this name;
    /// empty: every listed node is a player (CI)
    #[arg(long, default_value = "partydeck")]
    player_parent: String,

    /// RTP port of player 1; player n uses this + 2*(n-1)
    #[arg(long, default_value_t = 5006)]
    player_base_port: u16,

    /// Where the per-player logs go (pwcapture-p<n>.log, ffmpeg-p<n>.log)
    #[arg(long, default_value = "/tmp/prysm")]
    log_dir: PathBuf,
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
        )
        .init();

    let mut args = Args::parse();
    if args.streams.is_empty() {
        args.streams.push(("screen".to_string(), 5004));
    }
    if args.capture == CaptureMode::None && capture::env_flag("PRYSM_TEST_SOURCE") {
        args.capture = CaptureMode::Test;
    }

    if args.per_player {
        let last = u32::from(args.player_base_port) + 2 * (u32::from(players::MAX_PLAYERS) - 1);
        anyhow::ensure!(
            args.player_base_port > 0 && last <= u32::from(u16::MAX),
            "--player-base-port {} leaves no room for {} players",
            args.player_base_port,
            players::MAX_PLAYERS
        );
    }

    let registry = Arc::new(StreamRegistry::with_audio(&args.streams, &args.audio)?);
    for stream in registry.list() {
        let sock = streams::bind_ingest(&stream).await.map_err(|e| {
            anyhow::anyhow!(
                "{}: cannot bind 127.0.0.1:{}: {e}",
                stream.name,
                stream.port
            )
        })?;
        tracing::info!("{}: RTP in on 127.0.0.1:{}", stream.name, stream.port);
        tokio::spawn(streams::run_ingest(stream.clone(), sock));
        if let Some(audio) = &stream.audio {
            let what = format!("{} audio", stream.name);
            let sock = streams::bind_port(&what, audio.port).await.map_err(|e| {
                anyhow::anyhow!("{what}: cannot bind 127.0.0.1:{}: {e}", audio.port)
            })?;
            tracing::info!("{what}: Opus RTP in on 127.0.0.1:{}", audio.port);
            tokio::spawn(streams::run_audio_ingest(stream.clone(), sock));
        }
    }

    let (api, udp) = rtc::build_api(args.webrtc_udp_port)
        .await
        .map_err(|e| anyhow::anyhow!("WebRTC UDP port {}: {e}", args.webrtc_udp_port))?;
    tracing::info!("WebRTC media on UDP {udp}");

    let capture_task = (args.capture != CaptureMode::None).then(|| {
        let preset = capture::QualityPreset::from_name(&args.quality);
        let (name, port) = &args.streams[0];
        tracing::info!(
            "Capture {:?} {}x{}@{} {}kbps → {name} (127.0.0.1:{port})",
            args.capture,
            preset.width,
            preset.height,
            preset.fps,
            preset.bitrate_kbps
        );
        capture::start_capture_supervisor(args.capture, preset, *port)
    });

    let state = Arc::new(AppState {
        streams: registry,
        sessions: Sessions::new(args.max_sessions, DEFAULT_EXPIRY),
        api,
        viewer: args.viewer,
    });

    let per_player = args.per_player.then(|| {
        let cfg = PlayerConfig {
            pair: PairConfig {
                pwcapture: args.pwcapture.unwrap_or_else(players::default_pwcapture),
                ffmpeg: "ffmpeg".to_string(),
                fps: args.player_fps,
                kbps: args.player_kbps,
                render: args.render,
                encoder: args.player_encoder,
                log_dir: args.log_dir,
            },
            prefix: args.player_prefix,
            parent: args.player_parent,
            base_port: args.player_base_port,
        };
        Players::start(cfg, state.streams.clone(), state.sessions.clone())
    });
    if args.stats_interval > 0 {
        spawn_stats_logger(state.clone(), Duration::from_secs(args.stats_interval));
    }

    let listener = tokio::net::TcpListener::bind(("0.0.0.0", args.port)).await?;
    tracing::info!("HTTP on 0.0.0.0:{} (viewer at /)", args.port);
    axum::serve(listener, server::router(state))
        .with_graceful_shutdown(shutdown_signal())
        .await?;

    if let Some(players) = per_player {
        players.shutdown().await; // kills every helper and FFmpeg
    }
    if let Some(task) = capture_task {
        task.abort(); // drops the FFmpeg child, which kills it
        let _ = task.await;
    }
    tracing::info!("Prysm Engine shut down");
    Ok(())
}

async fn shutdown_signal() {
    use tokio::signal::unix::{signal, SignalKind};
    let mut term = signal(SignalKind::terminate()).expect("SIGTERM handler");
    tokio::select! {
        _ = tokio::signal::ctrl_c() => {}
        _ = term.recv() => {}
    }
}

fn spawn_stats_logger(state: Arc<AppState>, every: Duration) {
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(every);
        tick.tick().await;
        loop {
            tick.tick().await;
            let line: Vec<String> = state
                .streams
                .list()
                .iter()
                .map(|s| {
                    format!(
                        "{}:{} {}v {}B",
                        s.name,
                        if s.is_ready() { "ready" } else { "idle" },
                        state.sessions.viewers(&s.name),
                        s.bytes()
                    )
                })
                .collect();
            tracing::info!(
                "STATS | sessions:{} | {}",
                state.sessions.count(),
                line.join(" | ")
            );
        }
    });
}
