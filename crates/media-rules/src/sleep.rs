//! The sleep timer: when it warns and when it pauses (docs/superpowers/specs/2026-12-26-ui-audit.md,
//! item 16). "End of this episode" has no time: the playback manager stops there by itself
//! (`PlaybackManager::set_stop_after_current`).

use std::time::{Duration, Instant};

/// The last part of the time, in which "Pausing in 0:30" shows.
pub const WARNING: Duration = Duration::from_secs(30);
/// What "Not yet" adds.
pub const MORE: Duration = Duration::from_secs(15 * 60);
/// The minutes offered in the menu.
pub const MINUTES: [u32; 4] = [15, 30, 45, 60];

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Sleep {
    #[default]
    Off,
    EndOfEpisode,
    At(Instant),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SleepStep {
    None,
    /// Seconds left, rounded up: 30 to 1.
    Warn(u32),
    FadeAndPause,
}

impl Sleep {
    pub fn after(minutes: u32, now: Instant) -> Sleep {
        Sleep::At(now + Duration::from_secs(u64::from(minutes) * 60))
    }

    /// "Not yet": 15 minutes more. After a time that has passed already (the computer slept) they
    /// count from now.
    pub fn not_yet(&self, now: Instant) -> Sleep {
        match self {
            Sleep::At(end) => Sleep::At((*end).max(now) + MORE),
            other => *other,
        }
    }

    /// Minutes left, rounded up, for "23 min".
    pub fn minutes_left(&self, now: Instant) -> Option<u32> {
        match self {
            Sleep::At(end) => Some(seconds_up(end.saturating_duration_since(now)).div_ceil(60)),
            _ => None,
        }
    }
}

/// What to do now; asked about twice a second.
pub fn tick(s: &Sleep, now: Instant) -> SleepStep {
    let Sleep::At(end) = s else { return SleepStep::None };
    let left = end.saturating_duration_since(now);
    if left.is_zero() {
        SleepStep::FadeAndPause
    } else if left <= WARNING {
        SleepStep::Warn(seconds_up(left))
    } else {
        SleepStep::None
    }
}

fn seconds_up(d: Duration) -> u32 {
    d.as_millis().div_ceil(1000) as u32
}

#[cfg(test)]
mod tests {
    use super::*;

    const S: fn(u64) -> Duration = Duration::from_secs;

    #[test]
    fn warns_in_the_last_half_minute() {
        let t = Instant::now();
        let s = Sleep::after(15, t);
        assert_eq!(tick(&s, t), SleepStep::None);
        assert_eq!(tick(&s, t + S(869)), SleepStep::None);
        assert_eq!(tick(&s, t + S(870)), SleepStep::Warn(30));
        assert_eq!(tick(&s, t + S(870) + Duration::from_millis(1)), SleepStep::Warn(30), "0:30 shows a whole second");
        assert_eq!(tick(&s, t + S(899) + Duration::from_millis(900)), SleepStep::Warn(1));
        assert_eq!(tick(&s, t + S(900)), SleepStep::FadeAndPause);
    }

    #[test]
    fn without_a_time_nothing_happens() {
        let t = Instant::now();
        for s in [Sleep::Off, Sleep::EndOfEpisode] {
            assert_eq!(tick(&s, t + S(100_000)), SleepStep::None);
            assert_eq!(s.not_yet(t), s);
            assert_eq!(s.minutes_left(t), None);
        }
    }

    #[test]
    fn not_yet_adds_fifteen_minutes() {
        let t = Instant::now();
        let s = Sleep::after(30, t);
        let at = t + S(1780);
        assert_eq!(tick(&s, at), SleepStep::Warn(20));
        let s = s.not_yet(at);
        assert_eq!(s, Sleep::At(t + S(45 * 60)));
        assert_eq!(tick(&s, at), SleepStep::None);
        assert_eq!(tick(&s, t + S(45 * 60 - 5)), SleepStep::Warn(5));
    }

    #[test]
    fn slept_past_the_end() {
        // The computer was asleep when the time came: pause as soon as it is back, without a warning.
        let t = Instant::now();
        let s = Sleep::after(15, t);
        let woke = t + S(8 * 3600);
        assert_eq!(tick(&s, woke), SleepStep::FadeAndPause);
        assert_eq!(s.minutes_left(woke), Some(0));
        assert_eq!(s.not_yet(woke), Sleep::At(woke + MORE));
    }

    #[test]
    fn minutes_left_round_up() {
        let t = Instant::now();
        let s = Sleep::after(30, t);
        assert_eq!(s.minutes_left(t), Some(30));
        assert_eq!(s.minutes_left(t + S(1)), Some(30));
        assert_eq!(s.minutes_left(t + S(7 * 60 + 30)), Some(23));
        assert_eq!(s.minutes_left(t + S(29 * 60 + 10)), Some(1));
    }
}
