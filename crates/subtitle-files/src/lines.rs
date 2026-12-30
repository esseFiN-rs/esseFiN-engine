//! The lines of a subtitle file, without their tags, and which of them somebody says.

use std::collections::HashMap;

use crate::align::{Span, is_spoken};
use crate::names::{Kind, Lang};

/// One line, in the times of the file.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Line {
    pub start: f64,
    pub end: f64,
    /// Without tags; `\n` where it breaks.
    pub text: String,
    /// Of an ASS file: a sign, a song or a note, which nobody says.
    pub sign: bool,
}

/// Every line of a file, as it stands in it.
pub fn read(kind: Kind, text: &str) -> Vec<Line> {
    match kind {
        Kind::Ass => ass(text),
        Kind::Srt | Kind::Vtt => blocks(text, kind == Kind::Vtt),
        Kind::Pgs | Kind::Archive | Kind::Other => Vec::new(),
    }
}

/// When somebody speaks, by the lines.
pub fn spoken(kind: Kind, text: &str) -> Vec<Span> {
    read(kind, text).into_iter().filter(|l| !l.sign && is_spoken(&l.text)).map(|l| Span { start: l.start, end: l.end }).collect()
}

// ------------------------------------------------------------------------- SubRip and WebVTT

/// `00:01:02,345`, also with a dot and without hours.
fn time(s: &str) -> Option<f64> {
    let s = s.trim().replace(',', ".");
    let mut secs = 0.0;
    let parts: Vec<&str> = s.split(':').collect();
    if !(2..=3).contains(&parts.len()) {
        return None;
    }
    for p in parts {
        secs = secs * 60.0 + p.trim().parse::<f64>().ok()?;
    }
    Some(secs)
}

fn blocks(text: &str, vtt: bool) -> Vec<Line> {
    let text = text.trim_start_matches('\u{feff}').replace("\r\n", "\n").replace('\r', "\n");
    let mut out = Vec::new();
    for block in text.split("\n\n") {
        if vtt && ["NOTE", "STYLE"].iter().any(|b| block.trim_start().starts_with(b)) {
            continue;
        }
        let mut lines = block.lines().skip_while(|l| !l.contains("-->"));
        let Some((a, b)) = lines.next().and_then(|l| l.split_once("-->")) else { continue };
        let (Some(start), Some(end)) = (time(a), time(b.split_whitespace().next().unwrap_or_default())) else { continue };
        let text = without_markup(&lines.collect::<Vec<_>>().join("\n"));
        let text = if vtt { entities(&text) } else { without_tags(&text).0 };
        if !text.trim().is_empty() {
            out.push(Line { start, end, text, sign: false });
        }
    }
    out
}

/// Without `<i>`, `<font …>`, `<v Anna>`.
fn without_markup(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some((before, tag)) = rest.split_once('<') {
        out.push_str(before);
        match tag.split_once('>') {
            Some((_, after)) => rest = after,
            // No tag at all.
            None => {
                out.push('<');
                rest = tag;
            }
        }
    }
    out + rest
}

fn entities(s: &str) -> String {
    [("&lt;", "<"), ("&gt;", ">"), ("&nbsp;", "\u{a0}"), ("&lrm;", ""), ("&rlm;", ""), ("&amp;", "&")].iter().fold(s.to_owned(), |s, (from, to)| s.replace(from, to))
}

// --------------------------------------------------------------------------------------- ASS

#[derive(Default)]
struct Style {
    name: String,
    /// It can stand in the middle, which spoken lines do not, or run from top to bottom.
    placed: bool,
}

struct Event {
    start: f64,
    end: f64,
    style: String,
    raw: String,
}

const STYLE_FORMAT: &str = "name,fontname,fontsize,primarycolour,secondarycolour,outlinecolour,backcolour,bold,italic,underline,strikeout,scalex,scaley,spacing,angle,borderstyle,outline,shadow,alignment,marginl,marginr,marginv,encoding";
const EVENT_FORMAT: &str = "layer,start,end,style,name,marginl,marginr,marginv,effect,text";

fn columns(format: &str) -> Vec<String> {
    format.split(',').map(|s| s.trim().to_ascii_lowercase()).collect()
}

