//! File names: which file goes with an episode.
//!
//! The rules are written from how such files are commonly named, not from another program.

use std::cmp::Reverse;
use std::ops::RangeInclusive;

use serde::{Deserialize, Serialize};

/// Where the video came from that the file was made for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Origin {
    Web,
    Disc,
    Tv,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Lang {
    Ja,
    En,
    Zh,
    Ko,
    Es,
    Pt,
    Fr,
    De,
    It,
    Ru,
    Ar,
    Id,
    Th,
    Vi,
}

impl Lang {
    /// As Jellyfin writes it in a stream: `jpn`.
    pub fn code(self) -> &'static str {
        match self {
            Self::Ja => "jpn",
            Self::En => "eng",
            Self::Zh => "chi",
            Self::Ko => "kor",
            Self::Es => "spa",
            Self::Pt => "por",
            Self::Fr => "fre",
            Self::De => "ger",
            Self::It => "ita",
            Self::Ru => "rus",
            Self::Ar => "ara",
            Self::Id => "ind",
            Self::Th => "tha",
            Self::Vi => "vie",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Srt,
    /// Also `.ssa`.
    Ass,
    Vtt,
    Pgs,
    Archive,
    #[default]
    Other,
}

impl Kind {
    /// By the extension alone.
    pub fn of(name: &str) -> Self {
        let ext = name.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase()).unwrap_or_default();
        match ext.as_str() {
            "srt" => Self::Srt,
            "ass" | "ssa" => Self::Ass,
            "vtt" => Self::Vtt,
            "sup" => Self::Pgs,
            "zip" | "7z" => Self::Archive,
            _ => Self::Other,
        }
    }

    pub fn is_text(self) -> bool {
        matches!(self, Self::Srt | Self::Ass | Self::Vtt)
    }

    /// The extension of a stored file; empty for what is not stored.
    pub fn ext(self) -> &'static str {
        match self {
            Self::Srt => "srt",
            Self::Ass => "ass",
            Self::Vtt => "vtt",
            Self::Pgs => "sup",
            Self::Archive | Self::Other => "",
        }
    }

    /// The `codec` of a stream made from it; empty for what is no track.
    pub fn codec(self) -> &'static str {
        match self {
            Self::Srt => "subrip",
            Self::Ass => "ass",
            Self::Vtt => "webvtt",
            Self::Pgs => "pgssub",
            Self::Archive | Self::Other => "",
        }
    }
}

/// What a file name says.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Parsed {
    /// 0: a special, an OVA, an opening without credits.
    pub season: Option<u32>,
    pub episodes: Option<RangeInclusive<u32>>,
    /// Who made it; without a name the service it was made for ("Netflix").
    pub group: Option<String>,
    pub origin: Option<Origin>,
    pub langs: Vec<Lang>,
    /// With sounds and speakers, for the hearing impaired.
    pub sdh: bool,
    /// 1 without a mark.
    pub version: u32,
    pub kind: Kind,
}

impl Parsed {
    /// The episode, when the file holds just one.
    pub fn episode(&self) -> Option<u32> {
        self.episodes.as_ref().filter(|r| r.start() == r.end()).map(|r| *r.start())
    }
}

// ------------------------------------------------------------------------------------- Words

/// What stands between a word and the one before it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Sep {
    /// Nothing: the script changes (`第5話`).
    Glue,
    Dot,
    /// `01-12`
    Dash,
    /// ` - `
    Hyphen,
    Tilde,
    Space,
    /// Also the start of the name.
    Bracket,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Bracket {
    id: usize,
    round: bool,
}

#[derive(Clone, Debug)]
struct Word {
    raw: String,
    low: String,
    sep: Sep,
    /// `#5`
    sharp: bool,
    bracket: Option<Bracket>,
    /// Inside 「」: an episode's title.
    quoted: bool,
}

/// Full-width letters, digits and signs as plain ones, the many dashes as one.
fn plain(s: &str) -> String {
    s.chars()
        .map(|c| match c {
            '\u{ff01}'..='\u{ff5e}' => char::from_u32(c as u32 - 0xfee0).unwrap_or(c),
            '\u{3000}' | '\u{a0}' => ' ',
            '〜' => '~',
            '‐' | '‑' | '–' | '—' | '−' => '-',
            '×' => 'x',
            '【' | '〔' => '[',
            '】' | '〕' => ']',
            _ => c,
        })
        .collect()
}

fn cjk(c: char) -> bool {
    matches!(c, '\u{2e80}'..='\u{2fff}' | '\u{3005}'..='\u{3007}' | '\u{3040}'..='\u{30ff}' | '\u{3400}'..='\u{9fff}' | '\u{ac00}'..='\u{d7af}' | '\u{f900}'..='\u{faff}' | '\u{20000}'..='\u{3ffff}')
}

/// More of a name is not read. Names from an archive can be as long as somebody wants.
const LONGEST: usize = 500;

fn words(text: &str) -> Vec<Word> {
    let text: Vec<char> = plain(text).chars().take(LONGEST).collect();
    // In "Show 05.5" a dot belongs to the number, in "Show.05.1080p" it parts the words.
    let spaced = text.iter().any(|c| matches!(c, ' ' | '_'));
    let digit = |i: usize| text.get(i).is_some_and(char::is_ascii_digit);
    // Of "5.1ch" and "23.976", not of "S01E05.1080p".
    let fraction = |begin: usize, dot: usize| {
        let len = text[dot + 1..].iter().take_while(|c| c.is_ascii_digit()).count();
        let number = text[begin..dot].iter().all(|c| c.is_ascii_digit() || *c == '.');
        len == 1 || (number && (len == 2 || (len == 3 && !matches!(text.get(dot + 4), Some('p' | 'i')))))
    };
    let mut out: Vec<Word> = Vec::new();
    let mut between = String::new();
    let mut open: Vec<Bracket> = Vec::new();
    let (mut brackets, mut quoted) = (0, false);
    let mut i = 0;
    while i < text.len() {
        let c = text[i];
        if !c.is_alphanumeric() && c != '々' {
            match c {
                '[' | '(' => {
                    brackets += 1;
                    open.push(Bracket { id: brackets, round: c == '(' });
                }
                ']' | ')' => drop(open.pop()),
                '「' | '『' => quoted = true,
                '」' | '』' => quoted = false,
                _ => {}
            }
            between.push(c);
            i += 1;
            continue;
        }
        let begin = i;
        let wide = cjk(c);
        while i < text.len() {
            let c = text[i];
            let inside = if c.is_alphanumeric() || c == '々' {
                cjk(c) == wide
            } else {
                (c == '\'' && text.get(i + 1).is_some_and(|n| n.is_alphabetic())) || (c == '.' && spaced && i > begin && digit(i - 1) && fraction(begin, i))
            };
            if !inside {
                break;
            }
            i += 1;
        }
        let raw: String = text[begin..i].iter().collect();
        let sep = match between.as_str() {
            _ if out.is_empty() => Sep::Bracket,
            "" => Sep::Glue,
            "." => Sep::Dot,
            "-" => Sep::Dash,
            // [x265]-Group
            "]-" | ")-" if !c.is_ascii_digit() => Sep::Dash,
            b if b.contains('~') => Sep::Tilde,
            b if b.contains('-') => Sep::Hyphen,
            b if b.contains(['[', ']', '(', ')', '「', '」', '『', '』']) => Sep::Bracket,
            _ => Sep::Space,
        };
        out.push(Word { low: raw.to_lowercase(), raw, sep, sharp: between.ends_with('#'), bracket: open.last().copied(), quoted });
        between.clear();
    }
    out
}

