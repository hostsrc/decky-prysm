//! One player's capture: `prysm-pwcapture capture` piped into FFmpeg, which
//! sends H.264 RTP to the player's stream (docs/specs/native-pipewire-capture.md §3.1, §3.3).
//!
//! The helper's stdout is handed to FFmpeg as its stdin (an OS pipe; frames
//! never pass through the engine). The engine reads the helper's stderr for
//! its JSON header (size and format, which FFmpeg needs before it reads) and
//! copies the rest to the helper's log. If either process exits, the other is
//! killed and the pair restarts after a backoff, until the pair is stopped.

use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{ExitStatus, Stdio};
use std::time::{Duration, Instant};

use serde::Deserialize;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::{Child, ChildStderr, Command};
use tokio::sync::watch;
use tokio::task::JoinHandle;

/// The helper prints its header once the format is negotiated: it gives up
/// itself after 10 s (+1.5 s with `--max-height`), so this is a safety net.
pub const HEADER_TIMEOUT: Duration = Duration::from_secs(15);
/// A pair that ran at least this long restarts after `RESTART_FAST`;
/// one that died sooner waits `RESTART_SLOW` (as `stream_server.py`).
pub const SHORT_LIFE: Duration = Duration::from_secs(5);
pub const RESTART_FAST: Duration = Duration::from_millis(500);
pub const RESTART_SLOW: Duration = Duration::from_secs(5);
/// A log bigger than this is started over when the pair restarts (`/tmp` is RAM).
pub const MAX_LOG_BYTES: u64 = 1 << 20;
/// Largest frame the helper sends (spec §4); a header outside this is refused.
pub const MAX_WIDTH: u32 = 3840;
pub const MAX_HEIGHT: u32 = 2160;
/// RTP payload cap, as the rest of the engine (EXPERIMENT.md).
pub const RTP_PKT_SIZE: u32 = 1200;

#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum Encoder {
    /// h264_vaapi on the render node (the Deck).
    Vaapi,
    /// libx264, for CI and dev machines without VA-API.
    X264,
}

/// Settings shared by every player's pair.
#[derive(Debug, Clone)]
pub struct PairConfig {
    pub pwcapture: PathBuf,
    pub ffmpeg: String,
    pub fps: u32,
    pub kbps: u32,
    pub render: String,
    pub encoder: Encoder,
    pub log_dir: PathBuf,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PixFmt {
    Nv12,
    Bgrx,
}

impl Encoder {
    pub fn name(self) -> &'static str {
        match self {
            Encoder::Vaapi => "h264_vaapi",
            Encoder::X264 => "libx264",
        }
    }
}

impl PixFmt {
    /// FFmpeg's name for the helper's packed rows.
    pub fn ffmpeg_name(self) -> &'static str {
        match self {
            PixFmt::Nv12 => "nv12",
            PixFmt::Bgrx => "bgr0",
        }
    }
}

/// The helper's stderr header: `{"width":W,"height":H,"format":"nv12"|"bgrx",...}`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Header {
    pub width: u32,
    pub height: u32,
    pub format: PixFmt,
}

/// Parses one stderr line as the header. Diagnostics (plain text) and the
/// `{"stats":...}` line give `None`, as does a size over 3840x2160.
pub fn parse_header(line: &str) -> Option<Header> {
    #[derive(Deserialize)]
    struct Raw {
        width: u32,
        height: u32,
        format: String,
    }
    if line.len() > 4096 || !line.trim_start().starts_with('{') {
        return None;
    }
    let raw: Raw = serde_json::from_str(line).ok()?;
    let format = match raw.format.as_str() {
        "nv12" => PixFmt::Nv12,
        "bgrx" => PixFmt::Bgrx,
        _ => return None,
    };
    let ok = (1..=MAX_WIDTH).contains(&raw.width) && (1..=MAX_HEIGHT).contains(&raw.height);
    ok.then_some(Header {
        width: raw.width,
        height: raw.height,
        format,
    })
}

/// The helper's arguments.
pub fn helper_args(node: u32, fps: u32) -> Vec<String> {
    vec![
        "capture".into(),
        "--node".into(),
        node.to_string(),
        "--fps".into(),
        fps.to_string(),
    ]
}

