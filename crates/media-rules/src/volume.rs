//! The volume scale: 100 is a stop. mpv can go louder than the file ("Maximum volume"), which
//! distorts, so nobody should get there by holding a key: keys and the wheel stop at 100 and go on
//! only with a new press, a swipe never crosses it, and the first half of a slider is 0 to 100.

use std::time::{Duration, Instant};

/// The loudest level that is not a boost.
pub const FULL: f64 = 100.0;

/// The share of the picture's height a swipe needs for 100 points.
const SWIPE_TRAVEL: f32 = 0.6;

/// The volume after a key press or a turn of the wheel. `may_boost`: a new press, not a held key
/// (for the wheel: after a pause), which may go on above 100.
pub fn step(now: f64, delta: f64, max: f64, may_boost: bool) -> f64 {
    let max = max.max(1.0);
    let now = if now.is_finite() { now.clamp(0.0, max) } else { 0.0 };
    let next = (now + delta).clamp(0.0, max);
    if delta > 0.0 && now < FULL {
        // Up to 100 it stops there, also with a new press.
        next.min(FULL)
    } else if delta > 0.0 && !may_boost {
        now
    } else {
        next
    }
}

/// A pause this long ends a turn of the wheel.
pub const WHEEL_PAUSE: Duration = Duration::from_millis(400);

/// The turns of the wheel: whether one may go on above 100 is decided by its first notch, and
/// holds until the wheel rests.
#[derive(Clone, Copy, Debug, Default)]
pub struct Wheel {
    last: Option<Instant>,
    may_boost: bool,
}

impl Wheel {
    /// One notch at the volume `now`. The answer is `may_boost` for [`step`].
    pub fn notch(&mut self, now: f64, at: Instant) -> bool {
        let new_turn = self.last.replace(at).is_none_or(|l| at.saturating_duration_since(l) >= WHEEL_PAUSE);
        if new_turn {
            self.may_boost = now >= FULL;
        }
        self.may_boost
    }
}

/// The volume during a swipe that started at `start`; `dy` is the way of the finger (down is
/// positive) on a picture `height` tall. Only a swipe that starts above 100 can go louder.
pub fn swipe(start: f64, dy: f32, height: f32, max: f64) -> f64 {
    let max = max.max(1.0);
    let travel = (height * SWIPE_TRAVEL).max(1.0) as f64;
    let top = if start > FULL { max } else { max.min(FULL) };
    (start - dy as f64 / travel * FULL).clamp(0.0, top).round()
}

/// Where a volume sits on a slider (0 to 1): the first half is 0 to 100, the second half the rest.
pub fn to_slider(volume: f64, max: f64) -> f32 {
    let max = max.max(1.0);
    let v = volume.clamp(0.0, max);
    let pos = if max <= FULL {
        v / max
    } else if v <= FULL {
        v / FULL / 2.0
    } else {
        0.5 + (v - FULL) / (max - FULL) / 2.0
    };
    pos as f32
}

/// The volume at a place on the slider.
pub fn from_slider(pos: f32, max: f64) -> f64 {
    let max = max.max(1.0);
    let p = if pos.is_finite() { pos.clamp(0.0, 1.0) as f64 } else { 0.0 };
    if max <= FULL {
        p * max
    } else if p <= 0.5 {
        p * 2.0 * FULL
    } else {
        FULL + (p - 0.5) * 2.0 * (max - FULL)
    }
}