fn digits(s: &str) -> Option<u32> {
    (!s.is_empty() && s.len() <= 4 && s.bytes().all(|b| b.is_ascii_digit())).then(|| s.parse().ok()).flatten()
}

/// `05`, `05v2`, `12end`: the number and the version.
fn number(low: &str) -> Option<(u32, Option<u32>)> {
    let low = low.strip_suffix("end").or_else(|| low.strip_suffix("fin")).unwrap_or(low);
    match low.split_once('v') {
        Some((n, v)) if v.len() == 1 => Some((digits(n)?, Some(digits(v)?))),
        Some(_) => None,
        None => Some((digits(low)?, None)),
    }
}

/// 一 to 九十九.
fn kanji_number(s: &str) -> Option<u32> {
    let one = |c: char| "一二三四五六七八九".chars().position(|k| k == c).map(|p| p as u32 + 1);
    let chars: Vec<char> = s.chars().collect();
    match chars.iter().position(|c| *c == '十') {
        None => (chars.len() == 1).then(|| one(chars[0])).flatten(),
        Some(p) if p <= 1 && chars.len() <= p + 2 => {
            let tens = if p == 0 { 1 } else { one(chars[0])? };
            let ones = chars.get(p + 1).map_or(Some(0), |c| one(*c))?;
            Some(tens * 10 + ones)
        }
        Some(_) => None,
    }
}

/// `第二期` with one of these endings.
fn kanji_counted(low: &str, ends: &[&str]) -> Option<u32> {
    let rest = &low[low.find('第')? + '第'.len_utf8()..];
    let at = rest.find(|c: char| !"一二三四五六七八九十".contains(c))?;
    ends.iter().any(|e| rest[at..].starts_with(e)).then(|| kanji_number(&rest[..at])).flatten()
}

const SEASON_COUNTERS: [&str; 3] = ["期", "季", "シーズン"];
const EPISODE_COUNTERS: [&str; 3] = ["話", "回", "集"];

fn starts(word: Option<&Word>, with: &[&str]) -> bool {
    word.is_some_and(|w| w.sep == Sep::Glue && with.iter().any(|s| w.low.starts_with(s)))
}

fn ordinal(low: &str) -> Option<u32> {
    if let Some(p) = ["first", "second", "third", "fourth", "fifth"].iter().position(|w| *w == low) {
        return Some(p as u32 + 1);
    }
    ["st", "nd", "rd", "th"].iter().find_map(|e| digits(low.strip_suffix(e)?)).filter(|n| (1..100).contains(n))
}

fn roman(raw: &str) -> Option<u32> {
    match raw {
        "II" | "Ⅱ" => Some(2),
        "III" | "Ⅲ" => Some(3),
        "IV" | "Ⅳ" => Some(4),
        _ => None,
    }
}

/// A season named at `i` in words: the number and how many words it takes. A trailing `第` of the
/// word before belongs to it too.
fn season_at(w: &[Word], i: usize) -> Option<(u32, usize)> {
    let low = w[i].low.as_str();
    let next = w.get(i + 1);
    let near = next.filter(|n| n.sep != Sep::Hyphen && n.sep != Sep::Bracket);
    if (low == "season" || low.ends_with("シーズン"))
        && let Some(n) = near.and_then(|n| digits(&n.low)).filter(|n| *n < 100)
    {
        return Some((n, 2));
    }
    if let Some(n) = low.strip_prefix("season").and_then(digits).filter(|n| *n < 100) {
        return Some((n, 1));
    }
    if let Some(n) = ordinal(low).filter(|_| near.is_some_and(|n| n.low == "season")) {
        return Some((n, 2));
    }
    if let Some(n) = digits(low).filter(|n| *n < 100 && starts(next, &SEASON_COUNTERS)) {
        return Some((n, 2));
    }
    kanji_counted(low, &SEASON_COUNTERS).map(|n| (n, 1))
}

// --------------------------------------------------------------------------------- File names

const AUDIO: [&str; 15] = ["aac", "flac", "ac3", "eac3", "e", "ddp", "dd", "dts", "opus", "truehd", "mp3", "vorbis", "lpcm", "pcm", "atmos"];
const VIDEO: [&str; 19] =
    ["x264", "x265", "h264", "h265", "hevc", "hevc10", "avc", "av1", "vp9", "xvid", "divx", "hi10p", "hi10", "hi444pp", "4k", "8k", "2k", "hdr", "remux"];
/// The number after one of these counts something else.
const COUNTED: [&str; 14] = ["vol", "volume", "disc", "disk", "part", "cour", "op", "ed", "ncop", "nced", "pv", "cd", "track", "巻"];

fn is_size(low: &str) -> bool {
    let lines = low.strip_suffix(['p', 'i']).is_some_and(|n| n.len() >= 3 && digits(n).is_some());
    let frame = low.split_once('x').is_some_and(|(a, b)| a.len() >= 3 && b.len() >= 3 && digits(a).is_some() && digits(b).is_some());
    lines || frame
}

fn is_measure(low: &str) -> bool {
    ["bit", "bits", "ch", "fps", "mb", "gb", "hz", "khz", "kbps"].iter().any(|u| low.strip_suffix(u).is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit() || b == b'.')))
}

fn year(low: &str) -> bool {
    low.len() == 4 && digits(low).is_some_and(|n| (1900..2100).contains(&n))
}

/// The only word of a bracket.
fn alone(w: &[Word], i: usize) -> bool {
    let id = w[i].bracket.map(|b| b.id);
    id.is_some() && w.iter().filter(|x| x.bracket.map(|b| b.id) == id).count() == 1
}

