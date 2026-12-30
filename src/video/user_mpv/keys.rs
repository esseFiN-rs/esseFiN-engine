//! mpv key names (input.rst "Key names"): conversion from the app's keys and from its
//! input-map (Qt) key names, normalisation, and the "does mpv want this key" check used to
//! forward keys to user bindings while the player is on screen.
//!
//! mpv writes modifiers in the order `Shift+Ctrl+Alt+Meta+`, names special keys in upper case
//! (`ENTER`, `PGDWN`, `KP5`, `MBTN_LEFT`) and keeps printable characters as typed: Shift is
//! already part of the character (`A`, `!`), so it is not written for them. `#` is `SHARP` and
//! space is `SPACE`.

const MODS: [&str; 4] = ["Shift", "Ctrl", "Alt", "Meta"];

/// Keyboard modifiers.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct KeyMods {
    pub shift: bool,
    pub ctrl: bool,
    pub alt: bool,
    pub meta: bool,
}

fn with_mods(m: KeyMods, base: &str) -> String {
    let mut s = String::new();
    for (on, name) in [(m.shift, "Shift"), (m.ctrl, "Ctrl"), (m.alt, "Alt"), (m.meta, "Meta")] {
        if on {
            s.push_str(name);
            s.push('+');
        }
    }
    s.push_str(base);
    s
}

/// A printable key: Shift is folded into the character.
fn printable(c: char, mut m: KeyMods) -> String {
    let c = if m.shift && c.is_lowercase() { c.to_uppercase().next().unwrap_or(c) } else { c };
    m.shift = false;
    let base = match c {
        '#' => "SHARP".to_owned(),
        ' ' => "SPACE".to_owned(),
        c => c.to_string(),
    };
    with_mods(m, &base)
}

/// mpv's name of a key. `name` is what the key types (`a`, `A`, `!`, a space), or for the others
/// their name in small letters: `enter`, `escape`, `left`, `pageup`, `f11` …
/// `None` for a modifier by itself, text of an input method, and keys mpv has no name for.
pub fn from_name(name: &str, m: KeyMods) -> Option<String> {
    let mut chars = name.chars();
    let first = chars.next()?;
    if chars.next().is_none() {
        return (!first.is_control()).then(|| printable(first, m));
    }
    let special = match name {
        "space" => "SPACE",
        "backspace" => "BS",
        "tab" => "TAB",
        "backtab" => return Some(with_mods(KeyMods { shift: true, ..m }, "TAB")),
        "enter" | "return" => "ENTER",
        "escape" => "ESC",
        "delete" => "DEL",
        "insert" => "INS",
        "up" => "UP",
        "down" => "DOWN",
        "left" => "LEFT",
        "right" => "RIGHT",
        "home" => "HOME",
        "end" => "END",
        "pageup" => "PGUP",
        "pagedown" => "PGDWN",
        "pause" => "PAUSE",
        "stop" => "STOP",
        "menu" => "MENU",
        "back" => "GO_BACK",
        f => {
            let n = f.strip_prefix('f').and_then(|n| n.parse::<u8>().ok()).filter(|n| (1..=24).contains(n))?;
            return Some(with_mods(m, &format!("F{n}")));
        }
    };
    Some(with_mods(m, special))
}

