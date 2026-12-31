//! The text of a Japanese line that is drawn here and not by mpv: mpv's `sub-text/ass-full` lines, the file pre-fetched from Jellyfin (ASS, SRT, WebVTT),
//! override-tag stripping with an index map, and the dialogue / sign classification of ASS
//! styles.

use std::collections::HashMap;
use std::ops::Range;

use crate::style::{Rgba, parse_ass_color};

/// One `Dialogue:` event as mpv reports it in `sub-text/ass-full`.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct DialogueEvent {
    pub layer: i32,
    /// File time in seconds (no sub-delay, no transcode offset).
    pub start: f64,
    pub end: f64,
    pub style: String,
    pub name: String,
    pub margin_l: i32,
    pub margin_r: i32,
    pub margin_v: i32,
    pub effect: String,
    /// The raw ASS text (override tags included).
    pub text: String,
}

/// `h:mm:ss.cc` (also `hh:mm:ss.ccc`) → seconds.
pub fn parse_ass_time(s: &str) -> Option<f64> {
    let s = s.trim();
    let mut parts = s.split(':');
    let h: f64 = parts.next()?.trim().parse().ok()?;
    let m: f64 = parts.next()?.trim().parse().ok()?;
    let sec: f64 = parts.next()?.trim().parse().ok()?;
    if parts.next().is_some() {
        return None;
    }
    Some(h * 3600.0 + m * 60.0 + sec)
}

/// Parse one line of mpv's `ass-full` format: `Dialogue: Layer,Start,End,Style,Name,MarginL,
/// MarginR,MarginV,Effect,Text`, split on the first nine commas (Text may contain commas). The
/// order is fixed by mpv (`sub/sd_ass.c`), whatever the track's `[Events] Format` line says.
pub fn parse_ass_full_line(line: &str) -> Option<DialogueEvent> {
    let rest = line.strip_prefix("Dialogue:")?.trim_start();
    let f: Vec<&str> = rest.splitn(10, ',').collect();
    if f.len() < 10 {
        return None;
    }
    let int = |s: &str| s.trim().parse::<i32>().unwrap_or(0);
    Some(DialogueEvent {
        layer: int(f[0]),
        start: parse_ass_time(f[1])?,
        end: parse_ass_time(f[2])?,
        style: f[3].trim().to_owned(),
        name: f[4].to_owned(),
        margin_l: int(f[5]),
        margin_r: int(f[6]),
        margin_v: int(f[7]),
        effect: f[8].to_owned(),
        text: f[9].to_owned(),
    })
}

/// All events of an `ass-full` value (one line per current event, no trailing newline).
pub fn parse_ass_full(value: &str) -> Vec<DialogueEvent> {
    value.split('\n').map(|l| l.trim_end_matches('\r')).filter_map(parse_ass_full_line).collect()
}

/// `[Script Info]` values that change how the dialogue is drawn.
#[derive(Debug, Clone, PartialEq)]
pub struct ScriptInfo {
    pub play_res_x: f64,
    pub play_res_y: f64,
    pub wrap_style: u8,
    pub scaled_border: bool,
}

impl Default for ScriptInfo {
    fn default() -> Self {
        ScriptInfo { play_res_x: 0.0, play_res_y: 0.0, wrap_style: 0, scaled_border: true }
    }
}

impl ScriptInfo {
    /// PlayResX/Y as libass resolves missing values: 384×288 when both are missing, else the
    /// missing one from the other in 4:3 (1280×1024 special-cased like libass).
    pub fn play_res(&self) -> (f64, f64) {
        match (self.play_res_x > 0.0, self.play_res_y > 0.0) {
            (true, true) => (self.play_res_x, self.play_res_y),
            (false, false) => (384.0, 288.0),
            (true, false) => (self.play_res_x, if self.play_res_x == 1280.0 { 1024.0 } else { self.play_res_x * 3.0 / 4.0 }),
            (false, true) => (if self.play_res_y == 1024.0 { 1280.0 } else { self.play_res_y * 4.0 / 3.0 }, self.play_res_y),
        }
    }
}

/// One `[V4+ Styles]` entry.
#[derive(Debug, Clone, PartialEq)]
pub struct AssStyle {
    pub name: String,
    pub fontname: String,
    pub fontsize: f64,
    pub primary: Rgba,
    pub outline_colour: Rgba,
    pub back: Rgba,
    pub bold: bool,
    pub italic: bool,
    pub border_style: i32,
    pub outline: f64,
    pub shadow: f64,
    /// Numpad alignment 1–9.
    pub alignment: i32,
    pub margin_l: f64,
    pub margin_r: f64,
    pub margin_v: f64,
}

impl Default for AssStyle {
    fn default() -> Self {
        AssStyle {
            name: "Default".into(),
            fontname: "Arial".into(),
            fontsize: 18.0,
            primary: Rgba::WHITE,
            outline_colour: Rgba::BLACK,
            back: Rgba::BLACK,
            bold: false,
            italic: false,
            border_style: 1,
            outline: 2.0,
            shadow: 2.0,
            alignment: 2,
            margin_l: 10.0,
            margin_r: 10.0,
            margin_v: 10.0,
        }
    }
}

/// One cue of a parsed file.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Cue {
    pub start: f64,
    pub end: f64,
    /// ASS style ("" for SRT / WebVTT).
    pub style: String,
    pub layer: i32,
    /// Raw text: ASS text with override tags, or SRT / WebVTT text with `\n` line breaks
    /// (WebVTT ruby kept, other WebVTT tags removed).
    pub text: String,
}

/// A parsed ASS script (or mpv's `sub-ass-extradata`, which has no `[Events]`).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct AssScript {
    pub info: ScriptInfo,
    pub styles: Vec<AssStyle>,
    pub events: Vec<Cue>,
}

