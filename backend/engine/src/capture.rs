//! Standalone FFmpeg capture supervisor, for dev and test (`--capture test|kmsgrab`).
//!
//! In the plugin the Python engine runs FFmpeg and this stays off
//! (`--capture none`). When on, it spawns FFmpeg (kmsgrab → VAAPI H.264, or a
//! test pattern → libx264) with RTP output to the first stream's localhost
//! port, which the stream ingest owns. It restarts FFmpeg when it exits, and
//! kills it when Gamescope changes the DRM framebuffer format (which breaks
//! kmsgrab).
//!
//! Future v2: replace FFmpeg with native capture (docs/specs/native-pipewire-capture.md).

use std::process::Stdio;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::{Child, Command};
use tokio::task::JoinHandle;

const MAX_RESTARTS: u32 = 500;
/// RTP payloads stay under a Wi-Fi MTU (EXPERIMENT.md). `PRYSM_RTP_PKT_SIZE` overrides it.
const DEFAULT_PKT_SIZE: &str = "1200";

#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum CaptureMode {
    /// No FFmpeg: RTP comes from outside (the Python engine).
    None,
    /// Test pattern encoded by libx264 (H.264 High), runs on any machine.
    Test,
    /// kmsgrab + h264_vaapi, the Deck path.
    Kmsgrab,
}

#[derive(Debug, Clone)]
pub struct QualityPreset {
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub bitrate_kbps: u32,
}

impl QualityPreset {
    pub fn from_name(name: &str) -> Self {
        match name {
            "480p30" => Self {
                width: 854,
                height: 480,
                fps: 30,
                bitrate_kbps: 2500,
            },
            "720p30" => Self {
                width: 1280,
                height: 720,
                fps: 30,
                bitrate_kbps: 5000,
            },
            "720p60" => Self {
                width: 1280,
                height: 720,
                fps: 60,
                bitrate_kbps: 8000,
            },
            "1080p30" => Self {
                width: 1920,
                height: 1080,
                fps: 30,
                bitrate_kbps: 8000,
            },
            "1080p60" => Self {
                width: 1920,
                height: 1080,
                fps: 60,
                bitrate_kbps: 12000,
            },
            _ => Self {
                width: 1280,
                height: 720,
                fps: 30,
                bitrate_kbps: 5000,
            },
        }
    }
}

/// Experiment switches from the black-screen investigation (environment variables):
///
///   PRYSM_TEST_SOURCE=1    same as `--capture test` when `--capture` is `none`
///   PRYSM_INBAND_PARAMS=1  repeat SPS/PPS before every keyframe
///   PRYSM_RTP_PKT_SIZE=N   cap RTP packets at N bytes (default 1200)
pub fn env_flag(name: &str) -> bool {
    std::env::var(name).map(|v| v == "1").unwrap_or(false)
}

/// Build the FFmpeg command that outputs RTP to `127.0.0.1:<port>`.
fn build_ffmpeg_cmd(mode: CaptureMode, preset: &QualityPreset, port: u16) -> Vec<String> {
    let mut args: Vec<String> = vec![
        "ffmpeg".into(),
        "-y".into(),
        "-fflags".into(),
        "nobuffer".into(),
        "-flags".into(),
        "low_delay".into(),
    ];

    if mode == CaptureMode::Test {
        // Same shape of stream as h264_vaapi (H.264 High, no B-frames, 1 s GOP)
        args.extend([
            "-re".into(),
            "-f".into(),
            "lavfi".into(),
            "-i".into(),
            format!(
                "testsrc2=size={}x{}:rate={}",
                preset.width, preset.height, preset.fps
            ),
            "-c:v".into(),
            "libx264".into(),
            "-profile:v".into(),
            "high".into(),
            "-preset".into(),
            "ultrafast".into(),
            "-tune".into(),
            "zerolatency".into(),
            "-pix_fmt".into(),
            "yuv420p".into(),
        ]);
    } else {
        // Video input: KMS/DRM, encode with VAAPI H.264
        args.extend([
            "-device".into(),
            "/dev/dri/card0".into(),
            "-framerate".into(),
            preset.fps.to_string(),
            "-f".into(),
            "kmsgrab".into(),
            "-i".into(),
            "-".into(),
            "-vaapi_device".into(),
            "/dev/dri/renderD128".into(),
            "-vf".into(),
            format!(
                "hwmap=derive_device=vaapi,scale_vaapi=w={}:h={}:format=nv12",
                preset.width, preset.height
            ),
            "-c:v".into(),
            "h264_vaapi".into(),
        ]);
    }
    args.extend([
        "-b:v".into(),
        format!("{}k", preset.bitrate_kbps),
        "-maxrate".into(),
        format!("{}k", preset.bitrate_kbps),
        "-bufsize".into(),
        format!("{}k", preset.bitrate_kbps / 2),
        "-g".into(),
        preset.fps.to_string(),
        "-bf".into(),
        "0".into(),
    ]);
    if env_flag("PRYSM_INBAND_PARAMS") {
        args.extend(["-bsf:v".into(), "dump_extra=freq=keyframe".into()]);
    }

    // Output: H.264 RTP to the stream's ingest port on localhost
    let pkt_size =
        std::env::var("PRYSM_RTP_PKT_SIZE").unwrap_or_else(|_| DEFAULT_PKT_SIZE.to_string());
    args.extend([
        "-f".into(),
        "rtp".into(),
        "-flush_packets".into(),
        "1".into(),
        format!("rtp://127.0.0.1:{port}?pkt_size={pkt_size}"),
    ]);

    args
}

