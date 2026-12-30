//! The sleep timer and "Stop after this" (rules: `media_rules::sleep`). "End of this episode" in
//! the menu and "Stop after this" on Up Next are one switch, kept by the queue.
//!
//! A timer stays for the next video and is gone when the player closes; nothing is stored.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::{Duration, Instant};

use jellyfin_api::models::BaseItemKind;
use media_rules::sleep::{self as rules, Sleep, SleepStep};

use super::desk::Desk;
use super::snapshot::Row;
use crate::video::core::Task;
use crate::video::manager::NowPlaying;

const TICK: Duration = Duration::from_millis(500);
/// How long the sound fades before the pause.
const FADE: Duration = Duration::from_secs(3);

#[derive(Default)]
pub struct State {
    /// `Off` or `At`: the end of the episode is the queue's.
    at: Cell<Sleep>,
    /// The minutes chosen in the menu, for its check mark ("Not yet" changes the time).
    chosen: Cell<Option<u32>>,
    timer: RefCell<Option<Task>>,
    /// The sound is going down for the pause.
    fading: Cell<bool>,
}

impl Desk {
    pub fn sleep_now(&self) -> Sleep {
        if self.ctx.playback.stops_after_current() { Sleep::EndOfEpisode } else { self.sleep.at.get() }
    }

    pub fn set_sleep(self: &Rc<Self>, sleep: Sleep, chosen: Option<u32>) {
        self.ctx.playback.set_stop_after_current(sleep == Sleep::EndOfEpisode);
        let at = if matches!(sleep, Sleep::At(_)) { sleep } else { Sleep::Off };
        self.sleep.at.set(at);
        self.sleep.chosen.set(chosen);
        // (The timer may be the one that runs right now: it ends after this.)
        *self.sleep.timer.borrow_mut() = matches!(at, Sleep::At(_)).then(|| self.every(TICK, |d| d.sleep_tick()));
        self.stop_after_changed();
        self.refresh_queue();
        self.sleep_tick();
    }

    /// "Not yet".
    pub fn sleep_not_yet(self: &Rc<Self>) {
        self.set_sleep(self.sleep.at.get().not_yet(Instant::now()), None);
    }

    fn sleep_tick(self: &Rc<Self>) {
        let pb = &self.ctx.playback;
        let paused = self.now().is_none_or(|n| n.paused);
        // The end of the episode comes first when both are set (Up Next while a time runs).
        let step = if pb.stops_after_current() { SleepStep::None } else { rules::tick(&self.sleep.at.get(), Instant::now()) };
        let warn = match step {
            SleepStep::Warn(secs) if !paused => Some(secs),
            _ => None,
        };
        let note = warn.map(|s| (self.tr_args("SleepPausingIn", &[&format!("{}:{:02}", s / 60, s % 60)]), self.tr("SleepNotYet")));
        self.show(|s| s.sleep = note);
        if step != SleepStep::FadeAndPause {
            return;
        }
        if self.shown(|s| s.cover.is_some()) || pb.is_starting() || pb.is_resetting() || pb.last_failure().is_some() || self.sleep.fading.get() {
            // The next video is on its way: it is paused as soon as it plays.
            return;
        }
        if paused {
            // By hand: nothing to do.
            self.set_sleep(Sleep::Off, None);
            return;
        }
        log::info!("sleep timer: pause");
        self.sleep.fading.set(true);
        let (at, me) = (self.sleep.at.get(), self.me.clone());
        pb.fade_and_pause(FADE, move |paused| {
            let Some(d) = me.upgrade() else { return };
            d.sleep.fading.set(false);
            // The video can end before the sound is down: then the next one is paused, by the next
            // tick. And something else can be set by now.
            if paused && d.sleep.at.get() == at {
                d.set_sleep(Sleep::Off, None);
            }
        });
    }

    pub(super) fn sleep_rows(&self, n: &NowPlaying) -> Vec<Row> {
        let menu = Menu {
            now: self.sleep_now(),
            chosen: self.sleep.chosen.get(),
            episode: n.item.r#type == Some(BaseItemKind::Episode),
            has_end: !n.is_live(),
        };
        rows(&menu, Instant::now(), &|k, a| if a.is_empty() { self.tr(k) } else { self.tr_args(k, a) })
    }

