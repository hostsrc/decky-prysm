//! `prysm-pwcapture capture`: reads one video node and writes paced raw frames to stdout.
//!
//! Output contract (spec §3.3):
//! - stderr, once the format is known: one JSON line
//!   `{"width":W,"height":H,"format":"nv12"|"bgrx","stride":S,"frame_bytes":N,"fps":F}`;
//!   `stride` is the output row length (rows are packed tight, so `width` for NV12, `4*width`
//!   for BGRx). Other stderr lines are plain-text diagnostics, plus `{"stats":{...}}` at exit.
//! - stdout: `frame_bytes`-sized frames at exactly `--fps`, the latest frame repeated when the
//!   node sends nothing new.
//!
//! Exit codes: 0 stopped (signal, `--frames` reached, or stdout closed); 1 I/O error on stdout;
//! 2 cannot connect, or the node is not a Video/Source; 3 the node went away; 4 stream error,
//! unusable format or buffers, or the format changed after the header; 5 no format within
//! `NEGOTIATE_TIMEOUT`.
//!
//! Security (spec §4): only the `--node` given is opened (checked against the registry
//! first, with the session manager told not to fall back to another node), nothing in the
//! graph is changed, and frames larger than 3840x2160 are refused.

use crate::frame::{pack, Layout, PixFmt, Plane, MAX_HEIGHT, MAX_WIDTH};
use crate::list::{cap, NodeProps, VIDEO_SOURCE};
use crate::pacing::{self, FrameSource, Pacer, RealClock, Stats};
use pipewire as pw;
use pw::spa;
use pw::spa::buffer::{ChunkFlags, DataType};
use pw::spa::param::format::{FormatProperties, MediaSubtype, MediaType};
use pw::spa::param::video::{VideoFormat, VideoInfoRaw};
use pw::spa::param::ParamType;
use pw::spa::pod::{ChoiceValue, Object, Pod, Property, Value};
use pw::spa::utils::{Choice, ChoiceEnum, ChoiceFlags, Fraction, Rectangle, SpaTypes};
use pw::stream::{StreamFlags, StreamState};
use serde_json::json;
use std::cell::{Cell, RefCell};
use std::fs::File;
use std::io::ErrorKind;
use std::mem::ManuallyDrop;
use std::os::fd::FromRawFd;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// gamescope's private format key: the consumer asks for a downscaled capture size
/// (gamescope `src/pipewire_gamescope.hpp`, `SPA_FORMAT_VIDEO_requested_size`). gamescope reads
/// it from the first negotiated Format (`pipewire.cpp` stream_handle_param_changed), then
/// renegotiates a smaller size on its next frame, which is why the header waits for
/// `REQUESTED_SIZE_GRACE`. Read in gamescope's source only; not yet tried against gamescope.
const GAMESCOPE_REQUESTED_SIZE: u32 = 0x70000;
/// No format by then: give up, the engine restarts us.
const NEGOTIATE_TIMEOUT: Duration = Duration::from_secs(10);
/// With `--max-height`, how long to wait for gamescope to renegotiate a smaller size before
/// accepting the size it offers.
const REQUESTED_SIZE_GRACE: Duration = Duration::from_millis(1500);
/// How long shutdown waits for the writer to finish its current frame.
const WRITER_STOP_TIMEOUT: Duration = Duration::from_secs(1);
/// Consecutive unusable buffers before giving up.
const MAX_BAD_BUFFERS: u32 = 30;

pub const EXIT_CONNECT: u8 = 2;
pub const EXIT_NODE_GONE: u8 = 3;
pub const EXIT_STREAM: u8 = 4;
pub const EXIT_TIMEOUT: u8 = 5;

