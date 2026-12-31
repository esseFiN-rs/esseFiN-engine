//! Where a Japanese line breaks, and where its readings go. The result is runs of text, each with
//! its place, for whoever draws them.
//!
//! - Breaks only between tokens or ruby groups, plus hard `\N`, with kinsoku rules (no break
//!   before closing punctuation, ー or small kana; none after opening brackets). A line that
//!   needs wrapping is split into the fewest lines that fit, as evenly as possible.
//! - Ruby is centred over its base; when wider, it may overhang neighbouring kana that have no
//!   ruby by up to one ruby character on each side, and beyond that the base characters are
//!   spaced out evenly so readings never overlap.
//! - The ruby band is reserved on every line while furigana is on (lines never jump).
//! - Word meanings go in a band under every line ([`place_glosses`]): centred under their word,
//!   over neighbours that have none, then with a little room made between the words, then
//!   shortened. They never change the number of lines, and the band is there whether or not a
//!   line has any.
//! - Text that is not Chinese or Japanese breaks at spaces and at a hyphen inside a word; a word
//!   wider than the line (Thai has no spaces, long addresses) breaks between grapheme clusters.
//! - Right-to-left lines: the runs of one line are placed from the right, and each carries a
//!   right-to-left mark so the punctuation at its ends goes where the sentence needs it.
//!
//! Measuring goes through [`Measure`], so that the widths are those of whoever draws; tests use
//! [`FixedMeasure`].

use std::ops::Range;

use crate::furigana::Token;
use crate::normalize::{is_kana, is_kanji, is_small_kana};
use unicode_segmentation::UnicodeSegmentation;

use crate::style::{AlignX, Rect, Rgba};

/// Per-character advances of a text at an em size.
pub trait Measure {
    /// One advance per `char` of `text`.
    fn advances(&mut self, text: &str, size: f32, italic: bool) -> Vec<f32>;

    fn width(&mut self, text: &str, size: f32, italic: bool) -> f32 {
        self.advances(text, size, italic).iter().sum()
    }
}

/// Test measure: full-width characters advance one em, ASCII half an em, a space 0.3 em.
pub struct FixedMeasure;

impl Measure for FixedMeasure {
    fn advances(&mut self, text: &str, size: f32, _italic: bool) -> Vec<f32> {
        text.chars()
            .map(|c| match c {
                ' ' | '\u{a0}' => size * 0.3,
                c if c.is_ascii() => size * 0.5,
                _ => size,
            })
            .collect()
    }
}

/// Characters that never start a line.
pub fn no_break_before(c: char) -> bool {
    "。、，．・：；？！」』）】〕〉》ー…‥〜)]},.!?:;".contains(c) || is_small_kana(c)
}

/// Characters that never end a line.
pub fn no_break_after(c: char) -> bool {
    "「『（【〔〈《([{".contains(c)
}

/// No-break spaces (`\h` in ASS is U+00A0): white space a line never breaks at or drops.
fn no_break_space(c: char) -> bool {
    matches!(c, '\u{a0}' | '\u{2007}' | '\u{202f}' | '\u{2060}' | '\u{feff}')
}

/// White space a line may break after (and drops at its end).
fn breaking_space(c: char) -> bool {
    c.is_whitespace() && !no_break_space(c)
}

/// Chinese and Japanese text, which breaks between any two characters: kana, kanji, the CJK
/// punctuation and the full-width forms.
fn cjk(c: char) -> bool {
    is_kana(c) || is_kanji(c) || matches!(c, '\u{3000}'..='\u{303f}' | '\u{ff00}'..='\u{ffef}')
}

/// A letter of a script written from right to left (Hebrew, Arabic and their relatives).
fn rtl_letter(c: char) -> bool {
    matches!(c, '\u{0590}'..='\u{08ff}' | '\u{fb1d}'..='\u{fdff}' | '\u{fe70}'..='\u{fefc}') && c.is_alphabetic()
}

/// A paragraph reads from right to left when its first letter does.
fn rtl_paragraph(chars: &[char]) -> bool {
    chars.iter().find(|c| c.is_alphabetic()).is_some_and(|c| rtl_letter(*c))
}

/// Between the words of a meaning and the one next to it, relative to the text size.
const GLOSS_GAP: f32 = 0.35;
/// The room one word may take for its meaning, relative to the text size.
const GLOSS_WIDEN: f32 = 0.8;
/// The gloss band's height relative to the gloss size.
const GLOSS_BAND: f32 = 1.25;
/// Between a line's meanings and the furigana of the next line, relative to the text size: the
/// meanings must read as part of the line above them.
const GLOSS_LEADING: f32 = 0.2;

/// The size of the word meanings relative to a text of `size` px, or `None` when the window is too
/// small for them: a third of the text, at least 13 px (times the interface scale), at most half
/// the text.
pub fn gloss_ratio(size: f32, scale: f32) -> Option<f32> {
    if size <= 0.0 {
        return None;
    }
    let ratio = 0.36f32.max(13.0 * scale / size);
    (ratio <= 0.5).then_some(ratio)
}

/// What one event is laid out from.
#[derive(Debug, Clone, Default)]
pub struct EventInput<'a> {
    /// Final text (tags and given ruby removed); `\n` is a hard break.
    pub text: &'a str,
    pub tokens: &'a [Token],
    pub italic: &'a [Range<usize>],
    pub colors: &'a [(Range<usize>, Rgba)],
    /// A short meaning per token (or empty): drawn under its word when `LayoutParams::gloss` is on.
    pub glosses: &'a [Option<String>],
}

/// Sizes and rules of a block.
#[derive(Debug, Clone, PartialEq)]
pub struct LayoutParams {
    /// Em size of the base text.
    pub size: f32,
    /// Ruby size relative to `size` (0.4 / 0.5 / 0.6).
    pub ruby_ratio: f32,
    /// Furigana shown (and the ruby band reserved).
    pub furigana: bool,
    pub max_width: f32,
    /// Line height relative to the font size (the font's ascender − descender + gap).
    pub line_height: f32,
    pub align: AlignX,
    /// ASS WrapStyle (0, 3 smart; 1 end of line; 2 only hard breaks).
    pub wrap_style: u8,
    pub color: Rgba,
    /// Word meanings shown, at this size relative to `size` ([`gloss_ratio`]); their band is
    /// reserved under every line.
    pub gloss: Option<f32>,
    pub gloss_color: Rgba,
}

/// The English line under the original, and the word meanings: grey next to the white line, and
/// light enough to read over a bright picture.
pub const LOWER_COLOR: Rgba = grey(0xdc);
pub const GLOSS_COLOR: Rgba = grey(0xd0);

const fn grey(v: u8) -> Rgba {
    Rgba { r: v, g: v, b: v, a: 0xff }
}

impl Default for LayoutParams {
    fn default() -> Self {
        LayoutParams {
            size: 40.0,
            ruby_ratio: 0.5,
            furigana: false,
            max_width: f32::INFINITY,
            line_height: 1.0,
            align: AlignX::Center,
            wrap_style: 0,
            color: Rgba::WHITE,
            gloss: None,
            gloss_color: Rgba::WHITE,
        }
    }
}

/// What a run is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum RunKind {
    #[default]
    Base,
    /// A reading over its base.
    Ruby,
    /// A word meaning under its word.
    Gloss,
    /// The English line under the original ([`lower_line`]).
    Lower,
}

