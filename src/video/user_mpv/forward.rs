//! Keys, mouse buttons and the wheel for the bindings of the user's `input.conf` and scripts.
//!
//! The interface asks on its own thread and never waits: which keys mpv wants was read before
//! ([`Forward::learn`]), and what goes to mpv is queued.

use mpv::{Mpv, Node};

use super::keys::{self, KeyMods};
use crate::settings::Shared;

/// A key as the interface has it.
#[derive(Debug, Clone, Copy)]
pub struct Key<'a> {
    /// See [`keys::from_name`].
    pub name: &'a str,
    pub mods: KeyMods,
    /// It is held down, and this is not the first press.
    pub repeat: bool,
    /// A control of the player has the keyboard: arrows, Enter and Space move and press it.
    pub control_focused: bool,
}

#[derive(Default)]
struct State {
    /// The key sequences of mpv's active bindings.
    bindings: Vec<Vec<String>>,
    /// Recent keys pressed in the player (sequence matching).
    history: Vec<String>,
    /// Keys forwarded with `keydown` and not released yet: `(name, mpv name, modifiers)`.
    down: Vec<(String, String, KeyMods)>,
    /// Scroll deltas not yet making a whole wheel step.
    wheel: keys::WheelAccumulator,
}

pub struct Forward {
    mpv: Mpv,
    state: Shared<State>,
}

impl Forward {
    pub fn new(mpv: Mpv) -> Self {
        Self { mpv, state: Shared::new(State::default()) }
    }

    /// The key sequences of mpv's active bindings (`input-bindings` with priority ≥ 0; mpv's
    /// built-in bindings are not loaded because the app sets `input-builtin-bindings=no`).
    pub fn learn(&self, input_bindings: &Node) {
        let Node::Array(list) = input_bindings else { return };
        self.state.lock().bindings = list
            .iter()
            .filter(|b| b.get("priority").and_then(Node::as_i64).unwrap_or(-1) >= 0)
            .filter_map(|b| b.get("key").and_then(Node::as_str))
            .map(keys::split_sequence)
            .collect();
    }

    /// A key went down in the player. True when a binding of the user took it: the app's own
    /// shortcut must not run.
    pub fn pressed(&self, key: Key) -> bool {
        let Some(name) = keys::from_name(key.name, key.mods) else { return false };
        if key.control_focused && is_navigation_key(&name) {
            return false;
        }
        let mut s = self.state.lock();
        let wanted = keys::wanted_by_mpv(&s.bindings, &s.history, &name);
        if !key.repeat {
            s.history.push(name.clone());
            if s.history.len() > 4 {
                s.history.remove(0);
            }
        }
        // (mpv repeats held keys itself, from `keydown` to `keyup`.)
        if wanted && !key.repeat {
            log::debug!("player key {name} goes to an mpv binding");
            self.send(&["keydown", &name]);
            s.down.push((key.name.to_owned(), name, key.mods));
        }
        wanted
    }

    /// A key went up, whatever the screen shows now. True when it was forwarded.
    pub fn released(&self, name: &str, mods: KeyMods) -> bool {
        let mut s = self.state.lock();
        let Some(i) = released_entry(&s.down, name, mods) else { return false };
        let (_, key, _) = s.down.remove(i);
        self.send(&["keyup", &key]);
        true
    }

    /// Every forwarded key goes up (the player went away mid-press).
    pub fn release_all(&self) {
        if !std::mem::take(&mut self.state.lock().down).is_empty() {
            self.send(&["keyup"]);
        }
    }

    /// A mouse button on the video. True when a binding took it.
    pub fn mouse(&self, button: keys::Mouse, double: bool, mods: KeyMods) -> bool {
        let name = keys::mouse_button(button, double, mods);
        let wanted = keys::wanted_by_mpv(&self.state.lock().bindings, &[], &name);
        if wanted {
            self.send(&["keypress", &name]);
        }
        wanted
    }