/// mpv name of a Qt key-sequence name as used by the app's input maps (`keyboard.json`:
/// `Ctrl+Shift+F`, `PgDown`, `Media Play`, `Num+5`). `None` for names mpv has no key for.
pub fn from_qt(name: &str) -> Option<String> {
    let mut m = KeyMods::default();
    let mut keypad = false;
    let mut rest = name;
    loop {
        let Some((head, tail)) = rest.split_once('+') else { break };
        if tail.is_empty() {
            break; // "Ctrl++" → the key is "+"
        }
        match head {
            "Shift" => m.shift = true,
            "Ctrl" => m.ctrl = true,
            "Alt" => m.alt = true,
            "Meta" => m.meta = true,
            "Num" => keypad = true,
            _ => break,
        }
        rest = tail;
    }
    if keypad {
        let kp = match rest {
            d if d.len() == 1 && d.chars().all(|c| c.is_ascii_digit()) => format!("KP{d}"),
            "Enter" | "Return" => "KP_ENTER".into(),
            "+" => "KP_ADD".into(),
            "-" => "KP_SUBTRACT".into(),
            "*" => "KP_MULTIPLY".into(),
            "/" => "KP_DIVIDE".into(),
            "." | "," => "KP_DEC".into(),
            "Del" => "KP_DEL".into(),
            "Ins" => "KP_INS".into(),
            "Home" => "KP_HOME".into(),
            "End" => "KP_END".into(),
            "PgUp" => "KP_PGUP".into(),
            "PgDown" => "KP_PGDWN".into(),
            "Left" => "KP_LEFT".into(),
            "Right" => "KP_RIGHT".into(),
            "Up" => "KP_UP".into(),
            "Down" => "KP_DOWN".into(),
            _ => return None,
        };
        return Some(with_mods(m, &kp));
    }
    let special = match rest {
        "Esc" | "Escape" => "ESC",
        "Backspace" => "BS",
        "Tab" => "TAB",
        "Backtab" => return Some(with_mods(KeyMods { shift: true, ..m }, "TAB")),
        "Return" | "Enter" => "ENTER",
        "Del" | "Delete" => "DEL",
        "Ins" | "Insert" => "INS",
        "Space" => "SPACE",
        "Up" => "UP",
        "Down" => "DOWN",
        "Left" => "LEFT",
        "Right" => "RIGHT",
        "Home" => "HOME",
        "End" => "END",
        "PgUp" => "PGUP",
        "PgDown" => "PGDWN",
        "Pause" | "Media Pause" => "PAUSE",
        "Print" => "PRINT",
        "Menu" => "MENU",
        "Back" => "GO_BACK",
        "Forward" => "GO_FORWARD",
        "Stop" | "Media Stop" => "STOP",
        "Media Play" => "PLAY",
        "Toggle Media Play/Pause" => "PLAYPAUSE",
        "Media Previous" => "PREV",
        "Media Next" => "NEXT",
        "Media Rewind" => "REWIND",
        "Media Fast Forward" => "FORWARD",
        "Media Record" => "RECORD",
        "Volume Up" => "VOLUME_UP",
        "Volume Down" => "VOLUME_DOWN",
        "Volume Mute" => "MUTE",
        "Home Page" => "HOMEPAGE",
        "Search" => "SEARCH",
        "Favorites" => "FAVORITES",
        "Sleep" => "SLEEP",
        "Power Off" | "Power" => "POWER",
        "Zoom In" => "ZOOMIN",
        "Zoom Out" => "ZOOMOUT",
        f if f.len() > 1 && f.starts_with('F') && f[1..].parse::<u32>().is_ok_and(|n| (1..=24).contains(&n)) => {
            return Some(with_mods(m, f));
        }
        _ => {
            let mut cs = rest.chars();
            let c = cs.next()?;
            if cs.next().is_some() {
                return None;
            }
            // Qt names letters in upper case (Key_A): the character is lower case unless Shift.
            let c = if c.is_alphabetic() && !m.shift { c.to_lowercase().next().unwrap_or(c) } else { c };
            return Some(printable(c, m));
        }
    };
    Some(with_mods(m, special))
}

/// Which mouse event.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mouse {
    Left,
    Right,
    Middle,
    Back,
    Forward,
}

/// mpv name of a mouse button press (`double` = the second click of a double click).
pub fn mouse_button(b: Mouse, double: bool, m: KeyMods) -> String {
    let base = match (b, double) {
        (Mouse::Left, false) => "MBTN_LEFT",
        (Mouse::Left, true) => "MBTN_LEFT_DBL",
        (Mouse::Right, false) => "MBTN_RIGHT",
        (Mouse::Right, true) => "MBTN_RIGHT_DBL",
        (Mouse::Middle, false) => "MBTN_MID",
        (Mouse::Middle, true) => "MBTN_MID_DBL",
        (Mouse::Back, _) => "MBTN_BACK",
        (Mouse::Forward, _) => "MBTN_FORWARD",
    };
    with_mods(m, base)
}

/// mpv name of a wheel step (`dy > 0` = up; `dx > 0` = left).
pub fn wheel(dx: f32, dy: f32, m: KeyMods) -> Option<String> {
    let base = if dy > 0.0 {
        "WHEEL_UP"
    } else if dy < 0.0 {
        "WHEEL_DOWN"
    } else if dx > 0.0 {
        "WHEEL_LEFT"
    } else if dx < 0.0 {
        "WHEEL_RIGHT"
    } else {
        return None;
    };
    Some(with_mods(m, base))
}

/// `name` with the modifiers in mpv's order (`Ctrl+WHEEL_UP`).
pub fn with_modifiers(m: KeyMods, name: &str) -> String {
    with_mods(m, name)
}

