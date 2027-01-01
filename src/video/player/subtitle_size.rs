//! How large and how high subtitles stand, chosen while they are seen: the level "Size and height"
//! under the subtitle tracks. It counts for every video, on top of what the settings say.

use jellyfin_api::models::MediaStream;

use super::desk::Desk;
use super::snapshot::{Row, SubtitleSize};
use super::tracks;
use crate::video::core::config::{SUBTITLE_HEIGHT, SUBTITLE_SCALE, subtitle_options, subtitle_scale, subtitle_height};
use crate::video::subtitle_match::{is_text, stream_of};

/// What can be changed of a subtitle, and the key of what is said about the rest.
#[derive(Debug, PartialEq)]
struct Can {
    size: bool,
    height: bool,
    note: &'static str,
}

/// Where subtitles stand at the upper edge.
#[derive(Clone, Copy, Default)]
struct Top {
    /// The settings of the player put all of them there.
    all: bool,
    /// The appearance does, which is for text without a style of its own.
    plain: bool,
}

/// `over`: mpv's `sub-ass-override`.
fn can(track: Option<&MediaStream>, over: &str, top: Top) -> Can {
    let styled = track.and_then(|s| s.codec.as_deref()).is_some_and(|c| ["ass", "ssa"].iter().any(|a| c.eq_ignore_ascii_case(a)));
    let plain = track.is_some_and(is_text) && (!styled || over == "strip");
    let top = top.all || top.plain && plain;
    let (size, height, note) = match over {
        "no" if styled => (false, false, "SubSizeOwnBoth"),
        "yes" if styled => (false, !top, "SubSizeOwn"),
        _ if top => (true, false, "SubSizeTop"),
        _ if track.is_some_and(|s| !is_text(s)) => (true, true, "SubSizePictures"),
        _ => (true, true, ""),
    };
    Can { size, height, note }
}

impl Can {
    /// What the user's own mpv options say is not changed here.
    fn without(self, size: bool, height: bool) -> Self {
        let note = match (self.size && size, self.height && height) {
            (true, true) => "SubSizeOwnOptions",
            (true, false) => "SubSizeOwnOption",
            (false, true) => "SubHeightOwnOption",
            (false, false) => self.note,
        };
        Can { size: self.size && !size, height: self.height && !height, note }
    }
}

fn level(tr: &dyn Fn(&str, &[&str]) -> String, (scale, height): (f64, f64), can: &Can) -> SubtitleSize {
    let mut value = Vec::new();
    if scale != 100.0 {
        value.push(format!("{scale}%"));
    }
    if height > 0.0 {
        value.push(tr("SubSizeHigher", &[&height.to_string()]));
    }
    let row = |id: &str, key: &str, icon, works: bool| Row { disabled: !works, ..Row::action(id, tr(key, &[]), icon, "") };
    // (Always the same rows: one that comes would move the others away from under the pointer.)
    let rows = vec![
        row("smaller", "Smaller", "remove", can.size && scale > SUBTITLE_SCALE.0),
        row("larger", "Larger", "add", can.size && scale < SUBTITLE_SCALE.1),
        row("higher", "Higher", "arrow_upward", can.height && height < SUBTITLE_HEIGHT.1),
        row("lower", "Lower", "arrow_downward", can.height && height > SUBTITLE_HEIGHT.0),
        row("normal", "SubSizeNormal", "undo", !value.is_empty()),
    ];
    if value.is_empty() {
        value.push(tr("Normal", &[]));
    }
    SubtitleSize { value: value.join(", "), rows, note: if can.note.is_empty() { String::new() } else { tr(can.note, &[]) } }
}

impl Desk {
    fn size_and_height(&self) -> (f64, f64) {
        (subtitle_scale(&self.setting()), subtitle_height(&self.setting()))
    }

    fn subtitle_size(&self) -> SubtitleSize {
        let Some(n) = self.now() else { return SubtitleSize::default() };
        if !tracks::can_move(n.source.media_streams.as_deref().unwrap_or_default(), n.subtitle_index) {
            return SubtitleSize::default();
        }
        let (core, get) = (&self.ctx.core, self.setting());
        let text = |name: &str| core.mpv().get_string(name).unwrap_or_default();
        let track = n.subtitle_index.and_then(|i| stream_of(&n.source, i));
        let top = Top { all: subtitle_options(&get).iter().any(|(k, v)| k == "sub-pos" && v == "10"), plain: text("sub-align-y") == "top" };
        let own = |name: &str| core.own_option(&get, name).is_some();
        let can = can(track, &text("sub-ass-override"), top).without(own("sub-scale"), own("sub-pos"));
        level(&|k, a| if a.is_empty() { self.tr(k) } else { self.tr_args(k, a) }, self.size_and_height(), &can)
    }

    pub(super) fn refresh_subtitle_size(&self) {
        let size = self.subtitle_size();
        if self.shown(|s| *s.subtitle_size != size) {
            self.show(|s| s.subtitle_size = size.into());
        }
    }

