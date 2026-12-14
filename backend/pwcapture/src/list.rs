//! `prysm-pwcapture list`: one registry round trip, then JSON of the matching video sources.
//!
//! Node properties come from any client on the user's PipeWire, so they are treated as
//! hostile data: copied with a length cap, parsed strictly, never handed to a shell.

use anyhow::{anyhow, Context, Result};
use pipewire as pw;
use pw::registry::GlobalObject;
use pw::spa::param::format::FormatProperties;
use pw::spa::pod::deserialize::PodDeserializer;
use pw::spa::pod::{ChoiceValue, Pod, Value};
use pw::spa::utils::dict::DictRef;
use pw::spa::utils::{Choice, ChoiceEnum};
use pw::types::ObjectType;
use serde::Serialize;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::time::Duration;

/// The media class gamescope (and the CI test source) publish.
pub const VIDEO_SOURCE: &str = "Video/Source";
/// Longest string copied out of a property, in bytes.
pub const MAX_PROP_LEN: usize = 256;
/// Most nodes reported; PartyDeck runs at most 8 players plus the Game Mode compositor.
pub const MAX_NODES: usize = 64;
/// Safety net only: the normal exit is the core `done` event of the second sync.
const LIST_TIMEOUT: Duration = Duration::from_secs(5);

/// One line of `list` output.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct NodeEntry {
    pub id: u32,
    pub serial: Option<u64>,
    pub pid: Option<u32>,
    pub binary: Option<String>,
    pub node_name: String,
    pub width: Option<u32>,
    pub height: Option<u32>,
}

/// The few properties we read from a node global, already capped.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NodeProps {
    pub media_class: Option<String>,
    pub node_name: Option<String>,
    pub serial: Option<String>,
    pub client_id: Option<String>,
}

/// Properties from the bound node's info (the full set the stream announced).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct InfoProps {
    pub app_pid: Option<String>,
    pub app_binary: Option<String>,
}

/// Copies at most `MAX_PROP_LEN` bytes, cut on a char boundary.
pub fn cap(s: &str) -> String {
    if s.len() <= MAX_PROP_LEN {
        return s.to_owned();
    }
    let mut end = MAX_PROP_LEN;
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    s[..end].to_owned()
}

fn get(dict: &DictRef, key: &str) -> Option<String> {
    dict.get(key).map(cap)
}

impl NodeProps {
    pub fn from_dict(dict: &DictRef) -> Self {
        NodeProps {
            media_class: get(dict, "media.class"),
            node_name: get(dict, "node.name"),
            serial: get(dict, "object.serial"),
            client_id: get(dict, "client.id"),
        }
    }

    /// `media.class` is exactly Video/Source and `node.name` starts with `prefix`
    /// (an empty prefix matches every video source, named or not).
    pub fn matches(&self, prefix: &str) -> bool {
        if self.media_class.as_deref() != Some(VIDEO_SOURCE) {
            return false;
        }
        prefix.is_empty()
            || self
                .node_name
                .as_deref()
                .is_some_and(|n| n.starts_with(prefix))
    }
}

/// Strict decimal parse: digits only, no sign, no spaces, fits the type.
pub fn parse_num<T: std::str::FromStr>(s: Option<&str>) -> Option<T> {
    let s = s?;
    if s.is_empty() || s.len() > 20 || !s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    s.parse().ok()
}

/// A pid is only useful if it is a real process id (not 0).
pub fn parse_pid(s: Option<&str>) -> Option<u32> {
    parse_num::<u32>(s).filter(|&p| p > 0)
}

/// Builds the output entry. The pid prefers the client's `pipewire.sec.pid`, which the
/// PipeWire daemon took from the socket (SO_PEERCRED); the node's `application.process.id`
/// is self-reported and only used when the client pid is unknown.
pub fn entry(
    id: u32,
    props: &NodeProps,
    info: Option<&InfoProps>,
    client_pid: Option<u32>,
    size: Option<(u32, u32)>,
) -> NodeEntry {
    let app_pid = info.and_then(|i| parse_pid(i.app_pid.as_deref()));
    NodeEntry {
        id,
        serial: parse_num(props.serial.as_deref()),
        pid: client_pid.or(app_pid),
        binary: info.and_then(|i| i.app_binary.clone()),
        node_name: props.node_name.clone().unwrap_or_default(),
        width: size.map(|s| s.0),
        height: size.map(|s| s.1),
    }
}