#[derive(clap::Args, Debug)]
pub struct Options {
    /// PipeWire object id of the node (from `list`).
    #[arg(long)]
    node: u32,
    /// Output frame rate.
    #[arg(long, default_value_t = 30, value_parser = clap::value_parser!(u32).range(1..=240))]
    fps: u32,
    /// Preferred format; the other one is accepted as a fallback.
    #[arg(long, value_enum, default_value = "nv12")]
    format: PixFmt,
    /// Ask gamescope (via its `requested_size` format key) to scale the capture down to this
    /// height. Other producers ignore it; the header always says the real size.
    #[arg(long, value_parser = clap::value_parser!(u32).range(2..=MAX_HEIGHT as i64))]
    max_height: Option<u32>,
    /// Stop after writing this many frames (tests).
    #[arg(long)]
    frames: Option<u64>,
}

/// The newest packed frame, shared between the PipeWire thread and the writer thread.
#[derive(Default)]
struct Latest {
    seq: u64,
    data: Vec<u8>,
}

#[derive(Default)]
struct Shared {
    latest: Mutex<Latest>,
    /// Set by the main thread on shutdown; the writer stops after the current frame.
    stop: AtomicBool,
}

impl Shared {
    /// Swaps `frame` in as the newest frame; `frame` gets back an old buffer to reuse.
    fn publish(&self, frame: &mut Vec<u8>) {
        let mut l = self.latest.lock().unwrap_or_else(|e| e.into_inner());
        std::mem::swap(&mut l.data, frame);
        l.seq += 1;
    }
}

impl FrameSource for Shared {
    fn latest_seq(&self) -> Option<u64> {
        let l = self.latest.lock().unwrap_or_else(|e| e.into_inner());
        (l.seq > 0).then_some(l.seq)
    }

    fn fetch(&self, have: Option<u64>, buf: &mut Vec<u8>) -> Option<u64> {
        let mut l = self.latest.lock().unwrap_or_else(|e| e.into_inner());
        if l.seq == 0 {
            return None;
        }
        if have != Some(l.seq) {
            std::mem::swap(&mut l.data, buf);
        }
        Some(l.seq)
    }
}

/// Ends the main loop with an exit code; the first reason wins.
struct Exit {
    code: Cell<Option<u8>>,
    mainloop: pw::main_loop::MainLoopRc,
}

impl Exit {
    fn fail(&self, code: u8, msg: &str) {
        if self.code.get().is_none() {
            eprintln!("prysm-pwcapture: {msg}");
            self.code.set(Some(code));
        }
        self.mainloop.quit();
    }
    fn stop(&self) {
        if self.code.get().is_none() {
            self.code.set(Some(0));
        }
        self.mainloop.quit();
    }
}

#[derive(Default)]
struct State {
    /// The layout announced on stderr; frames are only taken after that.
    announced: Option<Layout>,
    /// With --max-height: the offered layout, held back while gamescope may still downscale.
    pending: Option<Layout>,
    grace_over: bool,
    scratch: Vec<u8>,
    bad_buffers: u32,
}

fn serialize(value: Value) -> Vec<u8> {
    pw::spa::pod::serialize::PodSerializer::serialize(std::io::Cursor::new(Vec::new()), &value)
        .expect("serializing a fixed pod cannot fail")
        .0
        .into_inner()
}

fn id_prop(key: FormatProperties, id: u32) -> Property {
    Property::new(key.as_raw(), Value::Id(spa::utils::Id(id)))
}

