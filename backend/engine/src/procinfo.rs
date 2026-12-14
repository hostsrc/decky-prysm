//! What player discovery reads from `/proc`: a process's name, parent and
//! start time (docs/specs/native-pipewire-capture.md §3.2).
//!
//! The parsing is pure (it takes file contents), so it is unit-tested without
//! a `/proc`; `ProcFs` is the thin layer that reads the real files.

use std::path::PathBuf;

/// Longest parent chain walked; real chains are a few dozen at most.
pub const MAX_DEPTH: usize = 64;

/// The fields we use from `/proc/<pid>/stat`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Stat {
    /// Field 4.
    pub ppid: u32,
    /// Field 22, in clock ticks since boot.
    pub start_time: u64,
}

/// Parses `/proc/<pid>/stat`. The name (field 2) is in parentheses and may
/// itself contain spaces and parentheses, so the fields after it are found
/// from the *last* `)`.
pub fn parse_stat(contents: &str) -> Option<Stat> {
    let rest = &contents[contents.rfind(')')? + 1..];
    // rest: " <3:state> <4:ppid> ... <22:starttime> ..."
    let fields: Vec<&str> = rest.split_ascii_whitespace().collect();
    let field = |n: usize| fields.get(n - 3).copied();
    Some(Stat {
        ppid: field(4)?.parse().ok()?,
        start_time: field(22)?.parse().ok()?,
    })
}

/// `/proc/<pid>/comm` without its trailing newline.
pub fn parse_comm(contents: &str) -> &str {
    contents.strip_suffix('\n').unwrap_or(contents)
}

/// Reads process facts; the real one is `ProcFs`, tests use a map.
pub trait ProcSource {
    fn comm(&self, pid: u32) -> Option<String>;
    fn stat(&self, pid: u32) -> Option<Stat>;
}

/// True if a strict ancestor of `pid` (its parent, the parent's parent, ...)
/// is named exactly `name`. Stops at pid 0, at a process it cannot read, on
/// a loop, or after `MAX_DEPTH` steps.
pub fn has_ancestor_named(src: &impl ProcSource, pid: u32, name: &str) -> bool {
    let mut seen = Vec::new();
    let mut cur = pid;
    for _ in 0..MAX_DEPTH {
        let Some(stat) = src.stat(cur) else {
            return false;
        };
        let parent = stat.ppid;
        if parent == 0 || seen.contains(&parent) {
            return false;
        }
        if src.comm(parent).as_deref() == Some(name) {
            return true;
        }
        seen.push(parent);
        cur = parent;
    }
    false
}

/// `/proc`, or another directory laid out like it (tests).
pub struct ProcFs {
    pub root: PathBuf,
}

impl Default for ProcFs {
    fn default() -> Self {
        Self {
            root: PathBuf::from("/proc"),
        }
    }
}

impl ProcFs {
    fn read(&self, pid: u32, file: &str) -> Option<String> {
        // /proc files are small; cap what we keep anyway.
        let s = std::fs::read_to_string(self.root.join(pid.to_string()).join(file)).ok()?;
        (s.len() <= 4096).then_some(s)
    }
}

impl ProcSource for ProcFs {
    fn comm(&self, pid: u32) -> Option<String> {
        self.read(pid, "comm").map(|s| parse_comm(&s).to_string())
    }