fn yes(v: &str) -> bool {
    let v = v.trim().to_ascii_lowercase();
    v == "yes" || v == "1" || v == "-1" || v == "true"
}

/// Parse an ASS / SSA script. Style and event fields follow the section's `Format:` line.
pub fn parse_ass(src: &str) -> AssScript {
    let mut script = AssScript::default();
    let mut section = String::new();
    let mut style_format: Vec<String> = Vec::new();
    let mut event_format: Vec<String> = Vec::new();
    for raw in src.trim_start_matches('\u{feff}').lines() {
        let line = raw.trim_end_matches('\r');
        let t = line.trim();
        if t.starts_with('[') && t.ends_with(']') {
            section = t[1..t.len() - 1].trim().to_ascii_lowercase();
            continue;
        }
        let Some((key, value)) = t.split_once(':') else { continue };
        let key = key.trim();
        let value = value.trim_start();
        match section.as_str() {
            "script info" => match key.to_ascii_lowercase().as_str() {
                "playresx" => script.info.play_res_x = value.trim().parse().unwrap_or(0.0),
                "playresy" => script.info.play_res_y = value.trim().parse().unwrap_or(0.0),
                "wrapstyle" => script.info.wrap_style = value.trim().parse().unwrap_or(0),
                "scaledborderandshadow" => script.info.scaled_border = yes(value),
                _ => {}
            },
            "v4+ styles" | "v4 styles" | "v4 styles+" => {
                if key.eq_ignore_ascii_case("format") {
                    style_format = value.split(',').map(|s| s.trim().to_ascii_lowercase()).collect();
                } else if key.eq_ignore_ascii_case("style") {
                    let format: Vec<String> = if style_format.is_empty() { default_style_format() } else { style_format.clone() };
                    let fields: Vec<&str> = value.splitn(format.len().max(1), ',').collect();
                    script.styles.push(style_from_fields(&format, &fields, section != "v4+ styles"));
                }
            }
            "events" => {
                if key.eq_ignore_ascii_case("format") {
                    event_format = value.split(',').map(|s| s.trim().to_ascii_lowercase()).collect();
                } else if key.eq_ignore_ascii_case("dialogue") {
                    let format: Vec<String> = if event_format.is_empty() { default_event_format() } else { event_format.clone() };
                    let fields: Vec<&str> = value.splitn(format.len().max(1), ',').collect();
                    let get = |name: &str| format.iter().position(|f| f == name).and_then(|i| fields.get(i)).copied().unwrap_or("");
                    let (Some(start), Some(end)) = (parse_ass_time(get("start")), parse_ass_time(get("end"))) else { continue };
                    script.events.push(Cue {
                        start,
                        end,
                        style: get("style").trim().trim_start_matches('*').to_owned(),
                        layer: get("layer").trim().parse().unwrap_or(0),
                        text: get("text").to_owned(),
                    });
                }
            }
            _ => {}
        }
    }
    script
}

fn default_style_format() -> Vec<String> {
    "name,fontname,fontsize,primarycolour,secondarycolour,outlinecolour,backcolour,bold,italic,underline,strikeout,scalex,scaley,spacing,angle,borderstyle,outline,shadow,alignment,marginl,marginr,marginv,encoding"
        .split(',')
        .map(str::to_owned)
        .collect()
}

fn default_event_format() -> Vec<String> {
    "layer,start,end,style,name,marginl,marginr,marginv,effect,text".split(',').map(str::to_owned).collect()
}

/// SSA (v4) alignment 1–11 (legacy numbering) → numpad.
fn ssa_alignment(a: i32) -> i32 {
    let v = match a & 12 {
        4 => 6, // top (vertical 1 → +6)
        8 => 3, // middle
        _ => 0, // bottom
    };
    (a & 3).clamp(1, 3) + v
}

fn style_from_fields(format: &[String], fields: &[&str], legacy: bool) -> AssStyle {
    let get = |name: &str| format.iter().position(|f| f == name).and_then(|i| fields.get(i)).map(|s| s.trim());
    let num = |name: &str, d: f64| get(name).and_then(|v| v.parse::<f64>().ok()).unwrap_or(d);
    let color = |name: &str, d: Rgba| get(name).and_then(parse_ass_color).unwrap_or(d);
    let d = AssStyle::default();
    let alignment = num("alignment", 2.0) as i32;
    AssStyle {
        name: get("name").unwrap_or("Default").trim_start_matches('*').to_owned(),
        fontname: get("fontname").unwrap_or("").to_owned(),
        fontsize: num("fontsize", d.fontsize),
        primary: color("primarycolour", d.primary),
        outline_colour: color("outlinecolour", d.outline_colour),
        back: color("backcolour", d.back),
        bold: get("bold").is_some_and(|v| v != "0" && !v.is_empty()),
        italic: get("italic").is_some_and(|v| v != "0" && !v.is_empty()),
        border_style: num("borderstyle", 1.0) as i32,
        outline: num("outline", d.outline),
        shadow: num("shadow", d.shadow),
        alignment: if legacy { ssa_alignment(alignment) } else { alignment },
        margin_l: num("marginl", d.margin_l),
        margin_r: num("marginr", d.margin_r),
        margin_v: num("marginv", d.margin_v),
    }
}

fn parse_srt_time(s: &str) -> Option<f64> {
    // 00:01:02,345 (also a dot, and WebVTT's optional hours: 01:02.345).
    let s = s.trim().replace(',', ".");
    let parts: Vec<&str> = s.split(':').collect();
    let (h, m, sec) = match parts.as_slice() {
        [h, m, s] => (h.parse::<f64>().ok()?, m.parse::<f64>().ok()?, s.parse::<f64>().ok()?),
        [m, s] => (0.0, m.parse::<f64>().ok()?, s.parse::<f64>().ok()?),
        _ => return None,
    };
    Some(h * 3600.0 + m * 60.0 + sec)
}

