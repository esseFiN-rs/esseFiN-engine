//! What a group agrees on: one clock, which of its commands run here, and how this player comes
//! back into step.

use std::collections::VecDeque;
use std::time::Duration;

use super::model::{Command, CommandKind};

/// The server's clock as this computer knows it. Everybody in a group follows it, so that a computer
/// whose own clock is wrong still plays in step.
///
/// Of the last eight measurements the one with the shortest round trip counts: it has the least
/// room for the way there and the way back to differ.
#[derive(Debug, Default)]
pub struct Clock {
    /// What the server is ahead, and how long the way there and back took.
    measured: VecDeque<(i64, i64)>,
}

impl Clock {
    const KEPT: usize = 8;
    /// Clocks run apart a little by themselves.
    const SLACK: i64 = 50;

    fn best(&self) -> Option<(i64, i64)> {
        self.measured.iter().copied().min_by_key(|(_, way)| *way)
    }

    pub fn is_ready(&self) -> bool {
        !self.measured.is_empty()
    }

    /// How long a message takes one way.
    pub fn ping_ms(&self) -> i64 {
        self.best().map_or(0, |(_, way)| way / 2)
    }

    /// A question sent at `sent` and answered at `received` by this computer's clock, which the
    /// server got and answered at these times of its own.
    pub fn add(&mut self, sent: i64, server_received: i64, server_sent: i64, received: i64) {
        let ahead = ((server_received - sent) + (server_sent - received)) / 2;
        let way = (received - sent) - (server_sent - server_received);
        // One that cannot be right beside this one is from before a clock was set, or before this
        // computer slept.
        self.measured.retain(|(a, w)| (a - ahead).abs() <= (w + way) / 2 + Self::SLACK);
        self.measured.push_back((ahead, way));
        if self.measured.len() > Self::KEPT {
            self.measured.pop_front();
        }
    }

    pub fn to_server(&self, local: i64) -> i64 {
        local + self.best().map_or(0, |(ahead, _)| ahead)
    }

    pub fn to_local(&self, server: i64) -> i64 {
        server - self.best().map_or(0, |(ahead, _)| ahead)
    }
}

/// What brings a player back into step.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Fix {
    None,
    /// So fast for so long, then as before.
    Speed { factor: f64, for_ms: u64 },
    Seek { to_ms: i64 },
}

const IN_STEP: i64 = 60;
const BY_SPEED: i64 = 1000;
const WITHOUT_SPEED: i64 = 400;
const BETWEEN_SEEKS: Duration = Duration::from_secs(5);
const CHANGE: f64 = 0.05;

/// A little is made up with a change of speed nobody hears, much with a seek. Seeks are kept apart,
/// or a player that is slow to seek would go on seeking. `speed_works`: not where the sound goes out
/// untouched.
pub fn fix(expected_ms: i64, actual_ms: i64, last_seek_ago: Duration, speed_works: bool) -> Fix {
    let behind = expected_ms - actual_ms;
    let off = behind.abs();
    if speed_works && off < IN_STEP || !speed_works && off < WITHOUT_SPEED {
        Fix::None
    } else if speed_works && off <= BY_SPEED {
        let factor = if behind > 0 { 1. + CHANGE } else { 1. - CHANGE };
        Fix::Speed { factor, for_ms: (off as f64 / CHANGE).round() as u64 }
    } else if last_seek_ago < BETWEEN_SEEKS {
        Fix::None
    } else {
        Fix::Seek { to_ms: expected_ms }
    }
}

/// Whether a command runs here. Not when it is from before this player joined, for another entry than
/// the one that plays, or the last one sent again. A stop is for whatever plays.
pub fn accepts(command: &Command, last: Option<&Command>, joined_at: i64, playing: Option<&str>) -> bool {
    if command.sent_ms < joined_at {
        return false;
    }
    if command.kind != CommandKind::Stop && playing != Some(command.entry.as_str()) {
        return false;
    }
    last.is_none_or(|last| !command.is_same(last))
}

/// Where the group is at this moment of the server's clock, when that was its last command.
pub fn position_at(command: &Command, server_now: i64) -> i64 {
    match command.kind {
        CommandKind::Play => command.position_ms + (server_now - command.at_ms).max(0),
        _ => command.position_ms,
    }
}

/// How long after "play" the video moves, learned from the starts it makes: the group's start is made
/// that much earlier. Computers differ, but each is steady.
#[derive(Debug, Default)]
pub struct StartDelay {
    measured: VecDeque<i64>,
}

impl StartDelay {
    const KEPT: usize = 5;
    /// mpv, before anything is measured.
    const ASSUMED: i64 = 60;
    const MOST: i64 = 1000;

    /// The middle one of the last five.
    pub fn ms(&self) -> i64 {
        let mut all: Vec<i64> = self.measured.iter().copied().collect();
        all.sort_unstable();
        all.get(all.len() / 2).copied().unwrap_or(Self::ASSUMED)
    }