/// Words about the picture, the sound and the date, whose numbers are no episodes.
fn technical(w: &[Word]) -> Vec<bool> {
    let mut out = vec![false; w.len()];
    let one_digit = |i: usize| w.get(i).is_some_and(|x| x.low.len() == 1 && digits(&x.low).is_some());
    let dotted = |i: usize| w.get(i).is_some_and(|x| x.sep == Sep::Dot);
    for i in 0..w.len() {
        let low = w[i].low.as_str();
        let n = digits(low);
        let unit = w.get(i + 1).is_some_and(|x| matches!(x.low.as_str(), "bit" | "bits" | "fps" | "khz" | "hz"));
        let decimal = low.contains('.') && low.bytes().all(|b| b.is_ascii_digit() || b == b'.');
        let checksum = low.len() == 8 && low.bytes().all(|b| b.is_ascii_hexdigit()) && alone(w, i);
        let codec = matches!(low, "264" | "265") && i > 0 && matches!(w[i - 1].low.as_str(), "h" | "x");
        if is_size(low) || is_measure(low) || VIDEO.contains(&low) || decimal || checksum || codec {
            out[i] = true;
        }
        if n.is_some() && unit {
            out[i] = true;
            out[i + 1] = true;
        }
        // DDP5.1, AAC2.0, AAC.2.0
        let sound = low.trim_end_matches(|c: char| c.is_ascii_digit() || c == '.');
        if low != "e" && (AUDIO.contains(&low) || (AUDIO.contains(&sound) && sound != "e")) {
            out[i] = true;
            let ends_in_number = !AUDIO.contains(&low);
            if ends_in_number && one_digit(i + 1) && dotted(i + 1) {
                out[i + 1] = true;
            } else if !ends_in_number && one_digit(i + 1) && one_digit(i + 2) && dotted(i + 2) {
                out[i + 1] = true;
                out[i + 2] = true;
            }
        }
        if year(low) {
            out[i] = true;
            // 2024-03-12
            let part = |j: usize| w.get(j).is_some_and(|x| matches!(x.sep, Sep::Dash | Sep::Dot) && x.low.len() == 2 && digits(&x.low).is_some());
            if part(i + 1) && part(i + 2) {
                out[i + 1] = true;
                out[i + 2] = true;
            }
        }
        if n.is_some() {
            let counted = i > 0 && COUNTED.contains(&w[i - 1].low.as_str()) && w[i].sep != Sep::Hyphen;
            // 3月のライオン, but not 05日本語.
            let of_the_title = w.get(i + 1).is_some_and(|x| x.sep == Sep::Glue && !langs_of(&x.low).is_some_and(|l| !l.is_empty()) && !x.low.starts_with("字幕"))
                && !starts(w.get(i + 1), &EPISODE_COUNTERS)
                && !starts(w.get(i + 1), &SEASON_COUNTERS);
            if counted || of_the_title {
                out[i] = true;
            }
        }
    }
    out
}

/// What a word says about languages. `Some(&[])`: it belongs to such a list without naming one.
fn langs_of(low: &str) -> Option<&'static [Lang]> {
    use Lang::*;
    Some(match low {
        "ja" | "jp" | "jpn" | "jap" | "japanese" => &[Ja],
        "en" | "eng" | "english" => &[En],
        "zh" | "chi" | "zho" | "chs" | "cht" | "sc" | "tc" | "big5" | "chinese" => &[Zh],
        "ko" | "kor" | "korean" => &[Ko],
        "es" | "spa" | "spanish" => &[Es],
        "pt" | "por" | "portuguese" => &[Pt],
        "fr" | "fre" | "fra" | "french" => &[Fr],
        "de" | "ger" | "deu" | "german" => &[De],
        "it" | "ita" | "italian" => &[It],
        "ru" | "rus" | "russian" => &[Ru],
        "ar" | "ara" | "arabic" => &[Ar],
        "id" | "ind" | "indonesian" => &[Id],
        "th" | "tha" | "thai" => &[Th],
        "vi" | "vie" | "vietnamese" => &[Vi],
        "jpsc" | "jptc" | "scjp" | "tcjp" | "chsjpn" | "chtjpn" | "jpchs" | "jpcht" => &[Ja, Zh],
        "forced" | "full" | "sub" | "subs" | "default" | "sdh" | "cc" | "hi" | "synced" | "resync" | "retimed" | "字幕" => &[],
        _ if ["中日", "日中", "简日", "繁日", "日简", "日繁", "双语", "雙語"].iter().any(|s| low.contains(s)) => &[Ja, Zh],
        _ if ["日本語", "日语", "日文"].iter().any(|s| low.starts_with(s)) => &[Ja],
        _ if ["简体", "繁体", "繁體", "简中", "繁中", "中文"].iter().any(|s| low.starts_with(s)) => &[Zh],
        _ if low.starts_with("英語") => &[En],
        _ => return None,
    })
}

fn is_region(low: &str) -> bool {
    matches!(low, "br" | "us" | "gb" | "uk" | "cn" | "tw" | "hk" | "la" | "mx" | "hans" | "hant")
}

/// The languages of the name, and whether it is for the hearing impaired. `after`: the word
/// behind the episode number.
fn languages(w: &[Word], tech: &[bool], after: Option<usize>) -> (Vec<Lang>, bool) {
    let mut counts = vec![false; w.len()];
    // [JPN], [JA-EN], [BD 1080p JPN]
    for i in 0..w.len() {
        let Some(b) = w[i].bracket else { continue };
        counts[i] = (0..w.len()).filter(|j| w[*j].bracket == Some(b)).all(|j| tech[j] || langs_of(&w[j].low).is_some() || origin_of(&w[j]).is_some());
    }
    // The end of the name: .ja[cc], .jpn.sdh, _en
    for i in (0..w.len()).rev() {
        let low = w[i].low.as_str();
        let region = i > 0 && w[i].sep == Sep::Dash && is_region(low) && langs_of(&w[i - 1].low).is_some_and(|l| !l.is_empty());
        let word = langs_of(low).is_some_and(|l| {
            // "it" and "id" are words too.
            let short = low.len() == 2 && low.is_ascii() && !matches!(l, [Lang::Ja | Lang::En]) && !l.is_empty();
            i == 0 || !short || matches!(w[i].sep, Sep::Dot | Sep::Dash | Sep::Bracket)
        });
        if !region && !word {
            break;
        }
        counts[i] |= word;
    }
    // Long names anywhere behind the episode.
    if let Some(after) = after {
        for i in after..w.len() {
            counts[i] |= w[i].low.len() > 2 && !w[i].quoted;
        }
    }
    let (mut langs, mut sdh) = (Vec::new(), false);
    for (word, _) in w.iter().zip(&counts).filter(|(_, c)| **c) {
        sdh |= matches!(word.low.as_str(), "sdh" | "cc" | "hi");
        for l in langs_of(&word.low).unwrap_or_default() {
            if !langs.contains(l) {
                langs.push(*l);
            }
        }
    }
    sdh |= after.is_some_and(|a| w[a..].iter().any(|x| x.low == "cc"));
    (langs, sdh)
}

/// The origin a word names, and the service.
fn origin_of(w: &Word) -> Option<(Origin, Option<&'static str>)> {
    let web = |name| Some((Origin::Web, Some(name)));
    match w.low.as_str() {
        "nf" | "cr" | "bd" if w.raw != w.raw.to_uppercase() => None,
        "web" | "webrip" | "webdl" => Some((Origin::Web, None)),
        "nf" | "netflix" => web("Netflix"),
        "amzn" | "amazon" => web("Amazon"),
        "cr" | "crunchyroll" => web("Crunchyroll"),
        "dsnp" | "disney" => web("Disney"),
        "hulu" => web("Hulu"),
        "abema" => web("Abema"),
        "unext" => web("U-NEXT"),
        "hidive" => web("HIDIVE"),
        "tver" => web("TVer"),
        "bd" | "bdrip" | "bluray" | "blu" | "bdremux" | "bdmv" | "bdbox" | "dvd" | "dvdrip" | "dvdiso" => Some((Origin::Disc, None)),
        "hdtv" | "tvrip" | "hdtvrip" | "dtv" | "bs11" => Some((Origin::Tv, None)),
        _ => None,
    }
}