/// The fixed `VideoSize` of a format object, if the producer offers exactly one size.
/// A range (size not known until negotiation) gives `None`.
pub fn fixed_video_size(value: &Value) -> Option<(u32, u32)> {
    let Value::Object(obj) = value else {
        return None;
    };
    let prop = obj
        .properties
        .iter()
        .find(|p| p.key == FormatProperties::VideoSize.as_raw())?;
    let rect = match &prop.value {
        Value::Rectangle(r) => *r,
        Value::Choice(ChoiceValue::Rectangle(Choice(_, ChoiceEnum::None(r)))) => *r,
        _ => return None,
    };
    (rect.width > 0 && rect.height > 0).then_some((rect.width, rect.height))
}

fn pod_video_size(pod: &Pod) -> Option<(u32, u32)> {
    let (_, value) = PodDeserializer::deserialize_any_from(pod.as_bytes()).ok()?;
    fixed_video_size(&value)
}

#[derive(Default)]
struct Found {
    nodes: Vec<(u32, NodeProps, GlobalObject<pw::properties::PropertiesBox>)>,
    client_pids: HashMap<u32, u32>,
}

#[derive(Default)]
struct Detail {
    info: Option<InfoProps>,
    size: Option<(u32, u32)>,
}

/// Connects, does one registry round trip to find the nodes, binds each match to read its
/// info and formats, and returns after a second round trip.
pub fn run(prefix: &str) -> Result<Vec<NodeEntry>> {
    let mainloop = pw::main_loop::MainLoopRc::new(None).context("PipeWire main loop")?;
    let context = pw::context::ContextRc::new(&mainloop, None).context("PipeWire context")?;
    let core = context
        .connect_rc(None)
        .context("cannot connect to PipeWire (check XDG_RUNTIME_DIR / PIPEWIRE_RUNTIME_DIR)")?;
    let registry = core.get_registry_rc().context("PipeWire registry")?;

    let found = Rc::new(RefCell::new(Found::default()));
    let failed: Rc<RefCell<Option<String>>> = Rc::new(RefCell::new(None));

    let _reg_listener = registry
        .add_listener_local()
        .global({
            let found = found.clone();
            let prefix = prefix.to_owned();
            move |global| {
                let Some(dict) = global.props else { return };
                let mut f = found.borrow_mut();
                match global.type_ {
                    ObjectType::Client => {
                        if let Some(pid) = parse_pid(dict.get("pipewire.sec.pid")) {
                            f.client_pids.insert(global.id, pid);
                        }
                    }
                    ObjectType::Node => {
                        let props = NodeProps::from_dict(dict);
                        if props.matches(&prefix) && f.nodes.len() < MAX_NODES {
                            f.nodes.push((global.id, props, global.to_owned()));
                        }
                    }
                    _ => {}
                }
            }
        })
        .register();

    // Phase 1: registry sync. Phase 2: after binding the nodes, a second sync collects their
    // info and params. The loop quits on each `done`.
    let pending = Rc::new(Cell::new(core.sync(0).context("core sync")?));
    let _core_listener = core
        .add_listener_local()
        .done({
            let mainloop = mainloop.clone();
            let pending = pending.clone();
            move |id, seq| {
                if id == pw::core::PW_ID_CORE && seq == pending.get() {
                    mainloop.quit();
                }
            }
        })
        .error({
            let mainloop = mainloop.clone();
            let failed = failed.clone();
            move |id, _seq, res, message| {
                if id == pw::core::PW_ID_CORE {
                    *failed.borrow_mut() = Some(format!("core error {res}: {}", cap(message)));
                    mainloop.quit();
                }
            }
        })
        .register();

    let timed_out = Rc::new(Cell::new(false));
    let timer = mainloop.loop_().add_timer({
        let mainloop = mainloop.clone();
        let timed_out = timed_out.clone();
        move |_| {
            timed_out.set(true);
            mainloop.quit();
        }
    });
    timer
        .update_timer(Some(LIST_TIMEOUT), None)
        .into_sync_result()
        .context("arm timer")?;

    let check = |stage: &str| -> Result<()> {
        if let Some(msg) = failed.borrow().clone() {
            return Err(anyhow!("{stage}: {msg}"));
        }
        if timed_out.get() {
            return Err(anyhow!(
                "{stage}: no answer from PipeWire in {LIST_TIMEOUT:?}"
            ));
        }
        Ok(())
    };

    mainloop.run();
    check("registry")?;

    // Bind each match (read-only proxies) and ask for its info and formats.
    let mut bound = Vec::new();
    {
        let f = found.borrow();
        for (id, _, global) in &f.nodes {
            let node: pw::node::Node = match registry.bind(global) {
                Ok(n) => n,
                Err(_) => continue, // vanished between the two phases
            };
            let detail = Rc::new(RefCell::new(Detail::default()));
            let listener = node
                .add_listener_local()
                .info({
                    let detail = detail.clone();
                    move |info| {
                        if let Some(p) = info.props() {
                            detail.borrow_mut().info = Some(InfoProps {
                                app_pid: get(p, "application.process.id"),
                                app_binary: get(p, "application.process.binary"),
                            });
                        }
                    }
                })
                .param({
                    let detail = detail.clone();
                    move |_seq, _type, _index, _next, pod| {
                        let mut d = detail.borrow_mut();
                        if d.size.is_none() {
                            d.size = pod.and_then(pod_video_size);
                        }
                    }
                })
                .register();
            // The negotiated Format first (exact), then EnumFormat (fixed size if offered).
            node.enum_params(0, Some(pw::spa::param::ParamType::Format), 0, 1);
            node.enum_params(0, Some(pw::spa::param::ParamType::EnumFormat), 0, 8);
            bound.push((*id, node, listener, detail));
        }
    }
    if !bound.is_empty() {
        pending.set(core.sync(0).context("core sync")?);
        mainloop.run();
        check("node info")?;
    }

    let f = found.borrow();
    let details: HashMap<u32, Rc<RefCell<Detail>>> =
        bound.iter().map(|(id, _, _, d)| (*id, d.clone())).collect();
    let entries = f
        .nodes
        .iter()
        .map(|(id, props, _)| {
            let client_pid = parse_num::<u32>(props.client_id.as_deref())
                .and_then(|cid| f.client_pids.get(&cid).copied());
            let d = details.get(id).map(|d| d.borrow());
            entry(
                *id,
                props,
                d.as_ref().and_then(|d| d.info.as_ref()),
                client_pid,
                d.as_ref().and_then(|d| d.size),
            )
        })
        .collect();
    Ok(entries)
}