    pub fn add(&mut self, ms: i64) {
        self.measured.push_back(ms.clamp(0, Self::MOST));
        if self.measured.len() > Self::KEPT {
            self.measured.pop_front();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A question that took so long, the same there as back, to a server so far ahead.
    fn measure(clock: &mut Clock, ahead: i64, way: i64) {
        clock.add(10_000, 10_000 + ahead + way / 2, 10_000 + ahead + way / 2, 10_000 + way);
    }

    #[test]
    fn the_clock_comes_from_the_four_times_of_a_question() {
        let mut clock = Clock::default();
        assert!(!clock.is_ready());
        clock.add(1_000, 61_050, 61_060, 1_110);
        assert_eq!((clock.is_ready(), clock.to_server(0), clock.ping_ms()), (true, 60_000, 50));
    }

    #[test]
    fn the_shortest_way_of_the_last_eight_counts() {
        let mut clock = Clock::default();
        measure(&mut clock, 500, 20);
        (0..7).for_each(|_| measure(&mut clock, 540, 100));
        assert_eq!(clock.to_server(0), 500);
        measure(&mut clock, 540, 100);
        assert_eq!(clock.to_server(0), 540);
    }

    /// Its clock stands still while a computer sleeps.
    #[test]
    fn after_a_sleep_the_old_measurements_are_worth_nothing() {
        let mut clock = Clock::default();
        measure(&mut clock, 500, 20);
        measure(&mut clock, 30_500, 100);
        assert_eq!(clock.to_server(0), 30_500);
    }

    #[test]
    fn a_computer_ten_minutes_behind_still_agrees() {
        let mut clock = Clock::default();
        measure(&mut clock, 600_000, 20);
        assert_eq!((clock.to_local(1_600_000), clock.to_server(1_000_000)), (1_000_000, 1_600_000));
    }

    const LONG_AGO: Duration = Duration::from_secs(60);

    fn behind(ms: i64) -> Fix {
        fix(10_000, 10_000 - ms, LONG_AGO, true)
    }

    #[test]
    fn a_little_is_made_up_with_speed() {
        assert_eq!((behind(50), behind(-59)), (Fix::None, Fix::None));
        assert_eq!(behind(60), Fix::Speed { factor: 1.05, for_ms: 1_200 });
        assert_eq!(behind(-500), Fix::Speed { factor: 0.95, for_ms: 10_000 });
        assert_eq!(behind(1_000), Fix::Speed { factor: 1.05, for_ms: 20_000 });
    }

    #[test]
    fn much_is_a_seek_but_not_two_in_five_seconds() {
        assert_eq!((behind(2_000), behind(-1_001)), (Fix::Seek { to_ms: 10_000 }, Fix::Seek { to_ms: 10_000 }));
        assert_eq!(fix(10_000, 8_000, Duration::from_millis(4_999), true), Fix::None);
        assert_eq!(fix(10_000, 8_000, Duration::from_millis(5_000), true), Fix::Seek { to_ms: 10_000 });
    }

    #[test]
    fn without_speed_only_a_seek_is_left() {
        assert_eq!(fix(10_000, 9_700, LONG_AGO, false), Fix::None);
        assert_eq!(fix(10_000, 9_550, LONG_AGO, false), Fix::Seek { to_ms: 10_000 });
    }

    fn command(kind: CommandKind) -> Command {
        Command { kind, at_ms: 10_000, position_ms: 5_000, entry: "item".into(), sent_ms: 500 }
    }

    #[test]
    fn a_new_command_for_what_plays_runs() {
        let (play, pause) = (command(CommandKind::Play), command(CommandKind::Pause));
        assert!(accepts(&play, None, 0, Some("item")) && accepts(&play, Some(&pause), 0, Some("item")));
        // From before it joined; for another one, which only a stop is not.
        assert!(!accepts(&play, None, 501, Some("item")) && accepts(&play, None, 500, Some("item")));
        assert!(!accepts(&play, None, 0, Some("other")) && !accepts(&play, None, 0, None));
        assert!(accepts(&command(CommandKind::Stop), None, 0, Some("other")));
    }

    #[test]
    fn the_same_command_again_does_not_run() {
        let play = command(CommandKind::Play);
        let again = Command { sent_ms: 900, ..play.clone() };
        assert!(!accepts(&again, Some(&play), 0, Some("item")));
        assert!(accepts(&Command { at_ms: 10_001, ..again }, Some(&play), 0, Some("item")));
    }

    #[test]
    fn a_playing_group_moves_on_from_its_moment() {
        let play = command(CommandKind::Play);
        assert_eq!((position_at(&play, 12_000), position_at(&play, 9_000)), (7_000, 5_000));
        for kind in [CommandKind::Pause, CommandKind::Seek, CommandKind::Stop] {
            assert_eq!(position_at(&command(kind), 12_000), 5_000, "{kind:?}");
        }
    }

    #[test]
    fn the_middle_one_of_the_last_five_starts_counts() {
        let mut delay = StartDelay::default();
        assert_eq!(delay.ms(), 60);
        [270, 1_400, 260].into_iter().for_each(|ms| delay.add(ms));
        assert_eq!(delay.ms(), 270);
        (0..5).for_each(|_| delay.add(-40));
        assert_eq!(delay.ms(), 0);
        (0..3).for_each(|_| delay.add(9_000));
        assert_eq!(delay.ms(), 1_000);
    }
}
