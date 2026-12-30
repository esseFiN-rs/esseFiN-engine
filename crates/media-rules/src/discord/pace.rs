//! When something is sent. Discord takes five changes in twenty seconds; what comes on top of that
//! may be lost, so Kurara waits until a state stands, and never uses the fifth for anything but
//! removing. Pure: the clock is handed in (milliseconds from any point).

use std::collections::VecDeque;
use std::sync::{Arc, Mutex, PoisonError};

use super::activity::Activity;

/// Something new has to stand for so long, a pause for less.
const STANDS_MS: u64 = 2000;
const PAUSE_STANDS_MS: u64 = 1000;
/// Between two changes.
const APART_MS: u64 = 5000;
const WINDOW_MS: u64 = 20_000;
const MOST: usize = 5;
/// After several changes in this time, the last one is sent again later.
const BUSY_MS: u64 = 15_000;
const AGAIN_MS: u64 = 16_000;

#[derive(Clone, Debug, PartialEq)]
pub enum Step {
    /// Until then, or until there is another wish.
    Wait(Option<u64>),
    Show(Box<Activity>),
    Clear,
    /// All five are used up, and something has to go now: it goes with the connection.
    HangUp,
}

/// When something was sent. Every connection of the program uses the same one: the limit does not
/// begin anew because the feature was switched off and on.
#[derive(Clone, Debug, Default)]
pub struct Sent(Arc<Mutex<VecDeque<u64>>>);

impl Sent {
    fn with<R>(&self, f: impl FnOnce(&mut VecDeque<u64>) -> R) -> R {
        f(&mut self.0.lock().unwrap_or_else(PoisonError::into_inner))
    }

    fn push(&self, now: u64) {
        self.with(|s| s.push_back(now));
    }

    fn last(&self) -> Option<u64> {
        self.with(|s| s.back().copied())
    }
}

#[derive(Debug, Default)]
pub struct Pace {
    wish: Option<Activity>,
    since: u64,
    shown: Option<Activity>,
    sent: Sent,
    again: Option<u64>,
}

impl Pace {
    /// A new connection after others: `sent` is theirs too, and so is the clock.
    pub fn after(sent: Sent) -> Self {
        Self { sent, ..Default::default() }
    }

    /// What should be shown from now on.
    pub fn wish(&mut self, now: u64, wish: Option<Activity>) {
        let same = match (&self.wish, &wish) {
            (Some(a), Some(b)) => a.same(b),
            (a, b) => a.is_none() && b.is_none(),
        };
        if !same {
            self.since = now;
        }
        self.wish = wish;
    }

    /// A new connection, or the one before is gone: nothing of ours is there.
    pub fn connected(&mut self) {
        self.shown = None;
        self.again = None;
    }

    pub fn is_empty(&self) -> bool {
        self.wish.is_none() && self.shown.is_none()
    }

    /// Something was sent that this did not ask for.
    pub fn count(&mut self, now: u64) {
        self.sent.push(now);
    }

    fn sending(&mut self, now: u64) {
        let busy = self.sent.last().is_some_and(|t| now < t + BUSY_MS);
        self.again = busy.then_some(now + AGAIN_MS);
        self.sent.push(now);
    }

    /// What to do now. Whoever asks does it.
    pub fn step(&mut self, now: u64) -> Step {
        // The fifth is for removing.
        let (count, free) = self.sent.with(|sent| {
            sent.retain(|t| t + WINDOW_MS > now);
            (sent.len(), sent.len().checked_sub(MOST - 1).map_or(now, |i| sent[i] + WINDOW_MS))
        });
        let Some(wish) = &self.wish else {
            if self.shown.is_none() {
                return match self.again {
                    Some(t) if t <= now && count < MOST => {
                        self.again = None;
                        self.sent.push(now);
                        Step::Clear
                    }
                    t => Step::Wait(t.map(|t| t.max(now + 1))),
                };
            }
            self.shown = None;
            if count >= MOST {
                self.again = None;
                return Step::HangUp;
            }
            self.sending(now);
            return Step::Clear;
        };
        let due = if self.shown.as_ref().is_some_and(|s| s.same(wish)) {
            let Some(again) = self.again else { return Step::Wait(None) };
            again.max(free)
        } else {
            let stands = self.since + if wish.paused { PAUSE_STANDS_MS } else { STANDS_MS };
            stands.max(free).max(self.sent.last().map_or(0, |t| t + APART_MS))
        };
        if now < due {
            return Step::Wait(Some(due));
        }
        let wish = wish.clone();
        self.shown = Some(wish.clone());
        self.sending(now);
        Step::Show(Box::new(wish))
    }
}