#[cfg(test)]
mod tests {
    use super::*;
    use pw::spa::pod::{Object, Property};
    use pw::spa::utils::{ChoiceFlags, Rectangle};

    fn props(class: &str, name: Option<&str>) -> NodeProps {
        NodeProps {
            media_class: Some(class.into()),
            node_name: name.map(Into::into),
            ..Default::default()
        }
    }

    #[test]
    fn matches_only_video_sources_with_the_prefix() {
        assert!(props("Video/Source", Some("gamescope")).matches("gamescope"));
        assert!(props("Video/Source", Some("gamescope-2")).matches("gamescope"));
        assert!(!props("Video/Source", Some("v4l2_input")).matches("gamescope"));
        assert!(!props("Audio/Source", Some("gamescope")).matches("gamescope"));
        assert!(!props("Video/Source/Virtual", Some("gamescope")).matches("gamescope"));
        assert!(!props("Stream/Output/Video", Some("gamescope")).matches(""));
        assert!(props("Video/Source", None).matches(""));
        assert!(!props("Video/Source", None).matches("gamescope"));
        assert!(!NodeProps::default().matches(""));
    }

    #[test]
    fn caps_long_strings_on_a_char_boundary() {
        let long = "é".repeat(1000); // 2 bytes each
        let c = cap(&long);
        assert!(c.len() <= MAX_PROP_LEN);
        assert!(c.len() >= MAX_PROP_LEN - 1);
        assert!(c.chars().all(|ch| ch == 'é'));
        assert_eq!(cap("gamescope"), "gamescope");
    }