/// One wheel notch in pixels: an interface that hears lines makes this many of each.
pub const WHEEL_NOTCH_PX: f32 = 60.0;

/// Scroll deltas turned into whole wheel steps, as mpv does for high-resolution wheels: the
/// small deltas of a touchpad or a two-finger touch scroll add up until they make a notch. A
/// change of direction or a pause of a second starts over.
#[derive(Debug, Default, Clone)]
pub struct WheelAccumulator {
    x: f32,
    y: f32,
    last: Option<std::time::Instant>,
}

impl WheelAccumulator {
    /// The wheel key names (without modifiers) that `(dx, dy)` completes, at most 10.
    pub fn feed(&mut self, dx: f32, dy: f32) -> Vec<&'static str> {
        let now = std::time::Instant::now();
        if self.last.is_none_or(|t| now.duration_since(t).as_secs_f32() > 1.0) {
            self.x = 0.0;
            self.y = 0.0;
        }
        self.last = Some(now);
        let mut out = Vec::new();
        Self::axis(&mut self.y, dy, "WHEEL_UP", "WHEEL_DOWN", &mut out);
        Self::axis(&mut self.x, dx, "WHEEL_LEFT", "WHEEL_RIGHT", &mut out);
        out
    }

    fn axis(acc: &mut f32, d: f32, pos: &'static str, neg: &'static str, out: &mut Vec<&'static str>) {
        if d == 0.0 || !d.is_finite() {
            return;
        }
        if *acc != 0.0 && acc.signum() != d.signum() {
            *acc = 0.0;
        }
        *acc += d;
        while acc.abs() >= WHEEL_NOTCH_PX - 0.5 {
            if out.len() < 10 {
                out.push(if *acc > 0.0 { pos } else { neg });
            }
            *acc -= WHEEL_NOTCH_PX.copysign(*acc);
        }
    }
}

/// Split a key binding name into its sequence (`g-a` → `g`, `a`; `-` alone is the minus key),
/// following mpv's `get_input_from_name`.
pub fn split_sequence(name: &str) -> Vec<String> {
    let mut out = Vec::new();
    let b = name.as_bytes();
    let mut start = 0;
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'-' && i > start && i + 1 < b.len() {
            // `a--` keeps the `-` as the next key's first character.
            out.push(name[start..i].to_owned());
            start = i + 1;
            i += 2;
            continue;
        }
        i += 1;
    }
    out.push(name[start..].to_owned());
    out.into_iter().filter(|s| !s.is_empty()).collect()
}

/// Canonical form of one key (modifiers in mpv's order, special names upper case), or `None`
/// when the name is not a key: `known` = special key names (mpv `input-key-list`).
pub fn normalize_key(key: &str, known: &dyn Fn(&str) -> bool) -> Option<String> {
    let mut m = KeyMods::default();
    let mut rest = key;
    loop {
        let Some((head, tail)) = rest.split_once('+') else { break };
        if tail.is_empty() {
            break;
        }
        match MODS.iter().position(|x| x.eq_ignore_ascii_case(head)) {
            Some(0) => m.shift = true,
            Some(1) => m.ctrl = true,
            Some(2) => m.alt = true,
            Some(3) => m.meta = true,
            _ => break,
        }
        rest = tail;
    }
    let mut cs = rest.chars();
    let first = cs.next()?;
    if cs.next().is_none() {
        return Some(if first == '#' { with_mods(m, "SHARP") } else if first == ' ' { with_mods(m, "SPACE") } else { with_mods(m, rest) });
    }
    if let Some(hex) = rest.strip_prefix("0x") {
        if u32::from_str_radix(hex, 16).is_ok() {
            return Some(with_mods(m, rest));
        }
    }
    let up = rest.to_ascii_uppercase();
    known(&up).then(|| with_mods(m, &up))
}

/// Canonical form of a key sequence, or the first part that is not a key (`Err`).
pub fn normalize_sequence(name: &str, known: &dyn Fn(&str) -> bool) -> Result<Vec<String>, String> {
    let parts = split_sequence(name);
    if parts.is_empty() {
        return Err(name.to_owned());
    }
    parts.iter().map(|p| normalize_key(p, known).ok_or_else(|| p.clone())).collect()
}