/// Where 100 is marked on the slider; -1 when it is the end anyway.
pub fn mark(max: f64) -> f32 {
    if max > FULL { 0.5 } else { -1.0 }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_held_key_stops_at_100() {
        let mut v = 90.0;
        v = step(v, 2.0, 200.0, true);
        for _ in 0..50 {
            v = step(v, 2.0, 200.0, false);
        }
        assert_eq!(v, 100.0);
        // A new press goes on; holding that one does not.
        v = step(v, 2.0, 200.0, true);
        assert_eq!(v, 102.0);
        assert_eq!(step(v, 2.0, 200.0, false), 102.0);
        // Down is never held up.
        assert_eq!(step(104.0, -2.0, 200.0, false), 102.0);
        assert_eq!(step(100.0, -2.0, 200.0, false), 98.0);
    }

    #[test]
    fn a_turn_of_the_wheel() {
        let t = Instant::now();
        let mut at = t;
        let mut w = Wheel::default();
        let mut v = 90.0;
        let mut turn = |v: &mut f64, notches: u32, by: f64| {
            for _ in 0..notches {
                at += Duration::from_millis(50);
                let may = w.notch(*v, at);
                *v = step(*v, by, 200.0, may);
            }
            at += WHEEL_PAUSE;
        };
        // Up from below: it stops at 100.
        turn(&mut v, 20, 2.0);
        assert_eq!(v, 100.0);
        // Turned again: each notch counts, not only the first.
        turn(&mut v, 10, 2.0);
        assert_eq!(v, 120.0);
        turn(&mut v, 3, 2.0);
        assert_eq!(v, 126.0);
        // Down below 100 and up again: a stop again.
        turn(&mut v, 20, -2.0);
        assert_eq!(v, 86.0);
        turn(&mut v, 20, 2.0);
        assert_eq!(v, 100.0);
    }

    #[test]
    fn a_step_does_not_jump_over_100() {
        assert_eq!(step(99.0, 2.0, 200.0, true), 100.0);
        assert_eq!(step(97.5, 5.0, 200.0, true), 100.0);
        assert_eq!(step(199.0, 2.0, 200.0, true), 200.0);
        assert_eq!(step(1.0, -2.0, 200.0, true), 0.0);
        assert_eq!(step(99.0, 2.0, 100.0, true), 100.0);
        assert_eq!(step(100.0, 2.0, 100.0, true), 100.0, "no boost allowed at all");
        assert_eq!(step(70.0, 2.0, 60.0, true), 60.0, "a lowered maximum caps it");
        assert_eq!(step(f64::NAN, 2.0, 100.0, true), 2.0);
    }

    #[test]
    fn a_swipe_moves_100_over_its_travel_and_stops_at_100() {
        assert_eq!(swipe(50.0, 0.0, 700.0, 100.0), 50.0);
        assert_eq!(swipe(50.0, -210.0, 700.0, 100.0), 100.0, "half the travel up");
        assert_eq!(swipe(50.0, 84.0, 700.0, 100.0), 30.0);
        assert_eq!(swipe(10.0, 400.0, 700.0, 100.0), 0.0);
        // A higher maximum changes neither the way nor the stop.
        assert_eq!(swipe(50.0, 84.0, 700.0, 400.0), 30.0);
        assert_eq!(swipe(50.0, -700.0, 700.0, 400.0), 100.0);
        assert_eq!(swipe(100.0, -210.0, 700.0, 400.0), 100.0);
        // Louder only from above 100.
        assert_eq!(swipe(120.0, -210.0, 700.0, 400.0), 170.0);
        assert_eq!(swipe(120.0, -700.0, 700.0, 200.0), 200.0);
        assert_eq!(swipe(120.0, 84.0, 700.0, 200.0), 100.0);
        assert_eq!(swipe(250.0, 0.0, 700.0, 200.0), 200.0, "a lowered maximum caps it");
        assert_eq!(swipe(50.0, 0.0, 0.0, 100.0), 50.0);
    }

    #[test]
    fn the_first_half_of_the_slider_is_up_to_100() {
        assert_eq!(to_slider(100.0, 200.0), 0.5);
        assert_eq!(to_slider(50.0, 200.0), 0.25);
        assert_eq!(to_slider(250.0, 400.0), 0.75);
        assert_eq!(to_slider(400.0, 400.0), 1.0);
        assert_eq!(from_slider(0.5, 400.0), 100.0);
        assert_eq!(from_slider(0.75, 400.0), 250.0);
        // At a maximum of 100 (or less) it is a plain slider.
        assert_eq!(to_slider(50.0, 100.0), 0.5);
        assert_eq!(from_slider(0.5, 100.0), 50.0);
        assert_eq!(from_slider(1.0, 80.0), 80.0);
        assert_eq!((mark(100.0), mark(130.0)), (-1.0, 0.5));
        for max in [80.0, 100.0, 130.0, 400.0] {
            for v in 0..=max as i32 {
                let back = from_slider(to_slider(v as f64, max), max).round();
                assert_eq!(back, v as f64, "max {max}");
            }
        }
        assert_eq!(from_slider(-1.0, 200.0), 0.0);
        assert_eq!(from_slider(2.0, 200.0), 200.0);
        assert_eq!(to_slider(900.0, 200.0), 1.0);
    }
}