/// Parse an SRT file. HTML-like tags other than ruby are removed (`<i>`, `<font>` …), and ASS
/// override blocks (`{\an8}`), as in what mpv hands back.
pub fn parse_srt(src: &str) -> Vec<Cue> {
    let src = src.trim_start_matches('\u{feff}').replace("\r\n", "\n").replace('\r', "\n");
    let mut out = Vec::new();
    for block in src.split("\n\n") {
        let mut lines = block.lines().skip_while(|l| !l.contains("-->"));
        let Some(timing) = lines.next() else { continue };
        let Some((a, b)) = timing.split_once("-->") else { continue };
        let b = b.split_whitespace().next().unwrap_or("");
        let (Some(start), Some(end)) = (parse_srt_time(a), parse_srt_time(b)) else { continue };
        let text = lines.collect::<Vec<_>>().join("\n");
        if text.trim().is_empty() {
            continue;
        }
        out.push(Cue { start, end, text: strip_ass(&strip_markup_keep_ruby(&text), false).text, ..Default::default() });
    }
    out
}

/// Parse a WebVTT file: cue settings dropped, voice / class / italic tags removed, ruby kept.
pub fn parse_vtt(src: &str) -> Vec<Cue> {
    let src = src.trim_start_matches('\u{feff}').replace("\r\n", "\n").replace('\r', "\n");
    let mut out = Vec::new();
    for block in src.split("\n\n") {
        let mut lines = block.lines().skip_while(|l| !l.contains("-->"));
        let Some(timing) = lines.next() else { continue };
        if block.trim_start().starts_with("NOTE") || block.trim_start().starts_with("STYLE") {
            continue;
        }
        let Some((a, b)) = timing.split_once("-->") else { continue };
        let b = b.split_whitespace().next().unwrap_or("");
        let (Some(start), Some(end)) = (parse_srt_time(a), parse_srt_time(b)) else { continue };
        let text = lines.collect::<Vec<_>>().join("\n");
        if text.trim().is_empty() {
            continue;
        }
        out.push(Cue { start, end, text: decode_entities(&strip_markup_keep_ruby(&text)), ..Default::default() });
    }
    out
}

fn decode_entities(s: &str) -> String {
    s.replace("&lt;", "<").replace("&gt;", ">").replace("&nbsp;", "\u{a0}").replace("&lrm;", "").replace("&rlm;", "").replace("&amp;", "&")
}

/// Remove markup tags except `<ruby>`, `<rt>`, `<rp>`, `<rb>` (the furigana pre-pass reads them).
pub fn strip_markup_keep_ruby(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(i) = rest.find('<') {
        out.push_str(&rest[..i]);
        let tail = &rest[i..];
        let Some(close) = tail.find('>') else {
            out.push_str(tail);
            return out;
        };
        let tag = &tail[1..close];
        let name = tag.trim_start_matches('/').split(|c: char| c == '.' || c == ' ' || c == '>').next().unwrap_or("").to_ascii_lowercase();
        if matches!(name.as_str(), "ruby" | "rt" | "rp" | "rb") {
            out.push_str(&tail[..=close]);
        }
        rest = &tail[close + 1..];
    }
    out.push_str(rest);
    out
}

/// The WebVTT cue of the file that a live event shows (mpv's live text loses the ruby; the file's
/// cue keeps it), as an index into `cues`: a cue starting within 50 ms of `start` whose text, with
/// the ruby tags removed and the readings left inline (as mpv shows them), is `live_text`
/// (whitespace ignored). Cues in `taken` are already shown by another event. Only when the text
/// matches no cue and a single cue starts there is that cue taken anyway; otherwise `None` (the
/// live text is drawn as it is), so two cues starting together never show the same text twice.
pub fn matching_cue(cues: &[Cue], start: f64, live_text: &str, taken: &[usize]) -> Option<usize> {
    let near: Vec<usize> = (0..cues.len()).filter(|&i| (cues[i].start - start).abs() <= 0.05).collect();
    let key = vtt_compare_key(live_text);
    if let Some(&i) = near.iter().find(|&&i| !taken.contains(&i) && vtt_compare_key(&cues[i].text) == key) {
        return Some(i);
    }
    match near.as_slice() {
        [only] if !taken.contains(only) => Some(*only),
        _ => None,
    }
}

/// A cue text for comparison with mpv's: the ruby tags removed with the readings left inline,
/// whitespace dropped.
fn vtt_compare_key(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(i) = rest.find('<') {
        out.push_str(&rest[..i]);
        let tail = &rest[i..];
        let ruby_close = tail.find('>').filter(|&close| {
            let name = tail[1..close].trim_start_matches('/').split(|c: char| c == '.' || c == ' ').next().unwrap_or("").to_ascii_lowercase();
            matches!(name.as_str(), "ruby" | "rt" | "rp" | "rb")
        });
        match ruby_close {
            Some(close) => rest = &tail[close + 1..],
            None => {
                out.push('<');
                rest = &tail[1..];
            }
        }
    }
    out.push_str(rest);
    out.chars().filter(|c| !c.is_whitespace()).collect()
}

/// A cue time on mpv's playback timeline (the timeline of `time-pos` and `sub-start`):
/// `play = (file − transcoding_offset) / sub-speed + sub-delay`.
pub fn play_time(file_secs: f64, transcoding_offset_secs: f64, sub_speed: f64, sub_delay: f64) -> f64 {
    let speed = if sub_speed > 0.0 { sub_speed } else { 1.0 };
    (file_secs - transcoding_offset_secs) / speed + sub_delay
}