/// Styles and events follow the `Format:` line of their section.
fn ass(text: &str) -> Vec<Line> {
    let (mut styles, mut events) = (Vec::new(), Vec::new());
    let (mut style_format, mut event_format) = (columns(STYLE_FORMAT), columns(EVENT_FORMAT));
    let mut section = String::new();
    for line in text.trim_start_matches('\u{feff}').lines().map(str::trim) {
        if let Some(name) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
            section = name.trim().to_ascii_lowercase();
            continue;
        }
        let Some((key, value)) = line.split_once(':') else { continue };
        let (key, value) = (key.trim().to_ascii_lowercase(), value.trim_start());
        let fields = |format: &[String], name: &str| {
            let at = format.iter().position(|f| f == name)?;
            value.splitn(format.len(), ',').nth(at).map(str::to_owned)
        };
        match (section.as_str(), key.as_str()) {
            ("v4+ styles" | "v4 styles" | "v4 styles+", "format") => style_format = columns(value),
            ("events", "format") => event_format = columns(value),
            ("v4+ styles" | "v4 styles" | "v4 styles+", "style") => {
                let of = |name| fields(&style_format, name).unwrap_or_default().trim().to_owned();
                let at = of("alignment").parse().unwrap_or(2);
                // (The older format counts in another way.)
                let middle = if section == "v4+ styles" { !matches!(at, 1..=3 | 7..=9) } else { at & 12 == 8 };
                styles.push(Style { name: of("name").trim_start_matches('*').to_owned(), placed: middle || of("fontname").starts_with('@') });
            }
            ("events", "dialogue") => {
                let of = |name| fields(&event_format, name).unwrap_or_default();
                if let (Some(start), Some(end)) = (time(&of("start")), time(&of("end"))) {
                    events.push(Event { start, end, style: of("style").trim().trim_start_matches('*').to_owned(), raw: of("text") });
                }
            }
            _ => {}
        }
    }
    let signs = signs(&styles, &events);
    let line = |e: Event| Line { start: e.start, end: e.end, text: without_tags(&e.raw).0, sign: signs.get(&e.style.to_lowercase()).copied().unwrap_or_else(|| is_sign_name(&e.style)) };
    events.into_iter().map(line).collect()
}

/// Which styles (in small letters) are for signs: by their name and place, or because most of
/// their lines are placed by hand.
fn signs(styles: &[Style], events: &[Event]) -> HashMap<String, bool> {
    let mut count: HashMap<String, (usize, usize)> = HashMap::new();
    for e in events {
        let (all, by_hand) = count.entry(e.style.to_lowercase()).or_default();
        *all += 1;
        *by_hand += without_tags(&e.raw).1 as usize;
    }
    let is = |s: &Style| {
        let (all, by_hand) = count.get(&s.name.to_lowercase()).copied().unwrap_or_default();
        s.placed || is_sign_name(&s.name) || (all > 0 && by_hand * 2 >= all)
    };
    styles.iter().map(|s| (s.name.to_lowercase(), is(s))).collect()
}

const SIGN_WORDS: [&str; 13] = ["sign", "signs", "song", "op", "ed", "kara", "karaoke", "title", "note", "notes", "insert", "logo", "songs"];

/// "Signs", "OP Romaji", "SongJP". Whole words only: "Top" is no "op".
fn is_sign_name(name: &str) -> bool {
    let chars: Vec<char> = name.chars().collect();
    let mut words = vec![String::new()];
    for (i, c) in chars.iter().enumerate() {
        let before = i.checked_sub(1).map(|p| chars[p]);
        // "SongJP": song, jp; "OPRomaji": op, romaji.
        let small_next = chars.get(i + 1).is_some_and(|n| n.is_lowercase());
        let begins = c.is_uppercase() && before.is_some_and(|b| b.is_lowercase() || (b.is_uppercase() && small_next));
        if begins || !c.is_alphabetic() {
            words.push(String::new());
        }
        if c.is_alphabetic()
            && let Some(w) = words.last_mut()
        {
            w.extend(c.to_lowercase());
        }
    }
    words.iter().any(|w| SIGN_WORDS.contains(&w.as_str()))
}

/// The text without `{…}`, and whether a tag places, turns or animates it.
fn without_tags(raw: &str) -> (String, bool) {
    let (mut out, mut placed) = (String::with_capacity(raw.len()), false);
    let mut rest = raw;
    while let Some(at) = rest.find('{') {
        // (A bracket that is never closed is text.)
        let Some(end) = rest[at..].find('}') else { break };
        out.push_str(&rest[..at]);
        placed |= rest[at + 1..at + end].split('\\').skip(1).any(|t| places(t.trim()));
        rest = &rest[at + end + 1..];
    }
    out.push_str(rest);
    (out.replace("\\N", "\n").replace("\\n", " ").replace("\\h", "\u{a0}"), placed)
}

fn places(tag: &str) -> bool {
    let t = tag.to_ascii_lowercase();
    let number = |rest: &str, least: f64| rest.trim().parse::<f64>().is_ok_and(|v| v >= least);
    ["pos(", "move(", "clip(", "iclip(", "org(", "t(", "frz", "kf", "ko"].iter().any(|p| t.starts_with(p))
        || t.strip_prefix("fr").is_some_and(|r| number(r, f64::MIN))
        // `\p1` draws; `\k20` is karaoke.
        || t.strip_prefix('p').is_some_and(|r| number(r, 1.0))
        || t.strip_prefix('k').is_some_and(|r| number(r, f64::MIN))
}