/// One EnumFormat per format, preferred first: PipeWire tries the consumer's formats in order.
fn enum_formats(preferred: PixFmt, max_height: Option<u32>) -> Vec<Vec<u8>> {
    let order = match preferred {
        PixFmt::Nv12 => [VideoFormat::NV12, VideoFormat::BGRx],
        PixFmt::Bgrx => [VideoFormat::BGRx, VideoFormat::NV12],
    };
    order
        .iter()
        .map(|f| {
            let mut properties = vec![
                id_prop(FormatProperties::MediaType, MediaType::Video.as_raw()),
                id_prop(FormatProperties::MediaSubtype, MediaSubtype::Raw.as_raw()),
                id_prop(FormatProperties::VideoFormat, f.as_raw()),
                Property::new(
                    FormatProperties::VideoSize.as_raw(),
                    Value::Choice(ChoiceValue::Rectangle(Choice(
                        ChoiceFlags::empty(),
                        ChoiceEnum::Range {
                            default: Rectangle {
                                width: 1280,
                                height: 800,
                            },
                            min: Rectangle {
                                width: 1,
                                height: 1,
                            },
                            max: Rectangle {
                                width: MAX_WIDTH,
                                height: MAX_HEIGHT,
                            },
                        },
                    ))),
                ),
                Property::new(
                    FormatProperties::VideoFramerate.as_raw(),
                    Value::Choice(ChoiceValue::Fraction(Choice(
                        ChoiceFlags::empty(),
                        ChoiceEnum::Range {
                            default: Fraction { num: 0, denom: 1 },
                            min: Fraction { num: 0, denom: 1 },
                            max: Fraction {
                                num: 1000,
                                denom: 1,
                            },
                        },
                    ))),
                ),
            ];
            if let Some(h) = max_height {
                // A box MAX_WIDTH wide: gamescope keeps the aspect ratio, so the height binds.
                properties.push(Property::new(
                    GAMESCOPE_REQUESTED_SIZE,
                    Value::Rectangle(Rectangle {
                        width: MAX_WIDTH,
                        height: h,
                    }),
                ));
            }
            serialize(Value::Object(Object {
                type_: SpaTypes::ObjectParamFormat.as_raw(),
                id: ParamType::EnumFormat.as_raw(),
                properties,
            }))
        })
        .collect()
}

/// Shared memory only (MemFd or MemPtr): no DMA-BUF in v1.
fn buffers_param() -> Vec<u8> {
    let mask: i32 = (1 << spa::sys::SPA_DATA_MemFd) | (1 << spa::sys::SPA_DATA_MemPtr);
    serialize(Value::Object(Object {
        type_: SpaTypes::ObjectParamBuffers.as_raw(),
        id: ParamType::Buffers.as_raw(),
        properties: vec![Property::new(
            spa::sys::SPA_PARAM_BUFFERS_dataType,
            Value::Choice(ChoiceValue::Int(Choice(
                ChoiceFlags::empty(),
                ChoiceEnum::Flags {
                    default: mask,
                    flags: vec![],
                },
            ))),
        )],
    }))
}

fn announce(state: &mut State, layout: Layout, fps: u32) {
    let header = json!({
        "width": layout.width,
        "height": layout.height,
        "format": layout.format,
        "stride": layout.stride(),
        "frame_bytes": layout.frame_bytes(),
        "fps": fps,
    });
    eprintln!("{header}");
    state.announced = Some(layout);
    state.pending = None;
}

/// Reads the registry once: is `id` there, and is it a Video/Source? Returns its serial.
fn check_target(
    mainloop: &pw::main_loop::MainLoopRc,
    core: &pw::core::CoreRc,
    registry: &pw::registry::RegistryRc,
    id: u32,
) -> Result<Option<String>, String> {
    let found: Rc<RefCell<Option<NodeProps>>> = Rc::new(RefCell::new(None));
    let _l = registry
        .add_listener_local()
        .global({
            let found = found.clone();
            move |g| {
                if g.id == id && g.type_ == pw::types::ObjectType::Node {
                    *found.borrow_mut() =
                        Some(g.props.map(NodeProps::from_dict).unwrap_or_default());
                }
            }
        })
        .register();
    let pending = core.sync(0).map_err(|e| format!("core sync: {e}"))?;
    let error: Rc<RefCell<Option<String>>> = Rc::new(RefCell::new(None));
    let _c = core
        .add_listener_local()
        .done({
            let mainloop = mainloop.clone();
            move |cid, seq| {
                if cid == pw::core::PW_ID_CORE && seq == pending {
                    mainloop.quit();
                }
            }
        })
        .error({
            let mainloop = mainloop.clone();
            let error = error.clone();
            move |cid, _, res, msg| {
                if cid == pw::core::PW_ID_CORE {
                    *error.borrow_mut() = Some(format!("core error {res}: {}", cap(msg)));
                    mainloop.quit();
                }
            }
        })
        .register();
    mainloop.run();
    if let Some(e) = error.borrow().clone() {
        return Err(e);
    }
    let props = found.borrow().clone();
    match props {
        None => Err(format!("node {id} not found")),
        Some(p) if p.media_class.as_deref() != Some(VIDEO_SOURCE) => Err(format!(
            "node {id} is not a {VIDEO_SOURCE} (media.class {:?})",
            p.media_class
        )),
        Some(p) => Ok(p.serial),
    }
}

