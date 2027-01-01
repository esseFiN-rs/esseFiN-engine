//! What the player shows of its values: titles, names of tracks, times, places on the bar.
//! Everything here only calculates.

use jellyfin_api::models::{BaseItemDto, BaseItemKind, MediaSegmentDto, MediaStream, SubtitleDeliveryMethod};

use crate::jellyfin::items;
use crate::video::own_subtitles;
use crate::video::stream::QualityOption;

/// Desktop mpv video rates (PLAY-086).
pub const RATES: &[f64] = &[0.5, 0.75, 1.0, 1.25, 1.5, 1.75, 2.0, 2.5, 3.0, 3.5, 4.0];

/// Where a seek goes, so many seconds ago. `near`: a place a little before it will do.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Wish {
    pub to: f64,
    pub age: f64,
    pub near: bool,
}

/// The position to show, and whether it is that target: a pending seek's target until the player gets there (or 3 s pass).
pub fn shown_position(actual: f64, target: Option<Wish>) -> (f64, bool) {
    match target {
        Some(w) if w.age < 3.0 => {
            let before = if w.near { NEAR } else { 1.0 };
            if (w.to - before..=w.to + 1.0).contains(&actual) { (actual, false) } else { (w.to, true) }
        }
        _ => (actual, false),
    }
}

/// How far before its target a jump may end, in seconds: films can only begin at some of their
/// pictures, mostly every two to ten seconds.
const NEAR: f64 = 30.0;
/// On the bar of a film this long nobody sees the difference.
const LONG: f64 = 600.0;

/// Whether a jump on the bar goes to the picture a player can begin at, instead of to the very
/// place: everything from there on would have to come from the server and be decoded first, which
/// takes ten times as long. Not for short ways, which could end where they began.
pub fn may_be_near(from: f64, to: f64, length: f64) -> bool {
    length >= LONG && (from - to).abs() >= NEAR && to <= length - NEAR
}

/// 0..1 ranges of the segments along an item of `duration_ticks` (open-ended ones run to the end).
pub fn segment_ranges(segments: &[MediaSegmentDto], duration_ticks: i64) -> Vec<(f32, f32)> {
    if duration_ticks <= 0 {
        return Vec::new();
    }
    let d = duration_ticks as f64;
    segments
        .iter()
        .filter_map(|seg| {
            let start = seg.start_ticks.unwrap_or(0).max(0) as f64;
            let end = seg.end_ticks.filter(|e| *e > 0).map(|e| e as f64).unwrap_or(d).min(d);
            (end > start).then(|| ((start / d) as f32, (end / d) as f32))
        })
        .collect()
}

/// The widest form of a time label with this runtime ("0:00:00 / -0:00:00"): digits as zeros
/// (every digit of the font should be as wide as a zero), so the reserved width never jitters.
pub fn time_template(duration_text: &str) -> String {
    let zeros: String = duration_text.trim_start_matches('-').chars().map(|c| if c.is_ascii_digit() { '0' } else { c }).collect();
    let zeros = if zeros.is_empty() { "00:00".to_string() } else { zeros };
    format!("{zeros} / -{zeros}")
}

pub fn title_parts_with(item: &BaseItemDto, special: &dyn Fn(&str) -> String) -> (String, Vec<String>) {
    let name = item.name.clone().unwrap_or_default();
    let year = title_year(item);
    let parent = item.series_name.as_deref().or(item.album.as_deref()).filter(|s| !s.is_empty());
    let mut items = Vec::new();
    match (item.r#type.as_ref(), parent) {
        (Some(BaseItemKind::Episode), Some(series)) => {
            if item.parent_index_number == Some(0) {
                items.push(special(&name));
            } else {
                if let (Some(ep), Some(season)) = (item.index_number, item.parent_index_number) {
                    let range = item.index_number_end.map(|e| format!("-{e}")).unwrap_or_default();
                    items.push(format!("S{season}:E{ep}{range}"));
                }
                if !name.is_empty() {
                    items.push(name);
                }
            }
            (series.to_string(), items)
        }
        (Some(BaseItemKind::Program | BaseItemKind::Recording | BaseItemKind::TvChannel), _) => {
            let shown = items::display_name(item, true, true, special);
            if let Some(y) = year {
                items.push(y.to_string());
            }
            (shown, items)
        }
        (_, Some(parent)) => {
            items.push(name);
            (parent.to_string(), items)
        }
        _ => {
            let mut main = name;
            if let Some(y) = year {
                let suffix = format!(" ({y})");
                if main.ends_with(&suffix) {
                    main.truncate(main.len() - suffix.len());
                }
                items.push(y.to_string());
            }
            (main, items)
        }
    }
}

