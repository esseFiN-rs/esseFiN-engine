//! Automatic furigana: readings already in the subtitle (given ruby), tokenization, the counter
//! sound changes and the alignment of a reading to its surface (ruby over kanji only).
//!
//! The pipeline per cue:
//! 1. [`strip_given_ruby`] removes WebVTT `<ruby>`, Aozora `｜base《reading》` /
//!    `漢字《reading》` and `漢字(かんじ)` annotations, recording them against the stripped text;
//! 2. [`annotate`] tokenizes the stripped text, merges numbers with counters, applies given ruby
//!    and aligns tokenizer readings to the surfaces ([`align`]).
//!
//! All ranges are byte ranges into the stripped text.

use std::ops::Range;

use serde::{Deserialize, Serialize};

use crate::counters::{self, CounterReading};
use crate::normalize::{has_kanji, is_kana, is_kanji, kata_to_hira, to_hiragana};
use crate::tokenize::{Analyzer, Morpheme};

/// Where a ruby text comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum RubySource {
    /// Written in the subtitle itself.
    Given,
    /// The tokenizer's reading (with the counter table).
    Tokenizer,
}

/// One ruby text over a base range.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Ruby {
    pub range: Range<usize>,
    pub text: String,
    pub source: RubySource,
}

/// One token of a cue.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Token {
    pub text_range: Range<usize>,
    pub surface: String,
    pub base_form: String,
    /// IPADIC part of speech, the non-empty details 0–3 joined with `,`.
    pub pos: String,
    /// Reading in hiragana (`None` when unknown).
    pub reading: Option<String>,
    pub ruby: Vec<Ruby>,
}

/// A reading written in the subtitle.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct GivenRuby {
    pub range: Range<usize>,
    pub reading: String,
}

/// Text with its given ruby removed.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Annotated {
    pub text: String,
    pub given: Vec<GivenRuby>,
    /// For every byte offset of `text` (and its end), the byte offset in the input.
    pub map: Vec<usize>,
}

struct Out {
    text: String,
    map: Vec<usize>,
    given: Vec<GivenRuby>,
}

impl Out {
    fn push(&mut self, c: char, at: usize) {
        for k in 0..c.len_utf8() {
            self.map.push(at + k);
        }
        self.text.push(c);
    }

    fn push_str(&mut self, s: &str, at: usize) {
        for (i, c) in s.char_indices() {
            self.push(c, at + i);
        }
    }

    /// Start of the kanji run at the end of the output (never inside earlier given ruby).
    fn trailing_kanji_start(&self) -> Option<usize> {
        let floor = self.given.last().map(|g| g.range.end).unwrap_or(0);
        let mut start = self.text.len();
        for (i, c) in self.text[floor..].char_indices().rev() {
            if !is_kanji(c) {
                break;
            }
            start = floor + i;
        }
        (start < self.text.len()).then_some(start)
    }
}

fn is_reading(s: &str) -> bool {
    !s.is_empty() && s.chars().all(|c| is_kana(c) || c == '・')
}

/// Remove given ruby and record it (see the module notes).
pub fn strip_given_ruby(input: &str) -> Annotated {
    let mut out = Out { text: String::with_capacity(input.len()), map: Vec::with_capacity(input.len() + 1), given: Vec::new() };
    let mut i = 0;
    while i < input.len() {
        let rest = &input[i..];
        // WebVTT ruby.
        if rest.starts_with("<ruby>") {
            if let Some(len) = webvtt_ruby(rest, i, &mut out) {
                i += len;
                continue;
            }
        }
        let c = rest.chars().next().unwrap_or(' ');
        let clen = c.len_utf8();
        match c {
            '｜' | '|' => {
                if let Some(len) = aozora_explicit(rest, i, c == '|', &mut out) {
                    i += len;
                    continue;
                }
            }
            '《' => {
                if let Some(start) = out.trailing_kanji_start() {
                    if let Some(end) = rest.find('》') {
                        let reading = &rest[clen..end];
                        if is_reading(reading) {
                            out.given.push(GivenRuby { range: start..out.text.len(), reading: reading.to_owned() });
                            i += end + '》'.len_utf8();
                            continue;
                        }
                    }
                }
            }
            '(' | '（' => {
                if let Some(start) = out.trailing_kanji_start() {
                    let close = rest.char_indices().skip(1).find(|(_, ch)| matches!(ch, ')' | '）' | '(' | '（' | '\n'));
                    if let Some((end, ch)) = close.filter(|(_, ch)| matches!(ch, ')' | '）')) {
                        let content = &rest[clen..end];
                        let kanji = out.text[start..].chars().count();
                        if is_reading(content) && content.chars().count() <= 2 * kanji + 2 {
                            out.given.push(GivenRuby { range: start..out.text.len(), reading: content.to_owned() });
                            i += end + ch.len_utf8();
                            continue;
                        }
                    }
                }
            }
            _ => {}
        }
        out.push(c, i);
        i += clen;
    }
    out.map.push(input.len());
    Annotated { text: out.text, given: out.given, map: out.map }
}

