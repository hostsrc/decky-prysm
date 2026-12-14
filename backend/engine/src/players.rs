//! Per-player streams (`--per-player`, docs/specs/native-pipewire-capture.md §3.1-3.2).
//!
//! Every 2 s, `prysm-pwcapture list` reports the gamescope video nodes. The
//! players are the nodes whose process has an ancestor named `--player-parent`
//! (`partydeck`), so the Game Mode compositor never counts. A new player gets
//! the lowest free number (at most 8), new players in order of process start
//! time, and keeps it while its node lives. Player n is stream `p<n>`, fed by
//! a helper + FFmpeg pair (`pair.rs`) on UDP `base_port + 2*(n-1)`. When the
//! node goes, the pair is stopped, the stream removed and its sessions closed.

use std::collections::{BTreeMap, HashSet};
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde::Deserialize;
use tokio::io::AsyncReadExt;
use tokio::process::Command;
use tokio::sync::watch;
use tokio::task::JoinHandle;

use crate::pair::{self, PairConfig, PairHandle};
use crate::procinfo::{self, ProcSource};
use crate::sessions::Sessions;
use crate::streams::StreamRegistry;

pub const MAX_PLAYERS: u8 = 8;
pub const LIST_INTERVAL: Duration = Duration::from_secs(2);
pub const LIST_TIMEOUT: Duration = Duration::from_secs(5);
/// A failing `list` is logged at most this often.
pub const WARN_EVERY: Duration = Duration::from_secs(60);
/// `list` output is a few hundred bytes per node, at most 64 nodes.
const MAX_LIST_BYTES: u64 = 1 << 20;

#[derive(Debug, Clone)]
pub struct PlayerConfig {
    pub pair: PairConfig,
    /// `list --name-prefix`.
    pub prefix: String,
    /// Ancestor process name that makes a node a player; empty: every node.
    pub parent: String,
    pub base_port: u16,
}

impl PlayerConfig {
    /// Player n's RTP port.
    pub fn port(&self, n: u8) -> u16 {
        self.base_port + 2 * (u16::from(n) - 1)
    }
}

/// Stream name for player n.
pub fn stream_name(n: u8) -> String {
    format!("p{n}")
}

/// One node from `prysm-pwcapture list`; other fields are ignored.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct ListNode {
    pub id: u32,
    #[serde(default)]
    pub serial: Option<u64>,
    #[serde(default)]
    pub pid: Option<u32>,
}

pub fn parse_list(json: &str) -> Result<Vec<ListNode>, serde_json::Error> {
    serde_json::from_str(json)
}

/// A node's identity: PipeWire reuses ids, never serials.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct NodeKey {
    pub id: u32,
    pub serial: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Candidate {
    pub key: NodeKey,
    pub pid: Option<u32>,
    /// `/proc/<pid>/stat` field 22; `None` sorts last.
    pub start_time: Option<u64>,
}

/// The nodes that are players. With `parent` empty every node is one (CI);
/// otherwise its process must have an ancestor named `parent`.
pub fn select_players(nodes: &[ListNode], parent: &str, procs: &impl ProcSource) -> Vec<Candidate> {
    let mut seen = HashSet::new();
    nodes
        .iter()
        .filter(|n| seen.insert(n.id))
        .filter(|n| {
            parent.is_empty()
                || n.pid
                    .is_some_and(|pid| procinfo::has_ancestor_named(procs, pid, parent))
        })
        .map(|n| Candidate {
            key: NodeKey {
                id: n.id,
                serial: n.serial,
            },
            pid: n.pid,
            start_time: n.pid.and_then(|pid| procs.stat(pid)).map(|s| s.start_time),
        })
        .collect()
}

/// What changes after one discovery round.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Plan {
    /// Players whose node is gone.
    pub removed: Vec<u8>,
    /// New players and their numbers.
    pub added: Vec<(u8, Candidate)>,
    /// New nodes left out because all `max` numbers are taken.
    pub over_limit: usize,
}