/// Spawn FFmpeg process.
fn spawn_ffmpeg(mode: CaptureMode, preset: &QualityPreset, port: u16) -> anyhow::Result<Child> {
    let args = build_ffmpeg_cmd(mode, preset, port);
    tracing::info!("FFmpeg cmd: {}", args.join(" "));

    let child = Command::new(&args[0])
        .args(&args[1..])
        .env("XDG_RUNTIME_DIR", "/run/user/1000")
        .env("PULSE_SERVER", "/run/user/1000/pulse/native")
        .env("HOME", "/home/deck")
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()?;

    tracing::info!("FFmpeg started (PID {})", child.id().unwrap_or(0));
    Ok(child)
}

/// Start the FFmpeg supervisor: FFmpeg sends RTP to `127.0.0.1:<port>`, and
/// is restarted whenever it exits. Not called for `CaptureMode::None`.
pub fn start_capture_supervisor(
    mode: CaptureMode,
    preset: QualityPreset,
    port: u16,
) -> JoinHandle<()> {
    tokio::spawn(async move {
        let mut restart_count: u32 = 0;

        loop {
            let mut child = match spawn_ffmpeg(mode, &preset, port) {
                Ok(c) => c,
                Err(e) => {
                    tracing::error!("Failed to spawn FFmpeg: {e}");
                    tokio::time::sleep(std::time::Duration::from_secs(2)).await;
                    restart_count += 1;
                    if restart_count > MAX_RESTARTS {
                        tracing::error!("Too many FFmpeg restarts, giving up");
                        return;
                    }
                    continue;
                }
            };

            // Monitor stderr for the kmsgrab format change error
            if let Some(stderr) = child.stderr.take() {
                let reader = BufReader::new(stderr);
                let mut lines = reader.lines();

                loop {
                    tokio::select! {
                        // Check if process exited
                        status = child.wait() => {
                            match status {
                                Ok(s) => tracing::warn!("FFmpeg exited: {s}"),
                                Err(e) => tracing::warn!("FFmpeg wait error: {e}"),
                            }
                            break;
                        }
                        // Watch stderr for format change (proactive restart)
                        line = lines.next_line() => {
                            match line {
                                Ok(Some(l)) if l.contains("framebuffer format changed") => {
                                    tracing::warn!("Gamescope format change detected — killing FFmpeg");
                                    let _ = child.kill().await;
                                    break;
                                }
                                Ok(Some(_)) => {} // normal stderr output
                                Ok(None) => break, // EOF
                                Err(_) => break,
                            }
                        }
                    }
                }
            } else {
                // No stderr handle, just wait for exit
                let _ = child.wait().await;
            }

            restart_count += 1;
            tracing::info!("Restarting FFmpeg (attempt {restart_count})");
            // Brief pause before restart
            tokio::time::sleep(std::time::Duration::from_millis(500)).await;
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ffmpeg_sends_rtp_to_the_stream_port() {
        let preset = QualityPreset::from_name("720p30");
        let args = build_ffmpeg_cmd(CaptureMode::Test, &preset, 5006);
        assert!(args.contains(&"testsrc2=size=1280x720:rate=30".to_string()));
        let url = args.last().unwrap();
        assert!(url.starts_with("rtp://127.0.0.1:5006?pkt_size="), "{url}");

        let args = build_ffmpeg_cmd(CaptureMode::Kmsgrab, &preset, 5004);
        assert!(args.contains(&"kmsgrab".to_string()));
        assert!(args.contains(&"h264_vaapi".to_string()));
    }
}