/// `<ruby>base<rt>reading</rt>…</ruby>` at the start of `rest` (absolute offset `at`); returns the
/// consumed length. `<rp>…</rp>` and `<rb>` tags are dropped.
fn webvtt_ruby(rest: &str, at: usize, out: &mut Out) -> Option<usize> {
    let close = rest.find("</ruby>")?;
    let inner_start = "<ruby>".len();
    let inner = &rest[inner_start..close];
    let mut pos = 0;
    let mut base_start = out.text.len();
    while pos < inner.len() {
        let r = &inner[pos..];
        if let Some(after) = r.strip_prefix("<rt>") {
            let end = after.find("</rt>").unwrap_or(after.len());
            let reading: String = after[..end].trim().to_owned();
            let reading = strip_tags(&reading);
            if base_start < out.text.len() && !reading.is_empty() {
                out.given.push(GivenRuby { range: base_start..out.text.len(), reading });
            }
            base_start = out.text.len();
            pos += "<rt>".len() + end + if end < after.len() { "</rt>".len() } else { 0 };
            continue;
        }
        if let Some(after) = r.strip_prefix("<rp>") {
            let end = after.find("</rp>").map(|e| e + "</rp>".len()).unwrap_or(after.len());
            pos += "<rp>".len() + end;
            continue;
        }
        if r.starts_with('<') {
            // <rb>, </rb>, <c.x>… inside ruby: drop the tag.
            let end = r.find('>').map(|e| e + 1).unwrap_or(r.len());
            pos += end;
            continue;
        }
        let c = r.chars().next()?;
        out.push(c, at + inner_start + pos);
        pos += c.len_utf8();
    }
    Some(close + "</ruby>".len())
}

fn strip_tags(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut in_tag = false;
    for c in s.chars() {
        match c {
            '<' => in_tag = true,
            '>' if in_tag => in_tag = false,
            c if !in_tag => out.push(c),
            _ => {}
        }
    }
    out
}

/// `｜base《reading》` at the start of `rest`. An ASCII bar needs an all-kana reading (a bar is
/// common in other text).
fn aozora_explicit(rest: &str, at: usize, ascii: bool, out: &mut Out) -> Option<usize> {
    let bar = rest.chars().next()?.len_utf8();
    let open = rest.find('《')?;
    let base = &rest[bar..open];
    if base.is_empty() || base.contains(['｜', '|', '\n', '》']) {
        return None;
    }
    let close = open + rest[open..].find('》')?;
    let reading = &rest[open + '《'.len_utf8()..close];
    if reading.is_empty() || reading.contains('\n') || (ascii && !is_reading(reading)) {
        return None;
    }
    let start = out.text.len();
    out.push_str(base, at + bar);
    out.given.push(GivenRuby { range: start..out.text.len(), reading: reading.to_owned() });
    Some(close + '》'.len_utf8())
}

/// Ruby segments of a token: byte ranges relative to `surface` and their readings.
pub type Segments = Vec<(Range<usize>, String)>;