/// Compares the current players (`number → node`) with what discovery
/// found. Players whose node is still there keep their number; gone ones
/// free theirs; new ones, oldest process first, take the lowest free numbers.
pub fn plan(current: &BTreeMap<u8, NodeKey>, found: &[Candidate], max: u8) -> Plan {
    let found_keys: HashSet<NodeKey> = found.iter().map(|c| c.key).collect();
    let removed: Vec<u8> = current
        .iter()
        .filter(|(_, key)| !found_keys.contains(key))
        .map(|(&n, _)| n)
        .collect();
    let kept: HashSet<NodeKey> = current.values().copied().collect();
    let mut new: Vec<&Candidate> = found.iter().filter(|c| !kept.contains(&c.key)).collect();
    new.sort_by_key(|c| (c.start_time.is_none(), c.start_time, c.key));
    new.dedup_by_key(|c| c.key);

    let mut free = (1..=max).filter(|n| !current.contains_key(n) || removed.contains(n));
    let mut added = Vec::new();
    let mut over_limit = 0;
    for c in new {
        match free.next() {
            Some(n) => added.push((n, c.clone())),
            None => over_limit += 1,
        }
    }
    Plan {
        removed,
        added,
        over_limit,
    }
}

/// Runs `prysm-pwcapture list --name-prefix <prefix>` with a timeout.
pub async fn list_nodes(cfg: &PlayerConfig) -> anyhow::Result<Vec<ListNode>> {
    let mut cmd = Command::new(&cfg.pair.pwcapture);
    cmd.args(["list", "--name-prefix", &cfg.prefix])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    pair::pipewire_env(&mut cmd);
    let mut child = cmd
        .spawn()
        .map_err(|e| anyhow::anyhow!("cannot start {}: {e}", cfg.pair.pwcapture.display()))?;
    let mut stdout = child.stdout.take().expect("piped").take(MAX_LIST_BYTES);
    let mut stderr = child.stderr.take().expect("piped").take(4096);
    let run = async {
        let mut out = String::new();
        let mut err = String::new();
        let (r_out, _) = tokio::join!(
            stdout.read_to_string(&mut out),
            stderr.read_to_string(&mut err)
        );
        r_out?;
        let status = child.wait().await?;
        anyhow::Ok((status, out, err))
    };
    let (status, out, err) = tokio::time::timeout(LIST_TIMEOUT, run)
        .await
        .map_err(|_| anyhow::anyhow!("list timed out after {LIST_TIMEOUT:?}"))??;
    anyhow::ensure!(status.success(), "list {status}: {}", err.trim());
    parse_list(out.trim()).map_err(|e| anyhow::anyhow!("list output: {e}"))
}

struct Player {
    key: NodeKey,
    pair: PairHandle,
}

/// The running discovery loop.
pub struct Players {
    stop: watch::Sender<bool>,
    task: JoinHandle<()>,
}

impl Players {
    pub fn start(cfg: PlayerConfig, streams: Arc<StreamRegistry>, sessions: Arc<Sessions>) -> Self {
        let (stop, rx) = watch::channel(false);
        let task = tokio::spawn(discover(cfg, streams, sessions, rx));
        Self { stop, task }
    }

    /// Stops discovery, every pair (killing their processes) and removes the
    /// player streams.
    pub async fn shutdown(self) {
        let _ = self.stop.send(true);
        let _ = self.task.await;
    }
}

