//! The program's own keys in one table: the sheet "Keyboard shortcuts" and the "App shortcuts" of
//! the mpv editor are both made from it.
//!
//! A key joins the table in the change that makes it work. The tests send every key of the player
//! to what handles it, and look for keys that nobody added here.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Group {
    /// The window and the program handle these.
    Everywhere,
    /// And these, on some of its pages.
    Pages,
    /// `player_key` and `player_ctrl_key` of [`keys`](super::keys).
    Player,
    /// Only while the program draws a Japanese track. Nothing handles them yet (stage 3).
    Japanese,
}

pub struct Shortcut {
    /// mpv's notation (`Shift+LEFT`, `N` for Shift+n), as in the mpv editor.
    pub key: &'static str,
    /// A text key.
    pub text: &'static str,
    pub group: Group,
    /// Also in the TV input mode; else the keymap has this key there.
    pub tv: bool,
}

const fn all(key: &'static str, text: &'static str) -> Shortcut {
    Shortcut { key, text, group: Group::Everywhere, tv: true }
}

const fn page(key: &'static str, text: &'static str) -> Shortcut {
    Shortcut { key, text, group: Group::Pages, tv: true }
}

const fn player(key: &'static str, text: &'static str) -> Shortcut {
    Shortcut { key, text, group: Group::Player, tv: true }
}

/// Entries with the same text are one row of [`rows`]. The digits 0 to 9 (jump to 0 to 90 %) are
/// not in it: [`rows`] and the mpv editor add them.
pub const SHORTCUTS: &[Shortcut] = &[
    all("F1", "KeyboardShortcuts"),
    all("?", "KeyboardShortcuts"),
    all("F11", "MpvConfAppFullscreen"),
    all("Alt+LEFT", "MpvConfActBack"),
    all("Alt+RIGHT", "MpvConfActForward"),
    all("Ctrl++", "MpvConfActZoomIn"),
    all("Ctrl+-", "MpvConfActZoomOut"),
    all("Ctrl+0", "MpvConfActZoomReset"),
    all("Ctrl+w", "MpvConfAppClose"),
    all("Ctrl+q", "MpvConfAppQuit"),
    // (On the pages with cards. The player has other uses for most of them.)
    page("LEFT", "KeyCards"),
    page("RIGHT", "KeyCards"),
    page("UP", "KeyCards"),
    page("DOWN", "KeyCards"),
    page("HOME", "KeyCardFirst"),
    page("END", "KeyCardLast"),
    page("PGUP", "KeyCardsUp"),
    page("PGDWN", "KeyCardsDown"),
    page("MENU", "KeyCardMenu"),
    page("Shift+F10", "KeyCardMenu"),
    // (On a page of settings both search the settings; the seasons are changed on the page of a
    // season.)
    page("Ctrl+f", "MpvConfActSearch"),
    page("/", "SearchSettings"),
    page("Alt+PGUP", "PreviousSeason"),
    page("Alt+PGDWN", "NextSeason"),
    player("SPACE", "MpvConfAppPlayPause"),
    player("k", "MpvConfAppPlayPause"),
    player("LEFT", "MpvConfAppSeekBack"),
    player("j", "MpvConfAppSeekBack"),
    player("RIGHT", "MpvConfAppSeekFwd"),
    player("l", "MpvConfAppSeekFwd"),
    player("Shift+LEFT", "MpvConfAppSeekBack60"),
    player("Shift+RIGHT", "MpvConfAppSeekFwd60"),
    player("HOME", "MpvConfAppStart"),
    player("END", "MpvConfAppEnd"),
    player("PGUP", "MpvConfAppChapterNext"),
    player("PGDWN", "MpvConfAppChapterPrev"),
    player("n", "MpvConfAppNext"),
    player("N", "MpvConfAppNext"),
    player("P", "MpvConfAppPrev"),
    player("UP", "MpvConfAppVolUp"),
    player("DOWN", "MpvConfAppVolDown"),
    player("m", "MpvConfAppMute"),
    player("f", "MpvConfAppFullscreen"),
    player("c", "MpvConfAppSubs"),
    player("a", "MpvConfAppAudio"),
    player("g", "MpvConfAppSubEarlier"),
    player("G", "MpvConfAppSubEarlier"),
    player("h", "MpvConfAppSubLater"),
    player("H", "MpvConfAppSubLater"),
    player("<", "MpvConfAppSlower"),
    player(">", "MpvConfAppFaster"),
    player("=", "MpvConfAppNormalSpeed"),
    player(",", "MpvConfAppFrameBack"),
    player(".", "MpvConfAppFrameFwd"),
    // (In the TV input mode T is "Always on top".)
    Shortcut { key: "t", text: "LockTouch", group: Group::Player, tv: false },
    // (In the TV input mode the keymap has P and S.)
    Shortcut { key: "p", text: "MiniPlayer", group: Group::Player, tv: false },
    Shortcut { key: "s", text: "FrameSaveWith", group: Group::Player, tv: false },
    Shortcut { key: "S", text: "FrameSaveWithout", group: Group::Player, tv: false },
    player("Ctrl+C", "FrameCopy"),
    player("u", "SubFind"),
    player("i", "PlaybackData"),
    player("I", "KeyInfoSize"),
    player("[", "KeyInfoPagePrev"),
    player("]", "KeyInfoPageNext"),
    player("R", "ResetPlayer"),
    player("ENTER", "MpvConfAppShowControls"),
    player("ESC", "MpvConfAppLeave"),
    player("BS", "MpvConfAppLeave"),
    Shortcut { key: "F", text: "KeyFurigana", group: Group::Japanese, tv: true },
    player("MBTN_LEFT", "MpvConfAppPlayPause"),
    player("MBTN_LEFT_DBL", "MpvConfAppFullscreen"),
    player("WHEEL_UP", "MpvConfAppVolUp"),
    player("WHEEL_DOWN", "MpvConfAppVolDown"),
];

