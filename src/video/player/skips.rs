//! Skips by key that follow each other add up ("10 seconds", "20 seconds", …).

use std::time::{Duration, Instant};

/// What the skip looks like stays this long after the last one (longer than the double-tap chain
/// window, so it shows for as long as another tap adds to it).
pub const SHOWN_FOR: Duration = Duration::from_millis(750);

/// A run of skips goes on only while the playhead shows between where the run started and where it
/// leads, give or take this many seconds (played meanwhile, at up to 4×): a seek from somewhere
/// else (a remote command, the group, the next item) ends it.
const NEAR: f64 = 3.0;

/// Skips by key that follow each other in one direction while the feedback shows: they add up.
#[derive(Debug, Default)]
pub struct SkipChain {
    run: Option<Run>,
}

#[derive(Debug, Clone, Copy)]
struct Run {
    back: bool,
    from: f64,
    to: f64,
    last: Instant,
}

impl SkipChain {
    /// A skip of `delta` seconds while the bar shows `shown` (seconds): the position to go to,
    /// kept inside the item, and how far the run has gone in whole seconds.
    pub fn step(&mut self, delta: f64, shown: f64, duration: f64, now: Instant) -> (f64, i64) {
        let back = delta < 0.0;
        let on_the_way = |r: &Run| shown >= r.from.min(r.to) - NEAR && shown <= r.from.max(r.to) + NEAR;
        let (from, at) = match self.run {
            Some(r) if r.back == back && now.saturating_duration_since(r.last) < SHOWN_FOR && on_the_way(&r) => (r.from, r.to),
            _ => (shown, shown),
        };
        let mut to = (at + delta).max(0.0);
        if duration > 0.0 {
            to = to.min(duration);
        }
        self.run = Some(Run { back, from, to, last: now });
        (to, (to - from).abs().round() as i64)
    }

    /// Another seek or another item: the next skip starts a new run.
    pub fn end(&mut self) {
        self.run = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn skips_by_key_add_up_while_the_feedback_shows() {
        let t0 = Instant::now();
        let ms = |n: u64| t0 + Duration::from_millis(n);
        let mut c = SkipChain::default();
        assert_eq!(c.step(10.0, 100.0, 600.0, t0), (110.0, 10));
        // The player may still report the old position: the run counts from where it started.
        assert_eq!(c.step(10.0, 100.4, 600.0, ms(200)), (120.0, 20));
        assert_eq!(c.step(60.0, 120.0, 600.0, ms(400)), (180.0, 80));
        // The other way starts again from what the bar shows.
        assert_eq!(c.step(-10.0, 180.0, 600.0, ms(600)), (170.0, 10));
        // Later: a new run.
        assert_eq!(c.step(-10.0, 172.0, 600.0, ms(600) + SHOWN_FOR), (162.0, 10));
    }

    #[test]
    fn another_seek_ends_a_run() {
        let t0 = Instant::now();
        let ms = |n: u64| t0 + Duration::from_millis(n);
        let mut c = SkipChain::default();
        assert_eq!(c.step(60.0, 100.0, 6000.0, t0), (160.0, 60));
        // The bar was clicked elsewhere meanwhile: from there, not from the run's old target.
        assert_eq!(c.step(60.0, 3000.0, 6000.0, ms(300)), (3060.0, 60));
        assert_eq!(c.step(-10.0, 3060.0, 6000.0, ms(400)), (3050.0, 10));
        assert_eq!(c.step(-10.0, 20.0, 6000.0, ms(500)), (10.0, 10));
        // Only the first of three seeks has arrived (a SyncPlay group, a remote session): it adds up.
        let mut c = SkipChain::default();
        assert_eq!(c.step(10.0, 100.0, 6000.0, t0), (110.0, 10));
        assert_eq!(c.step(10.0, 100.2, 6000.0, ms(150)), (120.0, 20));
        assert_eq!(c.step(10.0, 110.1, 6000.0, ms(300)), (130.0, 30));
        // Told so (a seek of the player page, a new item), even close by.
        c.end();
        assert_eq!(c.step(10.0, 130.0, 6000.0, ms(400)), (140.0, 10));
    }

    #[test]
    fn a_run_stays_inside_the_item() {
        let t0 = Instant::now();
        let mut c = SkipChain::default();
        assert_eq!(c.step(-10.0, 4.0, 600.0, t0), (0.0, 4));
        assert_eq!(c.step(-10.0, 0.0, 600.0, t0), (0.0, 4), "no further than the start");
        assert_eq!(c.step(10.0, 595.0, 600.0, t0), (600.0, 5));
        assert_eq!(SkipChain::default().step(10.0, 595.0, 0.0, t0), (605.0, 10), "unknown duration");
    }
}