    /// A row of [`SubtitleSize`] was chosen. (The settings tell everybody, this player too.)
    pub fn subtitle_size_chosen(&self, id: &str) {
        let (scale, height) = self.size_and_height();
        let set = |key: &str, to: f64, (least, most, _): (f64, f64, f64)| self.ctx.settings.set("subtitles", key, (to.clamp(least, most) as i64).into());
        let to_scale = |to| set("player_scale", to, SUBTITLE_SCALE);
        let to_height = |to| set("player_height", to, SUBTITLE_HEIGHT);
        match id {
            "smaller" => to_scale(scale - SUBTITLE_SCALE.2),
            "larger" => to_scale(scale + SUBTITLE_SCALE.2),
            "higher" => to_height(height + SUBTITLE_HEIGHT.2),
            "lower" => to_height(height - SUBTITLE_HEIGHT.2),
            "normal" => {
                to_scale(100.0);
                to_height(0.0);
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::text::{english, format_positional};

    fn track(codec: &str) -> MediaStream {
        MediaStream { codec: Some(codec.into()), ..Default::default() }
    }

    #[test]
    fn it_depends_on_the_kind_of_subtitle() {
        let can = |codec: &str, over: &str, all: bool| {
            let c = can(Some(&track(codec)), over, Top { all, ..Default::default() });
            (c.size, c.height, c.note)
        };
        assert_eq!(can("subrip", "yes", false), (true, true, ""));
        assert_eq!(can("subrip", "no", true), (true, false, "SubSizeTop"));
        assert_eq!(can("PGSSUB", "yes", false), (true, true, "SubSizePictures"));
        // (mpv leaves these as they are, unless it is told to scale or to force.)
        assert_eq!(can("ass", "yes", false), (false, true, "SubSizeOwn"));
        assert_eq!(can("SSA", "no", false), (false, false, "SubSizeOwnBoth"));
        for over in ["scale", "force", "strip"] {
            assert_eq!(can("ass", over, false), (true, true, ""), "{over}");
        }
    }

    /// mpv leaves pictures and those with a style of their own where they are, and moves them.
    #[test]
    fn the_appearance_puts_plain_text_at_the_top() {
        let can = |codec: &str, over: &str| {
            let c = can(Some(&track(codec)), over, Top { plain: true, ..Default::default() });
            (c.size, c.height, c.note)
        };
        for (codec, over) in [("subrip", "yes"), ("subrip", "scale"), ("ass", "strip")] {
            assert_eq!(can(codec, over), (true, false, "SubSizeTop"), "{codec} {over}");
        }
        assert_eq!(can("ass", "yes"), (false, true, "SubSizeOwn"));
        assert_eq!((can("ass", "scale"), can("ass", "force")), ((true, true, ""), (true, true, "")));
        assert_eq!(can("PGSSUB", "yes"), (true, true, "SubSizePictures"));
    }

    #[test]
    fn what_mpv_is_told_by_the_user_is_not_changed_here() {
        let after = |size: bool, height: bool, own: (bool, bool)| {
            let c = Can { size, height, note: "SubSizeOwn" }.without(own.0, own.1);
            (c.size, c.height, c.note)
        };
        assert_eq!(after(true, true, (false, false)), (true, true, "SubSizeOwn"));
        assert_eq!(after(true, true, (true, false)), (false, true, "SubSizeOwnOption"));
        assert_eq!(after(true, true, (false, true)), (true, false, "SubHeightOwnOption"));
        assert_eq!(after(true, true, (true, true)), (false, false, "SubSizeOwnOptions"));
        assert_eq!(after(false, true, (true, false)), (false, true, "SubSizeOwn"), "it keeps its size anyway");
    }

    #[test]
    fn the_level_says_what_was_changed() {
        let tr = |k: &str, a: &[&str]| format_positional(&english(k), a);
        let all = Can { size: true, height: true, note: "" };
        let shown = |scale: f64, height: f64, can: &Can| {
            let l = level(&tr, (scale, height), can);
            let works: Vec<String> = l.rows.iter().filter(|r| !r.disabled).map(|r| r.id.clone()).collect();
            (l.value, works.join(" "), l.note)
        };
        assert_eq!(shown(100.0, 0.0, &all), ("Normal".into(), "smaller larger higher".into(), String::new()));
        assert_eq!(shown(120.0, 4.0, &all), ("120%, 4% higher".into(), "smaller larger higher lower normal".into(), String::new()));
        assert_eq!(shown(200.0, 40.0, &all).1, "smaller lower normal");
        assert_eq!(shown(50.0, 0.0, &all), ("50%".into(), "larger higher normal".into(), String::new()));
        let own = Can { size: false, height: true, note: "SubSizeOwn" };
        assert_eq!(shown(100.0, 0.0, &own), ("Normal".into(), "higher".into(), english("SubSizeOwn")));
        for key in ["SubSize", "SubSizeOwn", "SubSizeOwnBoth", "SubSizeOwnOption", "SubSizeOwnOptions", "SubHeightOwnOption", "SubSizePictures", "SubSizeTop", "SubSizeNormal"] {
            assert_ne!(english(key), key);
        }
    }
}
