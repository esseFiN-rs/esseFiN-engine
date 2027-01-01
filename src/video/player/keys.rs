//! Which key does what in the player. Keys have the names of [`from_name`]: what they type, or a
//! word in small letters (`enter`, `left`, `pageup`, `f11`).
//!
//! [`from_name`]: crate::video::user_mpv::keys::from_name

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlayerKey {
    /// Escape, Backspace: a step back, out of the player in the end.
    Leave,
    PlayPause,
    SeekBack,
    SeekForward,
    SeekBack60,
    SeekForward60,
    /// To this many tenths of the video.
    Jump(u8),
    Start,
    End,
    ChapterNext,
    ChapterPrevious,
    Next,
    Previous,
    VolumeUp,
    VolumeDown,
    Mute,
    Fullscreen,
    Subtitles,
    Audio,
    SubEarlier,
    SubLater,
    Slower,
    Faster,
    NormalSpeed,
    /// One frame back or on, while paused.
    FrameBack,
    FrameForward,
    LockTouch,
    /// Save the frame that shows, with and without subtitles.
    SaveFrame,
    SaveFramePlain,
    CopyFrame,
    Info,
    InfoSize,
    /// The next (1) or previous (-1) page of the playback info, while it is open.
    InfoPage(i32),
    Reset,
    /// Only shows the controls.
    Controls,
    /// Nothing, and nobody else gets the key.
    Taken,
    English,
    Furigana,
    PauseAtEnd,
    ReplayLine,
    SubtitleList,
    FindSubtitles,
    SearchWindow,
    AlignPrevious,
    AlignNext,
    /// Save the looked-up word with its line, or the line.
    SaveWordOrLine,
    MiniPlayer,
}

impl PlayerKey {
    /// It goes on for as long as the key is held. The others are done once: they would go back and
    /// forth, or open and close.
    pub fn repeats(self) -> bool {
        use PlayerKey as P;
        match self {
            P::SeekBack | P::SeekForward | P::SeekBack60 | P::SeekForward60 => true,
            P::VolumeUp | P::VolumeDown | P::SubEarlier | P::SubLater | P::Slower | P::Faster | P::FrameBack | P::FrameForward => true,
            P::Leave | P::PlayPause | P::Jump(_) | P::Start | P::End | P::ChapterNext | P::ChapterPrevious | P::Next | P::Previous => false,
            P::Mute | P::Fullscreen | P::Subtitles | P::Audio | P::LockTouch | P::SaveFrame | P::SaveFramePlain | P::CopyFrame | P::NormalSpeed => false,
            P::Info | P::InfoSize | P::InfoPage(_) | P::Reset | P::Controls | P::Taken | P::English | P::Furigana | P::PauseAtEnd => false,
            P::ReplayLine | P::SubtitleList | P::FindSubtitles | P::SearchWindow | P::AlignPrevious | P::AlignNext | P::SaveWordOrLine | P::MiniPlayer => false,
        }
    }
}

/// The action of a key press with Ctrl, for every video. (Those for a Japanese track come with
/// stage 3.)
pub fn player_ctrl_key(k: &str, shift: bool) -> Option<PlayerKey> {
    matches!(k, "c" | "C").then_some(PlayerKey::CopyFrame).filter(|_| shift)
}

/// The keys of a Japanese track that do nothing yet.
pub fn comes_later(key: &PlayerKey) -> bool {
    use PlayerKey as P;
    matches!(key, P::PauseAtEnd | P::ReplayLine | P::SubtitleList | P::SearchWindow | P::AlignPrevious | P::AlignNext | P::SaveWordOrLine)
}

/// [`player_key`], where a key of the Japanese tools that does nothing yet is what it is otherwise.
pub fn works(k: &str, shift: bool, japanese: bool, tv_input: bool) -> Option<PlayerKey> {
    player_key(k, shift, japanese, tv_input).filter(|key| !comes_later(key)).or_else(|| player_key(k, shift, false, tv_input))
}