/// Mouse buttons and the wheel: only in the mpv editor's list, where they can be bound too.
pub fn is_mouse(key: &str) -> bool {
    key.starts_with("MBTN") || key.starts_with("WHEEL")
}

/// Whose names the keys have.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Os {
    /// Ctrl is Cmd.
    Mac,
    Other,
}

impl Os {
    pub fn current() -> Self {
        if cfg!(target_os = "macos") { Os::Mac } else { Os::Other }
    }
}

/// The modifiers of a key of the table, and the key itself.
fn split(key: &str) -> (Vec<&str>, &str) {
    let (mut mods, mut rest) = (Vec::new(), key);
    while let Some((head, tail)) = rest.split_once('+')
        && !head.is_empty()
        && !tail.is_empty()
    {
        mods.push(head);
        rest = tail;
    }
    (mods, rest)
}

/// How a key of the table is written for people: `Shift+LEFT` is "Shift+←", `N` is "Shift+N".
pub fn shown(key: &str, os: Os) -> String {
    let (mods, rest) = split(key);
    let mut out: Vec<String> = mods.into_iter().map(|m| if m == "Ctrl" && os == Os::Mac { "Cmd" } else { m }.to_owned()).collect();
    let name = match rest {
        "SPACE" => "Space",
        "LEFT" => "\u{2190}",
        "RIGHT" => "\u{2192}",
        "UP" => "\u{2191}",
        "DOWN" => "\u{2193}",
        "ENTER" => "Enter",
        "ESC" => "Esc",
        "BS" => "Backspace",
        "HOME" => "Home",
        "END" => "End",
        "PGUP" => "Page Up",
        "PGDWN" => "Page Down",
        "MENU" => "Menu",
        _ => "",
    };
    if !name.is_empty() {
        out.push(name.to_owned());
    } else if rest.len() == 1 && rest.chars().all(|c| c.is_ascii_alphabetic()) {
        if rest.chars().all(|c| c.is_ascii_uppercase()) {
            out.push("Shift".into());
        }
        out.push(rest.to_ascii_uppercase());
    } else {
        out.push(rest.to_owned());
    }
    out.join("+")
}