/// The file time of a moment on the playback timeline: undoes [`play_time`].
pub fn file_time(play_secs: f64, transcoding_offset_secs: f64, sub_speed: f64, sub_delay: f64) -> f64 {
    let speed = if sub_speed > 0.0 { sub_speed } else { 1.0 };
    (play_secs - sub_delay) * speed + transcoding_offset_secs
}

// ------------------------------------------------------------------------------- Tag stripping

/// An ASS event's text with the override tags removed.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Stripped {
    /// Visible text; `\N` became `\n`, `\h` a no-break space.
    pub text: String,
    /// For every byte offset of `text` (and its end), the byte offset in the raw text.
    pub map: Vec<usize>,
    /// Italic byte ranges of `text`.
    pub italic: Vec<Range<usize>>,
    /// `\c` / `\1c` colour ranges of `text`.
    pub colors: Vec<(Range<usize>, Rgba)>,
    /// `\an` of the event (the first one wins, as in libass).
    pub an: Option<i32>,
    /// `\fad(in, out)` in milliseconds.
    pub fad: Option<(u32, u32)>,
    /// `\pos`, `\move`, `\clip`, `\p1`, `\k*`, `\t` or `\frz` (positioned / typeset / karaoke).
    pub typeset: bool,
    /// `\alpha` or `\1a`…`\4a`.
    pub alpha: bool,
    /// Styles named by `\r<Style>`.
    pub resets: Vec<String>,
}

fn parse_args(s: &str) -> Vec<f64> {
    s.trim_start_matches('(').trim_end_matches(')').split(',').filter_map(|v| v.trim().parse::<f64>().ok()).collect()
}

/// Strip the override tags of an ASS text. `italic` is the style's italic flag (the start state);
/// `\r` goes back to it.
pub fn strip_ass(raw: &str, italic: bool) -> Stripped {
    let mut s = Stripped { text: String::with_capacity(raw.len()), map: Vec::with_capacity(raw.len() + 1), ..Default::default() };
    let mut italic_on = italic;
    let mut color: Option<Rgba> = None;
    let push = |s: &mut Stripped, c: char, at: usize, italic_on: bool, color: Option<Rgba>| {
        let start = s.text.len();
        for k in 0..c.len_utf8() {
            s.map.push(at + k);
        }
        s.text.push(c);
        let end = s.text.len();
        if italic_on {
            if let Some(r) = s.italic.last_mut().filter(|r| r.end == start) {
                r.end = end;
            } else {
                s.italic.push(start..end);
            }
        }
        if let Some(col) = color {
            if let Some((r, _)) = s.colors.last_mut().filter(|(r, c)| r.end == start && *c == col) {
                r.end = end;
            } else {
                s.colors.push((start..end, col));
            }
        }
    };
    let mut i = 0;
    while i < raw.len() {
        let rest = &raw[i..];
        if rest.starts_with('{') {
            let Some(close) = rest.find('}') else {
                // An unclosed block is text (libass shows it).
                push(&mut s, '{', i, italic_on, color);
                i += 1;
                continue;
            };
            for tag in rest[1..close].split('\\').skip(1) {
                let tag = tag.trim();
                let lower = tag.to_ascii_lowercase();
                if lower == "i1" {
                    italic_on = true;
                } else if lower == "i0" {
                    italic_on = false;
                } else if lower == "i" {
                    // `\i` without an argument goes back to the style.
                    italic_on = italic;
                } else if let Some(a) = lower.strip_prefix("an") {
                    if s.an.is_none() {
                        s.an = a.trim().parse().ok().filter(|v| (1..=9).contains(v));
                    }
                } else if let Some(args) = lower.strip_prefix("fad").filter(|_| !lower.starts_with("fade")) {
                    let v = parse_args(args);
                    if v.len() >= 2 {
                        s.fad = Some((v[0].max(0.0) as u32, v[1].max(0.0) as u32));
                    }
                } else if lower.starts_with("fade(") {
                    // \fade(a1,a2,a3,t1,t2,t3,t4): the in / out durations.
                    let v = parse_args(&lower[4..]);
                    if v.len() >= 7 {
                        s.fad = Some(((v[4] - v[3]).max(0.0) as u32, (v[6] - v[5]).max(0.0) as u32));
                    }
                } else if lower.starts_with("pos(")
                    || lower.starts_with("move(")
                    || lower.starts_with("clip(")
                    || lower.starts_with("iclip(")
                    || lower.starts_with("org(")
                    || lower.starts_with("t(")
                    || lower.starts_with("frz")
                    || lower.starts_with("fr") && lower[2..].starts_with(|c: char| c == '-' || c.is_ascii_digit())
                    || (lower.starts_with('p') && lower[1..].trim().parse::<i32>().is_ok_and(|v| v > 0))
                    || lower.starts_with("kf")
                    || lower.starts_with("ko")
                    || (lower.starts_with('k') && lower[1..].trim().parse::<f64>().is_ok())
                {
                    s.typeset = true;
                } else if lower.starts_with("alpha") || lower.get(..2).is_some_and(|p| matches!(p, "1a" | "2a" | "3a" | "4a")) {
                    s.alpha = true;
                } else if lower.starts_with("1c") || (lower.starts_with('c') && !lower.starts_with("clip")) {
                    let v = if lower.starts_with("1c") { &tag[2..] } else { &tag[1..] };
                    color = if v.trim().is_empty() { None } else { parse_ass_color(v) };
                } else if lower.starts_with('r') && !lower.starts_with("rnd") {
                    italic_on = italic;
                    color = None;
                    let name = tag[1..].trim();
                    if !name.is_empty() {
                        s.resets.push(name.to_owned());
                    }
                }
            }
            i += close + 1;
            continue;
        }
        if rest.starts_with("\\N") {
            push(&mut s, '\n', i, italic_on, color);
            i += 2;
            continue;
        }
        if rest.starts_with("\\n") {
            // A soft break: a space unless WrapStyle 2 (the layout treats it as a space).
            push(&mut s, ' ', i, italic_on, color);
            i += 2;
            continue;
        }
        if rest.starts_with("\\h") {
            push(&mut s, '\u{a0}', i, italic_on, color);
            i += 2;
            continue;
        }
        let c = rest.chars().next().unwrap_or(' ');
        push(&mut s, c, i, italic_on, color);
        i += c.len_utf8();
    }
    s.map.push(raw.len());
    s
}