    /// Scroll on the video in pixels (`dy > 0` = up): whole wheel steps go to a binding of that
    /// direction. True when a binding takes this direction (also while the deltas have not made a
    /// step yet, so the app's own wheel action does not run).
    pub fn wheel(&self, dx: f32, dy: f32, mods: KeyMods) -> bool {
        let Some(direction) = keys::wheel(dx, dy, mods) else { return false };
        let mut s = self.state.lock();
        if !keys::wanted_by_mpv(&s.bindings, &[], &direction) {
            return false;
        }
        for step in s.wheel.feed(dx, dy) {
            self.send(&["keypress", &keys::with_modifiers(mods, step)]);
        }
        true
    }

    fn send(&self, command: &[&str]) {
        let _ = self.mpv.command_async(0, command);
    }
}

/// Keys a focused control uses to move and activate (they stay with the control).
fn is_navigation_key(name: &str) -> bool {
    matches!(
        name,
        "UP" | "DOWN" | "LEFT" | "RIGHT" | "ENTER" | "KP_ENTER" | "SPACE" | "TAB" | "Shift+TAB" | "ESC" | "HOME" | "END" | "PGUP" | "PGDWN"
    )
}

/// The `down` entry a key release belongs to. The release can differ from the press: it may follow
/// the modifiers at release time, so Shift+A released after Shift arrives as `a` and Shift+1 (`!`)
/// as `1`. Of a sign Linux does not say that Shift was down, so each may have been typed with it;
/// but not on a key that types a plain letter.
fn released_entry(down: &[(String, String, KeyMods)], name: &str, m: KeyMods) -> Option<usize> {
    let one = |t: &str| t.chars().count() == 1;
    let sign = |t: &str| t.to_lowercase() == t.to_uppercase();
    let letter = name.chars().all(|c| c.is_ascii_alphabetic());
    down.iter()
        .rposition(|(t, _, _)| t == name)
        .or_else(|| down.iter().rposition(|(t, _, _)| t.to_lowercase() == name.to_lowercase()))
        // A printable key pressed with Shift, released after Shift.
        .or_else(|| (one(name) && !m.shift).then(|| down.iter().rposition(|(t, _, dm)| one(t) && (dm.shift || sign(t) && !letter))).flatten())
}

#[cfg(test)]
mod tests {
    use super::*;

    const NONE: KeyMods = KeyMods { shift: false, ctrl: false, alt: false, meta: false };

    #[test]
    fn key_releases_find_their_press() {
        let shift = KeyMods { shift: true, ..NONE };
        let entry = |n: &str, key: &str, m| (n.to_string(), key.to_string(), m);
        let down = vec![entry("right", "RIGHT", NONE), entry("A", "A", shift), entry("!", "!", shift)];
        assert_eq!(released_entry(&down, "right", NONE), Some(0));
        // Shift released first: the release arrives as the unshifted character.
        assert_eq!(released_entry(&down, "a", NONE), Some(1));
        assert_eq!(released_entry(&down, "1", NONE), Some(2));
        assert_eq!(released_entry(&down[..1], "x", NONE), None);
        // As Linux has them: a sign comes without its Shift.
        for (sign, key) in [("!", "1"), ("}", "]"), ("?", "/"), ("2", "é")] {
            let down = [entry("right", "RIGHT", NONE), entry(sign, sign, NONE), entry("x", "x", NONE)];
            assert_eq!(released_entry(&down, sign, NONE), Some(1));
            assert_eq!(released_entry(&down, key, NONE), Some(1), "{sign}");
            assert_eq!(released_entry(&down[2..], key, NONE), None, "a letter is no sign");
        }
        // Another key is tapped while that of a sign is held.
        let down = [entry(".", ".", NONE)];
        assert_eq!(released_entry(&down, "m", NONE), None);
        assert!(is_navigation_key("DOWN") && !is_navigation_key("Ctrl+DOWN") && !is_navigation_key("q"));
    }
}