/// Align a reading (any kana) to a surface: kana runs must match the reading where they stand
/// (compared in hiragana) and get no ruby; each non-kana run takes the slice of the reading
/// between them. Exactly one alignment gives per-run ruby (`お茶` → `茶`:ちゃ); none or several
/// give `None` (the caller puts one group ruby over the token). Runs without kanji (Latin,
/// digits, symbols) get no ruby but still consume their slice.
pub fn align(surface: &str, reading: &str) -> Option<Segments> {
    #[derive(Debug)]
    struct Run {
        range: Range<usize>,
        kana: bool,
        hira: Vec<char>,
    }
    let mut runs: Vec<Run> = Vec::new();
    for (i, c) in surface.char_indices() {
        let kana = is_kana(c);
        if let Some(r) = runs.last_mut().filter(|r| r.kana == kana) {
            r.range.end = i + c.len_utf8();
            r.hira.push(kata_to_hira(c));
            continue;
        }
        runs.push(Run { range: i..i + c.len_utf8(), kana, hira: vec![kata_to_hira(c)] });
    }
    let reading: Vec<char> = reading.chars().map(kata_to_hira).collect();

    /// Count alignments (up to 2), keeping the first one's slices (`cuts[i]` = reading range of
    /// run `i`).
    fn search(runs: &[Run], ri: usize, reading: &[char], pos: usize, cuts: &mut Vec<Range<usize>>, found: &mut Vec<Range<usize>>, count: &mut u32) {
        if *count >= 2 {
            return;
        }
        if ri == runs.len() {
            if pos == reading.len() {
                *count += 1;
                if *count == 1 {
                    *found = cuts.clone();
                }
            }
            return;
        }
        let run = &runs[ri];
        if run.kana {
            let n = run.hira.len();
            if pos + n <= reading.len() && reading[pos..pos + n] == run.hira[..] {
                cuts.push(pos..pos + n);
                search(runs, ri + 1, reading, pos + n, cuts, found, count);
                cuts.pop();
            }
            return;
        }
        if ri + 1 == runs.len() {
            if pos < reading.len() {
                cuts.push(pos..reading.len());
                search(runs, ri + 1, reading, reading.len(), cuts, found, count);
                cuts.pop();
            }
            return;
        }
        for end in pos + 1..=reading.len() {
            cuts.push(pos..end);
            search(runs, ri + 1, reading, end, cuts, found, count);
            cuts.pop();
            if *count >= 2 {
                return;
            }
        }
    }

    let mut cuts = Vec::new();
    let mut found = Vec::new();
    let mut count = 0;
    search(&runs, 0, &reading, 0, &mut cuts, &mut found, &mut count);
    if count != 1 {
        return None;
    }
    let mut out = Vec::new();
    for (run, cut) in runs.iter().zip(found) {
        if run.kana || !has_kanji(&surface[run.range.clone()]) {
            continue;
        }
        out.push((run.range.clone(), reading[cut].iter().collect()));
    }
    Some(out)
}

/// Ruby for a surface and its reading: per-run when the alignment is unique, else one group over
/// the whole surface; none when the surface has no kanji or the reading is unknown.
pub fn ruby_segments(surface: &str, reading: Option<&str>) -> Segments {
    let Some(reading) = reading.filter(|r| !r.is_empty()) else { return Vec::new() };
    if !has_kanji(surface) {
        return Vec::new();
    }
    let hira = to_hiragana(reading);
    if to_hiragana(surface) == hira {
        return Vec::new();
    }
    match align(surface, &hira) {
        Some(s) => s,
        None => vec![(0..surface.len(), hira)],
    }
}

/// A token before ruby: one morpheme, or a number merged with its counter.
struct Unit {
    range: Range<usize>,
    surface: String,
    base_form: String,
    pos: String,
    reading: Option<String>,
    /// Ruby decided while merging (counters), relative to the unit.
    fixed: Option<Segments>,
}

fn pos_text(m: &Morpheme) -> String {
    m.pos.iter().filter(|p| !p.is_empty() && p.as_str() != "*").cloned().collect::<Vec<_>>().join(",")
}

fn unit_of(m: &Morpheme) -> Unit {
    Unit {
        range: m.range.clone(),
        surface: m.surface.clone(),
        base_form: m.base_form.clone(),
        pos: pos_text(m),
        reading: m.reading.as_deref().map(to_hiragana),
        fixed: None,
    }
}

