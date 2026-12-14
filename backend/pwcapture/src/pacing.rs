//! Constant-rate output from a variable-rate source.
//!
//! gamescope sends a frame only when the picture changes; FFmpeg's rawvideo input needs a
//! fixed rate. Every 1/fps the latest frame is written: a new one if the source produced
//! one since the last tick, else the previous one again. Source frames that arrive faster
//! than fps are dropped (only the newest counts). If the writer falls far behind (a stalled
//! pipe), missed ticks are skipped instead of written in a burst.
//!
//! Time comes from a [`Clock`], so the tests drive it with a fake one.

use serde::Serialize;
use std::io::{self, Write};
use std::time::{Duration, Instant};

/// How far behind the writer may fall before missed ticks are skipped.
const MAX_LAG_TICKS: u32 = 15;
/// Poll interval while no frame has arrived yet.
const FIRST_FRAME_POLL: Duration = Duration::from_millis(2);

pub trait Clock {
    /// Time since an arbitrary fixed start.
    fn now(&self) -> Duration;
    fn sleep(&mut self, d: Duration);
}

pub struct RealClock(Instant);

impl RealClock {
    pub fn new() -> Self {
        RealClock(Instant::now())
    }
}

impl Clock for RealClock {
    fn now(&self) -> Duration {
        self.0.elapsed()
    }
    fn sleep(&mut self, d: Duration) {
        std::thread::sleep(d);
    }
}