/// Copies the planes of one buffer into tight rows, or says why it can't.
fn read_buffer(
    buffer: &mut pw::buffer::Buffer<'_>,
    layout: &Layout,
    out: &mut Vec<u8>,
) -> Result<(), String> {
    let mut planes = Vec::with_capacity(2);
    for data in buffer.datas_mut().iter_mut().take(4) {
        let ty = data.type_();
        if ty != DataType::MemFd && ty != DataType::MemPtr {
            return Err(format!(
                "unsupported buffer type {ty:?} (only shared memory)"
            ));
        }
        let chunk = data.chunk();
        if chunk.flags().contains(ChunkFlags::CORRUPTED) {
            return Err("producer marked the buffer corrupted".into());
        }
        let (offset, size, stride) = (
            chunk.offset() as usize,
            chunk.size() as usize,
            chunk.stride().max(0) as usize,
        );
        let Some(mem) = data.data() else {
            return Err("buffer not mapped".into());
        };
        if mem.is_empty() {
            return Err("empty buffer".into());
        }
        // spa: the offset is taken modulo maxsize, and the valid bytes never pass the end.
        let start = offset % mem.len();
        let len = size.min(mem.len() - start);
        if len == 0 {
            return Err("empty chunk".into());
        }
        planes.push(Plane {
            data: &mem[start..start + len],
            stride,
        });
    }
    pack(layout, &planes, out)
}

pub fn run(opts: &Options) -> u8 {
    match run_inner(opts) {
        Ok(code) => code,
        Err(msg) => {
            eprintln!("prysm-pwcapture: {msg}");
            EXIT_CONNECT
        }
    }
}

/// Blocks SIGINT and SIGTERM in this thread before any other thread exists, so every thread
/// PipeWire or we start inherits the mask and the main loop's signalfd is what sees them.
pub fn block_stop_signals() {
    // SAFETY: plain libc calls on a local, zero-initialised sigset_t.
    unsafe {
        let mut set: libc::sigset_t = std::mem::zeroed();
        libc::sigemptyset(&mut set);
        libc::sigaddset(&mut set, libc::SIGINT);
        libc::sigaddset(&mut set, libc::SIGTERM);
        libc::pthread_sigmask(libc::SIG_BLOCK, &set, std::ptr::null_mut());
    }
}