// ---------------------------------------------------------------------------------- Language

/// So many lines are looked at.
const SAMPLE: usize = 60;

/// Frequent English words that are rare as words of other languages.
const ENGLISH: [&str; 40] = [
    "the", "and", "you", "that", "it", "is", "of", "to", "what", "this", "for", "my", "we", "your", "have", "do", "are", "not", "be", "with", "was", "but",
    "they", "he", "she", "his", "her", "all", "there", "can", "if", "at", "will", "would", "who", "how", "from", "don't", "it's", "i'm",
];

/// The language of a file by what it says: Japanese and English are told for certain, nothing
/// else.
pub fn language(kind: Kind, text: &str) -> Option<Lang> {
    let lines: Vec<String> = read(kind, text).into_iter().map(|l| l.text).filter(|t| t.chars().any(char::is_alphabetic)).take(SAMPLE).collect();
    if is_japanese(&lines) {
        return Some(Lang::Ja);
    }
    is_english(&lines).then_some(Lang::En)
}

/// With kana, or it could be Chinese, and nearly a third of the letters Japanese ones.
fn is_japanese(lines: &[String]) -> bool {
    let all = || lines.iter().flat_map(|l| l.chars()).filter(|c| c.is_alphabetic());
    let kana = |c: &char| matches!(c, '\u{3041}'..='\u{3096}' | '\u{309d}'..='\u{309f}' | '\u{30a1}'..='\u{30fa}' | '\u{30fd}'..='\u{30ff}' | '\u{31f0}'..='\u{31ff}' | '\u{ff66}'..='\u{ff9f}');
    let kanji = |c: &char| matches!(c, '\u{3005}'..='\u{3007}' | '\u{3400}'..='\u{4dbf}' | '\u{4e00}'..='\u{9fff}' | '\u{f900}'..='\u{faff}' | '\u{20000}'..='\u{3ffff}');
    let ours = all().filter(|c| kana(c) || kanji(c)).count();
    all().any(|c| kana(&c)) && ours * 10 >= all().count() * 3
}

/// Nine of ten letters are plain ones, and one word in twelve is a frequent English one.
fn is_english(lines: &[String]) -> bool {
    let letters = || lines.iter().flat_map(|l| l.chars()).filter(|c| c.is_alphabetic());
    let (mut words, mut known) = (0, 0);
    for w in lines.iter().flat_map(|l| l.split(|c: char| !(c.is_alphanumeric() || matches!(c, '\'' | '’')))) {
        let w = w.trim_matches(['\'', '’']).to_lowercase().replace('’', "'");
        if w.chars().any(char::is_alphabetic) {
            words += 1;
            known += ENGLISH.contains(&w.as_str()) as usize;
        }
    }
    words > 0 && letters().filter(char::is_ascii).count() * 100 >= letters().count() * 90 && known * 100 >= words * 8
}

#[cfg(test)]
mod tests {
    use super::*;

    fn texts(lines: &[Line]) -> Vec<&str> {
        lines.iter().map(|l| l.text.as_str()).collect()
    }

    #[test]
    fn subrip() {
        let l = read(Kind::Srt, "\u{feff}1\r\n00:00:01,000 --> 00:00:02,500\r\n{\\an8}<i>one</i>\r\ntwo <3\r\n\r\n2\r\n01:00:03.000 --> 01:00:04,000\r\n \r\n\r\nno time\r\n\r\n3\r\n00:01:03,000 --> 00:01:04,000\r\n漢字(かんじ)\r\n");
        assert_eq!(texts(&l), ["one\ntwo <3", "漢字(かんじ)"]);
        assert_eq!((l[0].start, l[0].end, l[1].start), (1.0, 2.5, 63.0));
    }

    #[test]
    fn webvtt() {
        let l = read(Kind::Vtt, "WEBVTT\n\nNOTE 00:09.000 --> 00:10.000\n\n00:01.000 --> 00:02.000 line:90%\n<v Anna>a &amp; b</v>\n");
        assert_eq!((texts(&l), l[0].end), (vec!["a & b"], 2.0));
    }