/// What [`rows`] is asked for.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Shows {
    /// The keys for a Japanese track too.
    pub japanese: bool,
    /// Without the keys that the keymap has in the TV input mode.
    pub tv_input: bool,
    /// Without those of what the TV layout does not have.
    pub tv_layout: bool,
    /// Keys of the window and the pages, as the table writes them, that the program does not have.
    pub without: &'static [&'static str],
}

impl Shows {
    pub fn has(&self, s: &Shortcut) -> bool {
        let missing = self.tv_input && !s.tv || self.tv_layout && matches!(s.text, "MiniPlayer" | "LockTouch");
        // (The player may have another use for the same key.)
        let of_program = matches!(s.group, Group::Everywhere | Group::Pages);
        !missing && !(of_program && self.without.contains(&s.key))
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ShortcutRow {
    /// The name of a group: it has no keys.
    pub heading: bool,
    /// "Space, K"
    pub keys: String,
    pub text: String,
}

/// The sheet: a heading per group, then one row per action with all its keys.
pub fn rows(tr: &dyn Fn(&str) -> String, shows: Shows, os: Os) -> Vec<ShortcutRow> {
    let works = |s: &Shortcut| shows.has(s) && !is_mouse(s.key);
    let mut out: Vec<ShortcutRow> = Vec::new();
    for (group, heading) in [(Group::Everywhere, "KeysEverywhere"), (Group::Pages, "KeysPages"), (Group::Player, "KeysPlayer"), (Group::Japanese, "JapaneseSubtitlesCardTitle")] {
        let of_group: Vec<&Shortcut> = SHORTCUTS.iter().filter(|s| s.group == group && works(s)).collect();
        if of_group.is_empty() || group == Group::Japanese && !shows.japanese {
            continue;
        }
        out.push(ShortcutRow { heading: true, keys: String::new(), text: tr(heading) });
        let mut done: Vec<&str> = Vec::new();
        for s in &of_group {
            if done.contains(&s.text) {
                continue;
            }
            done.push(s.text);
            let mut keys: Vec<String> = Vec::new();
            for k in of_group.iter().filter(|o| o.text == s.text).map(|o| shown(o.key, os)) {
                // "N" does what "Shift+N" does: one of them is enough.
                if !k.strip_prefix("Shift+").is_some_and(|plain| keys.iter().any(|x| x == plain)) {
                    keys.push(k);
                }
            }
            out.push(ShortcutRow { heading: false, keys: keys.join(", "), text: tr(s.text) });
            if s.group == Group::Player && s.key == "HOME" {
                out.push(ShortcutRow { heading: false, keys: "0\u{2013}9".into(), text: tr("KeyJump") });
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::super::keys::{PlayerKey, comes_later, player_ctrl_key, player_key};
    use super::*;
    use crate::text::english;
    use crate::video::user_mpv::keys::{KeyMods, from_name};

    /// The event of a key of the table: what it types, or its name, and the modifiers.
    fn event(key: &str) -> (String, KeyMods) {
        let (mods, rest) = split(key);
        let mut m = KeyMods::default();
        for name in mods {
            match name {
                "Shift" => m.shift = true,
                "Ctrl" => m.ctrl = true,
                "Alt" => m.alt = true,
                other => panic!("{key}: {other}"),
            }
        }
        let name = match rest {
            "SPACE" => " ".into(),
            "ESC" => "escape".into(),
            "BS" => "backspace".into(),
            "PGUP" => "pageup".into(),
            "PGDWN" => "pagedown".into(),
            c if c.chars().count() == 1 => {
                m.shift |= c.chars().all(|c| c.is_ascii_uppercase()) || "<>?".contains(c);
                c.into()
            }
            other => other.to_ascii_lowercase(),
        };
        (name, m)
    }

    /// The player does something with it. (`Desk::key` leaves these for stage 3.)
    fn acts(k: &PlayerKey) -> bool {
        !comes_later(k) && !matches!(k, PlayerKey::Taken | PlayerKey::English)
    }

    fn does(name: &str, m: KeyMods, tv_input: bool) -> Option<PlayerKey> {
        match (m.ctrl, m.alt) {
            (true, false) => player_ctrl_key(name, m.shift),
            (false, false) => player_key(name, m.shift, false, tv_input),
            _ => None,
        }
        .filter(acts)
    }

    fn of_player() -> impl Iterator<Item = &'static Shortcut> {
        SHORTCUTS.iter().filter(|s| s.group == Group::Player && !is_mouse(s.key))
    }

    #[test]
    fn every_key_of_the_player_does_something() {
        for s in of_player() {
            let (name, m) = event(s.key);
            assert!(does(&name, m, false).is_some(), "{} ({}) does nothing", s.key, s.text);
            // (Ctrl keys are none of the TV keymap's.)
            assert_eq!(does(&name, m, true).is_some(), s.tv, "{} in the TV input mode", s.key);
        }
    }

    /// The other direction: whatever the player does with a key, the table has it.
    #[test]
    fn nothing_the_player_does_is_left_out() {
        let listed: Vec<PlayerKey> = of_player().map(|s| event(s.key)).filter_map(|(name, m)| does(&name, m, false)).collect();
        let typed = (' '..='~').map(String::from);
        let named = ["enter", "return", "escape", "backspace", "tab", "delete", "insert", "up", "down", "left", "right", "home", "end", "pageup", "pagedown"].map(str::to_owned);
        let functions = (1..=24).map(|n| format!("f{n}"));
        for name in typed.chain(named).chain(functions) {
            for (shift, ctrl) in [(false, false), (true, false), (false, true), (true, true)] {
                let Some(k) = does(&name, KeyMods { shift, ctrl, ..Default::default() }, false) else { continue };
                // (The digits have a row of their own.)
                let is_there = matches!(k, PlayerKey::Jump(_)) || listed.contains(&k);
                assert!(is_there, "{name} (Shift {shift}, Ctrl {ctrl}): {k:?} is in no row");
            }
        }
    }

    /// The mpv editor compares them with the user's bindings.
    #[test]
    fn keys_are_written_as_mpv_writes_them() {
        for s in SHORTCUTS.iter().filter(|s| !is_mouse(s.key)) {
            let (name, m) = event(s.key);
            assert_eq!(from_name(&name, m).as_deref(), Some(s.key));
        }
    }

    /// Two keys with one text do the same, and two texts are two actions.
    #[test]
    fn a_row_is_one_action() {
        let all: Vec<(&str, PlayerKey)> = of_player().map(|s| (s.text, event(s.key))).map(|(t, (name, m))| (t, does(&name, m, false).unwrap())).collect();
        for (text, key) in &all {
            for (other, k) in &all {
                assert_eq!(text == other, key == k, "{text} ({key:?}) and {other} ({k:?})");
            }
        }
    }

    #[test]
    fn every_key_is_there_once_and_has_a_text() {
        let mut seen: Vec<&Shortcut> = Vec::new();
        for s in SHORTCUTS {
            // (A page and the player never hear the same key.)
            let apart = |o: &Shortcut| matches!((o.group, s.group), (Group::Pages, Group::Player) | (Group::Player, Group::Pages));
            assert!(!seen.iter().any(|o| o.key == s.key && !apart(o)), "{} twice", s.key);
            seen.push(s);
            assert_ne!(english(s.text), s.text, "{} has no text", s.text);
        }
        for k in ["KeysEverywhere", "KeysPages", "KeysPlayer", "KeyJump"] {
            assert_ne!(english(k), k);
        }
    }

    #[test]
    fn keys_are_written_for_people() {
        for (key, text) in [
            ("Shift+LEFT", "Shift+\u{2190}"),
            ("N", "Shift+N"),
            ("n", "N"),
            ("SPACE", "Space"),
            ("Ctrl++", "Ctrl++"),
            ("Ctrl+-", "Ctrl+-"),
            ("Ctrl+c", "Ctrl+C"),
            ("Ctrl+C", "Ctrl+Shift+C"),
            ("?", "?"),
            ("PGDWN", "Page Down"),
            ("F11", "F11"),
            ("MENU", "Menu"),
        ] {
            assert_eq!(shown(key, Os::Other), text);
        }
        assert_eq!(shown("Ctrl+q", Os::Mac), "Cmd+Q");
    }

    #[test]
    fn the_list_has_one_row_per_action() {
        let list = |shows: Shows| rows(&|k| english(k), shows, Os::Other);
        let keys = |l: &[ShortcutRow], text: &str| l.iter().find(|r| r.text == text && !r.heading).map(|r| r.keys.clone());
        let heads = |l: &[ShortcutRow]| l.iter().filter(|r| r.heading).map(|r| r.text.clone()).collect::<Vec<_>>();
        let desktop = list(Shows::default());
        for (text, key) in [
            ("Play / pause", "Space, K"),
            // (Shift+N is not worth a mention.)
            ("Next item", "N"),
            ("Previous item", "Shift+P"),
            ("Keyboard shortcuts", "F1, ?"),
            ("Lock touch", "T"),
            ("Search", "Ctrl+F"),
            ("Search settings", "/"),
            ("Previous season", "Alt+Page Up"),
            ("Next season", "Alt+Page Down"),
            ("From card to card", "\u{2190}, \u{2192}, \u{2191}, \u{2193}"),
            ("First card", "Home"),
            ("Last card", "End"),
            ("One page of cards up", "Page Up"),
            ("One page of cards down", "Page Down"),
            ("Menu of the card", "Menu, Shift+F10"),
            // (The player's own use of the same keys.)
            ("Volume up", "\u{2191}"),
            ("Next chapter", "Page Up"),
            ("Jump to 0 to 90 %", "0\u{2013}9"),
            ("Copy frame", "Ctrl+Shift+C"),
            ("Mini player", "P"),
            ("Save frame without subtitles", "Shift+S"),
        ] {
            assert_eq!(keys(&desktop, text).as_deref(), Some(key), "{text}");
        }
        assert_eq!(heads(&desktop), ["Everywhere", "On some pages", "Player"]);
        assert_eq!(desktop.iter().filter(|r| r.text == "Jump to 0 to 90 %").count(), 1);
        let japanese = list(Shows { japanese: true, ..Default::default() });
        assert_eq!((japanese.len(), &japanese[..desktop.len()]), (desktop.len() + 2, &desktop[..]));
        assert_eq!((japanese[desktop.len()].heading, keys(&japanese, "Change furigana").as_deref()), (true, Some("Shift+F")));
        assert_eq!(player_key("F", true, true, false), Some(PlayerKey::Furigana));

        let tv = list(Shows { tv_input: true, tv_layout: true, ..Default::default() });
        assert!(!tv.iter().any(|r| r.text == "Lock touch" || r.text.starts_with("Save frame")));
        // The TV layout with the keys of the desktop: what it does not have is not named.
        let sofa = list(Shows { tv_layout: true, ..Default::default() });
        assert!(!sofa.iter().any(|r| r.text == "Lock touch" || r.text == "Mini player"));
        assert!(sofa.iter().any(|r| r.text == "Play / pause"));

        // A program without some keys names neither them nor a group that is empty then.
        let without = &[
            "?", "Ctrl+q", "Ctrl+f", "/", "Alt+PGUP", "Alt+PGDWN", "LEFT", "RIGHT", "UP", "DOWN", "HOME", "END", "PGUP", "PGDWN", "MENU", "Shift+F10",
        ];
        let less = list(Shows { without, ..Default::default() });
        assert_eq!((keys(&less, "Keyboard shortcuts").as_deref(), keys(&less, "Quit")), (Some("F1"), None));
        assert_eq!(keys(&less, "Volume up").as_deref(), Some("\u{2191}"), "the player has it still");
        assert_eq!(heads(&less), ["Everywhere", "Player"]);
    }
}
