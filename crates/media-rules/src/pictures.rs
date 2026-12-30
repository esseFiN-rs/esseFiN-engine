//! Picture subtitles that are read as text (`2026-12-26-study.md`, C3 to C7): which picture is read
//! next, which text belongs to the picture on screen, and when the pictures are better left alone.

use serde::{Deserialize, Serialize};

/// Two pictures with the same text and no more than this between them are one line.
const JOIN_MS: u64 = 200;
/// The times of the file and those of the player may differ by this.
const SAME_MS: u64 = 100;
/// A track that is shifted by more than this is not the track that plays.
const MOST_SHIFT_MS: i64 = 5000;
/// For a line whose end the file does not say.
const LONGEST_MS: u64 = 5000;
/// So many sure lines without any kana: another language.
const FOREIGN: usize = 20;
/// So many lines say how good the rest will be.
const ENOUGH: usize = 100;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Read {
    pub text: String,
    pub sure: bool,
}

/// A picture of the track, by time.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Line {
    pub start_ms: u64,
    pub end_ms: Option<u64>,
    /// In the lower part of the picture, where dialogue stands ([`is_low`]).
    pub low: bool,
    /// None: not read yet.
    pub read: Option<Read>,
}

/// What a picture says.
#[derive(Clone, Debug, PartialEq)]
pub struct Text {
    pub start_ms: u64,
    pub end_ms: u64,
    pub text: String,
    pub sure: bool,
    /// The app may draw it in place of the picture.
    pub draw: bool,
}

/// `y`: where the picture begins; above the lower 40 % it is a sign or a second speaker.
pub fn is_low(y: u32, screen_height: u32) -> bool {
    u64::from(y) * 10 >= u64::from(screen_height) * 6
}

fn end(lines: &[Line], i: usize) -> u64 {
    let l = &lines[i];
    let next = lines.get(i + 1).map_or(u64::MAX, |n| n.start_ms.max(l.start_ms));
    l.end_ms.unwrap_or_else(|| next.min(l.start_ms + LONGEST_MS))
}

/// The picture to read now: from the playhead to the end, then what is before it.
pub fn next(lines: &[Line], playhead_ms: u64) -> Option<usize> {
    let open = |i: &usize| lines[*i].read.is_none();
    let from = lines.partition_point(|l| l.start_ms + LONGEST_MS < playhead_ms);
    (from..lines.len()).filter(open).find(|i| end(lines, *i) > playhead_ms).or_else(|| (0..lines.len()).find(open))
}

/// The neighbours that are one line with `i`: a fading or a moving set repeats its text.
fn group(lines: &[Line], i: usize) -> std::ops::Range<usize> {
    let text = |i: usize| lines[i].read.as_ref().map(|r| r.text.as_str()).filter(|t| !t.is_empty());
    let joined = |a: usize| text(a).is_some() && text(a) == text(a + 1) && lines[a + 1].start_ms <= end(lines, a) + JOIN_MS;
    let (mut from, mut to) = (i, i + 1);
    while from > 0 && joined(from - 1) {
        from -= 1;
    }
    while to < lines.len() && joined(to - 1) {
        to += 1;
    }
    from..to
}

/// What the picture `i` says; None: it is not read yet, or nothing could be read.
pub fn text(lines: &[Line], i: usize) -> Option<Text> {
    let text = lines.get(i)?.read.as_ref()?.text.clone();
    if text.is_empty() {
        return None;
    }
    let all = group(lines, i);
    let part = &lines[all.clone()];
    let sure = part.iter().all(|l| l.read.as_ref().is_some_and(|r| r.sure));
    Some(Text { start_ms: part[0].start_ms, end_ms: end(lines, all.end - 1), text, sure, draw: sure && part.iter().all(|l| l.low) })
}

/// Every line that has a text, each once.
pub fn texts(lines: &[Line]) -> Vec<Text> {
    let mut all = Vec::new();
    let mut i = 0;
    while i < lines.len() {
        all.extend(text(lines, i));
        i = group(lines, i).end;
    }
    all
}

/// The first line that starts after `ms`: whether the app will draw it.
pub fn next_is_drawn(lines: &[Line], ms: u64) -> bool {
    let i = lines.partition_point(|l| l.start_ms <= ms);
    text(lines, i).is_some_and(|t| t.draw)
}

/// Which line the player shows, by the time it says the line starts.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Times {
    /// Player minus file, for the first lines that were shown.
    seen: Vec<(u64, i64)>,
    shift: Option<Shift>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Shift {
    By(i64),
    /// These are not the lines that are shown.
    None,
}