/// One text run to draw (block coordinates).
#[derive(Debug, Clone, PartialEq)]
pub struct Run {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    pub text: String,
    pub size: f32,
    pub kind: RunKind,
    /// Index into the event's tokens (-1 outside any token).
    pub token: i32,
    /// The event the run belongs to (the `event` given to [`layout_event`]).
    pub event: usize,
    pub italic: bool,
    pub color: Rgba,
}

/// A token's box covering its base, its ruby and the meaning's band (hit-testing).
#[derive(Debug, Clone, PartialEq)]
pub struct TokenBox {
    pub rect: Rect,
    pub event: usize,
    pub token: usize,
    /// Char indices of the token in the event text.
    pub start: usize,
    pub end: usize,
}

/// One drawn character (x edges for hit-testing).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CharBox {
    pub event: usize,
    pub byte: usize,
    pub x: f32,
    pub w: f32,
    pub line: usize,
}

/// A laid-out event or block.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Laid {
    pub width: f32,
    pub height: f32,
    pub runs: Vec<Run>,
    /// Line boxes (for opaque-box backgrounds).
    pub lines: Vec<Rect>,
    pub tokens: Vec<TokenBox>,
    pub chars: Vec<CharBox>,
}

#[derive(Debug, Clone)]
struct RubyIn {
    /// Char range of the base.
    chars: Range<usize>,
    text: String,
    width: f32,
}

/// The next smaller size (a part of the usual one) for lines that are `height` high where only `room`
/// is free (0: no limit); None: they fit, or would become too small to read.
pub fn shrink_to(room: f32, height: f32, shrink: f32) -> Option<f32> {
    (room > 0.0 && height > room && shrink > 0.5).then(|| (shrink * 0.9).max(0.5))
}

/// Break positions (char indices) allowed in `chars[a..b]` (a paragraph), from token starts and
/// the fallback segmentation of uncovered text, minus kinsoku and ruby interiors.
fn break_points(chars: &[char], a: usize, b: usize, token_starts: &[bool], covered: &[bool], rubies: &[RubyIn]) -> Vec<usize> {
    let mut out = Vec::new();
    for i in a + 1..b {
        let prev = chars[i - 1];
        let cur = chars[i];
        let candidate = if no_break_space(prev) || no_break_space(cur) {
            false
        } else if breaking_space(prev) {
            !breaking_space(cur)
        } else if breaking_space(cur) {
            false
        } else if token_starts[i] {
            true
        } else if !covered[i] || !covered[i - 1] {
            // Uncovered text: every CJK character is its own unit, words of other scripts stay
            // whole. A hyphen or dash between two letters may end a line; the dash that opens a
            // speaker's line may not.
            let after_hyphen = matches!(prev, '-' | '\u{2010}' | '\u{2013}' | '\u{2014}') && cur.is_alphabetic() && i >= a + 2 && chars[i - 2].is_alphabetic();
            cjk(cur) || cjk(prev) || after_hyphen
        } else {
            false
        };
        if !candidate {
            continue;
        }
        if no_break_before(cur) || no_break_after(prev) {
            continue;
        }
        if rubies.iter().any(|r| r.chars.start < i && i < r.chars.end) {
            continue;
        }
        out.push(i);
    }
    out
}

/// Unit bounds in which every unit wider than `max` is cut between its grapheme clusters (text
/// without spaces, like Thai, and long addresses). Ruby groups stay whole.
fn split_wide(bounds: Vec<usize>, chars: &[char], adv: &[f32], max: f32, rubies: &[RubyIn]) -> Vec<usize> {
    let mut out = Vec::with_capacity(bounds.len());
    for w in bounds.windows(2) {
        out.push(w[0]);
        let mut end = w[1];
        while end > w[0] && breaking_space(chars[end - 1]) {
            end -= 1;
        }
        if adv[w[0]..end].iter().sum::<f32>() <= max {
            continue;
        }
        let unit: String = chars[w[0]..end].iter().collect();
        let mut at = w[0];
        for g in unit.graphemes(true) {
            let bad = at > w[0]
                && (no_break_before(chars[at])
                    || no_break_after(chars[at - 1])
                    || no_break_space(chars[at])
                    || no_break_space(chars[at - 1])
                    || rubies.iter().any(|r| r.chars.start < at && at < r.chars.end));
            if at > w[0] && !bad {
                out.push(at);
            }
            at += g.chars().count();
        }
    }
    out.extend(bounds.last());
    out
}

/// One meaning to place under its word: the word's edges on the line, and the text.
struct GlossIn {
    token: usize,
    chars: Range<usize>,
    text: String,
    width: f32,
}

/// `text` cut to fit `max` px, ending in `…`: whole words when one of at least four letters fits,
/// else at least four letters. `None` when not even that fits.
fn shorten_gloss(text: &str, max: f32, size: f32, m: &mut dyn Measure) -> Option<(String, f32)> {
    let chars: Vec<char> = text.trim_end_matches('…').chars().collect();
    let fits = |n: usize, m: &mut dyn Measure| {
        let t: String = chars[..n].iter().collect::<String>().trim_end().to_owned() + "…";
        let w = m.width(&t, size, false);
        (w <= max).then_some((t, w))
    };
    let best = (4..chars.len()).rev().find_map(|n| fits(n, m).map(|r| (n, r)))?;
    // Back to the end of a word when that keeps most of what fits.
    let word = (4..=best.0).rev().find(|&n| chars[n] == ' ' && chars[n - 1] != ' ');
    match word.filter(|&n| n * 2 >= best.0) {
        Some(n) => fits(n, m),
        None => Some(best.1),
    }
}

/// Room to add before each character so that neighbouring meanings do not touch: at most
/// [`GLOSS_WIDEN`] per word, and `free` px on the whole line. `need(i)` is the overlap of the
/// meanings `i` and `i + 1`; half of it goes after the first word and half before the second.
fn gloss_leads(glosses: &[GlossIn], need: &[f32], len: usize, line_start: usize, size: f32, mut free: f32) -> Vec<f32> {
    let mut lead = vec![0.0; len];
    for (i, o) in need.iter().enumerate() {
        let add = o.max(0.0).min(size * GLOSS_WIDEN).min(free);
        if add < 0.5 {
            continue;
        }
        free -= add;
        lead[glosses[i].chars.end - line_start] += add / 2.0;
        lead[glosses[i + 1].chars.start - line_start] += add / 2.0;
    }
    lead
}

/// Where the meanings of a line go: (x, text, width) or `None` for one that had to be dropped.
/// Each is centred under its word (kept inside `lo..hi`), and they keep `gap` between them; when
/// two would touch, the longer one is shortened, and dropped when four letters do not fit.
fn place_glosses(words: &[(f32, f32)], glosses: &[GlossIn], lo: f32, hi: f32, gap: f32, size: f32, m: &mut dyn Measure) -> Vec<Option<(f32, String, f32)>> {
    let place = |i: usize, w: f32| {
        let (x, ww) = words[i];
        (x + (ww - w) / 2.0).min(hi - w).max(lo)
    };
    let mut out: Vec<Option<(f32, String, f32)>> = glosses
        .iter()
        .enumerate()
        .map(|(i, g)| {
            if g.width <= hi - lo {
                Some((place(i, g.width), g.text.clone(), g.width))
            } else {
                shorten_gloss(&g.text, hi - lo, size, m).map(|(t, w)| (place(i, w), t, w))
            }
        })
        .collect();
    // Every pass shortens or drops one meaning, so this ends.
    for _ in 0..glosses.len() * 24 {
        let shown: Vec<usize> = (0..out.len()).filter(|&i| out[i].is_some()).collect();
        let clash = shown.windows(2).find_map(|p| {
            let (a, b) = (out[p[0]].as_ref()?, out[p[1]].as_ref()?);
            let o = a.0 + a.2 + gap - b.0;
            (o > 0.05).then_some((p[0], p[1], o))
        });
        let Some((a, b, over)) = clash else { break };
        let width = |i: usize| out[i].as_ref().map_or(0.0, |g| g.2);
        let i = if width(b) > width(a) { b } else { a };
        // A centred meaning gives way by half of what it loses on each side.
        let target = (width(i) - 2.0 * over).max(0.0);
        out[i] = shorten_gloss(&glosses[i].text, target, size, m).filter(|(_, w)| *w < width(i)).map(|(t, w)| (place(i, w), t, w));
    }
    out
}

