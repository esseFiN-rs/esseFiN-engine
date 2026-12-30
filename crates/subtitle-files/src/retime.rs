//! Moving the times of a subtitle file. Everything else stays as it was, byte for byte.

use std::ops::Range;

use crate::align::Fit;
use crate::names::Kind;

/// Seconds as written: `1:02:03.45`, `00:01:02,345`, `01:02.345`.
fn seconds(s: &str) -> Option<f64> {
    let mut parts = s.split(':').rev();
    let sec = parts.next()?;
    let plain = |p: &str| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit());
    let (whole, fraction) = sec.split_once([',', '.']).unwrap_or((sec, "0"));
    if !plain(whole) || !plain(fraction) {
        return None;
    }
    let minutes = parts.next().filter(|p| plain(p))?.parse::<f64>().ok()?;
    let hours = match parts.next() {
        Some(h) if plain(h) => h.parse::<f64>().ok()?,
        Some(_) => return None,
        None => 0.0,
    };
    if parts.next().is_some() {
        return None;
    }
    Some(hours * 3600.0 + minutes * 60.0 + format!("{whole}.{fraction}").parse::<f64>().ok()?)
}

/// `secs` in the form of `like`: as many digits, the same sign before the fraction, hours only
/// when they were there or are needed.
fn written(secs: f64, like: &str) -> String {
    let (clock, sign, places) = match like.rfind([',', '.']) {
        Some(i) => (&like[..i], &like[i..i + 1], (like.len() - i - 1).min(9)),
        None => (like, ",", 3),
    };
    let unit = 10f64.powi(places as i32);
    let all = (secs.max(0.0) * unit).round() as u64;
    let (unit, places) = (unit as u64, places);
    let (whole, fraction) = (all / unit, all % unit);
    let (h, m, s) = (whole / 3600, whole / 60 % 60, whole % 60);
    let hours = match clock.split(':').count() {
        3 => format!("{h:0w$}:", w = clock.find(':').unwrap_or(1)),
        _ if h > 0 => format!("{h:02}:"),
        _ => String::new(),
    };
    format!("{hours}{m:02}:{s:02}{sign}{fraction:0places$}")
}

/// The lines of a text with their place in it, whatever ends them.
fn lines(text: &str) -> impl Iterator<Item = (usize, &str)> {
    let mut at = 0;
    std::iter::from_fn(move || {
        let rest = text.get(at..).filter(|r| !r.is_empty())?;
        let end = rest.find(['\n', '\r']).unwrap_or(rest.len());
        let line = (at, &rest[..end]);
        at += end + if rest[end..].starts_with("\r\n") { 2 } else { 1 };
        Some(line)
    })
}

/// The times of one line of dialogue.
struct Cue {
    start: Range<usize>,
    end: Range<usize>,
    /// Times inside the text (WebVTT karaoke).
    inner: Vec<Range<usize>>,
    /// An ASS comment: moved with the rest, but nobody sees it.
    comment: bool,
}

/// The part of `text` that holds a time, without the spaces around it.
fn time_at(text: &str, field: Range<usize>) -> Option<Range<usize>> {
    let s = &text[field.clone()];
    let start = field.start + (s.len() - s.trim_start().len());
    let range = start..start + s.trim().len();
    seconds(&text[range.clone()]).map(|_| range)
}

/// `a --> b settings`
fn arrow(text: &str, at: usize, line: &str) -> Option<(Range<usize>, Range<usize>)> {
    let i = line.find("-->")?;
    let start = time_at(text, at..at + i)?;
    let rest = &line[i + 3..];
    let from = i + 3 + (rest.len() - rest.trim_start().len());
    let len = line[from..].find(char::is_whitespace).unwrap_or(line.len() - from);
    Some((start, time_at(text, at + from..at + from + len)?))
}

fn srt(text: &str) -> Vec<Cue> {
    lines(text).filter_map(|(at, l)| arrow(text, at, l)).map(|(start, end)| Cue { start, end, inner: Vec::new(), comment: false }).collect()
}

fn vtt(text: &str) -> Vec<Cue> {
    let mut out: Vec<Cue> = Vec::new();
    // A note or a style runs to the next empty line, and so does a cue.
    let (mut note, mut cue, mut fresh) = (false, false, true);
    for (at, line) in lines(text) {
        if line.trim().is_empty() {
            (note, cue, fresh) = (false, false, true);
            continue;
        }
        note |= fresh && ["NOTE", "STYLE", "REGION"].iter().any(|w| line.trim_start_matches('\u{feff}').starts_with(w));
        fresh = false;
        if note {
            continue;
        }
        if let Some((start, end)) = arrow(text, at, line) {
            out.push(Cue { start, end, inner: Vec::new(), comment: false });
            cue = true;
        } else if let Some(c) = out.last_mut().filter(|_| cue) {
            // Back from each `>`, so that a text full of `<` takes no longer than any other.
            let mut from = 0;
            let tags = line.match_indices('>').filter_map(|(end, _)| {
                let begin = std::mem::replace(&mut from, end + 1);
                line[begin..end].rfind('<').map(|i| at + begin + i + 1..at + end)
            });
            c.inner.extend(tags.filter_map(|r| time_at(text, r)));
        }
    }
    out
}