/// The action of a key press without Ctrl or Alt. `japanese`: the program draws a Japanese track.
/// `tv_input`: the TV input mode, where the keymap has the letters the player does not claim.
pub fn player_key(k: &str, shift: bool, japanese: bool, tv_input: bool) -> Option<PlayerKey> {
    use PlayerKey as P;
    if japanese {
        let own = match k {
            "f" | "F" if shift => Some(P::Furigana),
            "q" | "Q" if !shift => Some(P::PauseAtEnd),
            "r" | "R" if !shift => Some(P::ReplayLine),
            "v" | "V" if !shift => Some(P::SubtitleList),
            "d" | "D" if !shift => Some(P::SearchWindow),
            // (G and H without Shift keep nudging the delay.)
            "g" | "G" if shift => Some(P::AlignPrevious),
            "h" | "H" if shift => Some(P::AlignNext),
            // (In the TV input mode B is the keymap's.)
            "b" | "B" if !shift && !tv_input => Some(P::SaveWordOrLine),
            _ => None,
        };
        if own.is_some() {
            return own;
        }
    }
    Some(match k {
        " " | "space" => P::PlayPause,
        "k" | "K" if !shift => P::PlayPause,
        "e" | "E" if !shift => P::English,
        "j" | "J" if !shift => P::SeekBack,
        "l" | "L" if !shift => P::SeekForward,
        "f" | "F" if !shift => P::Fullscreen,
        "m" | "M" if !shift => P::Mute,
        "p" | "P" if shift => P::Previous,
        "p" | "P" if !tv_input => P::MiniPlayer,
        "n" | "N" => P::Next,
        "c" | "C" if !shift => P::Subtitles,
        "a" | "A" if !shift => P::Audio,
        "t" | "T" if !shift && !tv_input => P::LockTouch,
        "s" | "S" if !tv_input => {
            if shift {
                P::SaveFramePlain
            } else {
                P::SaveFrame
            }
        }
        "," | "<" => {
            if shift || k == "<" {
                P::Slower
            } else {
                P::FrameBack
            }
        }
        "." | ">" => {
            if shift || k == ">" {
                P::Faster
            } else {
                P::FrameForward
            }
        }
        "=" => P::NormalSpeed,
        "u" | "U" if !shift => P::FindSubtitles,
        "g" | "G" => P::SubEarlier,
        "h" | "H" => P::SubLater,
        "r" | "R" if shift => P::Reset,
        // (Ctrl+Shift+D keeps the host debug overlay, PLAY-108 amended.)
        "i" | "I" => {
            if shift {
                P::InfoSize
            } else {
                P::Info
            }
        }
        "[" | "{" => P::InfoPage(-1),
        "]" | "}" => P::InfoPage(1),
        d if d.len() == 1 && d.as_bytes()[0].is_ascii_digit() => P::Jump(d.as_bytes()[0] - b'0'),
        "escape" | "backspace" => P::Leave,
        "enter" | "return" => P::Controls,
        "left" => {
            if shift {
                P::SeekBack60
            } else {
                P::SeekBack
            }
        }
        "right" => {
            if shift {
                P::SeekForward60
            } else {
                P::SeekForward
            }
        }
        "up" | "down" if shift => P::Taken,
        "up" => P::VolumeUp,
        "down" => P::VolumeDown,
        "home" => P::Start,
        "end" => P::End,
        "pageup" => P::ChapterNext,
        "pagedown" => P::ChapterPrevious,
        "f11" => P::Fullscreen,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn letters_change_with_a_japanese_track() {
        let key = |k: &str, shift: bool, jp: bool| player_key(k, shift, jp, false);
        assert_eq!(key("G", true, false), Some(PlayerKey::SubEarlier));
        assert_eq!(key("G", true, true), Some(PlayerKey::AlignPrevious));
        assert_eq!(key("g", false, true), Some(PlayerKey::SubEarlier));
        assert_eq!(key("F", true, false), None);
        assert_eq!(key("F", true, true), Some(PlayerKey::Furigana));
        assert_eq!(key("r", false, false), None);
        assert_eq!(key("r", false, true), Some(PlayerKey::ReplayLine));
        assert_eq!(key("R", true, true), Some(PlayerKey::Reset));
        // Caps lock is not Shift.
        assert_eq!(key("F", false, true), Some(PlayerKey::Fullscreen));
        // Those that do nothing yet stay what they are.
        assert_eq!([works("F", true, true, false), works("G", true, true, false)], [Some(PlayerKey::Furigana), Some(PlayerKey::SubEarlier)]);
        assert_eq!([works("v", false, true, false), works("F", true, false, false)], [None, None]);
    }

    #[test]
    fn the_tv_keymap_keeps_its_t() {
        assert_eq!(player_key("t", false, false, false), Some(PlayerKey::LockTouch));
        assert_eq!(player_key("t", false, false, true), None);
        assert_eq!(player_key("T", true, false, false), None);
    }

    #[test]
    fn u_finds_subtitles() {
        for (japanese, tv) in [(false, false), (true, false), (false, true)] {
            assert_eq!(player_key("u", false, japanese, tv), Some(PlayerKey::FindSubtitles));
            assert_eq!(player_key("U", true, japanese, tv), None);
        }
    }

    #[test]
    fn the_speed_has_its_keys() {
        let key = |k: &str, shift: bool| player_key(k, shift, false, false);
        // (Where = is typed with Shift, some systems say so.)
        assert_eq!([key("=", false), key("=", true)], [Some(PlayerKey::NormalSpeed); 2]);
        assert_eq!([key("<", true), key(">", true)], [Some(PlayerKey::Slower), Some(PlayerKey::Faster)]);
        assert_eq!([key("+", false), key("-", false)], [None; 2]);
        assert!(!PlayerKey::NormalSpeed.repeats());
    }

    #[test]
    fn keys_for_the_frame() {
        assert_eq!(player_key("s", false, false, false), Some(PlayerKey::SaveFrame));
        // Caps lock is not Shift.
        assert_eq!(player_key("S", false, true, false), Some(PlayerKey::SaveFrame));
        assert_eq!(player_key("S", true, false, false), Some(PlayerKey::SaveFramePlain));
        for shift in [false, true] {
            assert_eq!(player_key("s", shift, false, true), None, "the TV keymap has S");
        }
        assert_eq!(player_ctrl_key("C", true), Some(PlayerKey::CopyFrame));
        assert_eq!(player_ctrl_key("c", true), Some(PlayerKey::CopyFrame));
        // Ctrl+C with Caps lock: the line.
        assert_eq!(player_ctrl_key("C", false), None);
        assert_eq!(player_ctrl_key("s", true), None);
    }

    #[test]
    fn the_keys_with_names() {
        let key = |k: &str, shift: bool| player_key(k, shift, false, false);
        assert_eq!([key("left", false), key("left", true)], [Some(PlayerKey::SeekBack), Some(PlayerKey::SeekBack60)]);
        assert_eq!([key("up", false), key("up", true)], [Some(PlayerKey::VolumeUp), Some(PlayerKey::Taken)]);
        assert_eq!([key("escape", false), key("backspace", false)], [Some(PlayerKey::Leave); 2]);
        assert_eq!([key("pageup", false), key("pagedown", false)], [Some(PlayerKey::ChapterNext), Some(PlayerKey::ChapterPrevious)]);
        assert_eq!([key("home", false), key("end", false), key("space", false)], [Some(PlayerKey::Start), Some(PlayerKey::End), Some(PlayerKey::PlayPause)]);
    }

    #[test]
    fn what_goes_on_while_a_key_is_held() {
        let repeats = |k: &str, shift: bool| player_key(k, shift, false, false).unwrap().repeats();
        for k in ["left", "right", ",", "."] {
            assert!(repeats(k, false) && repeats(k, true), "{k}");
        }
        for k in ["j", "l", "up", "down", "g", "h"] {
            assert!(repeats(k, false), "{k}");
        }
        for k in ["space", "k", "f", "f11", "m", "n", "c", "a", "t", "s", "u", "i", "p", "7", "[", "home", "end", "pageup", "pagedown", "escape", "backspace", "enter"] {
            assert!(!repeats(k, false), "{k}");
        }
    }

    #[test]
    fn digits_and_unknown_keys() {
        assert_eq!(player_key("7", false, false, false), Some(PlayerKey::Jump(7)));
        assert_eq!(player_key("x", false, false, false), None);
        assert_eq!(player_key("é", false, false, false), None);
        assert_eq!(player_key("", false, false, false), None);
    }
}