async fn discover(
    cfg: PlayerConfig,
    streams: Arc<StreamRegistry>,
    sessions: Arc<Sessions>,
    mut stop: watch::Receiver<bool>,
) {
    let procs = procinfo::ProcFs::default();
    let mut players: BTreeMap<u8, Player> = BTreeMap::new();
    let mut last_warn: Option<Instant> = None;
    let mut failing = false;
    let mut over_limit_logged = false;
    let mut tick = tokio::time::interval(LIST_INTERVAL);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    tracing::info!(
        "per-player streams: {} list --name-prefix {:?} every {LIST_INTERVAL:?}, players under {:?}, {} at {} fps {} kbps",
        cfg.pair.pwcapture.display(),
        cfg.prefix,
        cfg.parent,
        cfg.pair.encoder.name(),
        cfg.pair.fps,
        cfg.pair.kbps,
    );

    loop {
        tokio::select! {
            _ = tick.tick() => {}
            _ = stop.wait_for(|s| *s) => break,
        }
        let listed = tokio::select! {
            r = list_nodes(&cfg) => r,
            _ = stop.wait_for(|s| *s) => break,
        };
        // A failed list keeps the current players: one transient error must
        // not disconnect every viewer. A node that really vanished still ends
        // its helper (exit 3), and the next good list removes the player.
        let nodes = match listed {
            Ok(nodes) => {
                if failing {
                    tracing::info!("per-player: list works again");
                    failing = false;
                }
                nodes
            }
            Err(e) => {
                if last_warn.is_none_or(|t| t.elapsed() >= WARN_EVERY) {
                    tracing::warn!("per-player: {e:#} (keeping current players)");
                    last_warn = Some(Instant::now());
                } else {
                    tracing::debug!("per-player: {e:#}");
                }
                failing = true;
                continue;
            }
        };
        let found = select_players(&nodes, &cfg.parent, &procs);
        let current: BTreeMap<u8, NodeKey> = players.iter().map(|(&n, p)| (n, p.key)).collect();
        let plan = plan(&current, &found, MAX_PLAYERS);

        for n in plan.removed {
            if let Some(p) = players.remove(&n) {
                tracing::info!("{}: node {} gone", stream_name(n), p.key.id);
                remove_player(n, p, &streams, &sessions).await;
            }
        }
        for (n, c) in plan.added {
            let name = stream_name(n);
            let port = cfg.port(n);
            if let Err(e) = streams.add(&name, port).await {
                // Retried on the next round: the node is still unassigned.
                tracing::error!("{name}: {e:#}");
                continue;
            }
            tracing::info!(
                "{name}: player node {} (serial {:?}, pid {:?}, start {:?}), RTP in on 127.0.0.1:{port}",
                c.key.id,
                c.key.serial,
                c.pid,
                c.start_time
            );
            let pair = pair::spawn(cfg.pair.clone(), name, c.key.id, port);
            players.insert(n, Player { key: c.key, pair });
        }
        if plan.over_limit > 0 && !over_limit_logged {
            tracing::warn!(
                "per-player: {} more player node(s) than the {MAX_PLAYERS} streams; ignored",
                plan.over_limit
            );
        }
        over_limit_logged = plan.over_limit > 0;
    }

    for (n, p) in std::mem::take(&mut players) {
        remove_player(n, p, &streams, &sessions).await;
    }
    tracing::info!("per-player streams stopped");
}

async fn remove_player(n: u8, p: Player, streams: &StreamRegistry, sessions: &Sessions) {
    let name = stream_name(n);
    p.pair.stop().await;
    streams.remove(&name).await;
    let closed = sessions.close_stream(&name);
    tracing::info!("{name}: removed ({closed} session(s) closed)");
}