impl Times {
    /// The line that starts at `shown_ms`.
    pub fn line(&mut self, lines: &[Line], shown_ms: u64) -> Option<usize> {
        if self.shift.is_none() {
            self.look(lines, shown_ms);
        }
        let shift = match self.shift {
            Some(Shift::By(by)) => by,
            Some(Shift::None) => return None,
            None => 0,
        };
        let at = shown_ms.checked_add_signed(-shift)?;
        nearest(lines, at).filter(|i| lines[*i].start_ms.abs_diff(at) <= SAME_MS)
    }

    /// The track that was read is not the one that plays.
    pub fn is_wrong(&self) -> bool {
        self.shift == Some(Shift::None)
    }

    fn look(&mut self, lines: &[Line], shown_ms: u64) {
        let Some(i) = nearest(lines, shown_ms) else { return };
        if self.seen.iter().any(|(at, _)| *at == shown_ms) {
            return;
        }
        self.seen.push((shown_ms, shown_ms as i64 - lines[i].start_ms as i64));
        if self.seen.len() < 3 {
            return;
        }
        let mut by: Vec<i64> = self.seen.iter().map(|s| s.1).collect();
        by.sort_unstable();
        let (middle, same) = (by[1], SAME_MS as i64);
        self.shift = Some(if middle.abs() <= same {
            // (One that does not fit is an accident: the file is the right one.)
            Shift::By(0)
        } else if by.iter().all(|b| (b - middle).abs() <= same) && middle.abs() <= MOST_SHIFT_MS {
            Shift::By(middle)
        } else {
            Shift::None
        });
    }
}