/// Whether a key pressed in the player goes to mpv: some active binding's key sequence
/// continues with `key` after the recent keys in `history` (most recent last). A single-key
/// binding matches directly; for `g-a`, `g` is forwarded, then `a` when `g` came just before.
pub fn wanted_by_mpv(bindings: &[Vec<String>], history: &[String], key: &str) -> bool {
    bindings.iter().any(|seq| {
        (0..seq.len()).any(|p| {
            seq[p] == key && p <= history.len() && history[history.len() - p..] == seq[..p]
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn m(shift: bool, ctrl: bool, alt: bool, meta: bool) -> KeyMods {
        KeyMods { shift, ctrl, alt, meta }
    }
    const NONE: KeyMods = KeyMods { shift: false, ctrl: false, alt: false, meta: false };

    fn known(s: &str) -> bool {
        ["ENTER", "RIGHT", "LEFT", "F1", "KP5", "MBTN_LEFT", "WHEEL_UP", "SPACE", "SHARP", "PLAYPAUSE", "ESC"].contains(&s)
    }

    #[test]
    fn names_of_keys() {
        // Letters and shifted symbols: Shift is in the character.
        assert_eq!(from_name("a", NONE).as_deref(), Some("a"));
        assert_eq!(from_name("A", m(true, false, false, false)).as_deref(), Some("A"));
        assert_eq!(from_name("a", m(true, false, false, false)).as_deref(), Some("A"));
        assert_eq!(from_name("!", m(true, false, false, false)).as_deref(), Some("!"));
        assert_eq!(from_name("#", m(true, false, false, false)).as_deref(), Some("SHARP"));
        assert_eq!(from_name("f", m(false, true, false, false)).as_deref(), Some("Ctrl+f"));
        assert_eq!(from_name("F", m(true, true, false, false)).as_deref(), Some("Ctrl+F"));
        assert_eq!(from_name(" ", NONE).as_deref(), Some("SPACE"));
        // Special keys keep Shift, in mpv's modifier order.
        assert_eq!(from_name("right", m(true, true, false, false)).as_deref(), Some("Shift+Ctrl+RIGHT"));
        assert_eq!(from_name("left", m(false, false, true, true)).as_deref(), Some("Alt+Meta+LEFT"));
        assert_eq!(from_name("f1", NONE).as_deref(), Some("F1"));
        assert_eq!(from_name("f11", m(true, false, false, false)).as_deref(), Some("Shift+F11"));
        assert_eq!(from_name("enter", NONE).as_deref(), Some("ENTER"));
        assert_eq!(from_name("escape", NONE).as_deref(), Some("ESC"));
        assert_eq!(from_name("backspace", NONE).as_deref(), Some("BS"));
        assert_eq!(from_name("backtab", NONE).as_deref(), Some("Shift+TAB"));
        assert_eq!(from_name("pagedown", NONE).as_deref(), Some("PGDWN"));
        assert_eq!(from_name("stop", NONE).as_deref(), Some("STOP"));
        assert_eq!(from_name("shift", m(true, false, false, false)), None);
        assert_eq!(from_name("\u{1b}", NONE), None);
        assert_eq!(from_name("ab", NONE), None);
        assert_eq!(from_name("f99", NONE), None);
    }

    #[test]
    fn qt_input_map_names() {
        assert_eq!(from_qt("Ctrl+Shift+F").as_deref(), Some("Ctrl+F"));
        assert_eq!(from_qt("Ctrl+F").as_deref(), Some("Ctrl+f"));
        assert_eq!(from_qt("Shift+G").as_deref(), Some("G"));
        assert_eq!(from_qt("PgDown").as_deref(), Some("PGDWN"));
        assert_eq!(from_qt("Alt+Return").as_deref(), Some("Alt+ENTER"));
        assert_eq!(from_qt("Meta+Down").as_deref(), Some("Meta+DOWN"));
        assert_eq!(from_qt("Shift+F11").as_deref(), Some("Shift+F11"));
        assert_eq!(from_qt("\\").as_deref(), Some("\\"));
        assert_eq!(from_qt("Ctrl++").as_deref(), Some("Ctrl++"));
        // Keypad.
        assert_eq!(from_qt("Num+5").as_deref(), Some("KP5"));
        assert_eq!(from_qt("Num+Enter").as_deref(), Some("KP_ENTER"));
        assert_eq!(from_qt("Ctrl+Num++").as_deref(), Some("Ctrl+KP_ADD"));
        // Media keys.
        assert_eq!(from_qt("Media Play").as_deref(), Some("PLAY"));
        assert_eq!(from_qt("Toggle Media Play/Pause").as_deref(), Some("PLAYPAUSE"));
        assert_eq!(from_qt("Media Next").as_deref(), Some("NEXT"));
        assert_eq!(from_qt("Volume Mute").as_deref(), Some("MUTE"));
        assert_eq!(from_qt("Media Fast Forward").as_deref(), Some("FORWARD"));
        assert_eq!(from_qt("Launch Mail"), None);
    }

    #[test]
    fn mouse_buttons_and_wheel() {
        assert_eq!(mouse_button(Mouse::Left, false, NONE), "MBTN_LEFT");
        assert_eq!(mouse_button(Mouse::Left, true, NONE), "MBTN_LEFT_DBL");
        assert_eq!(mouse_button(Mouse::Right, false, m(false, true, false, false)), "Ctrl+MBTN_RIGHT");
        assert_eq!(mouse_button(Mouse::Middle, false, NONE), "MBTN_MID");
        assert_eq!(mouse_button(Mouse::Back, false, NONE), "MBTN_BACK");
        assert_eq!(wheel(0.0, 3.0, NONE).as_deref(), Some("WHEEL_UP"));
        assert_eq!(wheel(0.0, -3.0, m(true, false, false, false)).as_deref(), Some("Shift+WHEEL_DOWN"));
        assert_eq!(wheel(2.0, 0.0, NONE).as_deref(), Some("WHEEL_LEFT"));
        assert_eq!(wheel(0.0, 0.0, NONE), None);
    }

    #[test]
    fn normalisation_and_sequences() {
        assert_eq!(normalize_key("ctrl+shift+right", &known).as_deref(), Some("Shift+Ctrl+RIGHT"));
        assert_eq!(normalize_key("enter", &known).as_deref(), Some("ENTER"));
        assert_eq!(normalize_key("a", &known).as_deref(), Some("a"));
        assert_eq!(normalize_key("#", &known).as_deref(), Some("SHARP"));
        assert_eq!(normalize_key("ctrl+0x41", &known).as_deref(), Some("Ctrl+0x41"));
        assert_eq!(normalize_key("BOGUS", &known), None);
        assert_eq!(normalize_key("Hyper+a", &known), None);
        assert_eq!(split_sequence("g-a"), vec!["g", "a"]);
        assert_eq!(split_sequence("-"), vec!["-"]);
        assert_eq!(split_sequence("Ctrl+-"), vec!["Ctrl+-"]);
        assert_eq!(split_sequence("a--"), vec!["a", "-"]);
        assert_eq!(normalize_sequence("g-ENTER", &known), Ok(vec!["g".to_string(), "ENTER".to_string()]));
        assert_eq!(normalize_sequence("g-nope", &known), Err("nope".to_string()));
    }

    #[test]
    fn forwarding_decisions() {
        let b = vec![vec!["RIGHT".to_string()], vec!["g".to_string(), "a".to_string()]];
        let h = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert!(wanted_by_mpv(&b, &[], "RIGHT"));
        assert!(!wanted_by_mpv(&b, &[], "LEFT"));
        // A sequence: its first key, then the next key only right after it.
        assert!(wanted_by_mpv(&b, &[], "g"));
        assert!(!wanted_by_mpv(&b, &h(&["x"]), "a"));
        assert!(wanted_by_mpv(&b, &h(&["x", "g"]), "a"));
    }

    #[test]
    fn wheel_deltas_add_up_to_notches() {
        let mut w = WheelAccumulator::default();
        assert_eq!(w.feed(0.0, 60.0), vec!["WHEEL_UP"]);
        assert_eq!(w.feed(0.0, 120.0), vec!["WHEEL_UP", "WHEEL_UP"]);
        // A touchpad: many small deltas make one step.
        let steps: Vec<_> = (0..12).flat_map(|_| w.feed(0.0, -10.0)).collect();
        assert_eq!(steps, vec!["WHEEL_DOWN", "WHEEL_DOWN"]);
        assert!(w.feed(0.0, -30.0).is_empty());
        // Turning around starts over.
        assert!(w.feed(0.0, 30.0).is_empty());
        assert_eq!(w.feed(0.0, 30.0), vec!["WHEEL_UP"]);
        assert_eq!(w.feed(-60.0, 0.0), vec!["WHEEL_RIGHT"]);
        assert_eq!(with_modifiers(KeyMods { ctrl: true, shift: true, ..Default::default() }, "WHEEL_UP"), "Shift+Ctrl+WHEEL_UP");
    }
}