/// Where `prysm-pwcapture` is by default: next to the engine binary.
pub fn default_pwcapture() -> PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(|d| d.join("prysm-pwcapture")))
        .unwrap_or_else(|| PathBuf::from("prysm-pwcapture"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::procinfo::Stat;
    use std::collections::HashMap;

    fn key(id: u32) -> NodeKey {
        NodeKey {
            id,
            serial: Some(u64::from(id) + 1000),
        }
    }

    fn cand(id: u32, start: Option<u64>) -> Candidate {
        Candidate {
            key: key(id),
            pid: Some(id + 100),
            start_time: start,
        }
    }

    fn current(pairs: &[(u8, u32)]) -> BTreeMap<u8, NodeKey> {
        pairs.iter().map(|&(n, id)| (n, key(id))).collect()
    }

    fn numbers(plan: &Plan) -> Vec<(u8, u32)> {
        plan.added.iter().map(|(n, c)| (*n, c.key.id)).collect()
    }

    #[test]
    fn new_players_are_numbered_by_start_time() {
        // Node ids out of order; start times decide.
        let found = [
            cand(50, Some(300)),
            cand(40, Some(100)),
            cand(60, Some(200)),
        ];
        let p = plan(&BTreeMap::new(), &found, 8);
        assert_eq!(numbers(&p), [(1, 40), (2, 60), (3, 50)]);
        assert!(p.removed.is_empty());
        assert_eq!(p.over_limit, 0);
    }

    #[test]
    fn unknown_start_time_sorts_last_then_by_id() {
        let found = [cand(9, None), cand(7, None), cand(8, Some(5))];
        let p = plan(&BTreeMap::new(), &found, 8);
        assert_eq!(numbers(&p), [(1, 8), (2, 7), (3, 9)]);
    }

    #[test]
    fn players_keep_their_number_while_alive() {
        let cur = current(&[(1, 40), (2, 60)]);
        // Same nodes, even with a new one that started earlier.
        let found = [cand(60, Some(200)), cand(40, Some(100)), cand(10, Some(1))];
        let p = plan(&cur, &found, 8);
        assert!(p.removed.is_empty());
        assert_eq!(numbers(&p), [(3, 10)]);
    }

    #[test]
    fn a_gone_player_frees_its_number_and_the_lowest_free_is_reused() {
        let cur = current(&[(1, 40), (2, 60), (3, 50)]);
        // p2's node left; p1 and p3 stay.
        let p = plan(&cur, &[cand(40, Some(1)), cand(50, Some(3))], 8);
        assert_eq!(p.removed, [2]);
        assert!(p.added.is_empty());

        // p2 restarted as a new node: lowest free is 2.
        let cur = current(&[(1, 40), (3, 50)]);
        let p = plan(
            &cur,
            &[cand(40, Some(1)), cand(50, Some(3)), cand(61, Some(9))],
            8,
        );
        assert!(p.removed.is_empty());
        assert_eq!(numbers(&p), [(2, 61)]);

        // Gone and new in the same round: the freed number is reused at once.
        let cur = current(&[(1, 40), (2, 60)]);
        let p = plan(&cur, &[cand(60, Some(2)), cand(70, Some(9))], 8);
        assert_eq!(p.removed, [1]);
        assert_eq!(numbers(&p), [(1, 70)]);
    }

    #[test]
    fn same_id_new_serial_is_a_new_node() {
        let cur = current(&[(1, 40)]);
        let reused = Candidate {
            key: NodeKey {
                id: 40,
                serial: Some(99999),
            },
            pid: Some(1),
            start_time: Some(1),
        };
        let p = plan(&cur, &[reused], 8);
        assert_eq!(p.removed, [1]);
        assert_eq!(numbers(&p), [(1, 40)]);
    }

    #[test]
    fn at_most_max_players() {
        let found: Vec<_> = (1..=10).map(|i| cand(i, Some(u64::from(i)))).collect();
        let p = plan(&BTreeMap::new(), &found, 8);
        assert_eq!(p.added.len(), 8);
        assert_eq!(p.added.last().unwrap(), &(8, cand(8, Some(8))));
        assert_eq!(p.over_limit, 2);

        // Full: the 9th waits until a number frees up.
        let cur: BTreeMap<u8, NodeKey> = (1..=8).map(|n| (n, key(u32::from(n)))).collect();
        let p = plan(&cur, &found, 8);
        assert!(p.added.is_empty() && p.removed.is_empty());
        assert_eq!(p.over_limit, 2);
        let without_3: Vec<_> = found.iter().filter(|c| c.key.id != 3).cloned().collect();
        let p = plan(&cur, &without_3, 8);
        assert_eq!(p.removed, [3]);
        assert_eq!(numbers(&p), [(3, 9)]);
        assert_eq!(p.over_limit, 1);
    }

    #[test]
    fn everything_gone() {
        let cur = current(&[(1, 40), (2, 60)]);
        let p = plan(&cur, &[], 8);
        assert_eq!(p.removed, [1, 2]);
        assert!(p.added.is_empty());
    }

    #[test]
    fn duplicate_nodes_count_once() {
        let p = plan(&BTreeMap::new(), &[cand(5, Some(1)), cand(5, Some(1))], 8);
        assert_eq!(numbers(&p), [(1, 5)]);
    }

    #[test]
    fn list_json() {
        let json = r#"[{"id":42,"serial":310,"pid":4242,"binary":"gamescope","node_name":"gamescope","width":1280,"height":800},
                       {"id":43,"serial":null,"pid":null,"binary":null,"node_name":"gamescope","width":null,"height":null}]"#;
        assert_eq!(
            parse_list(json).unwrap(),
            [
                ListNode {
                    id: 42,
                    serial: Some(310),
                    pid: Some(4242)
                },
                ListNode {
                    id: 43,
                    serial: None,
                    pid: None
                },
            ]
        );
        assert_eq!(parse_list("[]").unwrap(), []);
        for bad in ["", "{}", "[{\"id\":-1}]", "[{\"pid\":1}]", "nope"] {
            assert!(parse_list(bad).is_err(), "{bad:?}");
        }
    }

    /// pid → (comm, ppid, start)
    struct Fake(HashMap<u32, (&'static str, u32, u64)>);

    impl ProcSource for Fake {
        fn comm(&self, pid: u32) -> Option<String> {
            self.0.get(&pid).map(|e| e.0.to_string())
        }
        fn stat(&self, pid: u32) -> Option<Stat> {
            self.0.get(&pid).map(|e| Stat {
                ppid: e.1,
                start_time: e.2,
            })
        }
    }

    fn node(id: u32, pid: Option<u32>) -> ListNode {
        ListNode {
            id,
            serial: Some(u64::from(id)),
            pid,
        }
    }

    #[test]
    fn players_are_nodes_under_the_parent_process() {
        let procs = Fake(HashMap::from([
            (1, ("systemd", 0, 1)),
            (10, ("gamescope", 1, 50)), // Game Mode compositor
            (20, ("partydeck", 1, 60)),
            (21, ("gamescope", 20, 80)),
            (22, ("gamescope", 20, 70)),
        ]));
        let nodes = [
            node(100, Some(10)),
            node(101, Some(21)),
            node(102, Some(22)),
            node(103, None),      // pid unknown
            node(104, Some(999)), // process gone
        ];
        let found = select_players(&nodes, "partydeck", &procs);
        let got: Vec<_> = found.iter().map(|c| (c.key.id, c.start_time)).collect();
        assert_eq!(got, [(101, Some(80)), (102, Some(70))]);
        let p = plan(&BTreeMap::new(), &found, 8);
        assert_eq!(numbers(&p), [(1, 102), (2, 101)], "older process is p1");

        // Empty parent: every node, start time where known.
        let all = select_players(&nodes, "", &procs);
        let got: Vec<_> = all.iter().map(|c| (c.key.id, c.start_time)).collect();
        assert_eq!(
            got,
            [
                (100, Some(50)),
                (101, Some(80)),
                (102, Some(70)),
                (103, None),
                (104, None)
            ]
        );
    }

    #[test]
    fn ports_and_names() {
        let cfg = PlayerConfig {
            pair: PairConfig {
                pwcapture: PathBuf::new(),
                ffmpeg: "ffmpeg".into(),
                fps: 30,
                kbps: 3000,
                render: String::new(),
                encoder: pair::Encoder::Vaapi,
                log_dir: PathBuf::new(),
            },
            prefix: "gamescope".into(),
            parent: "partydeck".into(),
            base_port: 5006,
        };
        assert_eq!(cfg.port(1), 5006);
        assert_eq!(cfg.port(2), 5008);
        assert_eq!(cfg.port(8), 5020);
        assert_eq!(stream_name(3), "p3");
    }
}