/// Where frames come from. `seq` grows by one per source frame, starting at 1.
pub trait FrameSource {
    /// The newest frame's seq, or `None` before the first frame.
    fn latest_seq(&self) -> Option<u64>;
    /// Copies the newest frame into `buf` if its seq differs from `have`; returns its seq.
    fn fetch(&self, have: Option<u64>, buf: &mut Vec<u8>) -> Option<u64>;
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Stats {
    /// Frames written to the output.
    pub written: u64,
    /// Of those, frames written again because nothing new arrived.
    pub repeated: u64,
    /// Source frames never written (a newer one replaced them before the tick).
    pub dropped: u64,
    /// Ticks skipped because the writer fell behind by more than MAX_LAG_TICKS.
    pub skipped_ticks: u64,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Step {
    Sleep(Duration),
    Emit,
}

pub struct Pacer {
    interval: Duration,
    next_tick: Option<Duration>,
    last_seq: Option<u64>,
    pub stats: Stats,
}

impl Pacer {
    pub fn new(fps: u32) -> Self {
        Pacer {
            interval: Duration::from_secs(1) / fps.max(1),
            next_tick: None,
            last_seq: None,
            stats: Stats::default(),
        }
    }

    /// What to do at `now`. The first tick is the moment the first frame is seen.
    pub fn step(&mut self, now: Duration, have_frame: bool) -> Step {
        if !have_frame {
            return Step::Sleep(FIRST_FRAME_POLL);
        }
        let next = *self.next_tick.get_or_insert(now);
        if now < next {
            return Step::Sleep(next - now);
        }
        let mut following = next + self.interval;
        if now > following + self.interval * MAX_LAG_TICKS {
            let missed = (now - following).as_nanos() / self.interval.as_nanos();
            self.stats.skipped_ticks += missed as u64;
            following = now + self.interval;
        }
        self.next_tick = Some(following);
        Step::Emit
    }

    /// Records that the frame with `seq` was written.
    pub fn emitted(&mut self, seq: u64) {
        self.stats.written += 1;
        match self.last_seq {
            Some(last) if last == seq => self.stats.repeated += 1,
            Some(last) => self.stats.dropped += seq.saturating_sub(last + 1),
            None => self.stats.dropped += seq.saturating_sub(1),
        }
        self.last_seq = Some(seq);
    }

    pub fn last_seq(&self) -> Option<u64> {
        self.last_seq
    }
}

/// Writes paced frames to `out` until `max_frames` are written (if set) or a write fails.
/// `on_tick` is called after each write with the running stats; it returns false to stop.
pub fn run<C: Clock, S: FrameSource, W: Write>(
    pacer: &mut Pacer,
    clock: &mut C,
    source: &S,
    out: &mut W,
    max_frames: Option<u64>,
    mut keep_going: impl FnMut(&Stats) -> bool,
) -> io::Result<()> {
    let mut buf = Vec::new();
    loop {
        if max_frames.is_some_and(|m| pacer.stats.written >= m) || !keep_going(&pacer.stats) {
            return Ok(());
        }
        match pacer.step(clock.now(), source.latest_seq().is_some()) {
            Step::Sleep(d) => clock.sleep(d),
            Step::Emit => {
                let Some(seq) = source.fetch(pacer.last_seq(), &mut buf) else {
                    continue;
                };
                out.write_all(&buf)?;
                pacer.emitted(seq);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    struct FakeClock(Cell<Duration>);

    impl Clock for FakeClock {
        fn now(&self) -> Duration {
            self.0.get()
        }
        fn sleep(&mut self, d: Duration) {
            self.0.set(self.0.get() + d);
        }
    }

    /// Source frames as a function of fake time: frame n (1-based) exists from `arrivals[n-1]`.
    struct TimedSource<'a> {
        clock: &'a Cell<Duration>,
        arrivals: Vec<Duration>,
    }

    impl FrameSource for TimedSource<'_> {
        fn latest_seq(&self) -> Option<u64> {
            let now = self.clock.get();
            let n = self.arrivals.iter().take_while(|&&t| t <= now).count() as u64;
            (n > 0).then_some(n)
        }
        fn fetch(&self, have: Option<u64>, buf: &mut Vec<u8>) -> Option<u64> {
            let seq = self.latest_seq()?;
            if have != Some(seq) {
                buf.clear();
                buf.extend_from_slice(&seq.to_le_bytes());
            }
            Some(seq)
        }
    }

    fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    /// Runs the real loop until `until` of fake time; returns the stats and the seqs written.
    fn drive(fps: u32, arrivals: Vec<Duration>, until: Duration) -> (Stats, Vec<u64>) {
        let cell = Cell::new(Duration::ZERO);
        let source = TimedSource {
            clock: &cell,
            arrivals,
        };
        struct SharedClock<'a>(&'a Cell<Duration>);
        impl Clock for SharedClock<'_> {
            fn now(&self) -> Duration {
                self.0.get()
            }
            fn sleep(&mut self, d: Duration) {
                self.0.set(self.0.get() + d);
            }
        }
        let mut clock = SharedClock(&cell);
        let mut pacer = Pacer::new(fps);
        let mut out = Vec::new();
        run(&mut pacer, &mut clock, &source, &mut out, None, |_| {
            cell.get() < until
        })
        .unwrap();
        let seqs = out
            .chunks(8)
            .map(|c| u64::from_le_bytes(c.try_into().unwrap()))
            .collect();
        (pacer.stats, seqs)
    }

    #[test]
    fn idle_source_is_repeated_at_fps() {
        // One frame at t=0, then nothing (a static menu).
        let (stats, seqs) = drive(30, vec![ms(0)], Duration::from_secs(2));
        assert!((59..=61).contains(&stats.written), "{stats:?}");
        assert_eq!(stats.repeated, stats.written - 1);
        assert_eq!(stats.dropped, 0);
        assert!(seqs.iter().all(|&s| s == 1));
    }

    #[test]
    fn faster_source_is_dropped_down_to_fps() {
        // 60 fps source for 2 s into a 30 fps output.
        let arrivals = (0..120).map(|i| Duration::from_secs(i) / 60).collect();
        let (stats, seqs) = drive(30, arrivals, Duration::from_secs(2));
        assert!((59..=61).contains(&stats.written), "{stats:?}");
        assert!(stats.repeated <= 1, "{stats:?}");
        assert!((58..=61).contains(&stats.dropped), "{stats:?}");
        assert!(seqs.windows(2).all(|w| w[0] <= w[1]), "seqs go backwards");
    }

    #[test]
    fn slow_source_mixes_new_frames_and_repeats() {
        // 10 fps source into 30 fps: each source frame is written about 3 times.
        let arrivals = (0..10).map(|i| ms(i * 100)).collect();
        let (stats, _) = drive(30, arrivals, Duration::from_secs(1));
        assert!((29..=31).contains(&stats.written), "{stats:?}");
        assert_eq!(stats.written - stats.repeated, 10, "{stats:?}");
        assert_eq!(stats.dropped, 0);
    }

    #[test]
    fn nothing_is_written_before_the_first_frame() {
        let (stats, seqs) = drive(30, vec![ms(500)], Duration::from_secs(1));
        assert!((14..=16).contains(&stats.written), "{stats:?}");
        assert_eq!(seqs[0], 1);
        let (none, _) = drive(30, vec![], Duration::from_secs(1));
        assert_eq!(none.written, 0);
    }

    #[test]
    fn ticks_are_evenly_spaced() {
        let mut p = Pacer::new(30);
        assert_eq!(p.step(ms(0), false), Step::Sleep(FIRST_FRAME_POLL));
        assert_eq!(p.step(ms(10), true), Step::Emit);
        let interval = Duration::from_secs(1) / 30;
        assert_eq!(p.step(ms(10), true), Step::Sleep(interval));
        assert_eq!(p.step(ms(10) + interval, true), Step::Emit);
        // A little late: the next tick stays on the original grid.
        assert_eq!(p.step(ms(10) + interval * 2 + ms(5), true), Step::Emit);
        assert_eq!(
            p.step(ms(10) + interval * 2 + ms(5), true),
            Step::Sleep(interval - ms(5))
        );
    }

    #[test]
    fn a_stalled_writer_skips_ticks_instead_of_bursting() {
        let mut p = Pacer::new(30);
        assert_eq!(p.step(ms(0), true), Step::Emit);
        // The pipe blocked for 5 s.
        assert_eq!(p.step(Duration::from_secs(5), true), Step::Emit);
        assert!(p.stats.skipped_ticks >= 140, "{:?}", p.stats);
        // Back on a normal schedule right away: the next tick is one interval later.
        assert!(matches!(
            p.step(Duration::from_secs(5), true),
            Step::Sleep(_)
        ));
    }

    #[test]
    fn max_frames_stops_the_loop() {
        let cell = Cell::new(Duration::ZERO);
        let source = TimedSource {
            clock: &cell,
            arrivals: vec![ms(0)],
        };
        let mut clock = FakeClock(Cell::new(Duration::ZERO));
        let mut pacer = Pacer::new(30);
        let mut out = Vec::new();
        run(&mut pacer, &mut clock, &source, &mut out, Some(60), |_| {
            true
        })
        .unwrap();
        assert_eq!(pacer.stats.written, 60);
        assert_eq!(out.len(), 60 * 8);
    }

    #[test]
    fn write_errors_end_the_loop() {
        struct Closed;
        impl Write for Closed {
            fn write(&mut self, _: &[u8]) -> io::Result<usize> {
                Err(io::ErrorKind::BrokenPipe.into())
            }
            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }
        let cell = Cell::new(Duration::ZERO);
        let source = TimedSource {
            clock: &cell,
            arrivals: vec![ms(0)],
        };
        let mut clock = FakeClock(Cell::new(Duration::ZERO));
        let mut pacer = Pacer::new(30);
        let err = run(&mut pacer, &mut clock, &source, &mut Closed, None, |_| true).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::BrokenPipe);
    }
}
