//! "Slide to unlock": which touches move the handle of the locked player, and when it is enough.
//! A palm on the glass must not get through, so only one finger that starts on the handle counts.

use std::time::{Duration, Instant};

/// This share of the track unlocks when the finger lifts.
const ENOUGH: f32 = 0.8;
/// The finger may leave the track by this much (px).
const WANDER: f32 = 80.0;
/// A finger that says nothing for this long is gone: its "up" got lost.
const LOST: Duration = Duration::from_secs(10);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Finger {
    Down,
    Move,
    Up,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum SlideOut {
    /// Nothing to show for this touch.
    Ignored,
    /// A touch that does nothing here: show the handle.
    Show,
    /// The handle follows the finger, 0 to 1.
    Moved(f32),
    /// The slide is off: the handle goes back.
    Back,
    Unlock,
}

/// One pill on the screen. A new size or place needs a new `Slide`.
#[derive(Debug, Clone)]
pub struct Slide {
    handle: (f32, f32, f32),
    track: f32,
    /// The finger that holds the handle: id, where it landed, how far it is.
    finger: Option<(u64, f32, f32, f32)>,
    /// Every finger on the glass and its last word.
    since: Vec<(u64, Instant)>,
}

impl Slide {
    /// `handle`: centre x, y and radius; `track`: how far its centre can go.
    pub fn new(handle: (f32, f32, f32), track: f32) -> Slide {
        Slide { handle, track: track.max(1.0), finger: None, since: Vec::new() }
    }

    pub fn event(&mut self, kind: Finger, id: u64, x: f32, y: f32, now: Instant) -> SlideOut {
        self.since.retain(|(f, t)| *f != id && now.duration_since(*t) < LOST);
        if let Some((f, ..)) = self.finger
            && f != id
            && !self.since.iter().any(|(s, _)| *s == f)
        {
            self.finger = None;
        }
        if kind != Finger::Up {
            self.since.push((id, now));
        }
        match kind {
            Finger::Down => {
                if self.since.len() > 1 {
                    // A second finger, or a flat hand.
                    return if self.finger.take().is_some() { SlideOut::Back } else { SlideOut::Show };
                }
                let (hx, hy, r) = self.handle;
                if (x - hx).powi(2) + (y - hy).powi(2) <= r * r {
                    self.finger = Some((id, x, y, 0.0));
                    return SlideOut::Moved(0.0);
                }
                SlideOut::Show
            }
            Finger::Move => {
                let Some((f, sx, sy, at)) = self.finger.as_mut() else { return SlideOut::Ignored };
                if *f != id {
                    return SlideOut::Ignored;
                }
                if (y - *sy).abs() > WANDER {
                    self.finger = None;
                    return SlideOut::Back;
                }
                *at = ((x - *sx) / self.track).clamp(0.0, 1.0);
                SlideOut::Moved(*at)
            }
            Finger::Up => match self.finger {
                Some((f, sx, sy, _)) if f == id => {
                    self.finger = None;
                    // The place where it lifts counts: some screens report no last move.
                    let far = (x - sx) / self.track >= ENOUGH && (y - sy).abs() <= WANDER;
                    if far { SlideOut::Unlock } else { SlideOut::Back }
                }
                _ => SlideOut::Ignored,
            },
        }
    }

    /// The system took the finger away (a gesture of its own): never an unlock.
    pub fn cancel(&mut self, id: u64) -> SlideOut {
        self.since.retain(|(f, _)| *f != id);
        if self.finger.is_some_and(|(f, ..)| f == id) {
            self.finger = None;
            return SlideOut::Back;
        }
        SlideOut::Ignored
    }

    /// The handle is held.
    pub fn held(&self) -> bool {
        self.finger.is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::Finger::{Down, Move, Up};
    use super::*;

    fn slide() -> Slide {
        Slide::new((100.0, 600.0, 28.0), 256.0)
    }

    fn at(t0: Instant, n: u64) -> Instant {
        t0 + Duration::from_millis(n)
    }

    #[test]
    fn a_full_slide_unlocks() {
        let t = Instant::now();
        let mut s = slide();
        assert_eq!(s.event(Down, 1, 110.0, 605.0, t), SlideOut::Moved(0.0));
        assert!(s.held());
        assert_eq!(s.event(Move, 1, 238.0, 610.0, at(t, 50)), SlideOut::Moved(0.5));
        assert_eq!(s.event(Move, 1, 500.0, 610.0, at(t, 90)), SlideOut::Moved(1.0));
        assert_eq!(s.event(Up, 1, 340.0, 610.0, at(t, 100)), SlideOut::Unlock);
        assert!(!s.held());
    }

    #[test]
    fn too_short_goes_back() {
        let t = Instant::now();
        let mut s = slide();
        s.event(Down, 1, 100.0, 600.0, t);
        s.event(Move, 1, 300.0, 600.0, at(t, 50));
        assert_eq!(s.event(Up, 1, 300.0, 600.0, at(t, 60)), SlideOut::Back, "78 %");
        // To the end and back again does not count either.
        s.event(Down, 1, 100.0, 600.0, at(t, 200));
        assert_eq!(s.event(Move, 1, 400.0, 600.0, at(t, 250)), SlideOut::Moved(1.0));
        assert_eq!(s.event(Up, 1, 120.0, 600.0, at(t, 300)), SlideOut::Back);
    }

    #[test]
    fn it_must_start_on_the_handle() {
        let t = Instant::now();
        let mut s = slide();
        assert_eq!(s.event(Down, 1, 160.0, 600.0, t), SlideOut::Show);
        assert_eq!(s.event(Move, 1, 100.0, 600.0, at(t, 10)), SlideOut::Ignored);
        assert_eq!(s.event(Move, 1, 400.0, 600.0, at(t, 20)), SlideOut::Ignored);
        assert_eq!(s.event(Up, 1, 400.0, 600.0, at(t, 30)), SlideOut::Ignored);
    }

    #[test]
    fn a_second_finger_ends_it() {
        let t = Instant::now();
        let mut s = slide();
        s.event(Down, 1, 100.0, 600.0, t);
        s.event(Move, 1, 300.0, 600.0, at(t, 10));
        assert_eq!(s.event(Down, 2, 700.0, 300.0, at(t, 20)), SlideOut::Back);
        assert_eq!(s.event(Move, 1, 400.0, 600.0, at(t, 30)), SlideOut::Ignored);
        assert_eq!(s.event(Up, 1, 400.0, 600.0, at(t, 40)), SlideOut::Ignored);
        // A finger that rests elsewhere: the handle cannot be taken.
        assert_eq!(s.event(Down, 3, 100.0, 600.0, at(t, 50)), SlideOut::Show);
        s.event(Up, 3, 100.0, 600.0, at(t, 60));
        s.event(Up, 2, 700.0, 300.0, at(t, 70));
        assert_eq!(s.event(Down, 4, 100.0, 600.0, at(t, 80)), SlideOut::Moved(0.0));
    }

    #[test]
    fn wandering_off_ends_it() {
        let t = Instant::now();
        let mut s = slide();
        s.event(Down, 1, 100.0, 600.0, t);
        assert_eq!(s.event(Move, 1, 200.0, 521.0, at(t, 10)), SlideOut::Moved(100.0 / 256.0));
        assert_eq!(s.event(Move, 1, 300.0, 510.0, at(t, 20)), SlideOut::Back);
        assert_eq!(s.event(Move, 1, 400.0, 600.0, at(t, 30)), SlideOut::Ignored);
        assert_eq!(s.event(Up, 1, 400.0, 600.0, at(t, 40)), SlideOut::Ignored);
    }

    #[test]
    fn a_cancelled_touch_never_unlocks() {
        let t = Instant::now();
        let mut s = slide();
        s.event(Down, 1, 100.0, 600.0, t);
        s.event(Move, 1, 400.0, 600.0, at(t, 10));
        assert_eq!(s.cancel(2), SlideOut::Ignored);
        assert_eq!(s.cancel(1), SlideOut::Back);
        assert_eq!(s.event(Up, 1, 400.0, 600.0, at(t, 20)), SlideOut::Ignored);
    }

    #[test]
    fn a_lost_finger_does_not_block_the_handle() {
        let t = Instant::now();
        let mut s = slide();
        s.event(Down, 1, 700.0, 300.0, t);
        assert_eq!(s.event(Down, 2, 100.0, 600.0, at(t, 9_000)), SlideOut::Show);
        s.event(Up, 2, 100.0, 600.0, at(t, 9_100));
        assert_eq!(s.event(Down, 3, 100.0, 600.0, at(t, 11_000)), SlideOut::Moved(0.0));
    }
}