/// Plain text (SRT, WebVTT, mpv's `sub-text`) in the same shape: no tags left to strip.
pub fn plain(text: &str) -> Stripped {
    let mut map: Vec<usize> = (0..text.len()).collect();
    map.push(text.len());
    Stripped { text: text.to_owned(), map, ..Default::default() }
}

/// Map a byte range of the stripped text through a second index map (`outer` maps the furigana
/// pre-pass's output to its input, which is this text).
pub fn compose_ranges(ranges: &[Range<usize>], inner_to_outer: &[usize], text_len: usize) -> Vec<Range<usize>> {
    // `inner_to_outer[k]` = position in this text of byte `k` of the final text; ranges of this
    // text are mapped to the final text by the first final byte at or after each bound.
    let find = |pos: usize| inner_to_outer.iter().position(|&p| p >= pos).unwrap_or(text_len);
    ranges.iter().map(|r| find(r.start)..find(r.end)).filter(|r| r.start < r.end).collect()
}

// ---------------------------------------------------------------------------- Classification

/// Whether an ASS style is dialogue (drawn by the app) or a sign (left to mpv).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StyleClass {
    Dialogue,
    Sign,
}

const SIGN_WORDS: &[&str] = &["sign", "signs", "song", "op", "ed", "kara", "karaoke", "title", "note", "notes", "insert", "logo"];

/// The words of a style name: split at spaces, punctuation, digits and lower-to-upper case
/// changes (and before the last capital of a capital run followed by a small letter), lower case.
pub fn name_words(name: &str) -> Vec<String> {
    let chars: Vec<char> = name.chars().collect();
    let mut words = Vec::new();
    let mut cur = String::new();
    for (i, &c) in chars.iter().enumerate() {
        if !c.is_alphabetic() {
            if !cur.is_empty() {
                words.push(std::mem::take(&mut cur));
            }
            continue;
        }
        if let Some(&prev) = i.checked_sub(1).and_then(|p| chars.get(p)) {
            let next_lower = chars.get(i + 1).is_some_and(|n| n.is_lowercase());
            let boundary = (prev.is_lowercase() && c.is_uppercase()) || (prev.is_uppercase() && c.is_uppercase() && next_lower);
            if boundary && !cur.is_empty() {
                words.push(std::mem::take(&mut cur));
            }
        }
        cur.extend(c.to_lowercase());
    }
    if !cur.is_empty() {
        words.push(cur);
    }
    words
}

/// A style whose name marks it as typesetting ("Signs", "OP Romaji", "SongJP", …). Whole words
/// only: "Top" and "Main Top" stay dialogue.
pub fn sign_name(name: &str) -> bool {
    name_words(name).iter().any(|w| SIGN_WORDS.contains(&w.as_str()))
}

/// Classify every style. Without events (before the file arrives) the name, alignment and font
/// decide; with events a style is dialogue only when most of its events are not typeset.
pub fn classify_styles(styles: &[AssStyle], events: Option<&[Cue]>) -> HashMap<String, StyleClass> {
    let mut out = HashMap::new();
    for st in styles {
        let aligned = matches!(st.alignment, 1..=3 | 7..=9);
        let vertical = st.fontname.trim_start().starts_with('@');
        let mut dialogue = aligned && !vertical && !sign_name(&st.name);
        if dialogue {
            if let Some(ev) = events {
                let (mut total, mut typeset) = (0usize, 0usize);
                for e in ev.iter().filter(|e| e.style.eq_ignore_ascii_case(&st.name)) {
                    total += 1;
                    if strip_ass(&e.text, st.italic).typeset {
                        typeset += 1;
                    }
                }
                if total > 0 && typeset * 2 >= total {
                    dialogue = false;
                }
            }
        }
        out.insert(st.name.clone(), if dialogue { StyleClass::Dialogue } else { StyleClass::Sign });
    }
    out
}

/// Class of an event's style: unknown styles (not in the extradata) fall back to the name rule.
pub fn class_of(classes: &HashMap<String, StyleClass>, style: &str) -> StyleClass {
    classes
        .get(style)
        .or_else(|| classes.iter().find(|(k, _)| k.eq_ignore_ascii_case(style)).map(|(_, v)| v))
        .copied()
        .unwrap_or(if sign_name(style) { StyleClass::Sign } else { StyleClass::Dialogue })
}

/// Why a track with signs cannot keep mpv drawing the signs while the app draws the dialogue;
/// `None` when the split works.
pub fn split_fallback_reason(ass_override: &str, dialogue_events: &[&Stripped], classes: &HashMap<String, StyleClass>) -> Option<String> {
    let o = ass_override.trim().to_ascii_lowercase();
    if matches!(o.as_str(), "no" | "force" | "strip") {
        return Some(format!("sub-ass-override={o}"));
    }
    for e in dialogue_events {
        if e.alpha {
            return Some("a dialogue event sets its alpha".into());
        }
        if let Some(r) = e.resets.iter().find(|r| class_of(classes, r) == StyleClass::Sign) {
            return Some(format!("a dialogue event resets to the sign style {r}"));
        }
    }
    None
}