/// `setTitle`: a Movie's ProductionYear, else the year of any item's PremiereDate (PLAY-112).
pub fn title_year(item: &BaseItemDto) -> Option<i32> {
    match item.production_year {
        Some(y) if item.r#type == Some(BaseItemKind::Movie) => Some(y),
        _ => item.premiere_date.as_deref().and_then(|d| d.get(0..4)).and_then(|y| y.parse().ok()),
    }
}

/// Remaining time for the OSD, in whole seconds rounded up: with the elapsed time rounded down the
/// two always add up to the runtime (0:38 + -1:22 for 2:00), and it matches Up Next's countdown.
pub fn remaining_secs(position: f64, duration: f64) -> f64 {
    let left = (duration - position).max(0.0);
    // A hair over a whole second (float noise) does not count as another second.
    (left - 1e-3).ceil().max(0.0)
}

/// Characters allowed in the offset field are `[+-\d.s]`; the first float is applied (PLAY-167).
pub fn parse_offset_text(t: &str) -> Option<f64> {
    if !t.chars().all(|c| c.is_ascii_digit() || matches!(c, '+' | '-' | '.' | 's' | ' ')) {
        return None;
    }
    let s: String = t.chars().filter(|c| c.is_ascii_digit() || matches!(c, '+' | '-' | '.')).collect();
    let mut end = 0;
    for (i, c) in s.char_indices() {
        let ok = c.is_ascii_digit() || (c == '.' && !s[..i].contains('.')) || ((c == '+' || c == '-') && i == 0);
        if !ok {
            break;
        }
        end = i + c.len_utf8();
    }
    s[..end].parse::<f64>().ok().map(|v| v.clamp(-600.0, 600.0))
}

/// The ends of the offset slider, in seconds: they move out for an offset beyond them.
pub fn delay_limit(now: f64, offset: f64) -> f64 {
    if offset.abs() <= now { now } else { (offset.abs() / 10.0).ceil() * 10.0 }
}

/// mpv `sub-pos` that keeps bottom-aligned subtitles clear of the visible OSD controls. `base` is
/// the configured position (100 = bottom), `margin_scaled` the subtitle bottom margin
/// (`sub-margin-y`, in scaled pixels of a 720-line frame), `clearance` the room the controls need
/// above the bottom edge and `height` the window height (both in the same pixels). Subtitles that
/// already clear the controls, top-aligned ones and a hidden OSD (`clearance` 0) keep `base`.
pub fn lifted_sub_pos(base: f64, bottom_aligned: bool, margin_scaled: f64, clearance: f64, height: f64) -> f64 {
    if !bottom_aligned || base < 50.0 || clearance <= 0.0 || height <= 0.0 {
        return base;
    }
    let margin = margin_scaled.max(0.0) * height / 720.0;
    // libass moves the line by `100 − sub-pos` % of the room between its margin and the top.
    let room = (height - margin).max(1.0);
    let base_shift = (100.0 - base).max(0.0) / 100.0 * room;
    let need = clearance - margin;
    if need <= base_shift {
        return base;
    }
    ((100.0 - need / room * 100.0) * 10.0).round().clamp(0.0, base * 10.0) / 10.0
}

/// Brightness icon by level (PLAY-170; the web's lower threshold is 20, the darkest level here).
pub fn brightness_icon(v: f64) -> &'static str {
    if v >= 80.0 {
        "brightness_high"
    } else if v >= 50.0 {
        "brightness_medium"
    } else {
        "brightness_low"
    }
}

