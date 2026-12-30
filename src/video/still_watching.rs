//! "Are you still watching?" (PLAY-160, PREF-116, `plugins/stillWatching/plugin.ts`): asked before an
//! episode when a number of them ran by themselves. The interface tells of input with
//! [`Player::touched`](super::player::Player::touched).

use std::collections::HashSet;
use std::time::{Duration, Instant};

/// The setting's values with their episodes and minutes.
pub const OPTIONS: [(&str, u32, u32); 5] = [("disabled", 0, 0), ("short", 2, 60), ("default", 3, 90), ("long", 5, 150), ("veryLong", 8, 240)];

/// Episodes and time after which it is asked.
pub fn still_watching_limits(option: &str) -> Option<(usize, Duration)> {
    OPTIONS
        .iter()
        .find(|(v, _, _)| *v == option && *v != "disabled")
        .map(|(_, count, minutes)| (*count as usize, Duration::from_secs(u64::from(*minutes) * 60)))
}

/// Is told of every item that is about to play. When [`StillWatching::intercept`] says so the user
/// is asked (`ConfirmStillWatching`): on `ContinueWatching` comes [`StillWatching::confirmed`], on
/// `StopWatching` it stops.
#[derive(Debug, Default)]
pub struct StillWatching {
    session_start: Option<Instant>,
    played: HashSet<String>,
}

impl StillWatching {
    fn reset(&mut self, now: Instant) {
        self.session_start = Some(now);
        self.played.clear();
    }

    /// As if it had begun then.
    #[cfg(test)]
    pub fn began(&mut self, at: Instant) {
        self.session_start = Some(at);
    }

    /// `is_first_item` resets the session. `idle` is the input idle time.
    pub fn intercept(
        &mut self,
        now: Instant,
        option: &str,
        is_first_item: bool,
        is_episode: bool,
        item_id: &str,
        idle: Duration,
    ) -> bool {
        if is_first_item {
            self.reset(now);
        }
        let Some((count, duration)) = still_watching_limits(option) else { return false };
        if !is_episode || item_id.is_empty() {
            return false;
        }
        let session = self.session_start.map(|s| now.saturating_duration_since(s)).unwrap_or_default();
        if session >= duration && (idle >= duration || self.played.len() >= count) {
            return true;
        }
        self.played.insert(item_id.to_owned());
        false
    }

    /// The user confirmed: restart the session with this item.
    pub fn confirmed(&mut self, now: Instant, item_id: &str) {
        self.reset(now);
        self.played.insert(item_id.to_owned());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn still_watching_follows_plugin_rules() {
        let t0 = Instant::now();
        let mut sw = StillWatching::default();
        let min = |m: u64| Duration::from_secs(m * 60);
        // Disabled never prompts.
        assert!(!sw.intercept(t0, "disabled", true, true, "a", min(500)));
        // short = 2 episodes or 60 minutes.
        assert!(!sw.intercept(t0, "short", true, true, "e1", Duration::ZERO));
        assert!(!sw.intercept(t0 + min(30), "short", false, true, "e2", Duration::ZERO));
        // Session long enough and two episodes played → prompt.
        assert!(sw.intercept(t0 + min(61), "short", false, true, "e3", Duration::ZERO));
        sw.confirmed(t0 + min(61), "e3");
        assert!(!sw.intercept(t0 + min(70), "short", false, true, "e4", Duration::ZERO));
        // Movies are ignored.
        assert!(!sw.intercept(t0 + min(200), "short", false, false, "m", min(200)));
        // Idle long enough with a long session prompts even with one episode.
        let mut sw = StillWatching::default();
        assert!(!sw.intercept(t0, "default", true, true, "x", Duration::ZERO));
        assert!(sw.intercept(t0 + min(91), "default", false, true, "y", min(91)));
        assert_eq!(still_watching_limits("veryLong"), Some((8, min(240))));
    }
}
