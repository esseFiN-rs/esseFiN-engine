//! Playback reporting helpers (PLAY-061…PLAY-064): tick conversion and the progress throttle.

/// Jellyfin ticks are 100 ns units.
pub const TICKS_PER_SECOND: i64 = 10_000_000;

pub fn secs_to_ticks(secs: f64) -> i64 {
    (secs * TICKS_PER_SECOND as f64).round() as i64
}

pub fn ticks_to_secs(ticks: i64) -> f64 {
    ticks as f64 / TICKS_PER_SECOND as f64
}

/// Throttle for `timeupdate` progress reports: one per 10 s unless the position drifted more than
/// 5 s from where it should be (PLAY-063). Other event names always pass.
#[derive(Debug, Default)]
pub struct ProgressThrottle {
    last: Option<(f64, f64)>, // (wall time secs, position secs)
}

impl ProgressThrottle {
    /// `now` = monotonic wall clock in seconds; `pos` = playback position in seconds;
    /// `rate` = playback rate (1.0 normal); `paused` = no advance expected.
    pub fn should_send(&mut self, event: &str, now: f64, pos: f64, rate: f64, paused: bool) -> bool {
        if event != "timeupdate" {
            self.last = Some((now, pos));
            return true;
        }
        let send = match self.last {
            None => true,
            Some((t, p)) => {
                let elapsed = now - t;
                let expected = if paused { p } else { p + elapsed * rate };
                elapsed >= 10.0 || (pos - expected).abs() > 5.0
            }
        };
        if send {
            self.last = Some((now, pos));
        }
        send
    }

    pub fn reset(&mut self) {
        self.last = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn progress_ticks_conversion() {
        assert_eq!(secs_to_ticks(1.5), 15_000_000);
        assert_eq!(ticks_to_secs(36_000_000_000), 3600.0);
    }

    #[test]
    fn throttles_timeupdate() {
        let mut t = ProgressThrottle::default();
        assert!(t.should_send("timeupdate", 0.0, 0.0, 1.0, false));
        assert!(!t.should_send("timeupdate", 3.0, 3.0, 1.0, false));
        // Seek: drift > 5 s → send immediately.
        assert!(t.should_send("timeupdate", 4.0, 120.0, 1.0, false));
        assert!(!t.should_send("timeupdate", 9.0, 125.0, 1.0, false));
        assert!(t.should_send("timeupdate", 14.5, 130.5, 1.0, false));
        assert!(t.should_send("pause", 15.0, 131.0, 1.0, true));
    }
}