struct Found {
    season: Option<u32>,
    from: u32,
    to: u32,
    version: Option<u32>,
    /// The first word behind it.
    after: usize,
}

/// `e05`, `ep05`, `episode05`, also `ova1`
fn prefixed(low: &str) -> Option<(u32, Option<u32>)> {
    ["episodes", "episode", "eps", "ep", "e", "ova", "oad", "sp"].iter().find_map(|p| number(low.strip_prefix(p)?))
}

/// `s01e05`, with what follows the season.
fn season_token(low: &str) -> Option<(u32, &str)> {
    let rest = low.strip_prefix('s')?;
    let end = rest.find(|c: char| !c.is_ascii_digit()).unwrap_or(rest.len());
    Some((digits(&rest[..end]).filter(|_| end <= 2)?, &rest[end..]))
}

/// `from` is at word `i`: does it go on to another number?
fn range(w: &[Word], tech: &[bool], i: usize, from: u32, version: Option<u32>) -> Found {
    let mut f = Found { season: None, from, to: from, version, after: i + 1 };
    if let Some(next) = w.get(i + 1).filter(|n| matches!(n.sep, Sep::Dash | Sep::Tilde) && !tech[i + 1]) {
        let to = number(&next.low).or_else(|| prefixed(&next.low)).or_else(|| season_token(&next.low).and_then(|(_, r)| prefixed(r)));
        if let Some((to, v)) = to.filter(|(to, _)| *to > from) {
            f = Found { to, version: version.or(v), after: i + 2, ..f };
        }
    }
    if let Some(v) = w.get(f.after).and_then(|x| x.low.strip_prefix('v')).filter(|v| v.len() == 1).and_then(digits) {
        f.version = f.version.or(Some(v));
    }
    f
}

fn find_episode(w: &[Word], tech: &[bool], taken: &[bool]) -> Option<Found> {
    let free = |i: usize| !tech[i] && !taken[i] && !w[i].quoted;
    // S01E05, S01E05E06, S01E05-E06
    for i in 0..w.len() {
        let Some((season, rest)) = season_token(&w[i].low).filter(|(_, r)| r.starts_with('e')) else { continue };
        let (first, second) = match rest[1..].split_once('e') {
            Some((a, b)) if !b.is_empty() && !b.starts_with('n') => (number(a), number(b)),
            _ => (number(&rest[1..]), None),
        };
        let Some((from, version)) = first else { continue };
        let mut f = range(w, tech, i, from, version);
        f.season = Some(season);
        f.to = second.map_or(f.to, |(n, _)| n.max(f.to));
        return Some(f);
    }
    // 1x05
    for i in 0..w.len() {
        if let Some((s, e)) = w[i].low.split_once('x').filter(|(s, e)| s.len() <= 2 && (2..=5).contains(&e.len()))
            && let (Some(s), Some((e, v))) = (digits(s), number(e).filter(|(n, _)| *n < 1000))
        {
            return Some(Found { season: Some(s), ..range(w, tech, i, e, v) });
        }
    }
    // 第5話, 第1-3話, 第1話~第12話, 第五話
    let counted: Vec<usize> = (0..w.len()).filter(|i| digits(&w[*i].low).is_some() && starts(w.get(i + 1), &EPISODE_COUNTERS)).collect();
    if let Some(&i) = counted.first() {
        let n = |i: usize| digits(&w[i].low).unwrap_or(0);
        let joined = |i: usize| matches!(w[i].sep, Sep::Dash | Sep::Tilde) || (i > 0 && w[i - 1].low == "第" && matches!(w[i - 1].sep, Sep::Dash | Sep::Tilde | Sep::Hyphen));
        let (mut from, mut to) = (n(i), n(i));
        if joined(i) && i > 0 {
            from = digits(&w[i - 1].low).filter(|f| *f < to).unwrap_or(from);
        }
        // 全12話: all of them.
        if i > 0 && w[i].sep == Sep::Glue && w[i - 1].low.ends_with('全') {
            from = 1;
        }
        if let Some(&j) = counted.get(1).filter(|j| joined(**j)) {
            to = to.max(n(j));
        }
        return Some(Found { season: None, from, to, version: None, after: i + 2 });
    }
    if let Some((i, n)) = w.iter().enumerate().find_map(|(i, x)| kanji_counted(&x.low, &EPISODE_COUNTERS).map(|n| (i, n))) {
        return Some(Found { season: None, from: n, to: n, version: None, after: i + 1 });
    }
    // E05, EP05, Episode 5, #05
    for i in 0..w.len() {
        if let Some((n, v)) = prefixed(&w[i].low).filter(|_| free(i)) {
            return Some(range(w, tech, i, n, v));
        }
        let named = i > 0 && w[i].sep != Sep::Hyphen && matches!(w[i - 1].low.as_str(), "episode" | "episodes" | "ep" | "eps");
        if let Some((n, v)) = number(&w[i].low).filter(|_| named || (w[i].sharp && !tech[i])) {
            return Some(range(w, tech, i, n, v));
        }
    }
    let numbers: Vec<usize> = (0..w.len()).filter(|i| free(*i) && number(&w[*i].low).is_some()).collect();
    let zero = |i: usize| w[i].low.starts_with('0');
    // Nothing that belongs to the number follows.
    let ends = |i: usize| w.get(i + 1).is_none_or(|n| matches!(n.sep, Sep::Hyphen | Sep::Bracket | Sep::Tilde | Sep::Dash) || tech[i + 1] || langs_of(&n.low).is_some() || origin_of(n).is_some() || is_version(&n.low));
    let take = |i: usize| {
        let (n, v) = number(&w[i].low).unwrap_or((0, None));
        // 1-12, found from its end.
        let before = i.checked_sub(1).filter(|p| matches!(w[i].sep, Sep::Dash | Sep::Tilde) && numbers.contains(p)).and_then(|p| digits(&w[p].low)).filter(|p| *p < n);
        match before {
            Some(from) => Found { season: None, from, to: n, version: v, after: i + 1 },
            None => range(w, tech, i, n, v),
        }
    };
    // " - 05"
    let dashed: Vec<usize> = numbers.iter().copied().filter(|i| *i > 0 && w[*i].sep == Sep::Hyphen).collect();
    let best = dashed.iter().find(|i| zero(**i)).or_else(|| dashed.iter().find(|i| ends(**i)));
    if let Some(&i) = best {
        return Some(take(i));
    }
    // [05], [01-12]
    let boxed = |i: usize| {
        let b = w[i].bracket.filter(|b| !b.round);
        b.is_some() && w.iter().enumerate().filter(|(_, x)| x.bracket == b).all(|(j, x)| numbers.contains(&j) || is_version(&x.low) || matches!(x.low.as_str(), "end" | "fin"))
    };
    if let Some(&i) = numbers.iter().find(|i| boxed(**i)) {
        return Some(take(i));
    }
    // A number and nothing else to tell what it is. "(1)" is a second download.
    let copy = |i: usize| i + 1 == w.len() && w[i].bracket.is_some_and(|b| b.round) && w[i].low.len() == 1;
    let sure = numbers.iter().rev().find(|i| zero(**i) && !copy(**i));
    let likely = numbers.iter().rev().find(|i| ends(**i) && !copy(**i));
    let maybe = numbers.iter().rev().find(|i| **i > 0 && w[**i].low.len() > 1 && !copy(**i));
    sure.or(likely).or(maybe).map(|i| take(*i))
}