fn ass(text: &str) -> Vec<Cue> {
    let mut out = Vec::new();
    let mut events = false;
    // Layer (or Marked) comes first, then the times, unless the format line says otherwise.
    let (mut start, mut end) = (1, 2);
    for (at, line) in lines(text) {
        let t = line.trim_start_matches('\u{feff}').trim();
        if t.starts_with('[') && t.ends_with(']') {
            events = t[1..t.len() - 1].trim().eq_ignore_ascii_case("events");
            continue;
        }
        let Some((key, value)) = line.split_once(':').filter(|_| events) else { continue };
        let key = key.trim_start_matches('\u{feff}').trim();
        if key.eq_ignore_ascii_case("format") {
            let place = |name: &str| value.split(',').position(|f| f.trim().eq_ignore_ascii_case(name));
            if let (Some(s), Some(e)) = (place("start"), place("end")) {
                (start, end) = (s, e);
            }
            continue;
        }
        let comment = key.eq_ignore_ascii_case("comment");
        if !comment && !key.eq_ignore_ascii_case("dialogue") {
            continue;
        }
        let from = at + line.len() - value.len();
        let field = |n: usize| {
            let before: usize = value.split(',').take(n).map(|f| f.len() + 1).sum();
            let len = value.split(',').nth(n)?.len();
            time_at(text, from + before..from + before + len)
        };
        if let (Some(start), Some(end)) = (field(start), field(end)) {
            out.push(Cue { start, end, inner: Vec::new(), comment });
        }
    }
    out
}

fn cues(kind: Kind, text: &str) -> Vec<Cue> {
    match kind {
        Kind::Srt => srt(text),
        Kind::Vtt => vtt(text),
        Kind::Ass => ass(text),
        _ => Vec::new(),
    }
}

/// How many lines a player would show.
pub(crate) fn count(kind: Kind, text: &str) -> usize {
    cues(kind, text).iter().filter(|c| !c.comment).count()
}