    #[test]
    fn numbers_are_parsed_strictly() {
        assert_eq!(parse_num::<u64>(Some("42")), Some(42));
        assert_eq!(parse_num::<u32>(Some("-1")), None);
        assert_eq!(parse_num::<u32>(Some("+1")), None);
        assert_eq!(parse_num::<u32>(Some(" 1")), None);
        assert_eq!(parse_num::<u32>(Some("1e9")), None);
        assert_eq!(parse_num::<u32>(Some("99999999999")), None);
        assert_eq!(parse_num::<u32>(Some("")), None);
        assert_eq!(parse_num::<u32>(None), None);
        assert_eq!(parse_pid(Some("0")), None);
        assert_eq!(parse_pid(Some("1234")), Some(1234));
    }

    #[test]
    fn hostile_properties_give_bounded_valid_json() {
        let evil = format!("\"; rm -rf / #\u{0}\n\u{1b}[31m{}", "A".repeat(10_000));
        let p = NodeProps {
            media_class: Some(VIDEO_SOURCE.into()),
            node_name: Some(cap(&evil)),
            serial: Some("12; DROP".into()),
            client_id: Some("abc".into()),
        };
        let info = InfoProps {
            app_pid: Some("$(reboot)".into()),
            app_binary: Some(cap(&evil)),
        };
        let e = entry(7, &p, Some(&info), None, None);
        assert_eq!(e.serial, None);
        assert_eq!(e.pid, None);
        assert!(e.node_name.len() <= MAX_PROP_LEN);
        let json = serde_json::to_string(&[&e]).unwrap();
        assert!(!json.contains('\n'));
        let back: serde_json::Value = serde_json::from_str(&json).unwrap();
        assert_eq!(back[0]["node_name"].as_str().unwrap(), e.node_name);
        assert!(back[0]["width"].is_null());
    }

    #[test]
    fn pid_prefers_the_socket_pid_over_the_self_reported_one() {
        let p = props(VIDEO_SOURCE, Some("gamescope"));
        let info = InfoProps {
            app_pid: Some("200".into()),
            app_binary: Some("gamescope".into()),
        };
        assert_eq!(entry(1, &p, Some(&info), Some(100), None).pid, Some(100));
        assert_eq!(entry(1, &p, Some(&info), None, None).pid, Some(200));
        assert_eq!(entry(1, &p, None, None, None).pid, None);
    }

    fn format_with_size(value: Value) -> Value {
        Value::Object(Object {
            type_: pw::spa::utils::SpaTypes::ObjectParamFormat.as_raw(),
            id: pw::spa::param::ParamType::EnumFormat.as_raw(),
            properties: vec![Property::new(FormatProperties::VideoSize.as_raw(), value)],
        })
    }

    #[test]
    fn video_size_only_when_fixed() {
        let r = Rectangle {
            width: 1280,
            height: 800,
        };
        assert_eq!(
            fixed_video_size(&format_with_size(Value::Rectangle(r))),
            Some((1280, 800))
        );
        let none = Value::Choice(ChoiceValue::Rectangle(Choice(
            ChoiceFlags::empty(),
            ChoiceEnum::None(r),
        )));
        assert_eq!(fixed_video_size(&format_with_size(none)), Some((1280, 800)));
        let range = Value::Choice(ChoiceValue::Rectangle(Choice(
            ChoiceFlags::empty(),
            ChoiceEnum::Range {
                default: r,
                min: Rectangle {
                    width: 1,
                    height: 1,
                },
                max: r,
            },
        )));
        assert_eq!(fixed_video_size(&format_with_size(range)), None);
        assert_eq!(fixed_video_size(&Value::Int(3)), None);
        let zero = Rectangle {
            width: 0,
            height: 0,
        };
        assert_eq!(
            fixed_video_size(&format_with_size(Value::Rectangle(zero))),
            None
        );
    }

    #[test]
    fn video_size_survives_a_pod_round_trip() {
        let v = format_with_size(Value::Rectangle(Rectangle {
            width: 640,
            height: 400,
        }));
        let bytes =
            pw::spa::pod::serialize::PodSerializer::serialize(std::io::Cursor::new(Vec::new()), &v)
                .unwrap()
                .0
                .into_inner();
        let pod = Pod::from_bytes(&bytes).unwrap();
        assert_eq!(pod_video_size(pod), Some((640, 400)));
    }
}