/// The app cannot draw the dialogue of this track without losing or moving its signs: it has sign
/// styles that cannot stay with mpv (`reason`), or more than one in twenty of its dialogue events
/// is typeset (a sign placed in a dialogue style would be drawn as a plain line).
pub fn inseparable(reason: Option<&str>, classes: &HashMap<String, StyleClass>, dialogue: &[&Stripped]) -> bool {
    let signs = classes.values().any(|c| *c == StyleClass::Sign);
    let typeset = dialogue.iter().filter(|e| e.typeset).count();
    (reason.is_some() && signs) || typeset * 20 > dialogue.len()
}

/// `sub-ass-style-overrides` entries that make a style fully transparent.
pub fn hidden_style_entries(style: &str) -> [String; 4] {
    ["PrimaryColour", "SecondaryColour", "OutlineColour", "BackColour"].map(|f| format!("{style}.{f}=&HFF000000"))
}

/// The list to set: what mpv had (the app's `ScaledBorderAndShadow` entry, the user's own
/// entries) followed by the hiding entries of every dialogue style.
pub fn overrides_with_hidden(existing: &[String], dialogue_styles: &[String]) -> Vec<String> {
    let mut out: Vec<String> = existing.to_vec();
    for st in dialogue_styles {
        for e in hidden_style_entries(st) {
            if !out.contains(&e) {
                out.push(e);
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_time_undoes_play_time() {
        for (offset, speed, delay) in [(0.0, 1.0, 0.0), (600.0, 1.0, 0.0), (0.0, 1.0427, -1.5), (90.5, 0.9, 2.25)] {
            let play = play_time(700.0, offset, speed, delay);
            assert!((file_time(play, offset, speed, delay) - 700.0).abs() < 1e-9);
        }
        // mpv never reports a speed of zero, but a missing value must not divide by it.
        assert_eq!(file_time(play_time(12.0, 2.0, 0.0, 1.0), 2.0, 0.0, 1.0), 12.0);
    }

    #[test]
    fn signs_that_cannot_be_kept_apart() {
        let plain = Stripped::default();
        let sign = Stripped { typeset: true, ..Default::default() };
        let mut classes = HashMap::from([("Default".to_owned(), StyleClass::Dialogue)]);
        // No signs at all: nothing to lose.
        assert!(!inseparable(None, &classes, &[]));
        assert!(!inseparable(Some("no style overrides"), &classes, &[&plain]));
        classes.insert("Signs".to_owned(), StyleClass::Sign);
        assert!(!inseparable(None, &classes, &[&plain]));
        assert!(inseparable(Some("no style overrides"), &classes, &[&plain]));
        // One in twenty may be typeset, not more.
        let mut events = vec![&plain; 19];
        events.push(&sign);
        assert!(!inseparable(None, &classes, &events));
        events.pop();
        events[0] = &sign;
        assert!(inseparable(None, &classes, &events));
    }

    #[test]
    fn ass_full_lines() {
        let v = "Dialogue: 0,0:00:01.50,0:00:03.00,Default,,0000,0000,0000,,こんにちは、世界\nDialogue: 1,1:02:03.04,1:02:05.00,Signs,Tarō,0010,0020,0030,fx,{\\pos(1,2)}看板, 二つ目";
        let e = parse_ass_full(v);
        assert_eq!(e.len(), 2);
        assert_eq!(e[0].start, 1.5);
        assert_eq!(e[0].text, "こんにちは、世界");
        assert_eq!(e[0].name, "");
        assert_eq!(e[0].effect, "");
        assert_eq!(e[1].layer, 1);
        assert!((e[1].start - 3723.04).abs() < 1e-9);
        assert_eq!(e[1].style, "Signs");
        assert_eq!(e[1].name, "Tarō");
        assert_eq!((e[1].margin_l, e[1].margin_r, e[1].margin_v), (10, 20, 30));
        // Commas inside Text stay.
        assert_eq!(e[1].text, "{\\pos(1,2)}看板, 二つ目");
        assert!(parse_ass_full_line("Comment: 0,0:00:00.00,0:00:01.00,Default,,0,0,0,,x").is_none());
        assert!(parse_ass_full("").is_empty());
    }

    const SCRIPT: &str = "\u{feff}[Script Info]\nPlayResX: 1920\nPlayResY: 1080\nWrapStyle: 2\nScaledBorderAndShadow: no\n\n[V4+ Styles]\nFormat: Name, Fontname, Fontsize, PrimaryColour, SecondaryColour, OutlineColour, BackColour, Bold, Italic, Underline, StrikeOut, ScaleX, ScaleY, Spacing, Angle, BorderStyle, Outline, Shadow, Alignment, MarginL, MarginR, MarginV, Encoding\nStyle: Default,Arial,72,&H00FFFFFF,&H000000FF,&H00000000,&H80000000,-1,0,0,0,100,100,0,0,1,3,1.5,2,90,90,60,1\nStyle: Top,Arial,72,&H00FFFFFF,&H000000FF,&H00000000,&H80000000,-1,0,0,0,100,100,0,0,1,3,1.5,8,90,90,60,1\nStyle: Signs,Arial,60,&H00FFFFFF,&H000000FF,&H00202020,&H00000000,0,0,0,0,100,100,0,0,1,2,0,5,10,10,10,1\nStyle: OP Romaji,Arial,50,&H00FFFFFF,&H000000FF,&H00000000,&H00000000,0,1,0,0,100,100,0,0,1,2,0,8,10,10,30,1\nStyle: Karaoke,Arial,50,&H00FFFFFF,&H000000FF,&H00000000,&H00000000,0,0,0,0,100,100,0,0,1,2,0,2,10,10,30,1\nStyle: Vertical,@Noto Sans JP,50,&H00FFFFFF,&H000000FF,&H00000000,&H00000000,0,0,0,0,100,100,0,0,1,2,0,2,10,10,30,1\nStyle: Notes,Arial,50,&H00FFFFFF,&H000000FF,&H00000000,&H00000000,0,0,0,0,100,100,0,0,1,2,0,2,10,10,30,1\n\n[Events]\nFormat: Layer, Start, End, Style, Actor, MarginL, MarginR, MarginV, Effect, Text\nDialogue: 0,0:00:01.00,0:00:02.00,Default,,0,0,0,,一行目, です\nDialogue: 0,0:00:02.00,0:00:03.00,Top,,0,0,0,,上の行\nDialogue: 1,0:00:02.00,0:00:05.00,Signs,,0,0,0,,{\\pos(960,200)}看板\nDialogue: 0,0:00:04.00,0:00:06.00,Karaoke,,0,0,0,,{\\k20}う{\\k20}た\n";

    #[test]
    fn file_parsing_follows_the_format_lines() {
        let s = parse_ass(SCRIPT);
        assert_eq!(s.info.play_res(), (1920.0, 1080.0));
        assert_eq!(s.info.wrap_style, 2);
        assert!(!s.info.scaled_border);
        assert_eq!(s.styles.len(), 7);
        let d = &s.styles[0];
        assert_eq!(d.fontsize, 72.0);
        assert!(d.bold);
        assert_eq!(d.back.a, 0x7f);
        assert_eq!(d.margin_v, 60.0);
        assert!(s.styles[3].italic);
        assert_eq!(s.events.len(), 4);
        assert_eq!(s.events[0].text, "一行目, です");
        assert_eq!(s.events[2].layer, 1);
        // An events Format with another column order.
        let other = "[Events]\nFormat: Start, End, Style, Text\nDialogue: 0:00:01.00,0:00:02.00,Default,あ, い\n";
        let e = parse_ass(other).events;
        assert_eq!(e[0].text, "あ, い");
        assert_eq!(e[0].style, "Default");
        assert_eq!(ScriptInfo::default().play_res(), (384.0, 288.0));
    }

    #[test]
    fn srt_and_vtt() {
        let srt = "1\r\n00:00:01,000 --> 00:00:02,500\r\n<i>一行目</i>\r\n二行目\r\n\r\n2\r\n00:00:03,000 --> 00:00:04,000\r\n漢字(かんじ)\r\n";
        let c = parse_srt(srt);
        assert_eq!(c.len(), 2);
        assert_eq!(c[0].text, "一行目\n二行目");
        assert_eq!(c[0].end, 2.5);
        let tagged = parse_srt("1\n00:00:01,000 --> 00:00:02,500\n{\\an8}<i>Hola</i>\n¿qué {\\i1}tal{\\i0}?\n");
        assert_eq!(tagged[0].text, "Hola\n¿qué tal?");
        let vtt = "WEBVTT\n\nNOTE a note\n\n00:01.000 --> 00:02.000 line:90%\n<v 太郎><ruby>漢字<rt>かんじ</rt></ruby>&amp;</v>\n";
        let c = parse_vtt(vtt);
        assert_eq!(c.len(), 1);
        assert_eq!(c[0].start, 1.0);
        assert_eq!(c[0].text, "<ruby>漢字<rt>かんじ</rt></ruby>&");
        assert_eq!(matching_cue(&c, 1.04, "漢字かんじ&", &[]), Some(0));
        assert!(matching_cue(&c, 1.06, "漢字かんじ&", &[]).is_none());
        // Two speakers as two cues with the same start: each live event finds its own cue.
        let two = "WEBVTT\n\n00:05.000 --> 00:07.000\n<ruby>今日<rt>きょう</rt></ruby>は\n\n00:05.000 --> 00:07.000\n<ruby>明日<rt>あした</rt></ruby>も\n";
        let c = parse_vtt(two);
        assert_eq!(c.len(), 2);
        assert_eq!(matching_cue(&c, 5.0, "明日あしたも", &[]), Some(1));
        assert_eq!(matching_cue(&c, 5.0, "今日きょうは", &[1]), Some(0));
        // Text that matches neither of two cues: mpv's text is drawn, never a cue twice.
        assert_eq!(matching_cue(&c, 5.0, "別の行", &[]), None);
        assert_eq!(matching_cue(&c, 5.0, "今日きょうは", &[0]), None);
        // A single cue there is taken even when mpv's text differs (once).
        let one = parse_vtt("WEBVTT\n\n00:01.000 --> 00:02.000\n<ruby>漢字<rt>かんじ</rt></ruby>\n");
        assert_eq!(matching_cue(&one, 1.0, "漢字", &[]), Some(0));
        assert_eq!(matching_cue(&one, 1.0, "漢字", &[0]), None);
    }

    #[test]
    fn tag_stripping_keeps_an_index_map() {
        let raw = "{\\an8}上{\\i1}斜め{\\i0}\\N次{\\c&H0000FF&}赤\\h!";
        let s = strip_ass(raw, false);
        assert_eq!(s.text, "上斜め\n次赤\u{a0}!");
        assert_eq!(s.an, Some(8));
        assert_eq!(s.italic, vec![3..9]);
        assert_eq!(s.colors.len(), 1);
        assert_eq!(&s.text[s.colors[0].0.clone()], "赤\u{a0}!");
        assert_eq!(s.colors[0].1, Rgba { r: 255, g: 0, b: 0, a: 255 });
        assert_eq!(s.map.len(), s.text.len() + 1);
        // Every mapped byte points at the same character in the raw text.
        let k = s.text.find('次').unwrap();
        assert!(raw[s.map[k]..].starts_with('次'));
        let f = strip_ass("{\\fad(200,300)}a", false);
        assert_eq!(f.fad, Some((200, 300)));
        assert!(strip_ass("{\\pos(1,2)}a", false).typeset);
        assert!(strip_ass("{\\k20}a", false).typeset);
        assert!(strip_ass("{\\frz12}a", false).typeset);
        assert!(!strip_ass("{\\fs40\\b1}a", false).typeset);
        assert!(strip_ass("{\\alpha&H80&}a", false).alpha);
        assert!(strip_ass("{\\3a&HFF&}a", false).alpha);
        assert_eq!(strip_ass("{\\rSigns}a", false).resets, vec!["Signs".to_string()]);
        // An italic style starts italic; `\i0` turns italic off, `\i` goes back to the style.
        assert_eq!(strip_ass("ab", true).italic, vec![0..2]);
        assert!(strip_ass("{\\i0}ab", true).italic.is_empty());
        assert_eq!(strip_ass("{\\i0}a{\\i}b", true).italic, vec![1..2]);
        assert_eq!(strip_ass("{\\i1}a{\\i}b", false).italic, vec![0..1]);
    }

    #[test]
    fn style_names_are_split_into_words() {
        assert_eq!(name_words("OP Romaji"), ["op", "romaji"]);
        assert_eq!(name_words("SongJP"), ["song", "jp"]);
        assert_eq!(name_words("OPRomaji"), ["op", "romaji"]);
        assert_eq!(name_words("Main_Top2"), ["main", "top"]);
        assert!(sign_name("Signs") && sign_name("OP Romaji") && sign_name("SongJP") && sign_name("ED-Kara"));
        assert!(!sign_name("Top") && !sign_name("Main Top") && !sign_name("Default") && !sign_name("Opening dialogue"));
    }

    #[test]
    fn style_classification() {
        let s = parse_ass(SCRIPT);
        let by_name = classify_styles(&s.styles, None);
        assert_eq!(by_name["Default"], StyleClass::Dialogue);
        assert_eq!(by_name["Top"], StyleClass::Dialogue);
        assert_eq!(by_name["Signs"], StyleClass::Sign);
        assert_eq!(by_name["OP Romaji"], StyleClass::Sign);
        assert_eq!(by_name["Karaoke"], StyleClass::Sign);
        assert_eq!(by_name["Vertical"], StyleClass::Sign);
        assert_eq!(by_name["Notes"], StyleClass::Sign);
        // With the events: a dialogue-named style whose events are mostly positioned is a sign.
        let mut styles = s.styles.clone();
        styles.push(AssStyle { name: "Placed".into(), ..Default::default() });
        let events = vec![
            Cue { style: "Placed".into(), text: "{\\pos(1,1)}a".into(), ..Default::default() },
            Cue { style: "Placed".into(), text: "{\\pos(1,1)}b".into(), ..Default::default() },
            Cue { style: "Placed".into(), text: "c".into(), ..Default::default() },
            Cue { style: "Default".into(), text: "{\\pos(1,1)}a".into(), ..Default::default() },
            Cue { style: "Default".into(), text: "b".into(), ..Default::default() },
            Cue { style: "Default".into(), text: "c".into(), ..Default::default() },
        ];
        let refined = classify_styles(&styles, Some(&events));
        assert_eq!(refined["Placed"], StyleClass::Sign);
        assert_eq!(refined["Default"], StyleClass::Dialogue);
        assert_eq!(class_of(&refined, "Unknown"), StyleClass::Dialogue);
        assert_eq!(class_of(&refined, "Signs 2"), StyleClass::Sign);
    }

    #[test]
    fn overrides_are_appended_and_restorable() {
        let existing = vec!["ScaledBorderAndShadow=yes".to_string(), "Default.Fontname=Mine".to_string()];
        let v = overrides_with_hidden(&existing, &["Default".into(), "Top".into()]);
        assert_eq!(&v[..2], &existing[..]);
        assert_eq!(v.len(), 2 + 8);
        assert!(v.contains(&"Default.PrimaryColour=&HFF000000".to_string()));
        assert!(v.contains(&"Top.BackColour=&HFF000000".to_string()));
        // Applying twice does not duplicate; the saved value restores exactly.
        assert_eq!(overrides_with_hidden(&v, &["Default".into(), "Top".into()]), v);
        let restored = existing.clone();
        assert_eq!(restored, existing);
    }

    #[test]
    fn fallback_triggers() {
        let classes = classify_styles(&parse_ass(SCRIPT).styles, None);
        let plain_ev = strip_ass("ふつう", false);
        for o in ["no", "force", "strip"] {
            assert!(split_fallback_reason(o, &[&plain_ev], &classes).is_some(), "{o}");
        }
        assert!(split_fallback_reason("yes", &[&plain_ev], &classes).is_none());
        assert!(split_fallback_reason("scale", &[&plain_ev], &classes).is_none());
        let alpha = strip_ass("{\\alpha&HFF&}消える", false);
        assert!(split_fallback_reason("yes", &[&alpha], &classes).is_some());
        let reset = strip_ass("{\\rSigns}看板", false);
        assert!(split_fallback_reason("yes", &[&reset], &classes).is_some());
        let reset_dialogue = strip_ass("{\\rTop}上", false);
        assert!(split_fallback_reason("yes", &[&reset_dialogue], &classes).is_none());
    }

    #[test]
    fn cue_time_conversion() {
        // Direct play, no delay: file time is the playback time.
        assert_eq!(play_time(10.0, 0.0, 1.0, 0.0), 10.0);
        // A +2 s delay moves the line later.
        assert_eq!(play_time(10.0, 0.0, 1.0, 2.0), 12.0);
        // sub-speed 2: half the file time.
        assert_eq!(play_time(10.0, 0.0, 2.0, 0.0), 5.0);
        // A transcode that started at 600 s: playback time 0 is file time 600.
        assert_eq!(play_time(610.0, 600.0, 1.0, 0.0), 10.0);
        assert_eq!(play_time(610.0, 600.0, 1.0, -0.5), 9.5);
    }
}