/// Split units into lines (indices of the first unit of every line after the first).
fn choose_breaks(widths: &[f32], max: f32, wrap_style: u8) -> Vec<usize> {
    let n = widths.len();
    let total: f32 = widths.iter().sum();
    if n <= 1 || wrap_style == 2 || total <= max {
        return Vec::new();
    }
    // Greedy: the fewest lines (and the WrapStyle 1 result).
    let mut greedy = Vec::new();
    let mut w = 0.0;
    for (i, uw) in widths.iter().enumerate() {
        if i > 0 && w + uw > max {
            greedy.push(i);
            w = 0.0;
        }
        w += uw;
    }
    if wrap_style == 1 {
        return greedy;
    }
    let lines = greedy.len() + 1;
    // Even: minimise the widest line over splits into `lines` lines; ties prefer a wider top
    // line (WrapStyle 0) or a wider bottom line (3).
    let prefix: Vec<f32> = std::iter::once(0.0).chain(widths.iter().scan(0.0, |s, w| {
        *s += w;
        Some(*s)
    })).collect();
    let seg = |a: usize, b: usize| prefix[b] - prefix[a];
    // best[l][i]: (max width, breaks) for the first i units in l lines.
    let inf = f32::INFINITY;
    let mut best: Vec<Vec<(f32, Vec<usize>)>> = vec![vec![(inf, Vec::new()); n + 1]; lines + 1];
    best[0][0] = (0.0, Vec::new());
    for l in 1..=lines {
        for i in l..=n {
            let mut cand: Option<(f32, Vec<usize>)> = None;
            for (j, (prev_w, prev_b)) in best[l - 1].iter().enumerate().take(i).skip(l - 1) {
                let prev_w = *prev_w;
                if !prev_w.is_finite() {
                    continue;
                }
                let s = seg(j, i);
                if s > max && i - j > 1 {
                    continue;
                }
                let m = prev_w.max(s);
                let better = match &cand {
                    None => true,
                    Some((cw, cb)) => {
                        if (m - cw).abs() > 0.01 {
                            m < *cw
                        } else {
                            // Tie: compare the first break (later first break = wider top line).
                            let first = |b: &Vec<usize>, extra: usize| b.first().copied().unwrap_or(extra);
                            let mine = first(prev_b, if j > 0 { j } else { i });
                            let theirs = first(cb, i);
                            if wrap_style == 3 { mine < theirs } else { mine > theirs }
                        }
                    }
                };
                if better {
                    let mut b = prev_b.clone();
                    if j > 0 {
                        b.push(j);
                    }
                    cand = Some((m, b));
                }
            }
            if let Some(c) = cand {
                best[l][i] = c;
            }
        }
    }
    let (w, b) = best[lines][n].clone();
    if w.is_finite() { b } else { greedy }
}