/// The darkest level: the picture never vanishes (the web client's floor too).
pub const MIN_BRIGHTNESS: f64 = 20.0;

/// The levels of the menu, in percent of the picture.
pub const BRIGHTNESS: [f64; 5] = [100.0, 80.0, 60.0, 40.0, MIN_BRIGHTNESS];

/// How long "Undo" stays after the choices for a show were forgotten.
pub const UNDO: std::time::Duration = std::time::Duration::from_secs(8);

/// How much of the black layer over the video shows (0..1) at brightness `v` (percent): the
/// picture keeps `v` % of its value.
pub fn dim_of(v: f64) -> f64 {
    1.0 - v.clamp(MIN_BRIGHTNESS, 100.0) / 100.0
}

/// The next supported rate in a direction; beyond the last one it stays (PLAY-086).
pub fn next_rate(cur: f64, dir: i32) -> f64 {
    // (One that is not in the list is of mpv.conf, or of another client.)
    let next = if dir > 0 { RATES.iter().find(|r| **r > cur + 1e-6) } else { RATES.iter().rev().find(|r| **r < cur - 1e-6) };
    next.copied().unwrap_or(cur)
}

/// A track's menu name: the server's display title with codec ids in their usual spelling
/// ("French - SUBRIP - External" → "French - SRT - External", "TRUEHD" → "TrueHD").
pub fn track_name(display_title: &str) -> String {
    display_title
        .split(" - ")
        .map(|part| match part {
            "SUBRIP" | "SRT" => "SRT",
            "PGSSUB" | "PGS" => "PGS",
            "DVDSUB" | "DVD_SUBTITLE" | "VOBSUB" => "VobSub",
            "WEBVTT" | "VTT" => "WebVTT",
            "MOV_TEXT" => "MP4 text",
            "SSA" => "SSA",
            "TRUEHD" => "TrueHD",
            "EAC3" => "E-AC3",
            "OPUS" => "Opus",
            "VORBIS" => "Vorbis",
            "DTS-HD MA" => "DTS-HD MA",
            other => other,
        })
        .collect::<Vec<_>>()
        .join(" - ")
}

/// Aside text of a track entry: what tells similar tracks apart (title, external; the stream
/// number for exact duplicates), never repeating what the display title already says.
pub fn track_detail(s: &MediaStream, duplicate: bool) -> String {
    let mut parts: Vec<String> = Vec::new();
    let display = s.display_title.as_deref().unwrap_or_default();
    // An added file: where it came from is in the name.
    if s.index.is_some_and(own_subtitles::is_own) {
        return s.title.clone().unwrap_or_default();
    }
    if let Some(t) = s.title.as_deref().filter(|t| !t.is_empty() && !display.contains(*t)) {
        parts.push(t.to_string());
    }
    if s.is_external == Some(true) && !display.contains("External") {
        parts.push("External".into());
    }
    if duplicate {
        parts.push(format!("#{}", s.index.unwrap_or(0)));
    }
    parts.join("  ")
}

/// Quality aside text: the selected name; Auto appends " - Direct" or " {autoText}" (PLAY-148).
pub fn quality_aside(opts: &[QualityOption], transcoding: bool) -> String {
    let Some(sel) = opts.iter().find(|o| o.selected) else { return String::new() };
    if sel.bitrate == 0 {
        if !transcoding {
            format!("{} - Direct", sel.name)
        } else {
            format!("{} {}", sel.name, sel.auto_text.clone().unwrap_or_default()).trim_end().to_string()
        }
    } else {
        sel.name.clone()
    }
}

/// Short text of the direct quality button: "Auto" or the chosen bitrate ("8 Mbps").
pub fn quality_button_text(opts: &[QualityOption], auto: &str) -> String {
    match opts.iter().find(|o| o.selected) {
        Some(o) if o.bitrate != 0 => o.name.clone(),
        _ => auto.to_string(),
    }
}