    pub(super) fn sleep_chosen(self: &Rc<Self>, value: &str) {
        match value {
            "off" => self.set_sleep(Sleep::Off, None),
            "end" => self.set_sleep(Sleep::EndOfEpisode, None),
            _ => {
                if let Ok(minutes) = value.parse() {
                    self.set_sleep(Sleep::after(minutes, Instant::now()), Some(minutes));
                }
            }
        }
    }
}

/// What the menu is made for.
struct Menu {
    now: Sleep,
    chosen: Option<u32>,
    episode: bool,
    /// A broadcast has no end to wait for.
    has_end: bool,
}

fn rows(m: &Menu, now: Instant, tr: &dyn Fn(&str, &[&str]) -> String) -> Vec<Row> {
    let end = tr(if m.episode { "SleepEndOfEpisode" } else { "SleepEndOfVideo" }, &[]);
    let aside = match m.now {
        Sleep::Off => tr("Off", &[]),
        Sleep::EndOfEpisode => end.clone(),
        Sleep::At(_) => tr("ValueMinutes", &[&m.now.minutes_left(now).unwrap_or(0).to_string()]),
    };
    let mut v = vec![Row::group("sleep", tr("SleepTimer", &[]), "timer", aside), Row::choice("sleep", "off", tr("Off", &[]), m.now == Sleep::Off)];
    if m.has_end {
        v.push(Row::choice("sleep", "end", end, m.now == Sleep::EndOfEpisode));
    }
    for min in rules::MINUTES {
        let name = if min == 60 { tr("SleepOneHour", &[]) } else { tr("SleepMinutes", &[&min.to_string()]) };
        v.push(Row::choice("sleep", &min.to_string(), name, matches!(m.now, Sleep::At(_)) && m.chosen == Some(min)));
    }
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tr(k: &str, args: &[&str]) -> String {
        args.iter().enumerate().fold(crate::text::english(k), |s, (i, a)| s.replace(&format!("{{{i}}}"), a))
    }

    fn names(m: &Menu, now: Instant) -> Vec<String> {
        rows(m, now, &tr).iter().map(|i| if i.aside.is_empty() { i.name.clone() } else { format!("{} | {}", i.name, i.aside) }).collect()
    }

    fn chosen(rows: &[Row]) -> Vec<&str> {
        rows.iter().filter(|r| r.chosen).map(|r| r.id.as_str()).collect()
    }

    #[test]
    fn the_menu() {
        let now = Instant::now();
        let mut m = Menu { now: Sleep::Off, chosen: None, episode: true, has_end: true };
        assert_eq!(names(&m, now), ["Sleep timer | Off", "Off", "End of this episode", "15 minutes", "30 minutes", "45 minutes", "1 hour"]);
        assert!(rows(&m, now, &tr)[1].chosen);
        m.now = Sleep::EndOfEpisode;
        m.episode = false;
        let r = rows(&m, now, &tr);
        assert_eq!((r[0].aside.as_str(), r[2].name.as_str()), ("End of this video", "End of this video"));
        assert_eq!(chosen(&r), ["sleep/end"]);
        m.has_end = false;
        assert!(rows(&m, now, &tr).iter().all(|i| i.id != "sleep/end"), "a broadcast does not end");
    }

    #[test]
    fn a_time_that_runs() {
        let now = Instant::now();
        let mut m = Menu { now: Sleep::after(30, now), chosen: Some(30), episode: true, has_end: true };
        let later = now + Duration::from_secs(7 * 60 + 5);
        let r = rows(&m, later, &tr);
        assert_eq!(r[0].aside, "23 min");
        assert_eq!(chosen(&r), ["sleep/30"]);
        // After "Not yet" it is no longer the time that was chosen.
        m.chosen = None;
        assert!(chosen(&rows(&m, later, &tr)).is_empty());
    }
}
