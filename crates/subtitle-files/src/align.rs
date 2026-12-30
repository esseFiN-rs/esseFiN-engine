//! How far the lines of a subtitle file are off, from the places where somebody speaks.
//!
//! A shift is right when the voices lie under the lines and the pauses beside them. The search is
//! plain arithmetic over running totals. The price for a cut is an idea known from other tools;
//! this code is written from the design (2026-12-26-subtitle-sources.md, "Finding the shift").

use crate::voice::VALUES;

/// A line, in seconds.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Span {
    pub start: f64,
    pub end: f64,
}

/// A piece of the video: `voice::voice` of what is heard from the second `from` on.
#[derive(Clone, Debug, PartialEq)]
pub struct Heard {
    pub from: f64,
    pub voice: Vec<f32>,
}

/// The corrected time of a line is its file time × `ratio` + the shift of its part.
#[derive(Clone, Debug, PartialEq)]
pub struct Fit {
    pub ratio: f64,
    /// Where a part begins (file time) and its shift, in seconds; later is positive. The first
    /// part also holds for everything before it.
    pub parts: Vec<(f64, f64)>,
}

impl Fit {
    /// The time in the video of a time in the file.
    pub fn at(&self, file_time: f64) -> f64 {
        file_time * self.ratio + self.shift(file_time)
    }

    /// The offset, when one is enough.
    pub fn single(&self) -> Option<f64> {
        match self.parts.as_slice() {
            [(_, shift)] if self.ratio == 1.0 => Some(*shift),
            _ => None,
        }
    }

    pub(crate) fn shift(&self, file_time: f64) -> f64 {
        let part = self.parts.iter().rev().find(|(from, _)| *from <= file_time).or(self.parts.first());
        part.map_or(0.0, |p| p.1)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Outcome {
    /// Less than 0.12 s off.
    InTime,
    Fit(Fit),
    /// No clear answer: nothing is to be moved.
    Unsure,
    /// The pieces do not agree, or one of them speaks against the others: `by_all` is next.
    ListenToAll,
}

/// Fewer lines than this say too little in a few pieces.
pub const ENOUGH_LINES: usize = 40;

const RATE: f64 = VALUES as f64;
/// A long line stays on the screen after the last word.
const LONGEST: f64 = 4.0;
/// The part of a pause that counts.
const PAUSE: f64 = 2.0;
/// Shifts tried, in frames: ±60 s with pieces, ±900 s with everything.
const NEAR: i64 = 60 * VALUES as i64;
const FAR: i64 = 900 * VALUES as i64;
/// How close a piece's own best shift is to the common one.
const AGREES: i64 = 15;
/// What a cut costs, in seconds of voice.
const CUT: f64 = 12.0;
const MOST_PARTS: usize = 8;
const LEAST_LINES: usize = 8;
const LEAST_CHANGE: f64 = 0.3;
/// The second-best place of a part must be worth less than this much of the best.
const FIRM: f64 = 0.9;
/// Smaller than this nobody notices.
const IN_TIME: f64 = 0.12;
/// Another speed must fit this much better than none.
const CLEARLY: f64 = 1.05;
const MOST_LINES: usize = 5_000;
/// With this many lines the quality counts for 0.7 of what it is.
const FEW: f64 = 60.0;
/// A cut lets lines find a place by chance as well: it takes away this many for the quality.
const CUT_LINES: f64 = 12.0;

/// Film (23.976), true 24 and PAL (25) pictures a second, from one to the other.
const RATIOS: [f64; 7] = {
    let film = 24_000.0 / 1_001.0;
    [1.0, 24.0 / film, film / 24.0, 25.0 / 24.0, 24.0 / 25.0, 25.0 / film, film / 25.0]
};

/// Whether somebody says the line: not `♪〜`, not only `（ドアの音）` or `[door slams]`. Tags may
/// still be in the text.
pub fn is_spoken(text: &str) -> bool {
    let mut depth = 0usize;
    text.chars().any(|c| {
        match c {
            '(' | '[' | '（' | '［' | '【' | '<' | '{' => depth += 1,
            ')' | ']' | '）' | '］' | '】' | '>' | '}' => depth = depth.saturating_sub(1),
            _ => {}
        }
        depth == 0 && c.is_alphanumeric()
    })
}

/// Where eight pieces of 60 s begin in a video of this length; none when it is so short that all
/// of it is the better choice. The last ten seconds are left alone.
pub fn pieces(duration: f64) -> Vec<f64> {
    let (count, len) = (8.0, 60.0);
    let room = (duration - 10.0) / count;
    if room.is_nan() || room < len * 1.25 {
        return Vec::new();
    }
    (0..8).map(|i| i as f64 * room + (room - len) / 2.0).collect()
}

/// The lines of another track as if somebody spoke through each, for `by_all`.
pub fn from_lines(lines: &[Span]) -> Heard {
    let lines = said(&tidy(lines));
    let len = lines.last().map_or(0, |l| frame(l.end).max(0) as usize);
    let mut voice = vec![0.0; len];
    for l in &lines {
        voice[frame(l.start) as usize..frame(l.end) as usize].fill(1.0);
    }
    Heard { from: 0.0, voice }
}

fn frame(secs: f64) -> i64 {
    (secs * RATE).round() as i64
}

/// A line, and what of it counts as said.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Line {
    /// No longer than `LONGEST`.
    said: Span,
    /// When it leaves the screen: the pause begins here. The rest of a long line is often sung or
    /// spoken, so it is no pause.
    gone: f64,
}

fn said(lines: &[Line]) -> Vec<Span> {
    lines.iter().map(|l| l.said).collect()
}

/// In order and one at a time.
fn tidy(lines: &[Span]) -> Vec<Line> {
    let good = |l: &&Span| l.start.is_finite() && l.end.is_finite() && l.start >= 0.0 && l.end - l.start >= 0.1 && l.start < 86_400.0;
    let line = |l: &Span| Line { said: Span { start: l.start, end: l.end.min(l.start + LONGEST) }, gone: l.end };
    let mut sorted: Vec<Line> = lines.iter().filter(good).map(line).collect();
    sorted.sort_by(|a, b| a.said.start.total_cmp(&b.said.start));
    let mut out: Vec<Line> = Vec::with_capacity(sorted.len());
    for l in sorted {
        match out.last_mut() {
            // Two people at once, or the same line twice.
            Some(last) if l.said.start - last.said.start < 0.3 => {
                last.said.end = last.said.end.max(l.said.end);
                last.gone = last.gone.max(l.gone);
            }
            Some(last) => {
                last.said.end = last.said.end.min(l.said.start);
                last.gone = last.gone.min(l.said.start);
                out.push(l);
            }
            None => out.push(l),
        }
    }
    out
}

/// Running totals of the voice, so that any stretch is one subtraction. Outside of what was heard
/// there is no voice.
struct Totals {
    /// Of `voice - less`.
    sum: Vec<f64>,
    from: f64,
}

impl Totals {
    fn new(h: &Heard, centred: bool) -> Self {
        let less = if centred { mean(&h.voice) } else { 0.0 };
        let mut sum = Vec::with_capacity(h.voice.len() + 1);
        let mut total = 0.0;
        sum.push(0.0);
        for v in &h.voice {
            total += *v as f64 - less;
            sum.push(total);
        }
        Self { sum, from: h.from }
    }