/// Numbers (consecutive numeral morphemes) followed by a counter of the table become one unit
/// with the counter reading.
fn merge_counters(text: &str, morphemes: &[Morpheme]) -> Vec<Unit> {
    let numeral = |m: &Morpheme| counters::is_kanji_number(&m.surface) || counters::is_digit_number(&m.surface) || m.is_number();
    let mut out = Vec::new();
    let mut i = 0;
    while i < morphemes.len() {
        // A run of adjacent numeral morphemes (IPADIC splits 二十 into 二 + 十).
        let mut j = i;
        while j < morphemes.len() && numeral(&morphemes[j]) && (j == i || morphemes[j].range.start == morphemes[j - 1].range.end) {
            j += 1;
        }
        if j > i && j < morphemes.len() && morphemes[j].range.start == morphemes[j - 1].range.end {
            let number_range = morphemes[i].range.start..morphemes[j - 1].range.end;
            let number = &text[number_range.clone()];
            // The counter may be one morpheme (本) or two (時 + 間 are one word in IPADIC anyway).
            let counter = &morphemes[j].surface;
            let all_numeral = counters::is_kanji_number(number) || counters::is_digit_number(number);
            if all_numeral && counters::is_counter(counter) {
                if let Some(r) = counters::counter_reading(number, counter) {
                    let range = number_range.start..morphemes[j].range.end;
                    let surface = text[range.clone()].to_owned();
                    let nlen = number.len();
                    let (reading, fixed) = match r {
                        CounterReading::Group(g) => (g.clone(), vec![(0..surface.len(), g)]),
                        CounterReading::Split { number: nr, counter: cr } => {
                            let mut segs = Vec::new();
                            if !nr.is_empty() && has_kanji(number) {
                                segs.push((0..nlen, nr.clone()));
                            }
                            if has_kanji(counter) {
                                segs.push((nlen..surface.len(), cr.clone()));
                            }
                            (format!("{nr}{cr}"), segs)
                        }
                    };
                    out.push(Unit {
                        range,
                        surface: surface.clone(),
                        base_form: surface,
                        pos: pos_text(&morphemes[j]),
                        reading: Some(reading),
                        fixed: Some(fixed),
                    });
                    i = j + 1;
                    continue;
                }
            }
        }
        // Not merged: a lone kanji number still gets its full reading (八百 はっぴゃく).
        if j > i + 1 {
            let range = morphemes[i].range.start..morphemes[j - 1].range.end;
            let number = &text[range.clone()];
            if let Some((comps, _)) = counters::read_kanji_number(number) {
                let reading = comps.concat();
                out.push(Unit {
                    range: range.clone(),
                    surface: number.to_owned(),
                    base_form: number.to_owned(),
                    pos: pos_text(&morphemes[i]),
                    reading: Some(reading.clone()),
                    fixed: Some(vec![(0..number.len(), reading)]),
                });
                i = j;
                continue;
            }
        }
        out.push(unit_of(&morphemes[i]));
        i += 1;
    }
    out
}

/// Tokens of a stripped cue with their ruby (see the module notes). Without an analyzer (the
/// tokenizer is still loading), only the given ruby is returned, one token per annotation.
pub fn annotate(text: &str, given: &[GivenRuby], analyzer: Option<&dyn Analyzer>) -> Vec<Token> {
    let given_ruby = |g: &GivenRuby| Ruby { range: g.range.clone(), text: g.reading.clone(), source: RubySource::Given };
    let Some(analyzer) = analyzer else {
        return given
            .iter()
            .map(|g| Token {
                text_range: g.range.clone(),
                surface: text[g.range.clone()].to_owned(),
                base_form: text[g.range.clone()].to_owned(),
                pos: String::new(),
                reading: Some(to_hiragana(&g.reading)),
                ruby: vec![given_ruby(g)],
            })
            .collect();
    };
    let morphemes = analyzer.analyze(text);
    let units = merge_counters(text, &morphemes);
    let mut used = vec![false; given.len()];
    let mut out = Vec::with_capacity(units.len());
    for u in units {
        let overlapping: Vec<usize> =
            (0..given.len()).filter(|&k| given[k].range.start < u.range.end && u.range.start < given[k].range.end).collect();
        let ruby = if !overlapping.is_empty() {
            // Given ruby wins; each annotation is attached to the first token it touches.
            overlapping
                .into_iter()
                .filter(|&k| !std::mem::replace(&mut used[k], true))
                .map(|k| given_ruby(&given[k]))
                .collect()
        } else {
            let segs = match &u.fixed {
                Some(f) => f.clone(),
                None => ruby_segments(&u.surface, u.reading.as_deref()),
            };
            segs.into_iter()
                .map(|(r, t)| Ruby { range: u.range.start + r.start..u.range.start + r.end, text: t, source: RubySource::Tokenizer })
                .collect()
        };
        out.push(Token { text_range: u.range, surface: u.surface, base_form: u.base_form, pos: u.pos, reading: u.reading, ruby });
    }
    out
}