    const ASS: &str = "[Script Info]\nPlayResY: 720\n\n[V4+ Styles]\nFormat: Name, Fontname, Alignment\nStyle: Default,Arial,2\nStyle: Top,Arial,8\nStyle: Signs,Arial,2\nStyle: Middle,Arial,5\nStyle: Tall,@Arial,2\nStyle: Placed,Arial,2\n\n[Events]\nFormat: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text\nDialogue: 0,0:00:01.00,0:00:02.00,Default,,0,0,0,,{\\i1}Hello,{\\i0}\\Nyou\nComment: 0,0:00:01.00,0:00:02.00,Default,,0,0,0,,no\nDialogue: 0,0:00:03.00,0:00:04.00,Signs,,0,0,0,,Station\nDialogue: 0,0:00:05.00,0:00:06.00,Top,,0,0,0,,Up here\nDialogue: 0,0:00:07.00,0:00:08.00,Middle,,0,0,0,,Shop\nDialogue: 0,0:00:07.00,0:00:08.00,Tall,,0,0,0,,Shop\nDialogue: 0,0:00:07.00,0:00:08.00,Placed,,0,0,0,,{\\pos(1,2)}a\nDialogue: 0,0:00:07.00,0:00:08.00,Placed,,0,0,0,,b\nDialogue: 0,0:00:09.00,0:00:10.00,default,,0,0,0,,{\\pos(1,2)}c\nDialogue: 0,0:00:11.00,0:00:12.00,ED Kara,,0,0,0,,la\nDialogue: 0,0:00:13.00,0:00:14.00,Default,,0,0,0,,d\n";

    #[test]
    fn a_script_with_signs() {
        let l = read(Kind::Ass, ASS);
        assert_eq!(texts(&l), ["Hello,\nyou", "Station", "Up here", "Shop", "Shop", "a", "b", "c", "la", "d"]);
        assert_eq!(l.iter().map(|l| l.sign).collect::<Vec<_>>(), [false, true, false, true, true, true, true, false, true, false]);
        // Half of a style's lines are placed by hand: it is for signs. One of three is not enough.
        assert_eq!(spoken(Kind::Ass, ASS).iter().map(|s| s.start).collect::<Vec<_>>(), [1.0, 5.0, 9.0, 13.0]);
    }

    #[test]
    fn the_older_format_and_another_order_of_columns() {
        let l = read(Kind::Ass, "[V4 Styles]\nFormat: Name, Alignment\nStyle: *Default,6\nStyle: Mid,10\n[Events]\nFormat: Marked, Start, End, Style, Text\nDialogue: Marked=0,0:00:01.00,0:00:02.00,*Default,a, b\nDialogue: Marked=0,0:00:01.00,0:00:02.00,Mid,c\n");
        assert_eq!(l.iter().map(|l| (l.text.as_str(), l.sign)).collect::<Vec<_>>(), [("a, b", false), ("c", true)]);
    }

    #[test]
    fn names_of_styles() {
        assert!(["Signs", "OP Romaji", "SongJP", "ED-Kara", "OPRomaji", "Notes2"].iter().all(|n| is_sign_name(n)));
        assert!(!["Top", "Main Top", "Default", "Opening dialogue", ""].iter().any(|n| is_sign_name(n)));
    }

    #[test]
    fn tags_that_place_a_line() {
        assert!(["{\\pos(1,2)}", "{\\k20}", "{\\frz12}", "{\\fr-3}", "{\\p1}", "{\\b1\\move(1,2,3,4)}"].iter().all(|t| without_tags(t).1));
        assert!(!["{\\fs40\\b1}", "{\\an8}", "{\\p0}", "{\\fad(200,300)}", "{note}"].iter().any(|t| without_tags(t).1));
        assert_eq!(without_tags("{a}b{c").0, "b{c");
    }

    #[test]
    fn only_what_is_said_counts() {
        let srt = "1\n00:00:01,000 --> 00:00:02,500\nはい\n\n2\n00:00:03,000 --> 00:00:04,000\n（ドアの音）\n\n3\n00:00:05,000 --> 00:00:06,000\n♪〜\n";
        assert_eq!(spoken(Kind::Srt, srt), [Span { start: 1.0, end: 2.5 }]);
        assert!(spoken(Kind::Pgs, srt).is_empty());
    }

    #[test]
    fn which_language_it_is_in() {
        let of = |lines: &[&str]| language(Kind::Srt, &lines.iter().enumerate().map(|(i, l)| format!("{i}\n00:00:{i:02},000 --> 00:00:{i:02},900\n{l}\n\n")).collect::<String>());
        assert_eq!(of(&["今日は学校に行きます。"]), Some(Lang::Ja));
        assert_eq!(of(&["Hello", "そうだね"]), Some(Lang::Ja));
        assert_eq!(of(&["今天天气很好。", "我们走吧"]), None, "Chinese has no kana");
        assert_eq!(of(&["What is this and where are you going?"]), Some(Lang::En));
        assert_eq!(of(&["Was machst du hier?", "Ich weiß es nicht.", "Er war der letzte.", "Lauf!"]), None);
        assert_eq!(of(&["The end", "Что ты здесь делаешь? Я не знаю, что это было."]), None);
        assert_eq!(of(&["Zażółć gęślą jaźń"]), None);
        assert_eq!(of(&["♪"]), None);
    }
}