fn run_inner(opts: &Options) -> Result<u8, String> {
    let mainloop = pw::main_loop::MainLoopRc::new(None).map_err(|e| format!("main loop: {e}"))?;
    let context =
        pw::context::ContextRc::new(&mainloop, None).map_err(|e| format!("context: {e}"))?;
    let core = context.connect_rc(None).map_err(|e| {
        format!("cannot connect to PipeWire ({e}); check XDG_RUNTIME_DIR / PIPEWIRE_RUNTIME_DIR")
    })?;
    let registry = core
        .get_registry_rc()
        .map_err(|e| format!("registry: {e}"))?;

    let serial = check_target(&mainloop, &core, &registry, opts.node)?;

    let exit = Rc::new(Exit {
        code: Cell::new(None),
        mainloop: mainloop.clone(),
    });
    let shared = Arc::new(Shared::default());
    let state = Rc::new(RefCell::new(State::default()));

    // The node leaving the graph ends the capture (the player's instance quit or crashed).
    let _reg = registry
        .add_listener_local()
        .global_remove({
            let exit = exit.clone();
            let node = opts.node;
            move |id| {
                if id == node {
                    exit.fail(EXIT_NODE_GONE, &format!("node {node} went away"));
                }
            }
        })
        .register();
    let _core = core
        .add_listener_local()
        .error({
            let exit = exit.clone();
            move |id, _, res, msg| {
                if id == pw::core::PW_ID_CORE {
                    exit.fail(EXIT_STREAM, &format!("core error {res}: {}", cap(msg)));
                }
            }
        })
        .register();

    let mut props = pw::properties::properties! {
        *pw::keys::MEDIA_TYPE => "Video",
        *pw::keys::MEDIA_CATEGORY => "Capture",
        *pw::keys::MEDIA_ROLE => "Screen",
        *pw::keys::NODE_NAME => "prysm-pwcapture",
        // Never move to another node: not when ours goes away, not if it can't be found.
        "node.dont-reconnect" => "true",
        "node.dont-fallback" => "true",
    };
    if let Some(s) = &serial {
        props.insert("target.object", s.as_str());
    }
    let stream = pw::stream::StreamBox::new(&core, "prysm-pwcapture", props)
        .map_err(|e| format!("stream: {e}"))?;

    let fps = opts.fps;
    let max_height = opts.max_height;
    let _stream_listener = stream
        .add_local_listener_with_user_data(())
        .state_changed({
            let exit = exit.clone();
            let was_connected = Cell::new(false);
            move |_, _, _old, new| match new {
                StreamState::Error(msg) => {
                    exit.fail(EXIT_STREAM, &format!("stream error: {}", cap(&msg)))
                }
                StreamState::Unconnected if was_connected.get() => {
                    exit.fail(EXIT_STREAM, "stream disconnected")
                }
                StreamState::Paused | StreamState::Streaming => was_connected.set(true),
                _ => {}
            }
        })
        .param_changed({
            let exit = exit.clone();
            let state = state.clone();
            move |stream, _, id, param| {
                let Some(param) = param else { return };
                if id != ParamType::Format.as_raw() {
                    return;
                }
                let mut info = VideoInfoRaw::new();
                if info.parse(param).is_err() {
                    return exit.fail(EXIT_STREAM, "cannot parse the negotiated format");
                }
                let format = match info.format() {
                    VideoFormat::NV12 => PixFmt::Nv12,
                    VideoFormat::BGRx => PixFmt::Bgrx,
                    other => {
                        return exit.fail(EXIT_STREAM, &format!("unexpected format {other:?}"))
                    }
                };
                let size = info.size();
                let layout = match Layout::new(format, size.width, size.height) {
                    Ok(l) => l,
                    Err(e) => return exit.fail(EXIT_STREAM, &format!("refusing format: {e}")),
                };
                let mut st = state.borrow_mut();
                match st.announced {
                    Some(prev) if prev != layout => {
                        return exit.fail(
                            EXIT_STREAM,
                            &format!(
                                "format changed from {:?} {}x{} to {:?} {}x{}",
                                prev.format,
                                prev.width,
                                prev.height,
                                layout.format,
                                layout.width,
                                layout.height
                            ),
                        );
                    }
                    Some(_) => {}
                    None => match max_height {
                        Some(h) if layout.height > h && !st.grace_over => {
                            st.pending = Some(layout);
                        }
                        _ => announce(&mut st, layout, fps),
                    },
                }
                drop(st);
                let buffers = buffers_param();
                let Some(pod) = Pod::from_bytes(&buffers) else {
                    return exit.fail(EXIT_STREAM, "bad buffers param");
                };
                if let Err(e) = stream.update_params(&mut [pod]) {
                    exit.fail(EXIT_STREAM, &format!("update_params: {e}"));
                }
            }
        })
        .process({
            let exit = exit.clone();
            let state = state.clone();
            let shared = shared.clone();
            move |stream, _| {
                let Some(mut buffer) = stream.dequeue_buffer() else {
                    return;
                };
                let mut st = state.borrow_mut();
                let Some(layout) = st.announced else {
                    return; // still negotiating
                };
                let mut scratch = std::mem::take(&mut st.scratch);
                match read_buffer(&mut buffer, &layout, &mut scratch) {
                    Ok(()) => {
                        st.bad_buffers = 0;
                        shared.publish(&mut scratch);
                    }
                    Err(e) => {
                        st.bad_buffers += 1;
                        if st.bad_buffers == 1 {
                            eprintln!("prysm-pwcapture: skipping a buffer: {e}");
                        }
                        if st.bad_buffers >= MAX_BAD_BUFFERS {
                            exit.fail(
                                EXIT_STREAM,
                                &format!("{MAX_BAD_BUFFERS} unusable buffers in a row: {e}"),
                            );
                        }
                    }
                }
                st.scratch = scratch;
            }
        })
        .register()
        .map_err(|e| format!("stream listener: {e}"))?;

    let formats = enum_formats(opts.format, opts.max_height);
    let mut params: Vec<&Pod> = formats
        .iter()
        .map(|b| Pod::from_bytes(b).expect("pod we just serialized"))
        .collect();
    stream
        .connect(
            spa::utils::Direction::Input,
            Some(opts.node),
            StreamFlags::AUTOCONNECT | StreamFlags::MAP_BUFFERS,
            &mut params,
        )
        .map_err(|e| format!("stream connect: {e}"))?;

    // Timers and signals, all on the main loop.
    let loop_ = mainloop.loop_();
    let negotiate = loop_.add_timer({
        let exit = exit.clone();
        let state = state.clone();
        move |_| {
            if state.borrow().announced.is_none() {
                exit.fail(
                    EXIT_TIMEOUT,
                    &format!("no usable format from node within {NEGOTIATE_TIMEOUT:?}"),
                );
            }
        }
    });
    let _ = negotiate.update_timer(Some(NEGOTIATE_TIMEOUT), None);
    let grace = loop_.add_timer({
        let state = state.clone();
        move |_| {
            let mut st = state.borrow_mut();
            st.grace_over = true;
            if let (None, Some(layout)) = (st.announced, st.pending) {
                eprintln!(
                    "prysm-pwcapture: the node kept {}x{} (requested height {}); using it",
                    layout.width,
                    layout.height,
                    max_height.unwrap_or(0)
                );
                announce(&mut st, layout, fps);
            }
        }
    });
    if opts.max_height.is_some() {
        let _ = grace.update_timer(Some(REQUESTED_SIZE_GRACE), None);
    }
    let _sigint = loop_.add_signal_local(pw::loop_::Signal::INT, {
        let exit = exit.clone();
        move || exit.stop()
    });
    let _sigterm = loop_.add_signal_local(pw::loop_::Signal::TERM, {
        let exit = exit.clone();
        move || exit.stop()
    });

    // The writer: paced frames to stdout from its own thread, so a slow reader (a full pipe)
    // never blocks PipeWire's loop. When it ends on its own (stdout closed, --frames reached,
    // write error) it exits the process; it only ever stops between two whole frames.
    let (done_tx, done_rx) = std::sync::mpsc::channel::<Stats>();
    {
        let shared = shared.clone();
        let max_frames = opts.frames;
        std::thread::spawn(move || {
            // fd 1 as a plain File: unbuffered, no line buffering of binary data.
            let mut out = ManuallyDrop::new(unsafe { File::from_raw_fd(1) });
            let mut pacer = Pacer::new(fps);
            let result = pacing::run(
                &mut pacer,
                &mut RealClock::new(),
                &*shared,
                &mut *out,
                max_frames,
                |_| !shared.stop.load(Ordering::Relaxed),
            );
            if shared.stop.load(Ordering::Relaxed) {
                // The main thread is shutting down and prints the stats.
                let _ = done_tx.send(pacer.stats);
                return;
            }
            print_stats(&pacer.stats);
            match result {
                Ok(()) => std::process::exit(0),
                // Rust ignores SIGPIPE, so a closed reader shows up here as EPIPE.
                Err(e) if e.kind() == ErrorKind::BrokenPipe => std::process::exit(0),
                Err(e) => {
                    eprintln!("prysm-pwcapture: writing frames: {e}");
                    std::process::exit(1)
                }
            }
        });
    }

    mainloop.run();
    // Let the writer finish the frame it is writing, so stdout ends on a frame boundary.
    // A reader that stopped reading must not keep us alive, hence the timeout.
    shared.stop.store(true, Ordering::Relaxed);
    match done_rx.recv_timeout(WRITER_STOP_TIMEOUT) {
        Ok(stats) => print_stats(&stats),
        Err(_) => eprintln!("prysm-pwcapture: writer did not stop in {WRITER_STOP_TIMEOUT:?}"),
    }
    Ok(exit.code.get().unwrap_or(0))
}