/// Lay out one event (block coordinates start at 0,0; lines aligned within the event's width).
pub fn layout_event(input: &EventInput, p: &LayoutParams, m: &mut dyn Measure, event: usize) -> Laid {
    let text = input.text;
    let chars: Vec<char> = text.chars().collect();
    let bytes: Vec<usize> = text.char_indices().map(|(i, _)| i).collect();
    let char_at = |byte: usize| bytes.iter().position(|&b| b >= byte).unwrap_or(chars.len());
    let n = chars.len();
    let adv = m.advances(text, p.size, false);
    let ruby_size = p.size * p.ruby_ratio;
    let ruby_band = if p.furigana { ruby_size * p.line_height } else { 0.0 };
    let base_h = p.size * p.line_height;
    let gloss_size = p.gloss.map(|r| p.size * r);
    let gloss_band = gloss_size.map_or(0.0, |s| s * GLOSS_BAND);
    let line_h = ruby_band + base_h + gloss_band;
    // From one line to the next.
    let pitch = line_h + if p.gloss.is_some() { p.size * GLOSS_LEADING } else { 0.0 };

    // Token coverage and starts.
    let mut token_of = vec![-1i32; n];
    let mut token_starts = vec![false; n + 1];
    for (ti, t) in input.tokens.iter().enumerate() {
        let (a, b) = (char_at(t.text_range.start), char_at(t.text_range.end));
        if a < n {
            token_starts[a] = true;
        }
        for of in token_of.iter_mut().take(b).skip(a) {
            *of = ti as i32;
        }
    }
    let covered: Vec<bool> = token_of.iter().map(|t| *t >= 0).collect();
    let rubies: Vec<RubyIn> = if p.furigana {
        input
            .tokens
            .iter()
            .flat_map(|t| t.ruby.iter())
            .map(|r| RubyIn { chars: char_at(r.range.start)..char_at(r.range.end), text: r.text.clone(), width: m.width(&r.text, ruby_size, false) })
            .filter(|r| r.chars.start < r.chars.end)
            .collect()
    } else {
        Vec::new()
    };
    let ruby_at = |k: usize| rubies.iter().position(|r| r.chars.contains(&k));

    // Paragraphs → units → lines (char ranges).
    let mut line_ranges: Vec<Range<usize>> = Vec::new();
    let mut a = 0;
    while a <= n {
        let b = (a..n).find(|&k| chars[k] == '\n').unwrap_or(n);
        let points = break_points(&chars, a, b, &token_starts, &covered, &rubies);
        let mut bounds = vec![a];
        bounds.extend(points);
        bounds.push(b);
        if p.wrap_style != 2 {
            bounds = split_wide(bounds, &chars, &adv, p.max_width, &rubies);
        }
        // Conservative unit widths: a ruby wider than its base widens its unit fully.
        let widths: Vec<f32> = bounds
            .windows(2)
            .map(|w| {
                let mut s: f32 = adv[w[0]..w[1]].iter().sum();
                for r in rubies.iter().filter(|r| r.chars.start >= w[0] && r.chars.end <= w[1]) {
                    let base: f32 = adv[r.chars.clone()].iter().sum();
                    s += (r.width - base).max(0.0);
                }
                s
            })
            .collect();
        let breaks = choose_breaks(&widths, p.max_width, p.wrap_style);
        let mut start = a;
        for bi in breaks {
            line_ranges.push(start..bounds[bi]);
            start = bounds[bi];
        }
        line_ranges.push(start..b);
        a = b + 1;
    }

    let mut out = Laid::default();
    let mut line_widths = Vec::new();
    let mut per_line_runs: Vec<Vec<Run>> = Vec::new();
    let mut per_line_tokens: Vec<Vec<TokenBox>> = Vec::new();
    let mut per_line_chars: Vec<Vec<CharBox>> = Vec::new();
    let italic_at = |byte: usize| input.italic.iter().any(|r| r.contains(&byte));
    let color_at = |byte: usize| input.colors.iter().rev().find(|(r, _)| r.contains(&byte)).map(|(_, c)| *c).unwrap_or(p.color);

    for (li, range) in line_ranges.iter().enumerate() {
        let top = li as f32 * pitch;
        let mut end = range.end;
        while end > range.start && breaking_space(chars[end - 1]) {
            end -= 1;
        }
        let line = range.start..end;
        // Slot widths: base advances plus the spacing a wide ruby needs.
        let mut slot: Vec<f32> = adv[line.clone()].to_vec();
        let mut spaced = vec![false; line.len()];
        let rel = |k: usize| k - line.start;
        for r in rubies.iter().filter(|r| r.chars.start >= line.start && r.chars.end <= line.end) {
            let base: f32 = adv[r.chars.clone()].iter().sum();
            let excess = r.width - base;
            if excess <= 0.0 {
                continue;
            }
            let ruby_char = r.width / r.text.chars().count().max(1) as f32;
            let free = |k: Option<usize>| match k {
                Some(k) if k >= line.start && k < line.end => is_kana(chars[k]) && ruby_at(k).is_none(),
                _ => false,
            };
            let left = if free(r.chars.start.checked_sub(1)) { ruby_char } else { 0.0 };
            let right = if free(Some(r.chars.end)) { ruby_char } else { 0.0 };
            let overhang = left.min(right);
            let extra = (excess - 2.0 * overhang).max(0.0);
            if extra > 0.0 {
                let each = extra / r.chars.len() as f32;
                for k in r.chars.clone() {
                    slot[rel(k)] += each;
                    spaced[rel(k)] = true;
                }
            }
        }
        // Word meanings of this line, and the room between words they need.
        let gloss_of = |ti: usize| input.glosses.get(ti).and_then(|g| g.as_deref()).filter(|g| !g.is_empty());
        let mut glosses: Vec<GlossIn> = Vec::new();
        if let Some(gs) = gloss_size {
            for (ti, t) in input.tokens.iter().enumerate() {
                let Some(g) = gloss_of(ti) else { continue };
                let (a, b) = (char_at(t.text_range.start), char_at(t.text_range.end));
                if a < b && a >= line.start && b <= line.end {
                    glosses.push(GlossIn { token: ti, chars: a..b, text: g.to_owned(), width: m.width(g, gs, false) });
                }
            }
        }
        let place = |lead: &[f32]| {
            let mut xs = Vec::with_capacity(line.len());
            let mut x = 0.0;
            for (k, w) in slot.iter().enumerate() {
                x += lead[k];
                xs.push(x);
                x += w;
            }
            (xs, x)
        };
        let mut lead = vec![0.0f32; line.len() + 1];
        let (mut xs, mut width) = place(&lead);
        let words = |xs: &[f32]| -> Vec<(f32, f32)> { glosses.iter().map(|g| (xs[rel(g.chars.start)], slot[rel(g.chars.start)..rel(g.chars.end)].iter().sum())).collect() };
        // A meaning may stick out of its line, within the room the block has.
        let room = |width: f32| {
            let free = (p.max_width - width).clamp(0.0, 1.0e6);
            match p.align {
                AlignX::Left => (0.0, width + free),
                AlignX::Center => (-free / 2.0, width + free / 2.0),
                AlignX::Right => (-free, width),
            }
        };
        let gloss_gap = p.size * GLOSS_GAP;
        if glosses.len() > 1 {
            let at = words(&xs);
            let (lo, hi) = room(width);
            let left = |i: usize| (at[i].0 + (at[i].1 - glosses[i].width) / 2.0).min(hi - glosses[i].width).max(lo);
            let need: Vec<f32> = (0..glosses.len() - 1).map(|i| left(i) + glosses[i].width + gloss_gap - left(i + 1)).collect();
            lead = gloss_leads(&glosses, &need, line.len() + 1, line.start, p.size, (p.max_width - width).max(0.0));
            (xs, width) = place(&lead);
        }
        let placed = match gloss_size {
            Some(gs) if !glosses.is_empty() => {
                let (lo, hi) = room(width);
                place_glosses(&words(&xs), &glosses, lo, hi, gloss_gap, gs, m)
            }
            _ => Vec::new(),
        };
        line_widths.push(width);
        let rtl = rtl_paragraph(&chars[line.clone()]);

        // Base runs: split where the token, italic, colour or spacing changes.
        let mut runs: Vec<Run> = Vec::new();
        let mut k = line.start;
        while k < line.end {
            let key = (token_of[k], italic_at(bytes[k]), color_at(bytes[k]));
            let mut j = k + 1;
            if !spaced[rel(k)] {
                while j < line.end && !spaced[rel(j)] && lead[rel(j)] == 0.0 && (token_of[j], italic_at(bytes[j]), color_at(bytes[j])) == key {
                    j += 1;
                }
            }
            let x0 = xs[rel(k)];
            let w: f32 = slot[rel(k)..rel(j)].iter().sum();
            let byte_end = if j < n { bytes[j] } else { text.len() };
            let run_text = &text[bytes[k]..byte_end];
            runs.push(Run {
                x: if rtl { width - x0 - w } else { x0 },
                y: top + ruby_band,
                w,
                h: base_h,
                text: if rtl { format!("\u{200f}{run_text}") } else { run_text.to_owned() },
                size: p.size,
                kind: RunKind::Base,
                token: key.0,
                event,
                italic: key.1,
                color: key.2,
            });
            k = j;
        }
        // Ruby runs, centred over their base slots.
        for r in rubies.iter().filter(|r| r.chars.start >= line.start && r.chars.end <= line.end) {
            let bx = xs[rel(r.chars.start)];
            let bw: f32 = slot[rel(r.chars.start)..rel(r.chars.end)].iter().sum();
            runs.push(Run {
                x: bx + (bw - r.width) / 2.0,
                y: top,
                w: r.width,
                h: ruby_size * p.line_height,
                text: r.text.clone(),
                size: ruby_size,
                kind: RunKind::Ruby,
                token: token_of[r.chars.start],
                event,
                italic: italic_at(bytes[r.chars.start]),
                color: color_at(bytes[r.chars.start]),
            });
        }
        // Meanings, at the bottom of their band (the base line's own descent is the space above).
        for (g, at) in glosses.iter().zip(placed) {
            let (Some((x, text, w)), Some(gs)) = (at, gloss_size) else { continue };
            let h = gs * p.line_height;
            runs.push(Run {
                x,
                y: top + ruby_band + base_h + gloss_band - h,
                w,
                h,
                text,
                size: gs,
                kind: RunKind::Gloss,
                token: g.token as i32,
                event,
                italic: false,
                color: p.gloss_color,
            });
        }
        // Token boxes and characters.
        let mut tokens = Vec::new();
        let mut k = line.start;
        while k < line.end {
            let t = token_of[k];
            let mut j = k + 1;
            while j < line.end && token_of[j] == t {
                j += 1;
            }
            if t >= 0 {
                let x0 = xs[rel(k)];
                let w: f32 = slot[rel(k)..rel(j)].iter().sum();
                tokens.push(TokenBox { rect: Rect { x: x0, y: top, w, h: line_h }, event, token: t as usize, start: k, end: j });
            }
            k = j;
        }
        let chars_out = (line.start..line.end).map(|k| CharBox { event, byte: bytes[k], x: xs[rel(k)], w: slot[rel(k)], line: li }).collect();
        per_line_runs.push(runs);
        per_line_tokens.push(tokens);
        per_line_chars.push(chars_out);
    }

    let width = line_widths.iter().copied().fold(0.0, f32::max);
    for (li, lw) in line_widths.iter().enumerate() {
        let dx = match p.align {
            AlignX::Left => 0.0,
            AlignX::Center => (width - lw) / 2.0,
            AlignX::Right => width - lw,
        };
        // An opaque box holds the meanings that stick out of their line.
        let (mut left, mut right) = (0.0f32, *lw);
        for r in per_line_runs[li].iter().filter(|r| r.kind == RunKind::Gloss) {
            left = left.min(r.x);
            right = right.max(r.x + r.w);
        }
        out.lines.push(Rect { x: dx + left, y: li as f32 * pitch, w: right - left, h: line_h });
        out.runs.extend(per_line_runs[li].drain(..).map(|mut r| {
            r.x += dx;
            r
        }));
        out.tokens.extend(per_line_tokens[li].drain(..).map(|mut t| {
            t.rect.x += dx;
            t
        }));
        out.chars.extend(per_line_chars[li].drain(..).map(|mut c| {
            c.x += dx;
            c
        }));
    }
    out.width = width;
    out.height = (line_ranges.len() - 1) as f32 * pitch + line_h;
    out
}

