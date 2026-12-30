//! What to offer after a video stopped with an error, and which "ends" are none
//! (docs/superpowers/specs/2026-12-26-ui-audit.md, item 17).

use std::time::{Duration, Instant};

/// Two failures within this time: the player no longer goes on by itself.
pub const AGAIN_WITHIN: Duration = Duration::from_secs(60);
/// An end this close to the real one is the end (lengths are often a little wrong).
const NEAR_END: f64 = 30.0;

/// How the server answered after the failure.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Server {
    /// No connection, or none in time.
    Silent,
    Answers,
}

/// What went wrong, as far as it changes the offer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cause {
    /// The file came, but it can't be played (an unknown format, no picture).
    File,
    /// Nothing came: the server refused or the address could not be opened.
    Unopened,
    /// It broke off while it played.
    Broken,
    /// It "ended" long before its end ([`cut_short`]).
    Cut,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Offer {
    /// "Waiting for the server…": it goes on by itself when the server answers.
    Wait,
    /// "This file can't be played directly. Let the server convert it?"
    Convert,
    /// "Try again" only.
    Again,
    /// Go on without asking.
    GoOn,
}

/// What to do about it. `repeated`: the second failure within a minute. `convertible`: the server
/// may convert the file and was not asked to yet.
pub fn offer(server: Server, cause: Cause, repeated: bool, convertible: bool) -> Offer {
    match (server, cause) {
        (Server::Silent, _) if !repeated => Offer::Wait,
        (Server::Answers, Cause::File) if convertible => Offer::Convert,
        // Perhaps only the server can open it.
        (Server::Answers, Cause::Unopened) if convertible && repeated => Offer::Convert,
        (Server::Answers, Cause::Cut) if !repeated => Offer::GoOn,
        _ => Offer::Again,
    }
}

/// The last failures of this app run.
#[derive(Clone, Copy, Debug, Default)]
pub struct Failures {
    last: Option<Instant>,
}

impl Failures {
    /// Playback goes on by itself: an error soon after it is a second one, however long the wait was.
    pub fn went_on(&mut self, now: Instant) {
        self.last = Some(now);
    }

    /// Count one more. `true`: it is the second within a minute.
    pub fn count(&mut self, now: Instant) -> bool {
        let again = self.last.is_some_and(|t| now.saturating_duration_since(t) <= AGAIN_WITHIN);
        self.last = Some(now);
        again
    }
}

/// Whether a file that "ended" at `position` (seconds) was cut off: the connection broke, which mpv
/// reports like an end. Unknown lengths and live streams are never cut off.
pub fn cut_short(position: f64, duration: f64, live: bool) -> bool {
    !live && position.is_finite() && duration.is_finite() && duration > 0.0 && position < duration - NEAR_END.max(duration * 0.01)
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL: [Cause; 4] = [Cause::File, Cause::Unopened, Cause::Broken, Cause::Cut];

    #[test]
    fn a_silent_server_is_waited_for_once() {
        for cause in ALL {
            assert_eq!(offer(Server::Silent, cause, false, true), Offer::Wait);
            assert_eq!(offer(Server::Silent, cause, true, true), Offer::Again);
        }
    }

    #[test]
    fn converting_is_offered_for_files_that_do_not_play() {
        let answers = |cause, repeated, convertible| offer(Server::Answers, cause, repeated, convertible);
        assert_eq!(answers(Cause::File, false, true), Offer::Convert);
        assert_eq!(answers(Cause::File, false, false), Offer::Again);
        assert_eq!(answers(Cause::Unopened, false, true), Offer::Again, "the server may have been busy");
        assert_eq!(answers(Cause::Unopened, true, true), Offer::Convert);
        assert_eq!(answers(Cause::Broken, true, true), Offer::Again, "it did play");
        assert_eq!(answers(Cause::Cut, false, true), Offer::GoOn);
        assert_eq!(answers(Cause::Cut, true, true), Offer::Again);
    }

    #[test]
    fn two_failures_in_a_minute() {
        let t = Instant::now();
        let s = Duration::from_secs;
        let mut f = Failures::default();
        assert!(!f.count(t));
        assert!(f.count(t + s(59)));
        assert!(f.count(t + s(119)), "counted from the last one");
        assert!(!f.count(t + s(180)));
        // The server came back after ten minutes, and it breaks at once.
        f.went_on(t + s(780));
        assert!(f.count(t + s(785)));
    }

    #[test]
    fn ends_that_are_none() {
        assert!(cut_short(600.0, 1440.0, false));
        assert!(cut_short(0.0, 1440.0, false));
        assert!(!cut_short(1439.0, 1440.0, false));
        assert!(!cut_short(1412.0, 1440.0, false), "lengths are often a little wrong");
        assert!(!cut_short(7150.0, 7200.0, false), "more so in long films");
        assert!(!cut_short(600.0, 1440.0, true));
        assert!(!cut_short(600.0, 0.0, false));
        assert!(!cut_short(f64::NAN, 1440.0, false));
        assert!(!cut_short(5.0, 20.0, false), "a clip shorter than the margin");
    }
}