fn print_stats(stats: &Stats) {
    eprintln!("{}", json!({ "stats": stats }));
}

#[cfg(test)]
mod tests {
    use super::*;
    use pw::spa::pod::deserialize::PodDeserializer;

    fn decode(bytes: &[u8]) -> Object {
        match PodDeserializer::deserialize_any_from(bytes).unwrap().1 {
            Value::Object(o) => o,
            v => panic!("not an object: {v:?}"),
        }
    }

    fn video_format(o: &Object) -> u32 {
        let p = o
            .properties
            .iter()
            .find(|p| p.key == FormatProperties::VideoFormat.as_raw())
            .unwrap();
        match p.value {
            Value::Id(id) => id.0,
            _ => panic!("format is not an id"),
        }
    }

    #[test]
    fn formats_are_offered_preferred_first_and_never_ask_for_dmabuf() {
        let nv12 = enum_formats(PixFmt::Nv12, None);
        let ids: Vec<u32> = nv12.iter().map(|b| video_format(&decode(b))).collect();
        assert_eq!(
            ids,
            [VideoFormat::NV12.as_raw(), VideoFormat::BGRx.as_raw()]
        );
        let bgrx = enum_formats(PixFmt::Bgrx, None);
        assert_eq!(video_format(&decode(&bgrx[0])), VideoFormat::BGRx.as_raw());
        for b in nv12.iter().chain(&bgrx) {
            let o = decode(b);
            // No modifier: gamescope then uses shared memory, not DMA-BUF.
            assert!(o
                .properties
                .iter()
                .all(|p| p.key != FormatProperties::VideoModifier.as_raw()));
            assert!(o
                .properties
                .iter()
                .all(|p| p.key != GAMESCOPE_REQUESTED_SIZE));
        }
    }