/// The event index of the lower (English) line in a block's layout; the line's own events count
/// from 0.
pub const LOWER_EVENT: usize = 1 << 20;
/// The lower line's size relative to the line over it.
const LOWER_SCALE: f32 = 0.7;
/// The space over the lower line, relative to its own size.
const LOWER_GAP: f32 = 0.3;

/// The English line under a line laid out with `p`: smaller, in `color`, without words to look
/// up. The space above it is part of its height ([`lower_gap`]). An empty text keeps the room of
/// one line and draws nothing.
pub fn lower_line(text: &str, p: &LayoutParams, color: Rgba, m: &mut dyn Measure) -> Laid {
    let p = LayoutParams { size: p.size * LOWER_SCALE, furigana: false, gloss: None, wrap_style: 0, color, ..p.clone() };
    let mut laid = layout_event(&EventInput { text, ..Default::default() }, &p, m, LOWER_EVENT);
    if text.trim().is_empty() {
        laid.lines.clear();
    }
    let gap = p.size * LOWER_GAP;
    for r in &mut laid.runs {
        r.y += gap;
        r.kind = RunKind::Lower;
    }
    for l in &mut laid.lines {
        l.y += gap;
    }
    laid.height += gap;
    laid
}

/// The space over the lower line of a text of `size` px.
pub fn lower_gap(size: f32) -> f32 {
    size * LOWER_SCALE * LOWER_GAP
}

/// The order events stack in a block: by first appearance (`seq`), then Layer, then file order.
/// The first one sits at the edge (bottom of the bottom block, top of the top block) and later
/// ones stack away from it, the way libass resolves collisions, so a line never jumps when
/// another one appears.
pub fn stack_order(keys: &[(u64, i32, usize)]) -> Vec<usize> {
    let mut idx: Vec<usize> = (0..keys.len()).collect();
    idx.sort_by_key(|&i| keys[i]);
    idx
}

/// Stack laid-out events (in [`stack_order`]) into one block.
pub fn stack(events: Vec<Laid>, bottom: bool, align: AlignX) -> Laid {
    let width = events.iter().map(|e| e.width).fold(0.0, f32::max);
    let height: f32 = events.iter().map(|e| e.height).sum();
    let mut out = Laid { width, height, ..Default::default() };
    let mut placed = 0.0;
    for e in events {
        let dy = if bottom { height - placed - e.height } else { placed };
        placed += e.height;
        let dx = match align {
            AlignX::Left => 0.0,
            AlignX::Center => (width - e.width) / 2.0,
            AlignX::Right => width - e.width,
        };
        out.runs.extend(e.runs.into_iter().map(|mut r| {
            r.x += dx;
            r.y += dy;
            r
        }));
        out.lines.extend(e.lines.into_iter().map(|mut l| {
            l.x += dx;
            l.y += dy;
            l
        }));
        out.tokens.extend(e.tokens.into_iter().map(|mut t| {
            t.rect.x += dx;
            t.rect.y += dy;
            t
        }));
        out.chars.extend(e.chars.into_iter().map(|mut c| {
            c.x += dx;
            c
        }));
    }
    out
}

/// A margin given in scaled pixels of a 720-line frame, in pixels of a frame `h` high.
pub fn scaled_margin(margin_720: f32, h: f32) -> f32 {
    margin_720 * h / 720.0
}

/// Bottom edge of the bottom block, matching libass: `sub-pos` moves the line by
/// `100 − sub-pos` % of the room between the margin and the top (it does not multiply the
/// height by `sub-pos`). `h` = window height (plain text) or video height (ASS), `margin` in
/// pixels.
pub fn bottom_edge(h: f32, margin: f32, sub_pos: f32) -> f32 {
    let room = (h - margin).max(0.0);
    (h - margin - (100.0 - sub_pos.clamp(0.0, 150.0)) / 100.0 * room).clamp(0.0, h)
}

/// The widest a line may be so that it ends before `limit` (where the open subtitle list starts,
/// less a gap); without a list `limit` is infinite.
pub fn width_beside(region: Rect, margin_l: f32, margin_r: f32, limit: f32) -> f32 {
    (region.w - margin_l - margin_r).min(limit - region.x - margin_l).max(50.0)
}

/// The left edge of a block that must end before `limit`: it stays where it is while it fits, else
/// it moves left only as far as needed, and not past `left`.
pub fn x_beside(x: f32, width: f32, left: f32, limit: f32) -> f32 {
    x.min((limit - width).max(left.min(x)))
}