/// "43%", at most once a minute: every change of it is a message.
#[derive(Debug, Default)]
pub struct Progress {
    said: Option<(u64, u8)>,
}

impl Progress {
    pub fn at(&mut self, now_ms: u64, position: f64, length: Option<f64>) -> Option<u8> {
        let length = length.filter(|l| *l > 0.0)?;
        let percent = (position / length * 100.0).clamp(0.0, 100.0) as u8;
        match self.said {
            Some((at, p)) if now_ms < at + 60_000 => Some(p),
            _ => {
                self.said = Some((now_ms, percent));
                Some(percent)
            }
        }
    }

    /// Another item.
    pub fn reset(&mut self) {
        self.said = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::discord::facts::{Facts, Kind};
    use crate::discord::settings::Look;

    fn card(title: &str, end: u64, paused: bool) -> Activity {
        let f = Facts { title: title.into(), length: Some(100.0), paused, ..Facts::new(Kind::Music) };
        crate::discord::build(&f, &Look::default(), &[], &|k, _| k.into(), 1_000_000 + end)
    }

    /// Goes through the time in steps of 100 ms; (second, what was sent).
    fn run(pace: &mut Pace, from: u64, to: u64, mut wish: impl FnMut(u64) -> Option<Option<Activity>>) -> Vec<(u64, String)> {
        let mut log = Vec::new();
        for now in (from..to).step_by(100) {
            if let Some(w) = wish(now) {
                pace.wish(now, w);
            }
            loop {
                match pace.step(now) {
                    Step::Wait(t) => {
                        assert!(t.is_none_or(|t| t > now), "a wait that is over");
                        break;
                    }
                    Step::Show(a) => log.push((now, a.first.trim_matches(['“', '”']).to_owned())),
                    Step::Clear => log.push((now, "-".into())),
                    Step::HangUp => {
                        log.push((now, "hang up".into()));
                        pace.connected();
                    }
                }
            }
        }
        log
    }

    fn at(plan: &[(u64, Option<Activity>)]) -> impl FnMut(u64) -> Option<Option<Activity>> + '_ {
        |now| plan.iter().find(|(t, _)| *t == now).map(|(_, a)| a.clone())
    }

    #[test]
    fn something_new_has_to_stand() {
        let log = run(&mut Pace::default(), 0, 30_000, at(&[(0, Some(card("a", 0, false))), (1500, Some(card("b", 0, false)))]));
        assert_eq!(log, [(3500, "b".into())]);
        let log = run(&mut Pace::default(), 0, 30_000, at(&[(0, Some(card("a", 0, true)))]));
        assert_eq!(log, [(1000, "a".into())], "a pause is told sooner");
    }

    #[test]
    fn the_last_state_wins() {
        for every in [100, 500, 1000, 1900, 2000, 2500, 3000, 4000, 5000] {
            let mut p = Pace::default();
            let last = 60_000 / every * every;
            let log = run(&mut p, 0, 100_000, |now| (now <= last && now % every == 0).then(|| Some(card(&now.to_string(), 0, false))));
            assert_eq!(log.last().unwrap().1, last.to_string(), "{every}");
            for (i, w) in log.windows(MOST).enumerate() {
                assert!(w[MOST - 1].0 - w[0].0 >= WINDOW_MS, "{every}: five in twenty seconds at {i}");
            }
            assert!(log.windows(2).all(|w| w[1].0 - w[0].0 >= APART_MS), "{every}");
        }
    }

    #[test]
    fn removing_never_waits() {
        let mut p = Pace::default();
        let log = run(&mut p, 0, 60_000, at(&[(0, Some(card("a", 0, false))), (2500, None)]));
        assert_eq!(log[..2], [(2000, "a".into()), (2500, "-".into())]);
        assert_eq!(log[2..], [(18_500, "-".into())], "once more, in case it was dropped");
        // Busy all the time, and gone at any moment.
        for stop in (0..60_000).step_by(700) {
            let mut p = Pace::default();
            let log = run(&mut p, 0, stop + 100, |now| if now >= stop { Some(None) } else { (now % 2100 == 0).then(|| Some(card(&now.to_string(), 0, false))) });
            assert!(p.is_empty());
            if let Some((t, what)) = log.last() {
                assert!(*t == stop && what == "-", "{stop}: {log:?}");
            }
        }
    }