/// PLAY-112: "{Series|Album} - {name}", and " (Year)" for films: for a window's title.
pub fn title(item: &BaseItemDto, special: &dyn Fn(&str) -> String) -> String {
    let name = items::display_name(item, item.r#type != Some(BaseItemKind::Program), false, special);
    let title = match item.series_name.as_deref().or(item.album.as_deref()) {
        Some(s) if !s.is_empty() => format!("{s} - {name}"),
        _ => name,
    };
    // (A name that ends with the year already does not get it twice.)
    match title_year(item).map(|y| format!("({y})")) {
        Some(year) if !title.ends_with(&year) => format!("{title} {year}"),
        _ => title,
    }
}

/// The last of `starts` (seconds, in order) that has begun at `secs`.
pub fn chapter_index(starts: &[f64], secs: f64) -> Option<usize> {
    starts.iter().rposition(|start| *start <= secs + 0.05)
}

/// How long a short message over the picture stays: a sentence needs longer than a number.
pub fn flash_time(text: &str) -> std::time::Duration {
    std::time::Duration::from_millis(match text.chars().count() as u64 {
        0 => 500,
        n => 800 + 45 * n.saturating_sub(16).min(40),
    })
}

/// Pictures instead of text: mpv cannot show them as a second line, nor restyle them.
pub fn is_picture_subtitle(s: &MediaStream) -> bool {
    let codec = s.codec.as_deref().unwrap_or_default().to_ascii_lowercase();
    ["pgssub", "pgs", "hdmv_pgs_subtitle", "dvdsub", "dvd_subtitle", "vobsub", "dvbsub", "dvb_subtitle"].contains(&codec.as_str())
}

/// Subtitle streams mpv can show as a second line (PLAY-054/W03 with mpv `secondary-sid`): text
/// tracks delivered to the client (not burned in), other than the first line.
pub fn second_line_candidates(tracks: &[MediaStream], first: i32) -> Vec<MediaStream> {
    let text = |s: &MediaStream| !is_picture_subtitle(s) && s.delivery_method != Some(SubtitleDeliveryMethod::Encode);
    if first < 0 || !tracks.iter().any(|s| s.index == Some(first) && text(s)) {
        return Vec::new();
    }
    tracks.iter().filter(|s| s.index != Some(first) && text(s)).cloned().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn title_year_rule() {
        let movie = BaseItemDto { r#type: Some(BaseItemKind::Movie), production_year: Some(2021), premiere_date: Some("2020-05-01T00:00:00Z".into()), ..Default::default() };
        assert_eq!(title_year(&movie), Some(2021));
        let ep = BaseItemDto { r#type: Some(BaseItemKind::Episode), production_year: Some(2019), premiere_date: Some("2018-02-03T00:00:00Z".into()), ..Default::default() };
        assert_eq!(title_year(&ep), Some(2018));
        assert_eq!(title_year(&BaseItemDto { r#type: Some(BaseItemKind::Episode), ..Default::default() }), None);
    }

    #[test]
    fn offset_text() {
        assert_eq!(parse_offset_text("1.5s"), Some(1.5));
        assert_eq!(parse_offset_text("-0.3"), Some(-0.3));
        assert_eq!(parse_offset_text("+2s"), Some(2.0));
        assert_eq!(parse_offset_text("99"), Some(99.0));
        assert_eq!(parse_offset_text("-9999"), Some(-600.0));
        assert_eq!(parse_offset_text("abc"), None);
        assert_eq!(parse_offset_text(""), None);
    }

    #[test]
    fn rates() {
        assert_eq!(next_rate(1.0, 1), 1.25);
        assert_eq!(next_rate(4.0, 1), 4.0);
        assert_eq!(next_rate(0.5, -1), 0.5);
        assert_eq!((next_rate(1.25, 1), next_rate(1.25, -1)), (1.5, 1.0));
        // One from elsewhere.
        assert_eq!((next_rate(1.1, 1), next_rate(1.1, -1)), (1.25, 1.0));
        assert_eq!((next_rate(3.2, 1), next_rate(3.2, -1)), (3.5, 3.0));
        assert_eq!((next_rate(5.0, 1), next_rate(5.0, -1)), (5.0, 4.0));
        assert_eq!((next_rate(0.3, 1), next_rate(0.3, -1)), (0.5, 0.3));
    }

    #[test]
    fn quality_aside_text() {
        let auto = QualityOption { name: "Auto".into(), bitrate: 0, selected: true, auto_text: Some("10 Mbps".into()) };
        assert_eq!(quality_aside(std::slice::from_ref(&auto), false), "Auto - Direct");
        assert_eq!(quality_aside(&[auto], true), "Auto 10 Mbps");
        let fixed = QualityOption { name: "8 Mbps".into(), bitrate: 8_000_000, selected: true, auto_text: None };
        assert_eq!(quality_aside(&[fixed], true), "8 Mbps");
    }

    #[test]
    fn title_block_items() {
        let special = |s: &str| format!("Special - {s}");
        let ep = BaseItemDto {
            r#type: Some(BaseItemKind::Episode),
            name: Some("Pilot".into()),
            series_name: Some("Color Bars".into()),
            index_number: Some(3),
            parent_index_number: Some(1),
            ..Default::default()
        };
        assert_eq!(title_parts_with(&ep, &special), ("Color Bars".to_string(), vec!["S1:E3".to_string(), "Pilot".to_string()]));
        let sp = BaseItemDto { parent_index_number: Some(0), ..ep.clone() };
        assert_eq!(title_parts_with(&sp, &special).1, vec!["Special - Pilot".to_string()]);
        // A movie whose name already carries the year: the year shows once, as its own item.
        let movie = BaseItemDto {
            r#type: Some(BaseItemKind::Movie),
            name: Some("Test Pattern (2024)".into()),
            production_year: Some(2024),
            ..Default::default()
        };
        assert_eq!(title_parts_with(&movie, &special), ("Test Pattern".to_string(), vec!["2024".to_string()]));
        let plain = BaseItemDto { r#type: Some(BaseItemKind::Movie), name: Some("Tenbit".into()), production_year: Some(2022), ..Default::default() };
        assert_eq!(title_parts_with(&plain, &special), ("Tenbit".to_string(), vec!["2022".to_string()]));
    }

    #[test]
    fn track_details_tell_duplicates_apart() {
        let s = MediaStream { index: Some(4), display_title: Some("Spanish - SUBRIP".into()), is_external: Some(true), ..Default::default() };
        assert_eq!(track_detail(&s, true), "External  #4");
        let t = MediaStream { index: Some(2), display_title: Some("English - AAC".into()), title: Some("Commentary".into()), ..Default::default() };
        assert_eq!(track_detail(&t, false), "Commentary");
        let same = MediaStream { display_title: Some("Commentary - English".into()), title: Some("Commentary".into()), ..Default::default() };
        assert_eq!(track_detail(&same, false), "");
        // "External" in the display title is not repeated.
        let ext = MediaStream { index: Some(9), display_title: Some("French - SUBRIP - External".into()), is_external: Some(true), ..Default::default() };
        assert_eq!(track_detail(&ext, false), "");
        assert_eq!(track_detail(&ext, true), "#9");
    }

    #[test]
    fn track_names() {
        assert_eq!(track_name("French - SUBRIP - External"), "French - SRT - External");
        assert_eq!(track_name("English - TRUEHD - 7.1 - Default"), "English - TrueHD - 7.1 - Default");
        assert_eq!(track_name("Japanese - PGSSUB"), "Japanese - PGS");
        assert_eq!(track_name("Commentary"), "Commentary");
    }

    #[test]
    fn quality_button() {
        let auto = QualityOption { name: "Auto".into(), bitrate: 0, selected: true, auto_text: Some("10 Mbps".into()) };
        assert_eq!(quality_button_text(&[auto], "Auto"), "Auto");
        let fixed = QualityOption { name: "8 Mbps".into(), bitrate: 8_000_000, selected: true, auto_text: None };
        assert_eq!(quality_button_text(&[fixed], "Auto"), "8 Mbps");
    }

    #[test]
    fn brightness_icons() {
        assert_eq!(brightness_icon(100.0), "brightness_high");
        assert_eq!(brightness_icon(50.0), "brightness_medium");
        assert_eq!(brightness_icon(MIN_BRIGHTNESS), "brightness_low");
    }

    #[test]
    fn dimming_scales_the_picture() {
        assert_eq!(dim_of(100.0), 0.0);
        assert!((dim_of(75.0) - 0.25).abs() < 1e-9);
        assert!((dim_of(0.0) - 0.8).abs() < 1e-9, "a fifth of the picture stays");
        assert_eq!(dim_of(140.0), 0.0);
    }

    #[test]
    fn subtitle_lift() {
        // OSD hidden or not needed: the configured position.
        assert_eq!(lifted_sub_pos(100.0, true, 22.0, 0.0, 720.0), 100.0);
        assert_eq!(lifted_sub_pos(100.0, true, 200.0, 140.0, 720.0), 100.0);
        // Top-aligned subtitles never move.
        assert_eq!(lifted_sub_pos(100.0, false, 22.0, 140.0, 500.0), 100.0);
        assert_eq!(lifted_sub_pos(10.0, true, 22.0, 140.0, 500.0), 10.0);
        // 500 px window, default margin (22 scaled = 15.3 px): lift by (140 − 15.3) of 484.7 px.
        let p = lifted_sub_pos(100.0, true, 22.0, 140.0, 500.0);
        assert!((p - 74.3).abs() < 0.11, "{p}");
        // The lifted line's bottom gap reaches the clearance.
        let margin = 22.0 * 500.0 / 720.0;
        let gap = margin + (100.0 - p) / 100.0 * (500.0 - margin);
        assert!((gap - 140.0).abs() < 1.0, "{gap}");
        // A user position already above the controls is kept; a lower one is lifted further.
        assert_eq!(lifted_sub_pos(60.0, true, 22.0, 140.0, 500.0), 60.0);
        assert!(lifted_sub_pos(95.0, true, 22.0, 140.0, 500.0) < 95.0);
        // Never below 0 on a tiny window.
        assert!(lifted_sub_pos(100.0, true, 22.0, 400.0, 300.0) >= 0.0);
    }

    #[test]
    fn time_label_reserves_the_widest_form() {
        assert_eq!(time_template("2:10:25"), "0:00:00 / -0:00:00");
        assert_eq!(time_template("1:30"), "0:00 / -0:00");
        assert_eq!(time_template(""), "00:00 / -00:00");
    }

    #[test]
    fn segments_on_the_bar() {
        let seg = |s: Option<i64>, e: Option<i64>| MediaSegmentDto { start_ticks: s, end_ticks: e, ..Default::default() };
        let d = 600 * 10_000_000;
        let r = segment_ranges(&[seg(Some(0), Some(60 * 10_000_000)), seg(Some(540 * 10_000_000), None), seg(Some(10), Some(5))], d);
        assert_eq!(r, vec![(0.0, 0.1), (0.9, 1.0)]);
        assert!(segment_ranges(&[seg(Some(0), Some(1))], 0).is_empty());
    }

    #[test]
    fn the_offset_slider_reaches_the_offset() {
        assert_eq!(delay_limit(30.0, 2.0), 30.0);
        assert_eq!(delay_limit(30.0, -41.5), 50.0);
        assert_eq!(delay_limit(50.0, 1.0), 50.0, "it does not jump back under the finger");
    }

    #[test]
    fn an_added_file_shows_its_name_once() {
        let s = MediaStream {
            index: Some(own_subtitles::BASE + 1),
            display_title: Some("Japanese (file)".into()),
            title: Some("Show - 05.srt".into()),
            is_external: Some(true),
            ..Default::default()
        };
        assert_eq!(track_detail(&s, true), "Show - 05.srt");
    }

    #[test]
    fn titles_for_a_window() {
        let special = |s: &str| s.to_owned();
        let film = |name: &str| BaseItemDto { name: Some(name.into()), r#type: Some(BaseItemKind::Movie), production_year: Some(1999), ..Default::default() };
        assert_eq!(title(&film("Sand"), &special), "Sand (1999)");
        assert_eq!(title(&film("Sand (1999)"), &special), "Sand (1999)");
        let episode = BaseItemDto {
            name: Some("The Door".into()),
            r#type: Some(BaseItemKind::Episode),
            series_name: Some("Halls".into()),
            parent_index_number: Some(1),
            index_number: Some(4),
            ..Default::default()
        };
        assert_eq!(title(&episode, &special), "Halls - 4. The Door");
    }

    #[test]
    fn a_wished_position_shows_until_the_player_is_there() {
        let to = |to, age, near| Some(Wish { to, age, near });
        assert_eq!(shown_position(10.0, None), (10.0, false));
        assert_eq!(shown_position(10.0, to(300.0, 0.4, false)), (300.0, true));
        assert_eq!(shown_position(299.5, to(300.0, 0.4, false)), (299.5, false), "it is there");
        assert_eq!(shown_position(10.0, to(300.0, 3.1, false)), (10.0, false), "it never came");
        // As near as the film allows: a little before.
        assert_eq!(shown_position(291.0, to(300.0, 0.4, false)), (300.0, true));
        assert_eq!(shown_position(291.0, to(300.0, 0.4, true)), (291.0, false));
        assert_eq!(shown_position(340.0, to(300.0, 0.4, true)), (300.0, true), "still on the way back");
        assert_eq!(shown_position(265.0, to(300.0, 0.4, true)), (300.0, true), "still on the way there");
    }

    #[test]
    fn only_a_long_way_in_a_long_film_may_end_nearby() {
        let film = 7200.0;
        assert!(may_be_near(100.0, 3000.0, film));
        assert!(may_be_near(3000.0, 100.0, film));
        assert!(!may_be_near(3000.0, 3029.0, film), "it could end where it began");
        assert!(!may_be_near(3000.0, 2971.0, film));
        assert!(!may_be_near(100.0, 7190.0, film), "the end is the end");
        assert!(!may_be_near(10.0, 300.0, 590.0), "short: it would show on the bar");
    }

    #[test]
    fn elapsed_and_remaining_make_the_whole() {
        assert_eq!(remaining_secs(38.4, 120.0), 82.0);
        assert_eq!(remaining_secs(38.0, 120.0), 82.0);
        assert_eq!(remaining_secs(130.0, 120.0), 0.0);
    }

    #[test]
    fn the_chapter_at_a_moment() {
        let starts = [0.0, 60.0, 120.0];
        assert_eq!([0.0, 59.9, 59.96, 200.0].map(|s| chapter_index(&starts, s)), [Some(0), Some(0), Some(1), Some(2)]);
        assert_eq!(chapter_index(&[5.0], 1.0), None);
    }

    #[test]
    fn a_second_line_is_text_beside_text() {
        let s = |index: i32, codec: &str| MediaStream { index: Some(index), codec: Some(codec.into()), ..Default::default() };
        let burned = MediaStream { delivery_method: Some(SubtitleDeliveryMethod::Encode), ..s(6, "subrip") };
        let tracks = [s(2, "subrip"), s(3, "ass"), s(4, "PGSSUB"), burned];
        let of = |first: i32| second_line_candidates(&tracks, first).iter().filter_map(|s| s.index).collect::<Vec<_>>();
        assert_eq!(of(2), [3]);
        assert!(of(-1).is_empty() && of(4).is_empty() && of(6).is_empty());
    }

    #[test]
    fn a_sentence_stays_longer_than_a_number() {
        let ms = |t: &str| flash_time(t).as_millis();
        assert_eq!((ms(""), ms("1.25x"), ms(&"x".repeat(26)), ms(&"x".repeat(200))), (500, 800, 1250, 2600));
    }
}