    fn stat(&self, pid: u32) -> Option<Stat> {
        parse_stat(&self.read(pid, "stat")?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    /// A `stat` line as the kernel writes it, with `ppid` and `start` filled in.
    fn stat_line(pid: u32, comm: &str, ppid: u32, start: u64) -> String {
        format!(
            "{pid} ({comm}) S {ppid} {pid} {pid} 0 -1 4194560 1234 0 0 0 12 3 0 0 20 0 4 0 \
             {start} 123456789 2345 18446744073709551615 1 1 0 0 0 0 0 4096 1260 0 0 0 17 2 0 0 0 0 0\n"
        )
    }

    #[test]
    fn stat_fields_4_and_22() {
        let s = parse_stat(&stat_line(4242, "gamescope", 4200, 987654)).unwrap();
        assert_eq!(
            s,
            Stat {
                ppid: 4200,
                start_time: 987654
            }
        );
    }

    #[test]
    fn stat_with_spaces_and_parentheses_in_the_name() {
        for comm in ["a b", "x) S 1 2 (", "((", ")", "game (1) ) 7", ""] {
            let s = parse_stat(&stat_line(10, comm, 77, 5555)).unwrap();
            assert_eq!((s.ppid, s.start_time), (77, 5555), "{comm:?}");
        }
    }

    #[test]
    fn bad_stat_lines() {
        for bad in [
            "",
            "123 (x",
            "123 (x) S",
            "123 (x) S notanumber 1 1",
            "123 (x) S 1 2 3 4 5",
        ] {
            assert_eq!(parse_stat(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn comm_trailing_newline() {
        assert_eq!(parse_comm("partydeck\n"), "partydeck");
        assert_eq!(parse_comm("partydeck"), "partydeck");
        assert_eq!(parse_comm("a b\n"), "a b");
    }

    /// pid → (comm, ppid)
    struct Fake(HashMap<u32, (&'static str, u32)>);

    impl ProcSource for Fake {
        fn comm(&self, pid: u32) -> Option<String> {
            self.0.get(&pid).map(|(c, _)| c.to_string())
        }
        fn stat(&self, pid: u32) -> Option<Stat> {
            self.0.get(&pid).map(|&(_, ppid)| Stat {
                ppid,
                start_time: 0,
            })
        }
    }

    #[test]
    fn ancestor_walk() {
        // systemd(1) → gamescope-session(10) → gamescope(11)   (Game Mode compositor)
        //            → partydeck(20) → kwin(21) → gamescope(22), gamescope(23)
        //            → bwrap(30) → gamescope(31)                 (not under partydeck)
        let fake = Fake(HashMap::from([
            (1, ("systemd", 0)),
            (10, ("gamescope-sessi", 1)),
            (11, ("gamescope", 10)),
            (20, ("partydeck", 1)),
            (21, ("kwin_wayland", 20)),
            (22, ("gamescope", 21)),
            (23, ("gamescope", 20)),
            (30, ("bwrap", 1)),
            (31, ("gamescope", 30)),
            // loop: 40 → 41 → 40
            (40, ("a", 41)),
            (41, ("b", 40)),
        ]));
        assert!(has_ancestor_named(&fake, 22, "partydeck"));
        assert!(has_ancestor_named(&fake, 23, "partydeck"));
        assert!(
            !has_ancestor_named(&fake, 11, "partydeck"),
            "main compositor"
        );
        assert!(!has_ancestor_named(&fake, 31, "partydeck"));
        assert!(!has_ancestor_named(&fake, 20, "partydeck"), "not itself");
        assert!(!has_ancestor_named(&fake, 40, "partydeck"), "loop ends");
        assert!(!has_ancestor_named(&fake, 999, "partydeck"), "gone");
        assert!(!has_ancestor_named(&fake, 22, "partydeck2"), "exact name");
        assert!(has_ancestor_named(&fake, 22, "systemd"));
    }

    #[test]
    fn deep_chain_is_bounded() {
        // 1000 → 999 → ... → 1, partydeck at the top: beyond MAX_DEPTH.
        let mut map = HashMap::new();
        for pid in 2..=1000u32 {
            map.insert(pid, ("x", pid - 1));
        }
        map.insert(1, ("partydeck", 0));
        let fake = Fake(map);
        assert!(has_ancestor_named(&fake, 50, "partydeck"));
        assert!(!has_ancestor_named(&fake, 1000, "partydeck"));
    }

    #[test]
    fn procfs_reads_a_fake_tree() {
        let root = std::env::temp_dir().join(format!("prysm-proc-{}", std::process::id()));
        for (pid, comm, ppid, start) in [(5, "partydeck", 1, 100), (6, "game scope (x)", 5, 200)] {
            let dir = root.join(pid.to_string());
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join("comm"), format!("{comm}\n")).unwrap();
            std::fs::write(dir.join("stat"), stat_line(pid, comm, ppid, start)).unwrap();
        }
        let fs = ProcFs { root: root.clone() };
        assert_eq!(fs.comm(6).as_deref(), Some("game scope (x)"));
        assert_eq!(fs.stat(6).map(|s| s.start_time), Some(200));
        assert!(has_ancestor_named(&fs, 6, "partydeck"));
        assert!(fs.stat(7).is_none());
        std::fs::remove_dir_all(&root).unwrap();
    }
}