fn nearest(lines: &[Line], ms: u64) -> Option<usize> {
    let after = lines.partition_point(|l| l.start_ms < ms);
    let near = |i: &usize| lines[*i].start_ms.abs_diff(ms);
    (after.saturating_sub(1)..lines.len().min(after + 1)).min_by_key(near)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Verdict {
    Fine,
    /// The tag says Japanese, the text does not.
    NotJapanese,
    /// More than 40 % of the lines are unsure.
    ManyUnsure,
}

/// `dvd`: about half of its lines are unsure on the best of discs, and the sure ones are still
/// right, so their number says nothing against them.
pub fn verdict(lines: &[Line], dvd: bool) -> Verdict {
    let kana = |c: char| matches!(c, 'ぁ'..='ゖ' | 'ァ'..='ヺ');
    let read = || lines.iter().filter_map(|l| Some((l.low, l.read.as_ref()?)));
    let sure = || read().filter(|(_, r)| r.sure && !r.text.is_empty());
    if sure().count() >= FOREIGN && !sure().any(|(_, r)| r.text.contains(kana)) {
        return Verdict::NotJapanese;
    }
    let count = read().count();
    let said = read().filter(|(low, _)| *low);
    let (all, unsure) = said.fold((0, 0), |(all, unsure), (_, r)| (all + 1, unsure + usize::from(!r.sure)));
    if !dvd && (count >= ENOUGH || count == lines.len()) && unsure * 100 > all * 40 {
        return Verdict::ManyUnsure;
    }
    Verdict::Fine
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(start_ms: u64, end_ms: u64, text: &str) -> Line {
        let read = (!text.is_empty()).then(|| Read { text: text.trim_end_matches('?').into(), sure: !text.ends_with('?') });
        Line { start_ms, end_ms: Some(end_ms), low: true, read }
    }

    #[test]
    fn reading_goes_on_from_the_playhead_and_then_from_the_start() {
        let mut lines: Vec<Line> = (0..5).map(|i| line(i * 1000, i * 1000 + 800, "")).collect();
        let mut order = Vec::new();
        while let Some(i) = next(&lines, 2500) {
            order.push(i);
            lines[i].read = Some(Read { text: "あ".into(), sure: true });
        }
        // (The line that is up comes first.)
        assert_eq!(order, [2, 3, 4, 0, 1]);
        lines[1].read = None;
        lines[4].read = None;
        assert_eq!((next(&lines, 0), next(&lines, 4100), next(&lines, 99_000)), (Some(1), Some(4), Some(1)));
        assert_eq!(next(&[], 0), None);
        // No end in the file: up to the next line, five seconds at the most.
        let open = [Line { end_ms: None, ..line(0, 0, "") }, Line { end_ms: None, ..line(2000, 0, "") }];
        assert_eq!((next(&open, 1900), next(&open, 2100), next(&open, 6900), next(&open, 7100)), (Some(0), Some(1), Some(1), Some(0)));
    }

    #[test]
    fn a_line_in_several_pictures_is_one() {
        let lines = [line(0, 500, "あ"), line(500, 900, "あ"), line(1100, 1500, "あ"), line(1800, 2000, "あ"), line(2000, 2500, "い?"), line(2500, 3000, "い"), line(3000, 3500, "")];
        let all = texts(&lines);
        assert_eq!(all.iter().map(|t| (t.start_ms, t.end_ms, t.text.as_str(), t.sure)).collect::<Vec<_>>(), [(0, 1500, "あ", true), (1800, 2000, "あ", true), (2000, 3000, "い", false)]);
        // Each picture of a line gives the whole line, so nothing changes in between.
        assert_eq!(text(&lines, 0), text(&lines, 2));
        assert_eq!(text(&lines, 5).unwrap().start_ms, 2000);
        assert_eq!((text(&lines, 6), text(&lines, 7)), (None, None));
    }

    #[test]
    fn only_sure_lines_at_the_bottom_are_drawn() {
        let mut lines = vec![line(0, 500, "あ"), line(1000, 1500, "い?"), line(2000, 2500, "う"), line(3000, 3500, ""), line(4000, 4500, "え")];
        lines[2].low = false;
        let drawn = |lines: &[Line]| (0..5).map(|i| text(lines, i).is_some_and(|t| t.draw)).collect::<Vec<_>>();
        assert_eq!(drawn(&lines), [true, false, false, false, true]);
        // What comes after a moment decides what mpv shows next.
        let next = |ms| next_is_drawn(&lines, ms);
        assert_eq!([next(0), next(1600), next(2600), next(3600), next(4600)], [false, false, false, true, false]);
        assert!(is_low(648, 1080) && !is_low(647, 1080));
        // Text read without anything in it is no line.
        lines[0].read = Some(Read { text: String::new(), sure: false });
        assert_eq!(text(&lines, 0), None);
    }

    #[test]
    fn the_player_s_times() {
        let lines: Vec<Line> = [1000, 4000, 9000, 15_000, 22_000].map(|s| line(s, s + 900, "あ")).into();
        let mut t = Times::default();
        assert_eq!([1000, 4090, 8950, 15_000, 16_000].map(|s| t.line(&lines, s)), [Some(0), Some(1), Some(2), Some(3), None]);
        // All of them 1.4 s late: nothing until that is known, then all.
        let mut t = Times::default();
        assert_eq!([2400, 5400, 10_430, 16_400, 23_400].map(|s| t.line(&lines, s)), [None, None, Some(2), Some(3), Some(4)]);
        // The same line again (a jump back) says nothing new.
        let mut t = Times::default();
        assert_eq!([2400, 2400, 2400].map(|s| t.line(&lines, s)), [None; 3]);
        assert_eq!(t.seen.len(), 1);
        // Another cut of the film.
        let mut t = Times::default();
        [2000, 6000, 13_000].iter().for_each(|s| { t.line(&lines, *s); });
        assert!(t.is_wrong() && t.line(&lines, 1000).is_none());
        // Far off by the same time is another track all the same.
        let mut t = Times::default();
        [40_000, 41_000, 42_000].iter().for_each(|s| { t.line(&lines, *s); });
        assert!(t.is_wrong());
        // One odd line does not spoil two that fit.
        let mut t = Times::default();
        [1000, 6500, 9000].iter().for_each(|s| { t.line(&lines, *s); });
        assert_eq!(t.line(&lines, 15_000), Some(3));
        assert_eq!(Times::default().line(&[], 5), None);
    }

    #[test]
    fn when_the_pictures_stay() {
        let many = |n: usize, text: &str| (0..n as u64).map(|i| line(i * 1000, i * 1000 + 500, text)).collect::<Vec<_>>();
        assert_eq!(verdict(&many(20, "我們走吧"), false), Verdict::NotJapanese);
        assert_eq!(verdict(&many(20, "我們走吧"), true), Verdict::NotJapanese);
        assert_eq!(verdict(&many(19, "我們走吧"), false), Verdict::Fine);
        // One kana is enough; what is unsure says nothing about the language.
        assert_eq!(verdict(&[many(30, "本当"), many(1, "だ")].concat(), false), Verdict::Fine);
        assert_eq!(verdict(&[many(12, "はい"), many(8, "はい?")].concat(), false), Verdict::Fine);
        let bad = [many(11, "はい"), many(9, "はい?")].concat();
        assert_eq!(verdict(&bad, false), Verdict::ManyUnsure);
        assert_eq!(verdict(&bad, true), Verdict::Fine);
        // Not before enough was read.
        let open = [bad.clone(), many(50, "")].concat();
        assert_eq!(verdict(&open, false), Verdict::Fine);
        assert_eq!(verdict(&[many(55, "はい"), many(45, "はい?"), many(9, "")].concat(), false), Verdict::ManyUnsure);
        // Signs are often unsure, and stay pictures anyway.
        let mut signs = bad;
        signs.iter_mut().filter(|l| l.read.as_ref().is_some_and(|r| !r.sure)).for_each(|l| l.low = false);
        assert_eq!(verdict(&signs, false), Verdict::Fine);
        assert_eq!(verdict(&[], false), Verdict::Fine);
    }
}