    #[test]
    fn when_all_five_are_used_up_the_connection_goes() {
        let mut p = Pace::default();
        // On and off again: every removal is one, too.
        let log = run(&mut p, 0, 20_000, |now| match now % 5000 {
            0 => Some(Some(card(&now.to_string(), 0, false))),
            2500 => Some(None),
            _ => None,
        });
        let kinds: Vec<&str> = log.iter().map(|(_, w)| if w.parse::<u64>().is_ok() { "x" } else { w }).collect();
        assert!(kinds.windows(2).all(|w| w[0] != "x" || w[1] != "x"), "{kinds:?}: whatever was shown was removed");
        for i in 0..5 {
            p.count(20_000 + i);
        }
        p.shown = Some(card("a", 0, false));
        p.wish(20_100, None);
        assert_eq!(p.step(20_100), Step::HangUp);
        assert!(p.is_empty());
    }

    #[test]
    fn a_seek_counts_and_a_stall_does_not() {
        let plan = [(0, Some(card("a", 0, false))), (10_000, Some(card("a", 2900, false))), (20_000, Some(card("a", 30_000, false)))];
        let log = run(&mut Pace::default(), 0, 60_000, at(&plan));
        assert_eq!(log.iter().map(|l| l.0).collect::<Vec<_>>(), [2000, 22_000]);
        // Many small stalls add up to one change.
        let log = run(&mut Pace::default(), 0, 60_000, |now| now.is_multiple_of(1000).then(|| Some(card("a", now / 10, false))));
        assert_eq!(log.iter().map(|l| l.0).collect::<Vec<_>>(), [2000, 33_000], "a tenth of the time is lost");
    }

    #[test]
    fn after_much_coming_and_going_the_last_state_is_said_once_more() {
        let plan = [(0, Some(card("a", 0, false))), (6000, Some(card("b", 0, false)))];
        let log = run(&mut Pace::default(), 0, 100_000, at(&plan));
        assert_eq!(log, [(2000, "a".into()), (8000, "b".into()), (24_000, "b".into())]);
    }

    #[test]
    fn everything_anew_on_a_new_connection() {
        let mut p = Pace::default();
        let _ = run(&mut p, 0, 10_000, at(&[(0, Some(card("a", 0, false)))]));
        p.connected();
        assert_eq!(run(&mut p, 10_000, 20_000, |_| None), [(10_000, "a".into())]);
    }

    /// Off and on again: each time a connection of its own.
    #[test]
    fn a_new_connection_does_not_get_five_more() {
        let sent = Sent::default();
        let mut log = Vec::new();
        for i in 0..8u64 {
            let (mut p, from) = (Pace::after(sent.clone()), i * 2400);
            p.wish(from, Some(card("a", 0, false)));
            log.extend(run(&mut p, from, from + 2300, |_| None));
            p.wish(from + 2300, None);
            log.extend(run(&mut p, from + 2300, from + 2400, |_| None));
            assert!(p.is_empty(), "whatever was shown is gone");
        }
        let times: Vec<u64> = log.iter().filter(|(_, w)| w != "hang up").map(|(t, _)| *t).collect();
        assert!(times.windows(MOST + 1).all(|w| w[MOST] - w[0] >= WINDOW_MS), "{log:?}");
        // The last one, which stays, comes and is said once more.
        let mut p = Pace::after(sent);
        p.wish(19_200, Some(card("b", 0, false)));
        let end = run(&mut p, 19_200, 80_000, |_| None);
        assert_eq!(end.iter().map(|(_, w)| w.as_str()).collect::<Vec<_>>(), ["b", "b"], "{end:?}");
    }

    #[test]
    fn songs_of_three_seconds() {
        let log = run(&mut Pace::default(), 0, 61_000, |now| (now <= 60_000 && now % 3000 == 0).then(|| Some(card(&now.to_string(), 0, false))));
        let shown = log.iter().filter(|(t, _)| *t < 60_000).count();
        assert!((8..=12).contains(&shown), "{shown} of 20");
    }

    #[test]
    fn progress_moves_once_a_minute() {
        let mut p = Progress::default();
        assert_eq!(p.at(0, 43.0, Some(100.0)), Some(43));
        assert_eq!(p.at(59_999, 90.0, Some(100.0)), Some(43));
        assert_eq!(p.at(60_000, 90.0, Some(100.0)), Some(90));
        p.reset();
        assert_eq!(p.at(60_001, 5.0, Some(100.0)), Some(5));
        assert_eq!(p.at(60_001, 5.0, None), None);
    }
}