/// Left edge of a block of width `w` in `region` with its margins.
pub fn block_x(region: Rect, margin_l: f32, margin_r: f32, w: f32, align: AlignX) -> f32 {
    let avail = (region.w - margin_l - margin_r).max(0.0);
    let x = match align {
        AlignX::Left => margin_l,
        AlignX::Center => margin_l + (avail - w) / 2.0,
        AlignX::Right => region.w - margin_r - w,
    };
    region.x + x.max(0.0).min((region.w - w).max(0.0))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_line_ends_before_the_subtitle_list() {
        let region = Rect { x: 0.0, y: 0.0, w: 1280.0, h: 720.0 };
        let limit = 1280.0 - 360.0 - 16.0;
        assert_eq!(width_beside(region, 32.0, 32.0, f32::INFINITY), 1216.0);
        assert_eq!(width_beside(region, 32.0, 32.0, limit), limit - 32.0);
        assert_eq!(width_beside(region, 32.0, 32.0, 40.0), 50.0);
        // A short line stays in the middle, a longer one moves only as far as it must.
        assert_eq!(x_beside(540.0, 200.0, 32.0, limit), 540.0);
        assert_eq!(x_beside(240.0, 800.0, 32.0, limit), limit - 800.0);
        assert_eq!(x_beside(40.0, 1200.0, 32.0, limit), 32.0);
        assert_eq!(x_beside(240.0, 800.0, 32.0, f32::INFINITY), 240.0);
        // Text a file puts further left than the margin stays there.
        assert_eq!(x_beside(10.0, 1200.0, 32.0, limit), 10.0);
    }
    #[test]
    fn a_long_line_gets_smaller_over_a_sheet() {
        assert_eq!(shrink_to(0.0, 900.0, 1.0), None);
        assert_eq!(shrink_to(240.0, 240.0, 1.0), None);
        // (Five rows at 480x800: with fewer rows at each step it ends well before the smallest.)
        let mut size = 1.0;
        while let Some(s) = shrink_to(244.0, 330.0 * size, size) {
            assert!(s < size);
            size = s;
        }
        assert!(330.0 * size <= 244.0 && size > 0.6);
        // Never smaller than half.
        assert_eq!(shrink_to(10.0, 900.0, 0.52), Some(0.5));
        assert_eq!(shrink_to(10.0, 900.0, 0.5), None);
    }

    use crate::{Ruby, RubySource};

    fn tok(text: &str, surface: &str, ruby: &[(&str, &str)]) -> Token {
        let start = text.find(surface).unwrap();
        Token {
            text_range: start..start + surface.len(),
            surface: surface.into(),
            ruby: ruby
                .iter()
                .map(|(base, r)| {
                    let b = start + surface.find(base).unwrap();
                    Ruby { range: b..b + base.len(), text: (*r).into(), source: RubySource::Tokenizer }
                })
                .collect(),
            ..Default::default()
        }
    }

    fn params(max: f32) -> LayoutParams {
        LayoutParams { size: 10.0, ruby_ratio: 0.5, furigana: true, max_width: max, line_height: 1.0, align: AlignX::Center, wrap_style: 0, color: Rgba::WHITE, ..Default::default() }
    }

    fn line_texts(l: &Laid) -> Vec<String> {
        let mut lines: Vec<(f32, String)> = Vec::new();
        for r in l.runs.iter().filter(|r| r.kind == RunKind::Base) {
            match lines.iter_mut().find(|(y, _)| (*y - r.y).abs() < 0.01) {
                Some((_, t)) => t.push_str(&r.text),
                None => lines.push((r.y, r.text.clone())),
            }
        }
        lines.sort_by(|a, b| a.0.total_cmp(&b.0));
        lines.into_iter().map(|(_, t)| t).collect()
    }

    #[test]
    fn kinsoku_lists() {
        for c in "。、」』）ーっゃョ!?".chars() {
            assert!(no_break_before(c), "{c}");
        }
        for c in "「『（【".chars() {
            assert!(no_break_after(c), "{c}");
        }
        assert!(!no_break_before('あ') && !no_break_after('あ'));
    }

    #[test]
    fn breaks_evenly_between_tokens() {
        let text = "わたしはきょうがっこうへいく";
        let words = ["わたしは", "きょう", "がっこうへ", "いく"];
        let tokens: Vec<Token> = words.iter().map(|w| tok(text, w, &[])).collect();
        let input = EventInput { text, tokens: &tokens, italic: &[], colors: &[], glosses: &[] };
        // 14 chars of 10 px: two lines needed at 100 px; the even split is 7 + 7.
        let l = layout_event(&input, &params(100.0), &mut FixedMeasure, 0);
        assert_eq!(line_texts(&l), ["わたしはきょう", "がっこうへいく"]);
        assert_eq!(l.lines.len(), 2);
        // Fits: one line.
        let l = layout_event(&input, &params(200.0), &mut FixedMeasure, 0);
        assert_eq!(line_texts(&l), [text]);
        // WrapStyle 2: only hard breaks.
        let l = layout_event(&input, &LayoutParams { wrap_style: 2, ..params(100.0) }, &mut FixedMeasure, 0);
        assert_eq!(l.lines.len(), 1);
    }

    #[test]
    fn no_break_space_holds_the_line_together() {
        // あ \h い ' ' う: only the ordinary space is a break opportunity.
        let chars: Vec<char> = "あ\u{a0}い う".chars().collect();
        let n = chars.len();
        assert_eq!(break_points(&chars, 0, n, &vec![false; n + 1], &vec![false; n], &[]), vec![4]);
        assert!(breaking_space(' ') && !breaking_space('\u{a0}') && !breaking_space('あ'));
        // A trailing no-break space is drawn; a trailing space is dropped.
        let input = EventInput { text: "あ\u{a0}", tokens: &[], ..Default::default() };
        assert_eq!(line_texts(&layout_event(&input, &params(500.0), &mut FixedMeasure, 0)), ["あ\u{a0}"]);
        let input = EventInput { text: "あ ", tokens: &[], italic: &[], colors: &[], glosses: &[] };
        assert_eq!(line_texts(&layout_event(&input, &params(500.0), &mut FixedMeasure, 0)), ["あ"]);
    }

    #[test]
    fn kinsoku_moves_the_break() {
        // Without tokens every character is a unit; 。 and っ must not start a line.
        let text = "あいうえおかきくけっこ。";
        let input = EventInput { text, tokens: &[], italic: &[], colors: &[], glosses: &[] };
        let l = layout_event(&input, &params(60.0), &mut FixedMeasure, 0);
        for t in line_texts(&l) {
            let first = t.chars().next().unwrap();
            assert!(!no_break_before(first), "line starts with {first}: {t}");
        }
        // Opening brackets stay with what follows.
        let text = "あいうえお「かきくけこ」";
        let input = EventInput { text, tokens: &[], italic: &[], colors: &[], glosses: &[] };
        let l = layout_event(&input, &params(70.0), &mut FixedMeasure, 0);
        for t in line_texts(&l) {
            assert!(!t.ends_with('「'), "{t}");
        }
    }

    #[test]
    fn hard_breaks_and_ruby_band() {
        let text = "上の行\n下";
        let tokens = vec![tok(text, "上", &[("上", "うえ")])];
        let input = EventInput { text, tokens: &tokens, italic: &[], colors: &[], glosses: &[] };
        let l = layout_event(&input, &params(500.0), &mut FixedMeasure, 0);
        assert_eq!(line_texts(&l).len(), 2);
        // Every line reserves the ruby band (5 px) above a 10 px line.
        assert_eq!(l.height, 30.0);
        let ruby: Vec<&Run> = l.runs.iter().filter(|r| r.kind == RunKind::Ruby).collect();
        assert_eq!(ruby.len(), 1);
        assert_eq!(ruby[0].y, 0.0);
        let base = l.runs.iter().find(|r| r.kind == RunKind::Base && r.text.starts_with('上')).unwrap();
        assert_eq!(base.y, 5.0);
        // Furigana off: no band, no ruby runs.
        let off = layout_event(&input, &LayoutParams { furigana: false, ..params(500.0) }, &mut FixedMeasure, 0);
        assert_eq!(off.height, 20.0);
        assert!(off.runs.iter().all(|r| r.kind == RunKind::Base));
    }

    #[test]
    fn ruby_overhangs_kana_then_spaces_the_base() {
        // 日 (10 px) with a 3-char ruby of 5 px each (15 px): 5 px too wide.
        // Kana on both sides without ruby: overhang 2.5 px each side, no spacing.
        let text = "あ日い";
        let tokens = vec![tok(text, "あ", &[]), tok(text, "日", &[("日", "にちに")]), tok(text, "い", &[])];
        let input = EventInput { text, tokens: &tokens, italic: &[], colors: &[], glosses: &[] };
        let l = layout_event(&input, &params(500.0), &mut FixedMeasure, 0);
        assert_eq!(l.width, 30.0);
        let r = l.runs.iter().find(|r| r.kind == RunKind::Ruby).unwrap();
        assert!((r.x - 7.5).abs() < 1e-4, "{}", r.x);
        // At the line start (no kana on the left): the base is spaced instead.
        let text = "日い";
        let tokens = vec![tok(text, "日", &[("日", "にちに")]), tok(text, "い", &[])];
        let input = EventInput { text, tokens: &tokens, italic: &[], colors: &[], glosses: &[] };
        let l = layout_event(&input, &params(500.0), &mut FixedMeasure, 0);
        assert_eq!(l.width, 25.0);
        let r = l.runs.iter().find(|r| r.kind == RunKind::Ruby).unwrap();
        assert!(r.x.abs() < 1e-4);
        // Neighbouring readings never overlap.
        let text = "日日";
        let tokens = vec![tok(text, "日日", &[])];
        let mut tokens = tokens;
        tokens[0].ruby = vec![
            Ruby { range: 0..3, text: "にちに".into(), source: RubySource::Tokenizer },
            Ruby { range: 3..6, text: "ちにち".into(), source: RubySource::Tokenizer },
        ];
        let input = EventInput { text, tokens: &tokens, italic: &[], colors: &[], glosses: &[] };
        let l = layout_event(&input, &params(500.0), &mut FixedMeasure, 0);
        let rs: Vec<&Run> = l.runs.iter().filter(|r| r.kind == RunKind::Ruby).collect();
        assert!(rs[0].x + rs[0].w <= rs[1].x + 1e-4);
    }

    #[test]
    fn no_break_inside_a_ruby_group() {
        let text = "ああああ大人ああああ";
        let mut t = tok(text, "大人", &[]);
        t.ruby = vec![Ruby { range: 12..18, text: "おとな".into(), source: RubySource::Given }];
        let tokens = vec![tok(text, "ああああ", &[]), t];
        let input = EventInput { text, tokens: &tokens, italic: &[], colors: &[], glosses: &[] };
        let l = layout_event(&input, &params(55.0), &mut FixedMeasure, 0);
        assert!(line_texts(&l).iter().any(|t| t.contains("大人")));
    }

    #[test]
    fn stacking_follows_appearance() {
        // Two events: the first seen keeps the bottom place.
        let order = stack_order(&[(2, 0, 0), (1, 0, 1)]);
        assert_eq!(order, [1, 0]);
        // Same appearance: Layer, then file order.
        assert_eq!(stack_order(&[(1, 1, 0), (1, 0, 1), (1, 0, 2)]), [1, 2, 0]);
        let e = |w: f32, h: f32| Laid { width: w, height: h, lines: vec![Rect { x: 0.0, y: 0.0, w, h }], ..Default::default() };
        let b = stack(vec![e(100.0, 20.0), e(50.0, 10.0)], true, AlignX::Center);
        assert_eq!(b.height, 30.0);
        // Bottom block: the first event at the bottom, the second above it.
        assert_eq!(b.lines[0].y, 10.0);
        assert_eq!(b.lines[1].y, 0.0);
        assert_eq!(b.lines[1].x, 25.0);
        let t = stack(vec![e(100.0, 20.0), e(50.0, 10.0)], false, AlignX::Left);
        assert_eq!(t.lines[0].y, 0.0);
        assert_eq!(t.lines[1].y, 20.0);
    }

    #[test]
    fn block_position_matches_libass_and_the_lift() {
        let h = 720.0;
        let m = scaled_margin(22.0, h);
        // sub-pos 100: right above the margin.
        assert_eq!(bottom_edge(h, m, 100.0), h - m);
        // sub-pos 0: the top.
        assert!(bottom_edge(h, m, 0.0).abs() < 1e-3);
        // What lifts mpv's own lines over controls 140 high lifts this one as far.
        let edge = bottom_edge(h, m, 83.1);
        assert!((edge - (h - 140.0)).abs() < 1.0, "edge {edge}");
        // Horizontal placement inside the region and its margins.
        let r = Rect { x: 0.0, y: 0.0, w: 1000.0, h: 500.0 };
        assert_eq!(block_x(r, 50.0, 50.0, 100.0, AlignX::Center), 450.0);
        assert_eq!(block_x(r, 50.0, 50.0, 100.0, AlignX::Left), 50.0);
        assert_eq!(block_x(r, 50.0, 50.0, 100.0, AlignX::Right), 850.0);
        // Too wide: clamped inside.
        assert_eq!(block_x(r, 50.0, 50.0, 1200.0, AlignX::Center), 0.0);
    }

    #[test]
    fn runs_split_on_style_changes() {
        let text = "あいうえ";
        let italic = std::slice::from_ref(&(3..6));
        let colors = [(6..12, Rgba { r: 255, g: 0, b: 0, a: 255 })];
        let input = EventInput { text, tokens: &[], italic, colors: &colors, glosses: &[] };
        let l = layout_event(&input, &params(500.0), &mut FixedMeasure, 0);
        let texts: Vec<&str> = l.runs.iter().map(|r| r.text.as_str()).collect();
        assert_eq!(texts, ["あ", "い", "うえ"]);
        assert!(l.runs[1].italic && !l.runs[0].italic);
        assert_eq!(l.runs[2].color.r, 255);
        assert_eq!(l.runs[2].color.g, 0);
        assert_eq!(l.chars.len(), 4);
        assert_eq!(l.chars[3].x, 30.0);
    }

    /// Lines of a text without tokens in a width.
    fn wrapped(text: &str, max: f32) -> Vec<String> {
        line_texts(&layout_event(&EventInput { text, ..Default::default() }, &LayoutParams { furigana: false, ..params(max) }, &mut FixedMeasure, 0))
    }

    /// No word of `text` is cut: the lines' words are the text's words.
    fn whole_words(text: &str, max: f32) -> usize {
        let lines = wrapped(text, max);
        let words: Vec<&str> = lines.iter().flat_map(|l| l.split_whitespace()).collect();
        assert_eq!(words, text.split_whitespace().collect::<Vec<_>>(), "{lines:?}");
        lines.len()
    }

    #[test]
    fn other_scripts_break_at_spaces() {
        // The apostrophe, accents, Cyrillic and Korean are not CJK text.
        assert_eq!(whole_words("I don\u{2019}t think you\u{2019}re right", 90.0), 2);
        assert_eq!(whole_words("un café très près d\u{2019}ici", 70.0), 2);
        assert_eq!(whole_words("Я не знаю, что тебе сказать", 130.0), 2);
        assert_eq!(whole_words("나는 정말로 그 사람을 몰라요", 90.0), 2);
        // Japanese without tokens still breaks between any two characters.
        assert_eq!(wrapped("あいうえお", 30.0), ["あいう", "えお"]);
        // … and CJK punctuation and full-width forms count as Japanese.
        assert!(cjk('、') && cjk('Ａ') && cjk('〜') && !cjk('…') && !cjk('한') && !cjk('é'));
    }

    #[test]
    fn hyphens_break_inside_words_only() {
        assert_eq!(wrapped("well-known", 30.0), ["well-", "known"]);
        // The dash of a speaker's line, and one before a number, stay with what follows.
        let points = |t: &str| {
            let c: Vec<char> = t.chars().collect();
            break_points(&c, 0, c.len(), &vec![false; c.len() + 1], &vec![false; c.len()], &[])
        };
        assert_eq!(points("-Hola"), Vec::<usize>::new());
        assert_eq!(points("- Hola"), [2]);
        assert_eq!(points("a -5"), [2]);
        assert_eq!(points("one\u{2014}two"), [4]);
    }

    #[test]
    fn text_without_spaces_breaks_between_clusters() {
        // Thai: vowel signs and tone marks stay with their consonant.
        let text = "ฉันไม่รู้ว่าจะพูดอะไรกับคุณดีที่นี่";
        let lines = wrapped(text, 120.0);
        assert!(lines.len() > 2, "{lines:?}");
        assert_eq!(lines.concat(), text);
        let clusters: Vec<&str> = text.graphemes(true).collect();
        assert_eq!(lines.iter().flat_map(|l| l.graphemes(true)).collect::<Vec<_>>(), clusters);
        // A long address fits, the words around it stay whole.
        let lines = wrapped("see https://example.org/a/very/long/path/indeed now", 100.0);
        let laid = layout_event(
            &EventInput { text: "see https://example.org/a/very/long/path/indeed now", ..Default::default() },
            &LayoutParams { furigana: false, ..params(100.0) },
            &mut FixedMeasure,
            0,
        );
        assert!(laid.width <= 100.0, "{} {lines:?}", laid.width);
        assert!(lines[0].starts_with("see "), "{lines:?}");
    }

    #[test]
    fn right_to_left_runs_are_mirrored() {
        // Two styles in one Hebrew line: the first run is on the right.
        let text = "אבג דהו";
        let colors = [(0..6, Rgba { r: 255, g: 0, b: 0, a: 255 })];
        let l = layout_event(&EventInput { text, colors: &colors, ..Default::default() }, &LayoutParams { furigana: false, ..params(500.0) }, &mut FixedMeasure, 0);
        assert_eq!(l.runs.len(), 2);
        assert!(l.runs[0].x > l.runs[1].x);
        assert_eq!(l.runs[1].x, 0.0);
        assert!(l.runs.iter().all(|r| r.text.starts_with('\u{200f}')));
        assert!(!rtl_paragraph(&['1', ' ', 'a', 'א']) && rtl_paragraph(&['1', ' ', 'א', 'a']));
    }

    /// 猫が魚を食べた with meanings: 10 px text, 5 px meanings (2.5 px a letter).
    fn glossed(words: &[(&str, Option<&str>)], max: f32) -> (Laid, Laid) {
        let text: String = words.iter().map(|w| w.0).collect();
        let mut at = 0;
        let tokens: Vec<Token> = words
            .iter()
            .map(|(w, _)| {
                at += w.len();
                Token { text_range: at - w.len()..at, surface: (*w).into(), ..Default::default() }
            })
            .collect();
        let glosses: Vec<Option<String>> = words.iter().map(|w| w.1.map(str::to_owned)).collect();
        let input = EventInput { text: &text, tokens: &tokens, glosses: &glosses, ..Default::default() };
        let p = LayoutParams { gloss: Some(0.5), ..params(max) };
        (layout_event(&input, &p, &mut FixedMeasure, 0), layout_event(&input, &LayoutParams { gloss: None, ..p.clone() }, &mut FixedMeasure, 0))
    }

    fn glosses(l: &Laid) -> Vec<&Run> {
        l.runs.iter().filter(|r| r.kind == RunKind::Gloss).collect()
    }

    fn no_overlap(l: &Laid) {
        let g = glosses(l);
        for p in g.windows(2).filter(|p| p[0].y == p[1].y) {
            assert!(p[0].x + p[0].w + 3.5 - 0.1 <= p[1].x, "{} | {}", p[0].text, p[1].text);
        }
    }

    #[test]
    fn meanings_are_centred_in_their_own_band() {
        let (l, plain) = glossed(&[("猫", Some("cat")), ("が", None), ("魚", Some("fish")), ("を", None), ("食べた", Some("eat"))], 500.0);
        let g = glosses(&l);
        assert_eq!(g.iter().map(|r| r.text.as_str()).collect::<Vec<_>>(), ["cat", "fish", "eat"]);
        // Nothing had to move: the words are where they are without meanings.
        assert_eq!(l.width, plain.width);
        let base = l.runs.iter().find(|r| r.text == "魚").unwrap();
        assert!((g[1].x + g[1].w / 2.0 - (base.x + base.w / 2.0)).abs() < 0.01);
        // ruby 5 + base 10 + band 6.25, and the meaning ends with the band.
        assert_eq!(l.height, 21.25);
        assert_eq!(plain.height, 15.0);
        assert_eq!(g[0].y + g[0].h, 21.25);
        no_overlap(&l);
        // The word's box includes the band.
        assert_eq!(l.tokens[0].rect.h, 21.25);
        // The band is there for a line without meanings too.
        let (l, _) = glossed(&[("猫", None)], 500.0);
        assert_eq!(l.height, 21.25);
        assert!(glosses(&l).is_empty());
    }

    #[test]
    fn meanings_make_room_then_shorten() {
        // 猫魚: "cat" and "goldfish" (20 px) under 10 px words: the words move apart.
        let (l, plain) = glossed(&[("猫", Some("animal")), ("魚", Some("goldfish"))], 500.0);
        assert!(l.width > plain.width && l.width <= plain.width + 8.0 + 0.01, "{}", l.width);
        no_overlap(&l);
        // No free width: nothing moves, the longer one is shortened.
        let (l, plain) = glossed(&[("猫猫", Some("animal")), ("魚魚", Some("goldfish"))], 40.0);
        assert_eq!(l.width, plain.width);
        no_overlap(&l);
        let g = glosses(&l);
        assert_eq!(g.len(), 2, "{g:?}");
        assert!(g[1].text.ends_with('…'), "{}", g[1].text);
        // Nothing with four letters fits: dropped, not squeezed.
        let (l, _) = glossed(&[("猫", Some("animal")), ("魚", Some("goldfish")), ("犬", Some("puppy"))], 30.0);
        no_overlap(&l);
        assert!(glosses(&l).len() < 3);
        for g in glosses(&l) {
            assert!(g.text.trim_end_matches('…').chars().count() >= 4);
        }
    }

    #[test]
    fn meanings_never_change_the_line_count() {
        let words = [("今日は", Some("today")), ("学校", Some("school")), ("へ", None), ("行く", Some("go")), ("前に", Some("before")), ("朝食", Some("breakfast")), ("を", None), ("食べる", Some("eat"))];
        for max in [30.0, 45.0, 60.0, 75.0, 100.0, 130.0, 180.0, 400.0] {
            let (l, plain) = glossed(&words, max);
            assert_eq!(line_texts(&l), line_texts(&plain), "{max}");
            assert!(l.width <= max.max(plain.width) + 0.01);
            no_overlap(&l);
            for g in glosses(&l) {
                assert!(g.x >= -(max - l.width).max(0.0) / 2.0 - l.width && g.w <= max);
            }
        }
    }

    #[test]
    fn meanings_need_a_large_enough_window() {
        assert_eq!(gloss_ratio(40.0, 1.0), Some(0.36));
        // At least 13 px …
        assert_eq!(gloss_ratio(30.0, 1.0), Some(13.0 / 30.0));
        // … and none when that is over half the text.
        assert_eq!(gloss_ratio(25.0, 1.0), None);
        assert_eq!(gloss_ratio(40.0, 2.0), None);
        assert_eq!(gloss_ratio(0.0, 1.0), None);
    }

    #[test]
    fn shortened_meanings_end_at_a_word() {
        let m = &mut FixedMeasure;
        // 5 px: letters 2.5, a space 1.5, … 5.
        assert_eq!(shorten_gloss("take care of", 27.0, 5.0, m).unwrap().0, "take care…");
        assert_eq!(shorten_gloss("take care of", 22.0, 5.0, m).unwrap().0, "take…");
        assert_eq!(shorten_gloss("breakfast", 20.0, 5.0, m).unwrap().0, "breakf…");
        assert_eq!(shorten_gloss("breakfast", 14.0, 5.0, m), None);
    }
}