/// FFmpeg's arguments: raw frames on stdin, H.264 RTP to `127.0.0.1:<port>`.
pub fn ffmpeg_args(cfg: &PairConfig, header: &Header, port: u16) -> Vec<String> {
    let mut args: Vec<String> = [
        "-hide_banner",
        "-loglevel",
        "warning",
        "-f",
        "rawvideo",
        "-pix_fmt",
        header.format.ffmpeg_name(),
        "-s",
        &format!("{}x{}", header.width, header.height),
        "-r",
        &cfg.fps.to_string(),
        "-i",
        "pipe:0",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    let encode: &[&str] = match cfg.encoder {
        Encoder::Vaapi => &[
            "-vaapi_device",
            cfg.render.as_str(),
            "-vf",
            "format=nv12,hwupload",
            "-c:v",
            "h264_vaapi",
        ],
        Encoder::X264 => &[
            "-c:v",
            "libx264",
            "-profile:v",
            "high",
            "-preset",
            "ultrafast",
            "-tune",
            "zerolatency",
            "-pix_fmt",
            "yuv420p",
        ],
    };
    args.extend(encode.iter().map(|s| s.to_string()));
    // Same rate control as the screen (py_modules/prysm/capture.py): variable
    // bitrate peaking at 1.5x with a 1 s buffer, quality 2, keyframes every
    // 2 s. On gameplay this lifted the worst frames far more than bitrate did.
    if cfg.encoder == Encoder::Vaapi {
        args.extend([
            "-rc_mode".into(),
            "VBR".into(),
            "-maxrate".into(),
            format!("{}k", cfg.kbps * 3 / 2),
            "-bufsize".into(),
            format!("{}k", cfg.kbps),
            "-quality".into(),
            "2".into(),
        ]);
    }
    args.extend([
        "-b:v".into(),
        format!("{}k", cfg.kbps),
        "-g".into(),
        (cfg.fps * 2).to_string(),
        "-bf".into(),
        "0".into(),
        "-bsf:v".into(),
        "dump_extra=freq=keyframe".into(),
        "-f".into(),
        "rtp".into(),
        format!("rtp://127.0.0.1:{port}?pkt_size={RTP_PKT_SIZE}"),
    ]);
    args
}

/// How long to wait before restarting a pair that ran for `lived`.
pub fn backoff(lived: Duration) -> Duration {
    if lived < SHORT_LIFE {
        RESTART_SLOW
    } else {
        RESTART_FAST
    }
}

/// The helper finds PipeWire through `PIPEWIRE_RUNTIME_DIR` or
/// `XDG_RUNTIME_DIR`. The plugin passes them; if neither is set, use the
/// Deck user's runtime dir, as the `--capture` supervisor does.
pub fn pipewire_env(cmd: &mut Command) {
    if std::env::var_os("PIPEWIRE_RUNTIME_DIR").is_none()
        && std::env::var_os("XDG_RUNTIME_DIR").is_none()
    {
        cmd.env("XDG_RUNTIME_DIR", "/run/user/1000");
    }
}

/// A running pair supervisor.
pub struct PairHandle {
    stop: watch::Sender<bool>,
    task: JoinHandle<()>,
}

impl PairHandle {
    /// Stops restarting, kills both processes and waits until they are gone.
    pub async fn stop(self) {
        let _ = self.stop.send(true);
        let _ = self.task.await;
    }
}

/// Starts the supervisor of stream `name`'s pair for PipeWire node `node`.
pub fn spawn(cfg: PairConfig, name: String, node: u32, port: u16) -> PairHandle {
    let (stop, rx) = watch::channel(false);
    let task = tokio::spawn(supervise(cfg, name, node, port, rx));
    PairHandle { stop, task }
}

/// Resolves when the pair should stop (or its handle is gone).
async fn stopped(rx: &mut watch::Receiver<bool>) {
    let _ = rx.wait_for(|stop| *stop).await;
}

async fn supervise(
    cfg: PairConfig,
    name: String,
    node: u32,
    port: u16,
    mut stop: watch::Receiver<bool>,
) {
    let mut fresh_logs = true;
    loop {
        let started = Instant::now();
        let ended = run_once(&cfg, &name, node, port, &mut stop, fresh_logs).await;
        fresh_logs = false;
        let Some(why) = ended else {
            return; // stopped
        };
        let wait = backoff(started.elapsed());
        tracing::warn!("{name}: {why}; restarting in {wait:?}");
        tokio::select! {
            _ = tokio::time::sleep(wait) => {}
            _ = stopped(&mut stop) => return,
        }
    }
}

fn open_log(dir: &Path, file: &str, fresh: bool) -> Option<File> {
    let path = dir.join(file);
    let big = std::fs::metadata(&path).is_ok_and(|m| m.len() > MAX_LOG_BYTES);
    let res = std::fs::create_dir_all(dir).and_then(|_| {
        let mut o = OpenOptions::new();
        o.create(true);
        if fresh || big {
            o.write(true).truncate(true);
        } else {
            o.append(true);
        }
        o.open(&path)
    });
    match res {
        Ok(f) => Some(f),
        Err(e) => {
            tracing::warn!("cannot open {}: {e}", path.display());
            None
        }
    }
}

/// Kills and reaps a child (no zombie, no orphan).
async fn kill(child: &mut Child) {
    let _ = child.start_kill();
    let _ = tokio::time::timeout(Duration::from_secs(5), child.wait()).await;
}

fn describe(what: &str, status: std::io::Result<ExitStatus>) -> String {
    match status {
        Ok(s) => format!("{what} exited ({s})"),
        Err(e) => format!("{what}: wait failed: {e}"),
    }
}

/// Waits for the header on the helper's stderr, copying every line to `log`.
/// `Err` carries why there is none.
async fn read_header(
    lines: &mut tokio::io::Lines<BufReader<ChildStderr>>,
    log: &mut Option<File>,
) -> Result<Header, String> {
    loop {
        match lines.next_line().await {
            Ok(Some(line)) => {
                if let Some(f) = log.as_mut() {
                    let _ = writeln!(f, "{line}");
                }
                if let Some(h) = parse_header(&line) {
                    return Ok(h);
                }
            }
            Ok(None) => return Err("helper closed stderr before its header".into()),
            Err(e) => return Err(format!("reading helper stderr: {e}")),
        }
    }
}

/// Runs the pair once. `None`: stopped on request. `Some(why)`: it ended.
async fn run_once(
    cfg: &PairConfig,
    name: &str,
    node: u32,
    port: u16,
    stop: &mut watch::Receiver<bool>,
    fresh_logs: bool,
) -> Option<String> {
    if *stop.borrow() {
        return None;
    }
    let mut helper_log = open_log(&cfg.log_dir, &format!("pwcapture-{name}.log"), fresh_logs);
    let ffmpeg_log = open_log(&cfg.log_dir, &format!("ffmpeg-{name}.log"), fresh_logs);

    let mut helper = {
        let mut cmd = Command::new(&cfg.pwcapture);
        cmd.args(helper_args(node, cfg.fps))
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        pipewire_env(&mut cmd);
        match cmd.spawn() {
            Ok(c) => c,
            Err(e) => return Some(format!("cannot start {}: {e}", cfg.pwcapture.display())),
        }
    };
    let stderr = helper.stderr.take().expect("piped");
    let mut lines = BufReader::new(stderr).lines();

    let header = tokio::select! {
        r = tokio::time::timeout(HEADER_TIMEOUT, read_header(&mut lines, &mut helper_log)) => r,
        _ = stopped(stop) => {
            kill(&mut helper).await;
            return None;
        }
    };
    let header = match header {
        Ok(Ok(h)) => h,
        Ok(Err(why)) => {
            kill(&mut helper).await;
            return Some(why);
        }
        Err(_) => {
            kill(&mut helper).await;
            return Some(format!("no header from the helper in {HEADER_TIMEOUT:?}"));
        }
    };
    // The rest of the helper's stderr goes to its log; ends at EOF.
    let copier = tokio::spawn(async move {
        while let Ok(Some(line)) = lines.next_line().await {
            if let Some(f) = helper_log.as_mut() {
                let _ = writeln!(f, "{line}");
            }
        }
    });

    let args = ffmpeg_args(cfg, &header, port);
    let spawned = {
        // Scoped: the command holds the pipe's read end until it is dropped.
        let stdin: std::io::Result<Stdio> = helper.stdout.take().expect("piped").try_into();
        match stdin {
            Ok(stdin) => {
                let mut cmd = Command::new(&cfg.ffmpeg);
                cmd.args(&args)
                    .stdin(stdin)
                    .stdout(Stdio::null())
                    .stderr(ffmpeg_log.map_or_else(Stdio::null, Stdio::from))
                    .kill_on_drop(true);
                cmd.spawn()
            }
            Err(e) => Err(e),
        }
    };
    let mut ffmpeg = match spawned {
        Ok(c) => c,
        Err(e) => {
            kill(&mut helper).await;
            copier.abort();
            return Some(format!("cannot start {}: {e}", cfg.ffmpeg));
        }
    };
    tracing::info!(
        "{name}: node {node} {}x{} {} → {} → 127.0.0.1:{port} (helper pid {}, ffmpeg pid {})",
        header.width,
        header.height,
        header.format.ffmpeg_name(),
        cfg.encoder.name(),
        helper.id().unwrap_or(0),
        ffmpeg.id().unwrap_or(0),
    );
    tracing::debug!("{name}: ffmpeg {}", args.join(" "));

    let ended = tokio::select! {
        s = helper.wait() => Some(describe("helper", s)),
        s = ffmpeg.wait() => Some(describe("ffmpeg", s)),
        _ = stopped(stop) => None,
    };
    kill(&mut helper).await;
    kill(&mut ffmpeg).await;
    let _ = copier.await;
    ended
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg(encoder: Encoder) -> PairConfig {
        PairConfig {
            pwcapture: PathBuf::from("/opt/prysm/bin/prysm-pwcapture"),
            ffmpeg: "ffmpeg".into(),
            fps: 30,
            kbps: 3000,
            render: "/dev/dri/renderD129".into(),
            encoder,
            log_dir: PathBuf::from("/tmp/prysm"),
        }
    }

    const NV12_960: Header = Header {
        width: 960,
        height: 600,
        format: PixFmt::Nv12,
    };

    #[test]
    fn ffmpeg_args_vaapi() {
        let args = ffmpeg_args(&cfg(Encoder::Vaapi), &NV12_960, 5008).join(" ");
        assert_eq!(
            args,
            "-hide_banner -loglevel warning \
             -f rawvideo -pix_fmt nv12 -s 960x600 -r 30 -i pipe:0 \
             -vaapi_device /dev/dri/renderD129 -vf format=nv12,hwupload -c:v h264_vaapi \
             -rc_mode VBR -maxrate 4500k -bufsize 3000k -quality 2 \
             -b:v 3000k -g 60 -bf 0 -bsf:v dump_extra=freq=keyframe \
             -f rtp rtp://127.0.0.1:5008?pkt_size=1200"
        );
    }

    #[test]
    fn ffmpeg_args_x264_bgrx() {
        let mut c = cfg(Encoder::X264);
        c.fps = 60;
        c.kbps = 2500;
        let h = Header {
            width: 1280,
            height: 800,
            format: PixFmt::Bgrx,
        };
        let args = ffmpeg_args(&c, &h, 5006).join(" ");
        assert_eq!(
            args,
            "-hide_banner -loglevel warning \
             -f rawvideo -pix_fmt bgr0 -s 1280x800 -r 60 -i pipe:0 \
             -c:v libx264 -profile:v high -preset ultrafast -tune zerolatency -pix_fmt yuv420p \
             -b:v 2500k -g 120 -bf 0 -bsf:v dump_extra=freq=keyframe \
             -f rtp rtp://127.0.0.1:5006?pkt_size=1200"
        );
    }

    #[test]
    fn helper_args_shape() {
        assert_eq!(
            helper_args(42, 30),
            ["capture", "--node", "42", "--fps", "30"]
        );
    }

    #[test]
    fn header_line() {
        // As prysm-pwcapture prints it.
        let line = r#"{"width":640,"height":400,"format":"nv12","stride":640,"frame_bytes":384000,"fps":30}"#;
        assert_eq!(
            parse_header(line),
            Some(Header {
                width: 640,
                height: 400,
                format: PixFmt::Nv12
            })
        );
        let bgrx = r#"{"format":"bgrx","width":3840,"height":2160}"#;
        assert_eq!(parse_header(bgrx).map(|h| h.format), Some(PixFmt::Bgrx));

        for bad in [
            "",
            "prysm-pwcapture: skipping a buffer: short",
            r#"{"stats":{"written":60,"repeated":0}}"#,
            r#"{"width":640,"height":400,"format":"yuy2"}"#,
            r#"{"width":0,"height":400,"format":"nv12"}"#,
            r#"{"width":3841,"height":2160,"format":"nv12"}"#,
            r#"{"width":640,"height":2161,"format":"nv12"}"#,
            r#"{"width":-1,"height":400,"format":"nv12"}"#,
            r#"{"width":"640","height":400,"format":"nv12"}"#,
            r#"{"width":640,"height":400,"format":"nv12""#,
        ] {
            assert_eq!(parse_header(bad), None, "{bad:?}");
        }
        let huge = format!(
            r#"{{"width":640,"height":400,"format":"nv12","x":"{}"}}"#,
            "a".repeat(5000)
        );
        assert_eq!(parse_header(&huge), None);
    }

    #[test]
    fn backoff_is_slow_for_a_pair_that_died_young() {
        assert_eq!(backoff(Duration::ZERO), RESTART_SLOW);
        assert_eq!(backoff(Duration::from_millis(4999)), RESTART_SLOW);
        assert_eq!(backoff(Duration::from_secs(5)), RESTART_FAST);
        assert_eq!(backoff(Duration::from_secs(3600)), RESTART_FAST);
        assert_eq!(RESTART_FAST, Duration::from_millis(500));
        assert_eq!(RESTART_SLOW, Duration::from_secs(5));
    }

    /// A fake helper and FFmpeg (shell scripts): the header is read, FFmpeg
    /// gets the helper's stdout, a dead FFmpeg restarts the pair, and stop()
    /// leaves no process behind.
    #[cfg(unix)]
    #[tokio::test]
    async fn pair_runs_restarts_and_stops() {
        use std::os::unix::fs::PermissionsExt;

        let dir = std::env::temp_dir().join(format!("prysm-pair-{}", crate::sessions::new_id()));
        std::fs::create_dir_all(&dir).unwrap();
        let script = |name: &str, body: &str| {
            let p = dir.join(name);
            std::fs::write(&p, format!("#!/bin/sh\n{body}\n")).unwrap();
            std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
            p
        };
        let pids = dir.join("pids");
        let helper = script(
            "helper",
            &format!(
                "echo $$ >> {pids}\necho 'starting' >&2\n\
                 echo '{{\"width\":64,\"height\":32,\"format\":\"nv12\"}}' >&2\n\
                 exec yes frame",
                pids = pids.display()
            ),
        );
        // Reads a little of its stdin into a file, then exits: "FFmpeg died".
        let ffmpeg = script(
            "ffmpeg",
            &format!(
                "echo $$ >> {pids}\necho \"$@\" > {dir}/args\nhead -c 6 > {dir}/stdin\nsleep 0.2",
                pids = pids.display(),
                dir = dir.display()
            ),
        );
        let cfg = PairConfig {
            pwcapture: helper,
            ffmpeg: ffmpeg.display().to_string(),
            fps: 30,
            kbps: 3000,
            render: "/dev/dri/renderD128".into(),
            encoder: Encoder::X264,
            log_dir: dir.join("logs"),
        };
        let pair = spawn(cfg, "p3".into(), 7, 5010);

        // First run, then a restart after RESTART_SLOW (it lived < 5 s).
        let deadline = Instant::now() + Duration::from_secs(10);
        while std::fs::read_to_string(&pids).map_or(0, |s| s.lines().count()) < 4 {
            assert!(Instant::now() < deadline, "the pair did not restart");
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        pair.stop().await;

        assert_eq!(
            std::fs::read_to_string(dir.join("stdin")).unwrap(),
            "frame\n"
        );
        let args = std::fs::read_to_string(dir.join("args")).unwrap();
        assert!(args.contains("-s 64x32"), "{args}");
        assert!(
            args.contains("rtp://127.0.0.1:5010?pkt_size=1200"),
            "{args}"
        );
        let log = std::fs::read_to_string(dir.join("logs/pwcapture-p3.log")).unwrap();
        assert!(log.contains("starting"), "{log}");
        assert!(dir.join("logs/ffmpeg-p3.log").exists());

        // Every helper and FFmpeg that ran is gone.
        for pid in std::fs::read_to_string(&pids).unwrap().lines() {
            let alive = std::process::Command::new("kill")
                .args(["-0", pid])
                .stderr(Stdio::null())
                .status()
                .unwrap()
                .success();
            assert!(!alive, "process {pid} still running");
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