/// Both steps for one cue text (tags already stripped).
pub fn furigana(text_with_ruby: &str, analyzer: Option<&dyn Analyzer>) -> (Annotated, Vec<Token>) {
    let a = strip_given_ruby(text_with_ruby);
    let tokens = annotate(&a.text, &a.given, analyzer);
    (a, tokens)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A table-driven analyzer: splits on the given words in order, leftovers per character.
    pub(crate) struct Table(pub Vec<(&'static str, Option<&'static str>, [&'static str; 4])>);

    impl Analyzer for Table {
        fn analyze(&self, text: &str) -> Vec<Morpheme> {
            let mut out = Vec::new();
            let mut i = 0;
            'outer: while i < text.len() {
                for (w, r, pos) in &self.0 {
                    if text[i..].starts_with(w) {
                        let mut m = Morpheme::simple(i..i + w.len(), w, *r);
                        m.pos = pos.map(str::to_owned);
                        out.push(m);
                        i += w.len();
                        continue 'outer;
                    }
                }
                let c = text[i..].chars().next().unwrap();
                if !c.is_whitespace() {
                    out.push(Morpheme::simple(i..i + c.len_utf8(), &c.to_string(), None));
                }
                i += c.len_utf8();
            }
            out
        }
    }

    const NOUN: [&str; 4] = ["名詞", "一般", "*", "*"];
    const NUM: [&str; 4] = ["名詞", "数", "*", "*"];
    const CTR: [&str; 4] = ["名詞", "接尾", "助数詞", "*"];

    fn seg(surface: &str, reading: &str) -> Vec<(String, String)> {
        ruby_segments(surface, Some(reading)).into_iter().map(|(r, t)| (surface[r].to_owned(), t)).collect()
    }

    fn pairs(v: &[(&str, &str)]) -> Vec<(String, String)> {
        v.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect()
    }

    #[test]
    fn alignment() {
        assert_eq!(seg("お茶", "おちゃ"), pairs(&[("茶", "ちゃ")]));
        assert_eq!(seg("取り扱い", "とりあつかい"), pairs(&[("取", "と"), ("扱", "あつか")]));
        assert_eq!(seg("食べた", "たべた"), pairs(&[("食", "た")]));
        assert_eq!(seg("人々", "ひとびと"), pairs(&[("人々", "ひとびと")]));
        assert_eq!(seg("振り返る", "ふりかえる"), pairs(&[("振", "ふ"), ("返", "かえ")]));
        assert_eq!(seg("真っ赤", "まっか"), pairs(&[("真", "ま"), ("赤", "か")]));
        assert_eq!(seg("一ヶ月", "いっかげつ"), pairs(&[("一ヶ月", "いっかげつ")]));
        // Katakana readings (IPADIC) and katakana in the surface compare in hiragana.
        assert_eq!(seg("お茶", "オチャ"), pairs(&[("茶", "ちゃ")]));
        assert_eq!(seg("ドイツ語", "ドイツゴ"), pairs(&[("語", "ご")]));
        // Kana-only and katakana-only surfaces: no ruby.
        assert!(seg("テレビ", "テレビ").is_empty());
        assert!(seg("たべる", "たべる").is_empty());
        assert!(ruby_segments("漢字", None).is_empty());
    }

    #[test]
    fn alignment_failure_gives_group_ruby() {
        // The kana does not match: one group ruby over the whole token.
        assert_eq!(seg("行く", "おこなう"), pairs(&[("行く", "おこなう")]));
        // Two alignments (木=き or 木=きのこ): ambiguous, group ruby.
        assert_eq!(align("木の木", "きのこのき"), None);
        assert_eq!(seg("木の木", "きのこのき"), pairs(&[("木の木", "きのこのき")]));
    }

    #[test]
    fn given_ruby_forms() {
        let a = strip_given_ruby("<ruby>漢字<rt>かんじ</rt></ruby>を書く");
        assert_eq!(a.text, "漢字を書く");
        assert_eq!(a.given, vec![GivenRuby { range: 0..6, reading: "かんじ".into() }]);
        // Several bases inside one ruby element, and <rp> fallbacks.
        let a = strip_given_ruby("<ruby>漢<rp>(</rp><rt>かん</rt><rp>)</rp>字<rt>じ</rt></ruby>");
        assert_eq!(a.text, "漢字");
        assert_eq!(a.given.len(), 2);
        assert_eq!(a.given[1], GivenRuby { range: 3..6, reading: "じ".into() });
        let a = strip_given_ruby("これは｜東京《とうきょう》です");
        assert_eq!(a.text, "これは東京です");
        assert_eq!(a.given, vec![GivenRuby { range: 9..15, reading: "とうきょう".into() }]);
        let a = strip_given_ruby("ここは東京《とうきょう》だ");
        assert_eq!(a.text, "ここは東京だ");
        assert_eq!(a.given, vec![GivenRuby { range: 9..15, reading: "とうきょう".into() }]);
        let a = strip_given_ruby("漢字(かんじ)と漢字（かんじ）");
        assert_eq!(a.text, "漢字と漢字");
        assert_eq!(a.given.len(), 2);
        assert_eq!(a.given[1].range, 9..15);
        assert_eq!(a.map.len(), a.text.len() + 1);
        // The map points back into the input.
        let input = "漢字(かんじ)と";
        let a = strip_given_ruby(input);
        assert_eq!(&input[a.map[6]..], "と");
    }

    #[test]
    fn speaker_tags_and_asides_are_kept() {
        // No kanji right before the bracket.
        let a = strip_given_ruby("（太郎）行くぞ");
        assert_eq!(a.text, "（太郎）行くぞ");
        assert!(a.given.is_empty());
        // Content not all kana.
        let a = strip_given_ruby("先生(Teacher)");
        assert!(a.given.is_empty());
        // Too long for two kanji: an aside, not a reading.
        let a = strip_given_ruby("本当(ほんとうにそうおもうよ)");
        assert!(a.given.is_empty());
        assert_eq!(a.text, "本当(ほんとうにそうおもうよ)");
        // An ASCII bar needs a kana reading.
        let a = strip_given_ruby("a|b《c》");
        assert!(a.given.is_empty());
    }

    #[test]
    fn given_ruby_wins_over_the_tokenizer() {
        let t = Table(vec![("漢字", Some("カンジ"), NOUN), ("を", None, ["助詞", "格助詞", "*", "*"])]);
        let (a, tokens) = furigana("漢字(おとこ)を", Some(&t));
        assert_eq!(a.text, "漢字を");
        assert_eq!(tokens[0].ruby, vec![Ruby { range: 0..6, text: "おとこ".into(), source: RubySource::Given }]);
        assert!(tokens[1].ruby.is_empty());
    }

    #[test]
    fn tokenizer_ruby_over_kanji_only() {
        let t = Table(vec![("お茶", Some("オチャ"), NOUN), ("を", None, NOUN), ("飲み", Some("ノミ"), NOUN), ("ます", Some("マス"), NOUN)]);
        let (_, tokens) = furigana("お茶を飲みます", Some(&t));
        let ruby: Vec<(&str, &str)> = tokens.iter().flat_map(|t| t.ruby.iter()).map(|r| (&"お茶を飲みます"[r.range.clone()], r.text.as_str())).collect();
        assert_eq!(ruby, vec![("茶", "ちゃ"), ("飲", "の")]);
        assert_eq!(tokens[0].reading.as_deref(), Some("おちゃ"));
    }

    #[test]
    fn counters_merge() {
        let t = Table(vec![("一", Some("イチ"), NUM), ("三", Some("サン"), NUM), ("本", Some("ホン"), CTR), ("人", Some("ニン"), CTR), ("3", None, NUM)]);
        let text = "三本と一人と3本";
        let (_, tokens) = furigana(text, Some(&t));
        let ruby: Vec<(&str, &str)> = tokens.iter().flat_map(|t| t.ruby.iter()).map(|r| (&text[r.range.clone()], r.text.as_str())).collect();
        assert_eq!(ruby, vec![("三", "さん"), ("本", "ぼん"), ("一人", "ひとり"), ("本", "ぼん")]);
        assert_eq!(tokens[0].surface, "三本");
        assert_eq!(tokens[0].reading.as_deref(), Some("さんぼん"));
    }

    #[test]
    fn without_tokenizer_only_given_ruby() {
        let (a, tokens) = furigana("東京《とうきょう》へ行く", None);
        assert_eq!(a.text, "東京へ行く");
        assert_eq!(tokens.len(), 1);
        assert_eq!(tokens[0].ruby[0].source, RubySource::Given);
    }
}