    /// Up to a frame.
    fn to(&self, frame: i64) -> f64 {
        self.sum[frame.clamp(0, self.sum.len() as i64 - 1) as usize]
    }

    fn between(&self, from: i64, to: i64) -> f64 {
        self.to(to) - self.to(from)
    }

    fn frame(&self, secs: f64) -> i64 {
        frame(secs - self.from)
    }
}

fn mean(v: &[f32]) -> f64 {
    if v.is_empty() { 0.0 } else { v.iter().map(|x| *x as f64).sum::<f64>() / v.len() as f64 }
}

/// The best of the scores of `-reach..=reach` in steps, the smallest shift among equals.
fn best(scores: &[f64], reach: i64, step: i64) -> (i64, f64) {
    let mut top = (0i64, f64::MIN);
    for (i, s) in scores.iter().enumerate() {
        let shift = i as i64 * step - reach;
        if *s > top.1 || (*s == top.1 && shift.abs() < top.0.abs()) {
            top = (shift, *s);
        }
    }
    top
}

/// The voice under the lines for each shift. A shift in frames is `-reach..=reach` in steps.
fn scores(lines: &[(i64, i64)], t: &Totals, reach: i64, step: i64) -> Vec<f64> {
    let len = t.sum.len() as i64;
    let near: Vec<_> = lines.iter().filter(|(s, e)| *e + reach > 0 && *s - reach < len).collect();
    (0..=2 * reach / step).map(|i| i * step - reach).map(|d| near.iter().map(|(s, e)| t.between(s + d, e + d)).sum()).collect()
}

fn frames(lines: &[Span], ratio: f64, t: &Totals) -> Vec<(i64, i64)> {
    lines.iter().map(|l| (t.frame(l.start * ratio), t.frame(l.end * ratio))).collect()
}

/// With a few pieces of the audio. `need`: how many of them must have found the same shift by
/// themselves; none of the others may speak against it.
pub fn by_pieces(lines: &[Span], heard: &[Heard], need: usize) -> Outcome {
    let lines = said(&tidy(lines));
    let need = need.max(1);
    if lines.len() < ENOUGH_LINES || heard.len() < need {
        return Outcome::ListenToAll;
    }
    let totals: Vec<Totals> = heard.iter().map(|h| Totals::new(h, true)).collect();
    // Speed, shift, whether the pieces agree on it, and score.
    let tried = RATIOS.map(|ratio| {
        let each: Vec<Vec<f64>> = totals.iter().map(|t| scores(&frames(&lines, ratio, t), t, NEAR, 1)).collect();
        let sum: Vec<f64> = (0..=2 * NEAR as usize).map(|i| each.iter().map(|s| s[i]).sum()).collect();
        let (shift, score) = best(&sum, NEAR, 1);
        let agree = each.iter().map(|s| best(s, NEAR, 1)).filter(|(own, s)| *s > 1.0 && (own - shift).abs() <= AGREES).count();
        (ratio, (shift, agree), score)
    });
    // The best speed of all has to have the pieces behind it, not the best of those that have.
    let Some((ratio, (shift, _))) = pick_speed(tried.into_iter()).filter(|(_, (_, agree))| *agree >= need) else {
        return Outcome::ListenToAll;
    };
    if behind_a_cut(&lines, ratio, shift, &totals) {
        return Outcome::ListenToAll;
    }
    let totals: Vec<Totals> = heard.iter().map(|h| Totals::new(h, false)).collect();
    let shift = shift as f64 / RATE;
    match refine(&lines, ratio, shift, &totals) {
        Some(shift) => finish(ratio, vec![(0.0, shift)]),
        None => Outcome::Unsure,
    }
}

/// Whether a piece speaks for another shift much more than for the common one: the lines around it
/// would be moved wrongly. The pauses count here, or held music at an end would do the same.
fn behind_a_cut(lines: &[Span], ratio: f64, shift: i64, totals: &[Totals]) -> bool {
    let near = (shift - AGREES).max(-NEAR) + NEAR..=(shift + AGREES).min(NEAR) + NEAR;
    let found: Vec<(f64, f64)> = totals
        .iter()
        .map(|t| {
            let said = frames(lines, ratio, t);
            let pauses: Vec<_> = said.iter().zip(said.iter().skip(1)).map(|(a, b)| (a.1, b.0.min(a.1 + (PAUSE * RATE) as i64))).collect();
            let worth: Vec<f64> = scores(&said, t, NEAR, 1).iter().zip(scores(&pauses, t, NEAR, 1)).map(|(a, b)| a - b).collect();
            (near.clone().map(|i| worth[i as usize]).fold(f64::MIN, f64::max), best(&worth, NEAR, 1).1)
        })
        .collect();
    let mut usual: Vec<f64> = found.iter().map(|f| f.0).collect();
    usual.sort_by(f64::total_cmp);
    let usual = usual[usual.len() / 2];
    found.iter().any(|(here, most)| *here < 0.6 * most && *most > 0.35 * usual)
}

/// The best one, but another speed only when it is clearly better than the file's own.
fn pick_speed<T>(tried: impl Iterator<Item = (f64, T, f64)>) -> Option<(f64, T)> {
    let mut top: Option<(f64, T, f64)> = None;
    for t in tried {
        let limit = match &top {
            None => f64::MIN,
            Some((ratio, _, score)) if *ratio == 1.0 => score * CLEARLY,
            Some((_, _, score)) => *score,
        };
        if t.2 > limit {
            top = Some(t);
        }
    }
    top.map(|t| (t.0, t.1))
}

fn finish(ratio: f64, parts: Vec<(f64, f64)>) -> Outcome {
    let fit = Fit { ratio, parts };
    match fit.single() {
        Some(shift) if shift.abs() < IN_TIME => Outcome::InTime,
        _ => Outcome::Fit(fit),
    }
}

/// Voices stop before a line leaves the screen, so the shift found with whole lines is a little
/// early. The beginnings are exact: the shift with the steepest rise of the voice at them. `None`
/// when that is too far away to be the same thing.
fn refine(lines: &[Span], ratio: f64, shift: f64, totals: &[Totals]) -> Option<f64> {
    const WIDTH: i64 = 15;
    let mut rises = [0.0; 41];
    let mut used = 0;
    for (i, l) in lines.iter().enumerate() {
        // Right after another line there is no rise.
        if i > 0 && (l.start - lines[i - 1].end) * ratio < 0.3 {
            continue;
        }
        let at = l.start * ratio + shift;
        for t in totals {
            let f = t.frame(at);
            if f < 20 + WIDTH || f + 20 + WIDTH >= t.sum.len() as i64 {
                continue;
            }
            used += 1;
            for (d, r) in rises.iter_mut().enumerate() {
                let f = f + d as i64 - 20;
                *r += t.between(f, f + WIDTH) - t.between(f - WIDTH, f);
            }
        }
    }
    if used < 5 {
        return Some(shift);
    }
    let (by, rise) = best(&rises, 20, 1);
    if rise <= 0.0 {
        return Some(shift);
    }
    let by = by as f64 / RATE;
    (by.abs() <= 0.3).then(|| ((shift + by) * 1000.0).round() / 1000.0)
}

/// With all of the audio, or the lines of a reference track (`from_lines`). `quality`: how clearly
/// the voices must lie under the lines; the plan has 0.55 by hand and 0.65 without being asked.
pub fn by_all(lines: &[Span], heard: &Heard, quality: f64) -> Outcome {
    let end = heard.from + heard.voice.len() as f64 / RATE;
    let mut lines = tidy(lines);
    // No shift brings these into the video.
    lines.retain(|l| l.said.start < end + 1.1 * FAR as f64 / RATE);
    let level = level(&heard.voice);
    if lines.len() < LEAST_LINES || lines.len() > MOST_LINES || level <= 0.0 {
        return Outcome::Unsure;
    }
    // Cuts are allowed at every speed: a few of them look like a slow drift otherwise.
    let raw = Totals::new(heard, false);
    let on_screen = |ratio: f64| -> Vec<(i64, i64, i64)> {
        let f = |secs: f64| raw.frame(secs * ratio);
        lines.iter().map(|l| (f(l.said.start), f(l.said.end), f(l.gone))).collect()
    };
    let cuts = |ratio: f64, step: i64| with_cuts(&on_screen(ratio), &raw, CUT * RATE * level, step);
    let tried = RATIOS.map(|ratio| (ratio, ratio, cuts(ratio, 5).1));
    let Some((ratio, _)) = pick_speed(tried.into_iter()) else { return Outcome::Unsure };
    let mut placed = cuts(ratio, 1).0;
    if placed.chunk_by(|a, b| a.1 == b.1).count() > MOST_PARTS {
        return Outcome::Unsure;
    }
    settle(&lines, ratio, &mut placed, heard, &raw);
    let parts: Vec<&[(usize, i64)]> = placed.chunk_by(|a, b| a.1 == b.1).collect();
    let spoken = said(&lines);
    let time = |(line, shift): (usize, i64)| spoken[line].start * ratio + shift as f64 / RATE;
    let clean = parts.iter().all(|p| p.len() >= LEAST_LINES)
        && parts.windows(2).all(|w| (w[1][0].1 - w[0][0].1).abs() as f64 / RATE >= LEAST_CHANGE && time(w[0][w[0].len() - 1]) < time(w[1][0]));
    // A few lines find a place by chance, and so do lines between cuts: they count for less.
    let count = (placed.len() as f64 - (parts.len() - 1) as f64 * CUT_LINES).max(0.0);
    if !clean || clarity(&lines, ratio, &placed, heard) * (count / (count + FEW)).sqrt() < quality {
        return Outcome::Unsure;
    }
    let mut out = Vec::new();
    for p in &parts {
        let (first, last) = (p[0].0, p[p.len() - 1].0);
        let Some(shift) = refine(&spoken[first..=last], ratio, p[0].1 as f64 / RATE, std::slice::from_ref(&raw)) else {
            return Outcome::Unsure;
        };
        // Lines that were left out find their part too.
        let from = if first == 0 { 0.0 } else { (spoken[first - 1].start + spoken[first].start) / 2.0 };
        out.push((from, shift));
    }
    finish(ratio, out)
}

/// How strong a voice is in this row: the price of a cut is measured with it.
fn level(voice: &[f32]) -> f64 {
    let mut sorted: Vec<f32> = voice.iter().copied().filter(|v| *v > 0.05).collect();
    if sorted.is_empty() {
        return 0.0;
    }
    let at = sorted.len() / 2;
    *sorted.select_nth_unstable_by(at, f32::total_cmp).1 as f64
}

/// The shift of each line, in frames, when going on with the same one is free and any other costs
/// `price`; and what all of it is worth, cuts paid. A line never comes before the one it follows,
/// so the shift can only fall where the file has a gap of that size. `lines`: begin, end of what is
/// said, and when it leaves the screen. `step`: shifts tried, in frames.
fn with_cuts(lines: &[(i64, i64, i64)], t: &Totals, price: f64, step: i64) -> (Vec<(usize, i64)>, f64) {
    let near = |f: i64| (f + step / 2).div_euclid(step);
    let lines: Vec<(i64, i64, i64)> = lines.iter().map(|l| (near(l.0), near(l.1), near(l.2))).collect();
    let (far, pause) = (FAR / step, PAUSE as i64 * VALUES as i64 / step);
    let width = (2 * far + 1) as usize;
    // The totals with enough on both sides that no shift leaves them.
    let end = lines.last().map_or(0, |l| l.2 + 1) + pause;
    let begin = lines.first().map_or(0, |l| l.0) - far;
    let wide: Vec<f64> = (begin..=end + far).map(|f| t.to(f * step)).collect();
    let row = |f: i64| &wide[(f - far - begin) as usize..][..width];

    let mut score = vec![0.0f64; width];
    // The best score up to each shift.
    let mut top = vec![f64::MIN; width];
    // For the way back, one bit for each line and shift: the shift is new here; the score of the
    // line before was better than that of all smaller shifts.
    let words = width.div_ceil(64);
    let (mut new, mut record) = (vec![0u64; lines.len() * words], vec![0u64; lines.len() * words]);
    let gap = |i: usize| (lines[i].0 - lines[i - 1].0 - 1).max(0);
    for (i, (s, e, gone)) in lines.iter().enumerate() {
        if i > 0 {
            let record = &mut record[i * words..][..words];
            let mut best = f64::MIN;
            for (k, s) in score.iter().enumerate() {
                if *s > best {
                    best = *s;
                    record[k / 64] |= 1 << (k % 64);
                }
                top[k] = best;
            }
            let reach = gap(i) as usize;
            let new = &mut new[i * words..][..words];
            for (block, new) in new.iter_mut().enumerate() {
                let first = block * 64;
                for k in first..(first + 64).min(width) {
                    let change = top[(k + reach).min(width - 1)] - price;
                    if change > score[k] {
                        score[k] = change;
                        *new |= 1 << (k - first);
                    }
                }
            }
        }
        let next = lines.get(i + 1).map_or(i64::MAX, |l| l.0);
        let (a, b) = (row(*s), row(*e));
        let (c, d) = (row(*gone), row(next.min(gone + pause).max(*gone)));
        for ((((score, a), b), c), d) in score.iter_mut().zip(a).zip(b).zip(c).zip(d) {
            *score += b - a - (d - c);
        }
    }
    let (mut k, worth) = score.iter().enumerate().fold((0, f64::MIN), |m, (k, s)| if *s > m.1 { (k, *s) } else { m });
    let mut out = vec![(0, 0); lines.len()];
    let bit = |set: &[u64], i: usize, k: usize| set[i * words + k / 64] >> (k % 64) & 1 == 1;
    for i in (0..lines.len()).rev() {
        out[i] = (i, (k as i64 - far) * step);
        if i > 0 && bit(&new, i, k) {
            k = (k + gap(i) as usize).min(width - 1);
            while k > 0 && !bit(&record, i, k) {
                k -= 1;
            }
        }
    }
    (out, worth)
}

/// Lines without pauses between them fit into any music, for a better score than where they belong.
/// The pauses beside them tell: a part that is half as good with the shift next to it takes that one.
/// Behind a real cut nothing fits with it. And lines beside a part that is in time stay where they
/// are, unless one other place is clearly the best for them (`firm`).
fn settle(lines: &[Line], ratio: f64, placed: &mut [(usize, i64)], heard: &Heard, raw: &Totals) {
    let in_time = (LEAST_CHANGE * RATE) as i64;
    let mut begin = 0;
    while begin < placed.len() {
        let end = begin + placed[begin..].iter().take_while(|p| p.1 == placed[begin].1).count();
        let own = placed[begin].1;
        let beside = [begin.checked_sub(1), Some(end)].into_iter().flatten().filter_map(|i| Some(placed.get(i)?.1));
        let quality = |shift: i64| (shift, clarity(lines, ratio, &placed[begin..end].iter().map(|p| (p.0, shift)).collect::<Vec<_>>(), heard));
        let beside: Vec<(i64, f64)> = beside.map(quality).collect();
        let (least, best) = (quality(own).1 / 2.0, beside.iter().copied().max_by(|a, b| a.1.total_cmp(&b.1)));
        let other = best.filter(|b| b.1 > least).or_else(|| {
            let stay = beside.iter().copied().find(|b| b.0.abs() < in_time)?;
            let few = 2 * (end - begin) < placed.len();
            (few && !firm(&lines[placed[begin].0..=placed[end - 1].0], ratio, own, raw)).then_some(stay)
        });
        if let Some((shift, _)) = other {
            placed[begin..end].iter_mut().for_each(|p| p.1 = shift);
        }
        begin = end;
    }
}

/// Whether no place more than a second away, within a minute, is nearly as good for these lines.
/// Under a song they fit in many places.
fn firm(lines: &[Line], ratio: f64, own: i64, raw: &Totals) -> bool {
    let f = |secs: f64| raw.frame(secs * ratio) + own;
    let pause = (PAUSE * RATE) as i64;
    let worth = |by: i64| -> f64 {
        let one = |(i, l): (usize, &Line)| {
            let gone = f(l.gone);
            let next = lines.get(i + 1).map_or(i64::MAX, |n| f(n.said.start));
            raw.between(f(l.said.start) + by, f(l.said.end) + by) - raw.between(gone + by, next.min(gone + pause).max(gone) + by)
        };
        lines.iter().enumerate().map(one).sum()
    };
    let most = |by: std::ops::RangeInclusive<i64>| by.map(worth).fold(f64::MIN, f64::max);
    let second = RATE as i64;
    most(-NEAR..=-second - 1).max(most(second + 1..=NEAR)) < FIRM * most(-5..=5)
}

/// How well line and voice go together: the voice under the lines less that in the pauses beside
/// them, by the spread of the voice. About 1 for the right file, under 0.5 for another episode.
fn clarity(lines: &[Line], ratio: f64, placed: &[(usize, i64)], heard: &Heard) -> f64 {
    let voice = smooth(&heard.voice);
    // Loud or soft, a voice is a voice.
    let enough = (level(&heard.voice) / 2.0) as f32;
    let voice: Vec<f32> = voice.iter().map(|v| (v / enough).min(1.0)).collect();
    let at = |f: i64| usize::try_from(f).ok().and_then(|f| voice.get(f)).copied().unwrap_or(0.0) as f64;
    let (mut under, mut beside) = (Sums::default(), Sums::default());
    for (n, (line, shift)) in placed.iter().enumerate() {
        let f = |secs: f64| frame(secs * ratio - heard.from) + shift;
        let Line { said, gone } = lines[*line];
        let next = placed.get(n + 1).map_or(i64::MAX, |(l, d)| frame(lines[*l].said.start * ratio - heard.from) + d);
        (f(said.start)..f(said.end)).for_each(|f| under.add(at(f)));
        let gone = f(gone);
        (gone..next.min(gone + (PAUSE * RATE) as i64)).for_each(|f| beside.add(at(f)));
    }
    let all = under.count + beside.count;
    if under.count == 0.0 || beside.count == 0.0 {
        return 0.0;
    }
    let mean = (under.sum + beside.sum) / all;
    let spread = ((under.squares + beside.squares) / all - mean * mean).max(0.0).sqrt();
    if spread < 1e-6 {
        return 0.0;
    }
    (under.sum / under.count - beside.sum / beside.count) / spread
}

#[derive(Default)]
struct Sums {
    count: f64,
    sum: f64,
    squares: f64,
}

impl Sums {
    fn add(&mut self, v: f64) {
        self.count += 1.0;
        self.sum += v;
        self.squares += v * v;
    }
}

/// Over a third of a second: the gaps between syllables are no pauses.
fn smooth(voice: &[f32]) -> Vec<f32> {
    let t = Totals::new(&Heard { from: 0.0, voice: voice.to_vec() }, false);
    (0..voice.len() as i64).map(|f| (t.between(f - 8, f + 9) / 17.0) as f32).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::voice::sounds::*;
    use crate::voice::voice;

    /// A made-up episode of 24 minutes: when somebody speaks, and the lines for it.
    struct Made {
        lines: Vec<Span>,
        heard: Heard,
    }

    const LENGTH: f64 = 1440.0;

    /// Lines at random, a fifth of them without a voice; other voices about every 6 s, music at
    /// both ends, beginnings and ends that are not exact.
    fn made(seed: u64) -> Made {
        let mut d = Dice(seed);
        let mut voice = vec![0.0f32; (LENGTH * RATE) as usize];
        let mut say = |from: f64, to: f64, level: f64| {
            let f = |t: f64| (frame(t).max(0) as usize).min((LENGTH * RATE) as usize);
            voice[f(from)..f(to).max(f(from))].fill(level as f32);
        };
        let mut t = 0.0;
        while t < LENGTH {
            say(t, t + d.between(0.3, 1.5), 1.0);
            t += d.between(3.0, 9.0);
        }
        let mut lines = Vec::new();
        let mut t = 95.0;
        while t < LENGTH - 95.0 {
            let len = d.between(0.8, 4.0);
            lines.push(Span { start: t, end: t + len });
            if d.roll() > 0.2 {
                say(t + d.between(-0.1, 0.1), t + len - d.between(0.0, 0.5), 1.0);
            }
            t += len + if d.roll() < 0.15 { d.between(5.0, 20.0) } else { d.between(0.1, 2.5) };
        }
        say(2.0, 88.0, 0.8);
        say(LENGTH - 88.0, LENGTH - 2.0, 0.8);
        Made { lines, heard: Heard { from: 0.0, voice } }
    }

    fn moved(lines: &[Span], f: impl Fn(f64) -> f64) -> Vec<Span> {
        lines.iter().map(|l| Span { start: f(l.start), end: f(l.end) }).filter(|l| l.start >= 0.0).collect()
    }

    fn listen(h: &Heard) -> Vec<Heard> {
        let cut = |from: f64| Heard { from, voice: h.voice[frame(from) as usize..][..60 * VALUES].to_vec() };
        pieces(h.voice.len() as f64 / RATE).into_iter().map(cut).collect()
    }

    /// The shift, when that is all.
    fn shift(o: &Outcome) -> Option<f64> {
        match o {
            Outcome::Fit(f) => f.single(),
            Outcome::InTime => Some(0.0),
            _ => None,
        }
    }

    fn near(a: f64, b: f64) -> bool {
        (a - b).abs() < 0.06
    }

    /// 60 made-up files. What the pieces do not settle, everything together does.
    #[test]
    fn one_shift() {
        let (mut by_five, mut by_six) = (0, 0);
        for seed in 0..60 {
            let m = made(seed);
            // From one end to the other.
            let by = -60.0 + seed as f64 * 120.0 / 59.0;
            let lines = moved(&m.lines, |t| t - by);
            let heard = listen(&m.heard);
            assert_eq!(heard.len(), 8);
            // Where the music of the opening fills most of a piece, that piece proves nothing.
            let mut open = seed % 6 == 0;
            for (need, count) in [(5, &mut by_five), (6, &mut by_six)] {
                let o = by_pieces(&lines, &heard, need);
                if o == Outcome::ListenToAll {
                    open = true;
                } else {
                    assert!(shift(&o).is_some_and(|s| near(s, by)), "{seed}: {by} {o:?}");
                    *count += 1;
                }
            }
            if open {
                let o = by_all(&lines, &m.heard, 0.65);
                assert!(shift(&o).is_some_and(|s| near(s, by)), "{seed}: {by} {o:?}");
            }
        }
        assert!(by_five >= 25 && by_six >= 25, "{by_five} {by_six}");
    }

    #[test]
    fn already_in_time() {
        let m = made(3);
        for by in [0.0, 0.05] {
            let lines = moved(&m.lines, |t| t + by);
            assert_eq!(by_pieces(&lines, &listen(&m.heard), 5), Outcome::InTime);
            assert_eq!(by_all(&lines, &m.heard, 0.55), Outcome::InTime);
        }
    }

    /// Music louder than the voices, before the first line and after the last. Without `settle` the
    /// lines beside it went 40 to 140 s into it in these files, 9 of 500.
    #[test]
    fn lines_stay_out_of_the_music() {
        for seed in [1136, 1145, 1164, 1221, 1252, 1329, 1445, 1463, 1467] {
            let mut m = made(seed);
            m.heard.voice[90 * VALUES..(LENGTH as usize - 90) * VALUES].iter_mut().for_each(|v| *v *= 0.6);
            let o = by_all(&moved(&m.lines, |t| t - 30.0), &m.heard, 0.55);
            assert!(shift(&o).is_some_and(|s| near(s, 30.0)), "{seed}: {o:?}");
        }
    }

    /// A file in time that has the words of the songs too: long lines with little between them,
    /// and music that goes up and down as it likes. One song of each of these was moved by 3 to 8 s.
    #[test]
    fn a_song_stays_where_it_is() {
        for (seed, one_in) in [(22, 2), (352, 2), (393, 4)] {
            let mut m = made(seed);
            let mut d = Dice(seed + 900);
            m.lines = m.lines.into_iter().skip(one_in - 1).step_by(one_in).collect();
            for from in [5.0, LENGTH - 85.0] {
                let mut t = from - 3.0;
                while t < from + 82.0 {
                    let (len, level) = (d.between(0.3, 3.0), d.between(0.3, 1.0));
                    m.heard.voice[frame(t) as usize..frame(t + len) as usize].fill(level as f32);
                    t += len;
                }
                t = from;
                while t < from + 74.0 {
                    let len = d.between(3.0, 7.0);
                    m.lines.push(Span { start: t, end: t + len });
                    t += len + d.between(0.0, 1.5);
                }
            }
            assert_eq!(by_all(&m.lines, &m.heard, 0.55), Outcome::InTime, "{seed}");
        }
    }

    #[test]
    fn every_speed() {
        let mut by_few = 0;
        for (seed, ratio) in RATIOS.into_iter().enumerate() {
            let m = made(seed as u64);
            let lines = moved(&m.lines, |t| (t - 2.4) / ratio);
            let few = by_pieces(&lines, &listen(&m.heard), 5);
            by_few += (few != Outcome::ListenToAll) as u32;
            for o in [few, by_all(&lines, &m.heard, 0.65)].into_iter().filter(|o| *o != Outcome::ListenToAll) {
                let Outcome::Fit(f) = o else { panic!("{ratio}: {o:?}") };
                assert_eq!((f.ratio, f.parts.len()), (ratio, 1));
                assert!(near(f.parts[0].1, 2.4), "{f:?}");
                assert_eq!(f.single().is_some(), ratio == 1.0);
                assert!(near(f.at(1000.0), 1000.0 * ratio + 2.4));
            }
        }
        assert!(by_few >= 3, "{by_few}");
    }

    /// The file has 31 s that the video does not have, later the video has 19 s that the file
    /// does not have.
    fn with_two_cuts(m: &Made) -> Vec<Span> {
        let shown: Vec<Span> = m.lines.iter().copied().filter(|l| !(995.0..1025.0).contains(&l.start)).collect();
        moved(&shown, |t| t + if t < 500.0 { 0.0 } else if t < 1010.0 { 31.0 } else { 12.0 })
    }

    #[test]
    fn two_cuts() {
        let mut misplaced = Vec::new();
        for seed in 0..40 {
            let m = made(seed);
            let lines = with_two_cuts(&m);
            let o = by_all(&lines, &m.heard, 0.65);
            let Outcome::Fit(f) = &o else { panic!("{seed}: {o:?}") };
            assert!(f.parts.len() == 3 && f.ratio == 1.0 && f.single().is_none(), "{seed}: {f:?}");
            for (part, by) in f.parts.iter().zip([0.0, -31.0, -12.0]) {
                assert!(near(part.1, by), "{seed}: {f:?}");
            }
            let shown = m.lines.iter().filter(|l| !(995.0..1025.0).contains(&l.start));
            misplaced.push(lines.iter().zip(shown).filter(|(l, was)| !near(f.at(l.start), was.start)).count());
        }
        misplaced.sort_unstable();
        // Next to a cut, a line without a voice could be on either side.
        assert!(misplaced[20] <= 1 && misplaced[39] <= 10, "{misplaced:?}");
        // The pieces do not take it for one shift.
        let m = made(1);
        assert_eq!(by_pieces(&with_two_cuts(&m), &listen(&m.heard), 5), Outcome::ListenToAll);
    }

    /// Six or seven pieces agree, and the lines beside the cut would still be moved wrongly.
    #[test]
    fn a_cut_near_an_end_is_not_one_shift() {
        for seed in 100..130 {
            let m = made(seed);
            for at in [330.0, 1100.0] {
                let lines = moved(&m.lines, |t| if t < at { t } else { t + 20.0 });
                for need in [5, 6] {
                    assert_eq!(by_pieces(&lines, &listen(&m.heard), need), Outcome::ListenToAll, "{seed} {at} {need}");
                }
            }
        }
    }

    /// With cuts allowed, a few lines find a place by chance easily.
    #[test]
    fn few_lines_of_another_episode() {
        for seed in 1000..1120 {
            let (m, other) = (made(seed), made(seed + 5000));
            assert_eq!(by_all(&other.lines[10..55], &m.heard, 0.55), Outcome::Unsure, "{seed}");
        }
    }

    #[test]
    fn another_episode_moves_nothing() {
        for seed in 0..40 {
            let (m, other) = (made(seed), made(seed + 500));
            assert_eq!(by_pieces(&other.lines, &listen(&m.heard), 5), Outcome::ListenToAll, "{seed}");
            assert_eq!(by_all(&other.lines, &m.heard, 0.55), Outcome::Unsure, "{seed}");
        }
    }

    #[test]
    fn few_lines() {
        let (mut right, mut wrong) = (0, 0);
        for seed in 0..40 {
            let m = made(seed);
            let some = |lines: &[Span]| moved(&lines[50..80], |t| t - 7.5);
            assert_eq!(by_pieces(&some(&m.lines), &listen(&m.heard), 5), Outcome::ListenToAll);
            let o = by_all(&some(&m.lines), &m.heard, 0.55);
            if o != Outcome::Unsure {
                assert!(shift(&o).is_some_and(|s| near(s, 7.5)), "{seed}: {o:?}");
                right += 1;
            }
            wrong += (by_all(&some(&made(seed + 500).lines), &m.heard, 0.55) != Outcome::Unsure) as u32;
        }
        assert!(right >= 30 && wrong == 0, "{right} {wrong}");
    }

    #[test]
    fn nothing_to_compare() {
        let lines = made(1).lines;
        let row = |v: f32| Heard { from: 0.0, voice: vec![v; 72_000] };
        for h in [row(0.0), row(0.8), Heard { from: 0.0, voice: Vec::new() }] {
            assert_eq!(by_all(&lines, &h, 0.55), Outcome::Unsure);
            assert_eq!(by_pieces(&lines, &vec![h; 8], 5), Outcome::ListenToAll);
        }
        let m = made(1);
        for bad in [&[][..], &lines[..7], &[Span { start: f64::NAN, end: 1.0 }; 50], &[Span { start: 5.0, end: 5.0 }; 50], &[Span { start: 80_000.0, end: 80_001.0 }; 50]] {
            assert_eq!(by_all(bad, &m.heard, 0.55), Outcome::Unsure);
            assert_eq!(by_pieces(bad, &listen(&m.heard), 5), Outcome::ListenToAll);
        }
        assert_eq!(by_pieces(&lines, &[], 5), Outcome::ListenToAll);
        assert_eq!(by_pieces(&lines, &[], 0), Outcome::ListenToAll);
    }

    #[test]
    fn against_another_track() {
        for seed in 0..10 {
            let m = made(seed);
            // The other language says it in other pieces.
            let mut d = Dice(seed + 77);
            let other: Vec<Span> = m.lines.iter().filter(|_| d.roll() > 0.1).map(|l| Span { start: l.start + 0.05, end: l.end + 0.3 }).collect();
            let row = from_lines(&other);
            let o = by_all(&moved(&m.lines, |t| t + 62.0), &row, 0.65);
            assert!(shift(&o).is_some_and(|s| (s + 62.0).abs() < 0.12), "{seed}: {o:?}");
            assert_eq!(by_all(&made(seed + 500).lines, &row, 0.55), Outcome::Unsure);
        }
    }

    /// From sound to shift.
    #[test]
    fn made_up_sound() {
        let mut d = Dice(5);
        let mut sound = noise(900.0, 0.003, &mut d);
        music(&mut sound, 0.0, 90.0, 0.2);
        music(&mut sound, 400.0, 600.0, 0.03);
        let (mut lines, mut t) = (Vec::new(), 95.0);
        while t < 880.0 {
            let end = t + d.between(0.8, 4.0);
            speak(&mut sound, t, end, &mut d);
            lines.push(Span { start: t - 2.4, end: end - 2.1 });
            t = end + d.between(0.2, 4.0);
        }
        let heard = |from: f64, len: f64| Heard { from, voice: voice(&sound[(from * 8000.0) as usize..][..(len * 8000.0) as usize]) };
        let parts: Vec<Heard> = pieces(900.0).into_iter().map(|p| heard(p, 60.0)).collect();
        assert_eq!(parts.len(), 8);
        for o in [by_pieces(&lines, &parts, 6), by_all(&lines, &heard(0.0, 900.0), 0.65)] {
            assert!(shift(&o).is_some_and(|s| near(s, 2.4)), "{o:?}");
        }
    }

    #[test]
    fn where_to_listen() {
        assert!(pieces(600.0).is_empty() && pieces(0.0).is_empty() && pieces(f64::NAN).is_empty());
        for len in [610.0, 1440.0, 9000.0] {
            let p = pieces(len);
            assert!(p.len() == 8 && p[0] >= 0.0 && p[7] + 60.0 <= len - 10.0 && p.windows(2).all(|w| w[1] >= w[0] + 60.0), "{len}: {p:?}");
        }
    }

    #[test]
    fn spoken_lines() {
        for yes in ["はい", "（太郎）おはよう", "<i>Hello</i>", "{\\an8}行こう", "≪誰だ？", "《まさか…》", "♪ La la", "42"] {
            assert!(is_spoken(yes), "{yes}");
        }
        for no in ["", "♪〜", "（ドアの音）", "[door slams]", "<i>♪</i>", "…", "（笑い声）\n[music]"] {
            assert!(!is_spoken(no), "{no}");
        }
    }

    #[test]
    fn lines_are_tidied() {
        let s = |start, end| Span { start, end };
        let lines = tidy(&[s(10.0, 20.0), s(1.0, 3.0), s(2.0, 4.0), s(1.1, 2.0), s(5.0, 5.0)]);
        assert_eq!(said(&lines), [s(1.0, 2.0), s(2.0, 4.0), s(10.0, 14.0)]);
        assert_eq!(lines.iter().map(|l| l.gone).collect::<Vec<_>>(), [2.0, 4.0, 20.0]);
        let fit = Fit { ratio: 1.0, parts: vec![(0.0, 1.0), (10.0, 3.0)] };
        assert_eq!((fit.at(-1.0), fit.at(9.0), fit.at(10.0), fit.single()), (0.0, 10.0, 13.0, None));
        assert_eq!(Fit { ratio: 1.0, parts: Vec::new() }.at(2.0), 2.0);
    }
}