fn is_version(low: &str) -> bool {
    low.strip_prefix('v').is_some_and(|v| v.len() == 1 && digits(v).is_some())
}

/// Openings, specials and OVAs: their numbers are not those of the season.
fn is_special(w: &[Word]) -> bool {
    w.iter().enumerate().any(|(i, x)| {
        let base = x.low.trim_end_matches(|c: char| c.is_ascii_digit());
        let numbered = base.len() < x.low.len() || w.get(i + 1).is_none_or(|n| number(&n.low).is_some() || n.sep == Sep::Bracket);
        match base {
            "ova" | "oad" | "ncop" | "nced" | "creditless" | "特典" | "特別編" => true,
            "sp" | "special" | "specials" => i > 0 && numbered,
            _ => false,
        }
    })
}

/// The name without its folder and a known extension.
fn stem(name: &str) -> &str {
    let name = name.rsplit(['/', '\\']).next().unwrap_or(name);
    const KNOWN: [&str; 16] = ["srt", "ass", "ssa", "vtt", "sup", "sub", "idx", "zip", "7z", "rar", "txt", "mkv", "mp4", "m4v", "avi", "ts"];
    match name.rsplit_once('.') {
        Some((s, e)) if KNOWN.contains(&e.to_ascii_lowercase().as_str()) => s,
        _ => name,
    }
}

pub fn parse(name: &str) -> Parsed {
    let w = words(stem(name));
    let tech = technical(&w);
    let mut taken = vec![false; w.len()];
    let mut season = None;
    let mut i = 0;
    while i < w.len() {
        let named = season_at(&w, i).or_else(|| season_token(&w[i].low).filter(|(_, rest)| rest.is_empty()).map(|(n, _)| (n, 1)));
        // "Overlord II - 05", not "World War II"
        let named = named.or_else(|| {
            let before_number = w.get(i + 1).is_some_and(|n| number(&n.low).is_some() || matches!(n.sep, Sep::Bracket | Sep::Hyphen));
            roman(&w[i].raw).filter(|_| i > 0 && before_number).map(|n| (n, 1))
        });
        let Some((n, len)) = named else {
            i += 1;
            continue;
        };
        season = season.or(Some(n));
        taken[i..i + len].fill(true);
        i += len;
    }
    let found = find_episode(&w, &tech, &taken);
    let season = found.as_ref().and_then(|f| f.season).or(season).or_else(|| is_special(&w).then_some(0));
    let after = found.as_ref().map(|f| f.after.min(w.len()));
    let (langs, sdh) = languages(&w, &tech, after);
    // A word of the title is no origin.
    let origins = || {
        let from = after.unwrap_or(0);
        w.iter().enumerate().filter(move |(i, x)| *i >= from || x.bracket.is_some()).filter_map(|(_, x)| origin_of(x))
    };
    let service = origins().find_map(|o| o.1);
    Parsed {
        season,
        episodes: found.as_ref().map(|f| f.from..=f.to),
        group: group(stem(name), &w, &tech, after).or_else(|| service.map(str::to_owned)),
        origin: origins().map(|o| o.0).next(),
        langs,
        sdh,
        version: found.and_then(|f| f.version).unwrap_or(1),
        kind: Kind::of(name),
    }
}

/// `[Group] Show - 05`, or `Show.S01E05.WEB-DL.H.264-GROUP`.
fn group(stem: &str, w: &[Word], tech: &[bool], after: Option<usize>) -> Option<String> {
    let text = plain(stem);
    let known = |i: usize| tech[i] || number(&w[i].low).is_some() || langs_of(&w[i].low).is_some() || origin_of(&w[i]).is_some();
    if let Some((inside, _)) = text.trim_start().strip_prefix('[').and_then(|r| r.split_once(']')) {
        let first = w.first().and_then(|x| x.bracket);
        if first.is_some() && (0..w.len()).filter(|i| w[*i].bracket == first).any(|i| !known(i)) {
            return Some(inside.trim().to_owned());
        }
    }
    let i = (after?.max(1)..w.len()).rev().find(|i| w[*i].sep == Sep::Dash)?;
    let behind_release = tech[i - 1] || origin_of(&w[i - 1]).is_some() || matches!(w[i - 1].low.as_str(), "dl" | "rip" | "ray") || Some(i) == after || (w[i - 1].bracket.is_some() && w[i].bracket.is_none() && known(i - 1));
    let part_of_word = matches!(w[i].low.as_str(), "dl" | "rip" | "ray" | "bit" | "x" | "next");
    (behind_release && !part_of_word && !known(i)).then(|| w[i].raw.clone())
}

// ---------------------------------------------------------------------------- Which file it is

/// The episode a file is looked for.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Want {
    /// Season 0 with episode 0: a film.
    pub season: u32,
    pub episode: u32,
    /// The number counted through all seasons, when it is known.
    pub absolute: Option<u32>,
    /// The item's number less the file's, learned from the last pick (`learned_shift`).
    pub shift: i32,
    /// The video's file name, when the server shows it.
    pub media_name: Option<String>,
    /// The name of the file picked last for this season.
    pub like: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Trust {
    /// May be used without asking.
    Sure,
    /// Reads as the episode, but something speaks against taking it unseen.
    Likely,
    Other,
}

/// The files of an archive or of one drop, the best first. Files without a number come last.
pub fn rank_names<S: AsRef<str>>(names: &[S], want: &Want) -> Vec<(usize, Trust)> {
    let list: Vec<_> = names.iter().map(AsRef::as_ref).collect();
    order(&list, want)
}

/// The user picked this file for the episode: the shift for the episodes after it.
pub fn learned_shift(picked: &str, episode: u32) -> Option<i32> {
    Some(episode as i32 - parse(picked).episode()? as i32)
}

/// How a file's number fits, the best first.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Fits {
    /// The number of the season, and the season is not in doubt.
    Own,
    OwnUnnamed,
    Absolute,
    Not,
}