/// New times in the text; everything else stays byte for byte. A time before the beginning
/// becomes 0. `None`: not a text file, or nothing in it has a time.
pub fn retime(kind: Kind, text: &str, fit: &Fit) -> Option<String> {
    let cues = cues(kind, text);
    if cues.is_empty() {
        return None;
    }
    let mut out = String::with_capacity(text.len() + 16);
    let mut done = 0;
    for c in &cues {
        let start = seconds(&text[c.start.clone()])?;
        // A line belongs to one part as a whole.
        let shift = fit.shift(start);
        let mut times: Vec<&Range<usize>> = [&c.start, &c.end].into_iter().chain(&c.inner).collect();
        times.sort_by_key(|r| r.start);
        for r in times {
            out.push_str(&text[done..r.start]);
            let old = &text[r.clone()];
            out.push_str(&written(seconds(old)? * fit.ratio + shift, old));
            done = r.end;
        }
    }
    out.push_str(&text[done..]);
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn moved(by: f64) -> Fit {
        Fit { ratio: 1.0, parts: vec![(0.0, by)] }
    }

    const SRT: &str = "\u{feff}1\r\n00:00:01,000 --> 00:00:02,500\r\n<i>一</i>, 00:00:09,000\r\n\r\n2\r\n00:59:59,900 --> 01:00:01,000 X1:1\r\ntwo\r\n";

    #[test]
    fn srt_keeps_everything_but_the_times() {
        let new = retime(Kind::Srt, SRT, &moved(2.4)).unwrap();
        assert_eq!(new, "\u{feff}1\r\n00:00:03,400 --> 00:00:04,900\r\n<i>一</i>, 00:00:09,000\r\n\r\n2\r\n01:00:02,300 --> 01:00:03,400 X1:1\r\ntwo\r\n");
        assert_eq!(retime(Kind::Srt, SRT, &moved(0.0)).unwrap(), SRT);
        // Before the beginning of the video.
        assert!(retime(Kind::Srt, SRT, &moved(-1.5)).unwrap().contains("00:00:00,000 --> 00:00:01,000"));
    }

    #[test]
    fn vtt_with_notes_and_karaoke() {
        let old = "WEBVTT\n\nNOTE 00:01.000 --> 00:02.000\n\nSTYLE\n::cue { }\n\na\n00:01.000 --> 00:02.000 line:0\none <00:01.500><c>two</c>\n\n59:59.000 --> 01:00:01.000\nlast";
        let new = retime(Kind::Vtt, old, &moved(1.25)).unwrap();
        assert_eq!(new, "WEBVTT\n\nNOTE 00:01.000 --> 00:02.000\n\nSTYLE\n::cue { }\n\na\n00:02.250 --> 00:03.250 line:0\none <00:02.750><c>two</c>\n\n01:00:00.250 --> 01:00:02.250\nlast");
    }

    const ASS: &str = "[Script Info]\nTitle: 0:00:01.00,0:00:02.00\n; Dialogue: 0,0:00:01.00,0:00:02.00\n\n[Aegisub Project Garbage]\nVideo Position: 5\nDialogue: 0,0:00:01.00,0:00:02.00,x\n\n[Events]\nFormat: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text\nComment: 0,0:00:01.00,0:00:02.00,Default,,0,0,0,,note\nDialogue: 0,0:00:01.00,0:00:02.00,Default,,0,0,0,,{\\t(0,100,\\fs1)}a, 0:00:01.00,b\nDialogue: 0,9:59:59.99,10:00:00.00,Default,,0,0,0,,c\n";

    #[test]
    fn ass_changes_events_only() {
        let new = retime(Kind::Ass, ASS, &moved(0.5)).unwrap();
        let want = ASS
            .replace("Comment: 0,0:00:01.00,0:00:02.00", "Comment: 0,0:00:01.50,0:00:02.50")
            .replace("Dialogue: 0,0:00:01.00,0:00:02.00,Default", "Dialogue: 0,0:00:01.50,0:00:02.50,Default")
            .replace("9:59:59.99,10:00:00.00", "10:00:00.49,10:00:00.50");
        assert_eq!(new, want);
        // The format line decides where the times are.
        let odd = "[Events]\nFormat: Start, End, Text\nDialogue: 0:00:01.00,0:00:02.00,x\n";
        assert_eq!(retime(Kind::Ass, odd, &moved(1.0)).unwrap(), "[Events]\nFormat: Start, End, Text\nDialogue: 0:00:02.00,0:00:03.00,x\n");
    }

    #[test]
    fn a_line_moves_as_a_whole() {
        let text = "00:00:01,000 --> 00:00:09,000\na\n\n00:00:10,000 --> 00:00:11,000\nb\n";
        let fit = Fit { ratio: 1.0, parts: vec![(0.0, 1.0), (5.0, 3.0)] };
        assert_eq!(retime(Kind::Srt, text, &fit).unwrap(), "00:00:02,000 --> 00:00:10,000\na\n\n00:00:13,000 --> 00:00:14,000\nb\n");
    }

    #[test]
    fn nothing_to_move() {
        assert_eq!(retime(Kind::Srt, "no times --> here", &moved(1.0)), None);
        assert_eq!(retime(Kind::Pgs, SRT, &moved(1.0)), None);
        assert_eq!(retime(Kind::Srt, "", &moved(1.0)), None);
        assert_eq!(count(Kind::Ass, ASS), 2);
        assert_eq!((count(Kind::Srt, SRT), count(Kind::Vtt, SRT), count(Kind::Ass, SRT)), (2, 2, 0));
        // Old Mac line ends.
        assert_eq!(count(Kind::Srt, "1\r00:00:01,000 --> 00:00:02,000\ra\r\r2\r00:00:03,000 --> 00:00:04,000\rb"), 2);
    }

    /// 200 KB of open tags took 40 s.
    #[test]
    fn a_hostile_text_takes_no_time() {
        let text = format!("WEBVTT\n\n00:01.000 --> 00:02.000\n{}<00:01.500>{}", "<".repeat(200_000), "<".repeat(200_000));
        let begun = std::time::Instant::now();
        assert!(retime(Kind::Vtt, &text, &moved(1.0)).unwrap().contains("<00:02.500>"));
        assert!(begun.elapsed().as_secs() < 2);
    }

    /// The fit that takes the times back.
    fn inverse(fit: &Fit) -> Fit {
        let r = fit.ratio;
        let parts = (0..fit.parts.len()).map(|i| {
            let (from, shift) = fit.parts[i];
            let before = if i > 0 { fit.parts[i - 1].1 } else { shift };
            (from * r + (before + shift) / 2.0, -shift / r)
        });
        Fit { ratio: 1.0 / r, parts: parts.collect() }
    }

    #[test]
    fn there_and_back() {
        let mut srt = String::new();
        let mut ass = String::from("[Events]\n");
        for i in 0..400 {
            let t = 5.0 + i as f64 * 3.337;
            srt += &format!("{i}\n{} --> {}\nx\n\n", written(t, "00:00:00,000"), written(t + 2.1, "00:00:00,000"));
            ass += &format!("Dialogue: 0,{},{},Default,,0,0,0,,x\n", written(t, "0:00:00.00"), written(t + 2.1, "0:00:00.00"));
        }
        let fit = Fit { ratio: 25.0 / 23.976, parts: vec![(0.0, 2.43), (400.0, 0.2), (900.0, 32.0)] };
        for (kind, text, near) in [(Kind::Srt, srt, 0.0021), (Kind::Ass, ass, 0.0101)] {
            let there = retime(kind, &text, &fit).unwrap();
            assert_ne!(there, text);
            let back = retime(kind, &there, &inverse(&fit)).unwrap();
            let times = |t: &str| cues(kind, t).iter().flat_map(|c| [c.start.clone(), c.end.clone()]).map(|r| seconds(&t[r]).unwrap()).collect::<Vec<_>>();
            let worst = times(&text).iter().zip(times(&back)).map(|(a, b)| (a - b).abs()).fold(0.0, f64::max);
            assert!(worst <= near, "{kind:?}: {worst}");
        }
    }
}