    #[test]
    fn max_height_becomes_gamescope_requested_size() {
        let f = enum_formats(PixFmt::Nv12, Some(720));
        let o = decode(&f[0]);
        let p = o
            .properties
            .iter()
            .find(|p| p.key == GAMESCOPE_REQUESTED_SIZE)
            .unwrap();
        assert_eq!(
            p.value,
            Value::Rectangle(Rectangle {
                width: MAX_WIDTH,
                height: 720
            })
        );
    }

    #[test]
    fn buffers_param_allows_only_shared_memory() {
        let o = decode(&buffers_param());
        let p = &o.properties[0];
        assert_eq!(p.key, spa::sys::SPA_PARAM_BUFFERS_dataType);
        let Value::Choice(ChoiceValue::Int(Choice(_, ChoiceEnum::Flags { default, .. }))) = p.value
        else {
            panic!("dataType is not a flags choice: {:?}", p.value);
        };
        assert_eq!(default & (1 << spa::sys::SPA_DATA_DmaBuf), 0);
        assert_ne!(default & (1 << spa::sys::SPA_DATA_MemFd), 0);
    }

    #[test]
    fn shared_slot_swaps_frames_without_copying_twice() {
        let s = Shared::default();
        let mut buf = Vec::new();
        assert_eq!(s.latest_seq(), None);
        assert_eq!(s.fetch(None, &mut buf), None);
        let mut f = vec![1u8; 4];
        s.publish(&mut f);
        assert_eq!(s.latest_seq(), Some(1));
        assert_eq!(s.fetch(None, &mut buf), Some(1));
        assert_eq!(buf, [1, 1, 1, 1]);
        // Same seq again: the writer keeps its copy.
        assert_eq!(s.fetch(Some(1), &mut buf), Some(1));
        assert_eq!(buf, [1, 1, 1, 1]);
        let mut g = vec![2u8; 4];
        s.publish(&mut g);
        assert_eq!(s.fetch(Some(1), &mut buf), Some(2));
        assert_eq!(buf, [2, 2, 2, 2]);
    }
}