fn order(files: &[&str], want: &Want) -> Vec<(usize, Trust)> {
    let like = want.like.as_deref().map(|n| (parse(n), skeleton(n)));
    let media = want.media_name.as_deref().map(parse);
    let film = want.season == 0 && want.episode == 0;
    // The numbering of the last pick is the one to follow.
    let season = like.as_ref().and_then(|(p, _)| p.season).unwrap_or(want.season);
    let own = want.episode as i64 - want.shift as i64;
    let parsed: Vec<Parsed> = files.iter().map(|n| parse(n)).collect();
    let fits = |p: &Parsed| {
        let holds = |n: i64| p.episodes.as_ref().is_some_and(|r| (*r.start() as i64..=*r.end() as i64).contains(&n));
        match p.season {
            _ if film => if p.episodes.is_none() { Fits::Own } else { Fits::Not },
            Some(s) if s != season => Fits::Not,
            named if holds(own) => if named.is_some() || season == 1 || like.is_some() { Fits::Own } else { Fits::OwnUnnamed },
            _ if want.absolute.is_some_and(|a| holds(a as i64)) => Fits::Absolute,
            _ => Fits::Not,
        }
    };
    let fit: Vec<Fits> = parsed.iter().map(fits).collect();
    // Both numberings in one list, and nothing says which one it is.
    let two_ways = like.is_none() && fit.contains(&Fits::OwnUnnamed) && fit.contains(&Fits::Absolute);
    let trust = |i: usize| {
        let (p, f) = (&parsed[i], fit[i]);
        match f {
            Fits::Not => Trust::Other,
            _ if film || p.episode().is_none() || !p.kind.is_text() || languages_rank(&p.langs) == 2 => Trust::Likely,
            Fits::Own => Trust::Sure,
            Fits::Absolute if !two_ways => Trust::Sure,
            _ => Trust::Likely,
        }
    };
    let key = |i: usize| {
        let (p, name) = (&parsed[i], files[i]);
        let kind = match p.kind {
            k if k.is_text() => 0,
            Kind::Archive => 1,
            Kind::Pgs => 2,
            _ => 3,
        };
        let alike = like.as_ref().map_or(0, |(l, s)| {
            let same_group = l.group.is_some() && same(&l.group, &p.group);
            8 * (*s == skeleton(name)) as u32 + 4 * same_group as u32 + 2 * (l.origin == p.origin) as u32 + (l.kind == p.kind) as u32 + (l.sdh == p.sdh) as u32
        });
        let of_video = media.as_ref().map_or(0, |m| 2 * (m.group.is_some() && same(&m.group, &p.group)) as u32 + (m.origin.is_some() && m.origin == p.origin) as u32);
        // The rest in the order of the show.
        let place = if fit[i] == Fits::Not { p.episodes.as_ref().map_or((1, 0, 0), |e| (0, p.season.unwrap_or(season), *e.start())) } else { (0, 0, 0) };
        // One episode before a batch.
        let batch = fit[i] != Fits::Not && !film && p.episode().is_none();
        (fit[i], place, kind, batch, languages_rank(&p.langs), Reverse(alike), Reverse(of_video), Reverse(p.version), i)
    };
    let mut out: Vec<usize> = (0..files.len()).collect();
    out.sort_by_cached_key(|i| key(*i));
    out.into_iter().map(|i| (i, trust(i))).collect()
}

fn same(a: &Option<String>, b: &Option<String>) -> bool {
    matches!((a, b), (Some(a), Some(b)) if a.to_lowercase() == b.to_lowercase())
}

/// Japanese alone (or nothing said), with another language, without Japanese.
fn languages_rank(langs: &[Lang]) -> u8 {
    match (langs.contains(&Lang::Ja), langs.len()) {
        (_, 0) | (true, 1) => 0,
        (true, _) => 1,
        (false, _) => 2,
    }
}

/// The name without numbers and checksums: equal for the files of one release.
fn skeleton(name: &str) -> String {
    let w = words(name);
    let hex = |s: &str| s.len() == 8 && s.bytes().all(|b| b.is_ascii_hexdigit());
    let kept: Vec<String> = (0..w.len())
        .filter(|i| !(hex(&w[*i].low) && alone(&w, *i)) && !is_version(&w[*i].low))
        .map(|i| w[i].low.split_once('v').filter(|(n, v)| digits(n).is_some() && digits(v).is_some()).map_or(w[i].low.as_str(), |(n, _)| n))
        .map(|low| low.chars().filter(|c| !c.is_ascii_digit()).collect())
        .collect();
    kept.join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Name, season, episodes, group, languages.
    type Case = (&'static str, Option<u32>, Option<(u32, u32)>, Option<&'static str>, &'static [Lang]);

    const JA: &[Lang] = &[Lang::Ja];
    const NONE: &[Lang] = &[];
    const JA_ZH: &[Lang] = &[Lang::Ja, Lang::Zh];

    #[rustfmt::skip]
    const TABLE: &[Case] = &[
        // Fansubs.
        ("[Group] Sousou no Frieren - 05.srt", None, Some((5, 5)), Some("Group"), NONE),
        ("[Group] Sousou no Frieren - 05v2.ass", None, Some((5, 5)), Some("Group"), NONE),
        ("[SubsPlease] Sousou no Frieren - 28 (1080p) [ABCD1234].ass", None, Some((28, 28)), Some("SubsPlease"), NONE),
        ("[Erai-raws] Overlord II - 05 [1080p][Multiple Subtitle].ass", Some(2), Some((5, 5)), Some("Erai-raws"), NONE),
        ("[Some Group][Show Title][05][1080P][BDRip].ass", None, Some((5, 5)), Some("Some Group"), NONE),
        ("[Group] Show - 01-12 [BD 1080p][x265 10bit].zip", None, Some((1, 12)), Some("Group"), NONE),
        ("[Group] Show - 01 ~ 12.7z", None, Some((1, 12)), Some("Group"), NONE),
        ("[Group][Show][01-12][JPN].zip", None, Some((1, 12)), Some("Group"), JA),
        ("[Group] Show - 12 END [720p].srt", None, Some((12, 12)), Some("Group"), NONE),
        ("[Group] Show - 12END.srt", None, Some((12, 12)), Some("Group"), NONE),
        ("[Group]_Show_-_05_[H264_AAC2.0].srt", None, Some((5, 5)), Some("Group"), NONE),
        ("[Group] Show S2 - 05.srt", Some(2), Some((5, 5)), Some("Group"), NONE),
        ("[Group] Show Season 2 - 05.srt", Some(2), Some((5, 5)), Some("Group"), NONE),
        ("[Group] Show 2nd Season - 05.srt", Some(2), Some((5, 5)), Some("Group"), NONE),
        ("[Group] Show Season 3 Part 2 - 05.srt", Some(3), Some((5, 5)), Some("Group"), NONE),
        ("[Group] Show The Final Season - 05.srt", None, Some((5, 5)), Some("Group"), NONE),
        ("[Group] One Piece - 1071.srt", None, Some((1071, 1071)), Some("Group"), NONE),
        ("[Group] Show - 05 [Hi10P][5.1ch].ass", None, Some((5, 5)), Some("Group"), NONE),
        ("[DEADBEEF] Show - 05.srt", None, Some((5, 5)), None, NONE),
        ("[Group] Show - 05.5.srt", None, None, Some("Group"), NONE),
        // Services and discs.
        ("葬送のフリーレン.S01E05.WEBRip.Netflix.ja[cc].srt", Some(1), Some((5, 5)), Some("Netflix"), JA),
        ("Show.S01E05.1080p.NF.WEB-DL.DDP5.1.H.264-GROUP.ja.srt", Some(1), Some((5, 5)), Some("GROUP"), JA),
        ("Show.S02E13.Episode.Title.1080p.AMZN.WEB-DL.DDP2.0.H.264.jpn.srt", Some(2), Some((13, 13)), Some("Amazon"), JA),
        ("Show.S01E05.1080p.BluRay.x264-GROUP.srt", Some(1), Some((5, 5)), Some("GROUP"), NONE),
        ("Show.S01E05-E06.BDRip.ja-en.srt", Some(1), Some((5, 6)), None, &[Lang::Ja, Lang::En]),
        ("Show S01E01E02.srt", Some(1), Some((1, 2)), None, NONE),
        ("Show - S01E05v2 - Title of 3 Kings.srt", Some(1), Some((5, 5)), None, NONE),
        ("show 1x05.srt", Some(1), Some((5, 5)), None, NONE),
        ("Show (2023) - S01E05 - Title (1080p BluRay x265 Group).ass", Some(1), Some((5, 5)), None, NONE),
        ("Show.2023.S01E05.srt", Some(1), Some((5, 5)), None, NONE),
        ("Show S01 E05.srt", Some(1), Some((5, 5)), None, NONE),
        // Japanese.
        ("葬送のフリーレン 第5話.srt", None, Some((5, 5)), None, NONE),
        ("葬送のフリーレン第０５話「死者の幻影」.srt", None, Some((5, 5)), None, NONE),
        ("葬送のフリーレン　＃０５.srt", None, Some((5, 5)), None, NONE),
        ("鬼滅の刃 第二期 第五話.srt", Some(2), Some((5, 5)), None, NONE),
        ("ドラマ 第2期 第11話 「3人の夜」.srt", Some(2), Some((11, 11)), None, NONE),
        ("ドラマ 第1-3話.zip", None, Some((1, 3)), None, NONE),
        ("ドラマ 第1話～第12話.zip", None, Some((1, 12)), None, NONE),
        ("３月のライオン - ０５.srt", None, Some((5, 5)), None, NONE),
        ("3月のライオン.S02E05.srt", Some(2), Some((5, 5)), None, NONE),
        ("アニメ05日本語字幕.srt", None, Some((5, 5)), None, JA),
        ("【Group】アニメ【05】【中日双语】.ass", None, Some((5, 5)), Some("Group"), JA_ZH),
        // Numbers of the title.
        ("[Group] 86 - 05.srt", None, Some((5, 5)), Some("Group"), NONE),
        ("86.S01E05.srt", Some(1), Some((5, 5)), None, NONE),
        ("2.5D no Ririsa - 05.srt", None, Some((5, 5)), None, NONE),
        ("[Group] Mob Psycho 100 III - 05.srt", Some(3), Some((5, 5)), Some("Group"), NONE),
        ("Mob Psycho 100 05.srt", None, Some((5, 5)), None, NONE),
        ("Eighty Six Part 2 - 05.srt", None, Some((5, 5)), None, NONE),
        ("7 Seeds.srt", None, None, None, NONE),
        ("Steins;Gate 0 - 05.srt", None, Some((5, 5)), None, NONE),
        // Little to go by.
        ("05.srt", None, Some((5, 5)), None, NONE),
        ("E05.ja.srt", None, Some((5, 5)), None, JA),
        ("Show EP05 [ENG].srt", None, Some((5, 5)), None, &[Lang::En]),
        ("Show Episode 5.srt", None, Some((5, 5)), None, NONE),
        ("Show 05 JPSC.ass", None, Some((5, 5)), None, JA_ZH),
        ("Show_12_ja.srt", None, Some((12, 12)), None, JA),
        ("Show 12 (1).srt", None, Some((12, 12)), None, NONE),
        ("Show Vol 3 - 05.srt", None, Some((5, 5)), None, NONE),
        ("Show 2024-03-12.srt", None, None, None, NONE),
        ("Show.S01E05.1080p.AMZN.WEB-DL.DDP5.1.H.264-GRP_track3_[jpn].srt", Some(1), Some((5, 5)), Some("GRP"), JA),
        ("Show Name S02E05.720p.srt", Some(2), Some((5, 5)), None, NONE),
        ("Show - S01E05 - Title [Bluray-1080p][FLAC 2.0][x265]-Group.ja.srt", Some(1), Some((5, 5)), Some("Group"), JA),
        ("Show - S01E05 - 005 - Title [WEBDL-1080p][AAC 2.0][JA]-Group.srt", Some(1), Some((5, 5)), Some("Group"), JA),
        ("Show 全26話.zip", None, Some((1, 26)), None, NONE),
        ("Movie.2016.1080p.BluRay.x264-GROUP.ja.srt", None, None, None, JA),
        ("Movie Title.ja.forced.srt", None, None, None, JA),
        ("Get It.srt", None, None, None, NONE),
        ("Subs/Show - 05.pt-BR.srt", None, Some((5, 5)), None, &[Lang::Pt]),
        // Not of the season.
        ("[Group] Show OVA - 01.srt", Some(0), Some((1, 1)), Some("Group"), NONE),
        ("[Group] Show - NCOP1 [BD].ass", Some(0), None, Some("Group"), NONE),
        ("Show S00E03.srt", Some(0), Some((3, 3)), None, NONE),
        ("Show SP2.srt", Some(0), Some((2, 2)), None, NONE),
    ];

    #[test]
    fn reads_names() {
        let mut wrong = Vec::new();
        for (name, season, episodes, group, langs) in TABLE {
            let p = parse(name);
            let got = (p.season, p.episodes.as_ref().map(|e| (*e.start(), *e.end())), p.group.as_deref(), p.langs.as_slice());
            if got != (*season, *episodes, *group, *langs) {
                wrong.push(format!("{name}\n   got {got:?}\n  want {:?}", (season, episodes, group, langs)));
            }
        }
        assert!(wrong.is_empty(), "{} wrong:\n{}", wrong.len(), wrong.join("\n"));
    }

    #[test]
    fn reads_origin_version_kind_and_sounds() {
        let p = parse("[Group] Show - 05v2 [BD].ass");
        assert_eq!((p.origin, p.version, p.kind, p.sdh), (Some(Origin::Disc), 2, Kind::Ass, false));
        let p = parse("葬送のフリーレン.S01E05.WEBRip.Netflix.ja[cc].srt");
        assert_eq!((p.origin, p.version, p.kind, p.sdh), (Some(Origin::Web), 1, Kind::Srt, true));
        assert!(parse("Show - 05.jpn.sdh.srt").sdh);
        assert_eq!(parse("Show 05 [HDTV].srt").origin, Some(Origin::Tv));
        assert_eq!(parse("Charlotte's Web - 05.srt").origin, None);
        for (name, kind) in [("a.SSA", Kind::Ass), ("a.vtt", Kind::Vtt), ("a.sup", Kind::Pgs), ("a.7z", Kind::Archive), ("a.idx", Kind::Other), ("srt", Kind::Other)] {
            assert_eq!(Kind::of(name), kind, "{name}");
        }
        assert_eq!(serde_json::to_string(&Kind::Srt).unwrap(), "\"srt\"");
    }

    #[test]
    fn odd_names_do_no_harm() {
        let begun = std::time::Instant::now();
        for part in ["[ja]", "第1", "a.1 "] {
            parse(&part.repeat(200_000));
        }
        assert!(begun.elapsed().as_secs() < 2, "a name can be as long as somebody wants");
        for name in ["", ".", ".srt", "[", "]", "[]", "()-", " - ", "第", "第話", "第十話", "s", "e", "v", "1x", "99999999999999999999.srt", "[[[05", "S01E", "-05-", "ﷺ.srt", "05v", "話05話"] {
            parse(name);
            skeleton(name);
        }
        assert_eq!(kanji_number("二十三"), Some(23));
        assert_eq!((kanji_number("十"), kanji_number("十二"), kanji_number("二二"), kanji_number("")), (Some(10), Some(12), None, None));
    }

    fn want(season: u32, episode: u32) -> Want {
        Want { season, episode, ..Default::default() }
    }

    fn best<'a>(names: &[&'a str], w: &Want) -> (&'a str, Trust) {
        let (i, t) = rank_names(names, w)[0];
        (names[i], t)
    }

    #[test]
    fn the_file_of_the_episode() {
        let list = ["[A] Show - 04.srt", "[A] Show - 05.zip", "[A] Show - 01-12.zip", "[A] Show - 05.srt", "Show.S02E05.srt", "Show readme.srt"];
        let order: Vec<_> = rank_names(&list, &want(1, 5)).into_iter().map(|(i, t)| (list[i], t)).collect();
        assert_eq!(
            order,
            [
                ("[A] Show - 05.srt", Trust::Sure),
                ("[A] Show - 05.zip", Trust::Likely),
                ("[A] Show - 01-12.zip", Trust::Likely),
                ("[A] Show - 04.srt", Trust::Other),
                ("Show.S02E05.srt", Trust::Other),
                ("Show readme.srt", Trust::Other),
            ]
        );
        assert!(rank_names::<&str>(&[], &want(1, 5)).is_empty());
        assert_eq!(best(&["[B] Show - 05v2.srt", "[B] Show - 05.srt"], &want(1, 5)).1, Trust::Sure);
    }

    #[test]
    fn nothing_fits() {
        let list = ["Show - 01.srt", "Show - 02.srt", "extra.srt"];
        let r = rank_names(&list, &want(1, 9));
        assert!(r.iter().all(|(_, t)| *t == Trust::Other));
        assert_eq!(r.last().unwrap().0, 2, "no number: at the end");
    }

    #[test]
    fn japanese_alone_comes_first() {
        let list = ["Show - 05.ja-en.srt", "Show - 05.en.srt", "Show - 05.ja.srt"];
        let order: Vec<_> = rank_names(&list, &want(1, 5)).into_iter().map(|(i, _)| list[i]).collect();
        assert_eq!(order, ["Show - 05.ja.srt", "Show - 05.ja-en.srt", "Show - 05.en.srt"]);
        assert_eq!(best(&["Show - 05.en.srt"], &want(1, 5)).1, Trust::Likely);
    }

    #[test]
    fn counted_through_all_seasons() {
        let mut w = want(2, 3);
        w.absolute = Some(15);
        assert_eq!(best(&["Show - 14.srt", "Show - 15.srt"], &w), ("Show - 15.srt", Trust::Sure));
        // Both numbers are there: 3 may be the first season's.
        assert_eq!(best(&["Show - 03.srt", "Show - 15.srt"], &w).1, Trust::Likely);
        assert_eq!(best(&["Show S2 - 03.srt", "Show - 15.srt"], &w), ("Show S2 - 03.srt", Trust::Sure));
        // Without a season in the name, and none known: not unseen.
        assert_eq!(best(&["Show - 03.srt"], &want(2, 3)).1, Trust::Likely);
        // Never another season.
        assert_eq!(best(&["Show S1 - 03.srt"], &w).1, Trust::Other);
        assert_eq!(best(&["Show OVA - 03.srt"], &want(1, 3)).1, Trust::Other);
    }

    #[test]
    fn a_split_season_is_learned() {
        assert_eq!(learned_shift("[A] Show Part 2 - 03.srt", 15), Some(12));
        assert_eq!(learned_shift("[A] Show - 15.srt", 3), Some(-12));
        assert_eq!(learned_shift("[A] Show - 01-12.zip", 3), None);
        let mut w = want(1, 16);
        (w.shift, w.like) = (12, Some("[A] Show Part 2 - 03.srt".into()));
        assert_eq!(best(&["[A] Show Part 2 - 03.srt", "[A] Show Part 2 - 04.srt"], &w), ("[A] Show Part 2 - 04.srt", Trust::Sure));
        // The file names call it season 2, the server does not.
        w.like = Some("Show.S02E03.srt".into());
        assert_eq!(best(&["Show.S01E04.srt", "Show.S02E04.srt"], &w), ("Show.S02E04.srt", Trust::Sure));
    }

    #[test]
    fn like_the_last_pick() {
        let list = ["[A] Show - 06.srt", "Show.S01E06.WEBRip.Netflix.ja[cc].srt", "Show.S01E06.WEBRip.Amazon.ja[cc].srt", "[B] Show - 06 [BD].ass", "[B] Show - 06 [BD].srt"];
        let after = |like: &str| best(&list, &Want { like: Some(like.into()), ..want(1, 6) });
        assert_eq!(after("[A] Show - 05v2.srt"), ("[A] Show - 06.srt", Trust::Sure));
        assert_eq!(after("Show.S01E05.WEBRip.Netflix.ja[cc].srt").0, list[1]);
        assert_eq!(after("Show.S01E05.WEBRip.Amazon.ja[cc].srt").0, list[2]);
        assert_eq!(after("[B] Show - 05 [BD].ass").0, list[3]);
        // The video's own release, when nothing was picked yet.
        let w = Want { media_name: Some("[A] Show - 06 (1080p).mkv".into()), ..want(1, 6) };
        assert_eq!(best(&list, &w).0, list[0]);
        let w = Want { media_name: Some("Show.S01E06.BluRay.x264-XYZ.mkv".into()), ..want(1, 6) };
        assert_eq!(best(&list, &w).0, list[3]);
    }

    #[test]
    fn films_and_drops() {
        assert_eq!(best(&["Movie - 02.srt", "Movie.ja.srt", "Movie NCOP1.srt"], &want(0, 0)), ("Movie.ja.srt", Trust::Likely));
        assert_eq!(rank_names(&["a - 04.srt", "a - 05.srt"], &want(1, 5))[0], (1, Trust::Sure));
    }
}
