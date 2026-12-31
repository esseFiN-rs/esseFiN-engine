//! What shows of a Japanese track that is not drawn by mpv: from the lines mpv names to the runs
//! of text on the screen.

use std::collections::HashMap;
use std::ops::Range;
use std::sync::Arc;

use crate::cues::{self, AssStyle, Cue, DialogueEvent, ScriptInfo, StyleClass, Stripped};
use crate::furigana::{Token, furigana};
use crate::layout::{self, EventInput, LOWER_COLOR, Laid, LayoutParams, Measure};
use crate::normalize::looks_japanese;
use crate::style::{self, AlignX, AlignY, EffStyle, FontMetrics, MpvSubOptions, OsdDims, Rgba};
use crate::tokenize::Analyzer;

/// How a track is written.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Format {
    #[default]
    Plain,
    Ass,
    Vtt,
}

/// A track, with what is known of it from its file.
#[derive(Default)]
pub struct Track {
    format: Format,
    info: ScriptInfo,
    styles: Vec<AssStyle>,
    /// What each style is for, when mpv draws the signs.
    signs: Option<HashMap<String, StyleClass>>,
    file: Option<Vec<Cue>>,
    /// The lines that show, by when they came.
    came: HashMap<String, u64>,
    count: u64,
}

/// One line that is said now.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Line {
    /// Without the readings that were written in it.
    pub text: String,
    pub tokens: Arc<Vec<Token>>,
    italic: Vec<Range<usize>>,
    colors: Vec<(Range<usize>, Rgba)>,
    /// Of an ASS script; the others look as mpv's options say.
    style: Option<AssStyle>,
    /// Left, right and at the edge, where the line has its own: in the measures of the script.
    margins: [i32; 3],
    /// Where it wants to stand, as on a number pad.
    an: Option<i32>,
    /// The first that came stands at the edge.
    order: (u64, i32, usize),
}

/// Which readings show.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Readings {
    #[default]
    All,
    /// Those of the word under the pointer.
    Hover,
    Off,
}

/// Everything that shows now.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Shown {
    pub lines: Vec<Line>,
    /// The line of the second track, under them.
    pub below: String,
    pub readings: Readings,
    /// How large they are beside the text.
    pub size: f32,
    pub options: MpvSubOptions,
    /// Of the ASS script.
    pub info: ScriptInfo,
    /// The picture and the black around it, in mpv's pixels.
    pub osd: Option<OsdDims>,
    /// mpv's `sub-pos`: less than 100 is higher.
    pub pos: f32,
}

/// Lines that stand together, and where.
#[derive(Clone, Debug, PartialEq)]
pub struct Block {
    pub x: f32,
    pub y: f32,
    pub laid: Laid,
    pub style: EffStyle,
}

impl Track {
    pub fn new(format: Format) -> Self {
        Self { format, ..Default::default() }
    }

    /// The head of an ASS script, as mpv has it before the file is here.
    pub fn set_head(&mut self, head: &str) {
        if self.styles.is_empty() {
            let script = cues::parse_ass(head);
            (self.info, self.styles) = (script.info, script.styles);
        }
    }

    pub fn set_file(&mut self, text: &str) {
        self.file = Some(match self.format {
            Format::Plain => cues::parse_srt(text),
            Format::Vtt => cues::parse_vtt(text),
            Format::Ass => {
                let script = cues::parse_ass(text);
                (self.info, self.styles) = (script.info, script.styles);
                script.events
            }
        });
    }

    pub fn info(&self) -> &ScriptInfo {
        &self.info
    }

    /// None: there is no file to tell from.
    pub fn is_japanese(&self) -> Option<bool> {
        self.file.as_ref().map(|cues| looks_japanese(cues.iter().map(|c| c.text.as_str())))
    }

    /// The styles of what is said, when mpv can go on drawing the rest, which are signs. None:
    /// everything is drawn here.
    pub fn spoken_styles(&mut self, ass_override: &str) -> Option<Vec<String>> {
        self.signs = None;
        let classes = cues::classify_styles(&self.styles, self.file.as_deref());
        if classes.values().all(|c| *c == StyleClass::Dialogue) {
            return None;
        }
        let said = |c: &&Cue| cues::class_of(&classes, &c.style) == StyleClass::Dialogue;
        let said: Vec<Stripped> = self.file.iter().flatten().filter(said).map(|c| cues::strip_ass(&c.text, false)).collect();
        if let Some(why) = cues::split_fallback_reason(ass_override, &said.iter().collect::<Vec<_>>(), &classes) {
            log::info!("the signs of these subtitles are not kept: {why}");
            return None;
        }
        let mut spoken: Vec<String> = classes.iter().filter(|(_, c)| **c == StyleClass::Dialogue).map(|(name, _)| name.clone()).collect();
        spoken.sort();
        self.signs = Some(classes);
        Some(spoken)
    }

    /// What mpv's `sub-text/ass-full` says, or with `full` false its `sub-text`.
    pub fn lines(&mut self, now: &str, full: bool, analyzer: Option<&dyn Analyzer>) -> Vec<Line> {
        let events = events(now, full);
        self.came.retain(|key, _| events.iter().any(|(k, _)| k == key));
        let (mut out, mut taken, mut seen) = (Vec::new(), Vec::new(), Vec::new());
        for (index, (key, ev)) in events.into_iter().enumerate() {
            let sign = self.signs.as_ref().is_some_and(|classes| cues::class_of(classes, &ev.style) == StyleClass::Sign);
            // (Some scripts write a line twice, one over the other, for its looks.)
            let twice = (ev.start, ev.end, cues::strip_ass(&ev.text, false).text);
            if sign || full && seen.contains(&twice) {
                continue;
            }
            seen.push(twice);
            let style = (self.format == Format::Ass).then(|| self.style(&ev.style));
            let stripped = self.text_of(&ev, full, style.as_ref(), &mut taken);
            if stripped.text.trim().is_empty() {
                continue;
            }
            let (read, tokens) = furigana(&stripped.text, analyzer);
            let whole = read.text.len();
            let ranges = |r: &Range<usize>| cues::compose_ranges(std::slice::from_ref(r), &read.map, whole);
            let count = &mut self.count;
            let came = *self.came.entry(key).or_insert_with(|| {
                *count += 1;
                *count
            });
            out.push(Line {
                italic: cues::compose_ranges(&stripped.italic, &read.map, whole),
                colors: stripped.colors.iter().flat_map(|(r, c)| ranges(r).into_iter().map(move |r| (r, *c))).collect(),
                text: read.text,
                tokens: Arc::new(tokens),
                style,
                margins: [ev.margin_l, ev.margin_r, ev.margin_v],
                an: stripped.an,
                order: (came, ev.layer, index),
            });
        }
        out
    }

    fn style(&self, name: &str) -> AssStyle {
        let named = self.styles.iter().find(|s| s.name.eq_ignore_ascii_case(name));
        named.or(self.styles.first()).cloned().unwrap_or_default()
    }

    /// (mpv's text of a WebVTT line has lost its readings: the file has them.)
    fn text_of(&self, ev: &DialogueEvent, full: bool, style: Option<&AssStyle>, taken: &mut Vec<usize>) -> Stripped {
        if !full {
            return cues::plain(&ev.text);
        }
        let own = cues::strip_ass(&ev.text, style.is_some_and(|s| s.italic));
        if let (Format::Vtt, Some(file)) = (self.format, &self.file)
            && let Some(i) = cues::matching_cue(file, ev.start, &own.text, taken)
        {
            taken.push(i);
            return cues::plain(&file[i].text);
        }
        own
    }
}

/// With what each is known by while it shows.
fn events(now: &str, full: bool) -> Vec<(String, DialogueEvent)> {
    if full {
        now.lines().filter_map(|l| Some((l.to_owned(), cues::parse_ass_full_line(l)?))).collect()
    } else {
        vec![(now.to_owned(), DialogueEvent { text: now.to_owned(), ..Default::default() })]
    }
}

impl Line {
    fn look(&self, options: &MpvSubOptions, info: &ScriptInfo, osd: &OsdDims) -> EffStyle {
        let Some(style) = &self.style else { return style::plain_style(options, osd) };
        let mut look = style::ass_style(style, info, options, osd);
        let (video, (x, y)) = (osd.video(), info.play_res());
        let (across, down) = (video.w / x as f32, video.h / y as f32);
        let [left, right, edge] = self.margins;
        for (own, scale, margin) in [(left, across, &mut look.margin_l), (right, across, &mut look.margin_r), (edge, down, &mut look.margin_v)] {
            if own != 0 {
                *margin = own as f32 * scale;
            }
        }
        look
    }
}

impl Shown {
    /// Nothing is to be drawn.
    pub fn is_empty(&self) -> bool {
        self.lines.is_empty() && self.below.trim().is_empty()
    }

    /// The text is bold. (That of the first line counts for all.)
    pub fn bold(&self) -> bool {
        self.lines.first().and_then(|l| l.style.as_ref()).map_or(self.options.bold, |s| s.bold)
    }

    fn window(&self, width: f32, height: f32) -> OsdDims {
        let osd = self.osd.unwrap_or(OsdDims { w: width, h: height, ..Default::default() });
        let (x, y) = (width / osd.w.max(1.0), height / osd.h.max(1.0));
        OsdDims { w: width, h: height, ml: osd.ml * x, mr: osd.mr * x, mt: osd.mt * y, mb: osd.mb * y }
    }

    /// Where everything goes in a window of this size.
    pub fn place(&self, width: f32, height: f32, font: &FontMetrics, m: &mut dyn Measure) -> Vec<Block> {
        let osd = self.window(width, height);
        let mut lines: Vec<(&Line, EffStyle)> = self.lines.iter().map(|l| (l, l.look(&self.options, &self.info, &osd))).collect();
        lines.sort_by_key(|(l, _)| l.order);
        let at = |l: &Line, look: &EffStyle| l.an.map_or((look.align_x, look.align_y), style::numpad_align);
        let mut out = Vec::new();
        for top in [false, true] {
            let mine: Vec<_> = lines.iter().filter(|(l, look)| (at(l, look).1 == AlignY::Top) == top).collect();
            let mut laid: Vec<Laid> = Vec::new();
            // The second track's line is the lowest, also when the other one is at the top.
            let below = Some(self.below.trim()).filter(|text| !top && !text.is_empty());
            let look = match mine.first().or(lines.first().as_ref().filter(|_| below.is_some())) {
                Some((_, look)) => look.clone(),
                None if below.is_some() => style::plain_style(&self.options, &osd),
                None => continue,
            };
            let align = mine.first().map_or(look.align_x, |(l, look)| at(l, look).0);
            let params = |look: &EffStyle, align: AlignX| LayoutParams {
                size: style::em_size(look.size, font),
                ruby_ratio: self.size.clamp(0.3, 0.7),
                furigana: self.readings != Readings::Off,
                max_width: layout::width_beside(look.region, look.margin_l, look.margin_r, f32::INFINITY),
                line_height: font.line_height(),
                align,
                wrap_style: look.wrap_style,
                color: look.color,
                ..Default::default()
            };
            if let Some(text) = below {
                laid.push(layout::lower_line(text, &params(&look, align), LOWER_COLOR, m));
            }
            for (l, look) in &mine {
                let input = EventInput { text: &l.text, tokens: &l.tokens, italic: &l.italic, colors: &l.colors, glosses: &[] };
                laid.push(layout::layout_event(&input, &params(look, at(l, look).0), m, l.order.2));
            }
            let laid = layout::stack(laid, !top, align);
            let region = look.region;
            let y = if top {
                region.y + look.margin_v
            } else {
                region.y + layout::bottom_edge(region.h, look.margin_v, self.pos) - laid.height
            };
            let x = layout::block_x(region, look.margin_l, look.margin_r, laid.width, align);
            out.push(Block { x, y: y.clamp(0.0, (height - laid.height).max(0.0)), laid, style: look });
        }
        out
    }
}

/// The text of the lines of a second track.
pub fn plain_text(now: &str, full: bool) -> String {
    let text = |ev: DialogueEvent| if full { cues::strip_ass(&ev.text, false) } else { cues::plain(&ev.text) }.text;
    events(now, full).into_iter().map(|(_, ev)| text(ev)).filter(|t| !t.trim().is_empty()).collect::<Vec<_>>().join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layout::{FixedMeasure, RunKind};
    use crate::tokenize::Morpheme;

    /// Knows 兄貴 only.
    struct Brother;

    impl Analyzer for Brother {
        fn analyze(&self, text: &str) -> Vec<Morpheme> {
            let mut out: Vec<Morpheme> = Vec::new();
            for (at, c) in text.char_indices().filter(|(_, c)| !c.is_whitespace()) {
                let word = &text[at..at + c.len_utf8()];
                if text[at..].starts_with("兄貴") {
                    out.push(Morpheme::simple(at..at + 6, "兄貴", Some("アニキ")));
                } else if out.last().is_none_or(|m| m.range.end <= at) {
                    out.push(Morpheme::simple(at..at + word.len(), word, None));
                }
            }
            out
        }
    }

    /// As mpv writes a line of a text track.
    fn event(text: &str) -> String {
        format!("Dialogue: 0,0:00:01.00,0:00:03.00,Default,,0,0,0,,{text}")
    }

    fn rubies(line: &Line) -> Vec<(&str, &str)> {
        line.tokens.iter().flat_map(|t| &t.ruby).map(|r| (&line.text[r.range.clone()], r.text.as_str())).collect()
    }

    fn shown(lines: Vec<Line>) -> Shown {
        Shown { lines, size: 0.5, pos: 100.0, ..Default::default() }
    }

    /// The font of the tests: as high as its size.
    const FONT: FontMetrics = FontMetrics { units_per_em: 1000.0, win_ascent: 800.0, win_descent: 200.0, ascender: 800.0, descender: -200.0, line_gap: 0.0 };

    #[test]
    fn readings_in_brackets_go_over_their_kanji() {
        let mut t = Track::new(Format::Plain);
        let lines = t.lines(&event(r"（早川(はやかわ) 守(まもる)）\Nうん うちの兄貴だよ"), true, Some(&Brother));
        assert_eq!(lines.len(), 1);
        assert_eq!(lines[0].text, "（早川 守）\nうん うちの兄貴だよ");
        assert_eq!(rubies(&lines[0]), [("早川", "はやかわ"), ("守", "まもる"), ("兄貴", "あにき")]);
        // An old mpv has the text alone.
        let old = t.lines("（早川(はやかわ) 守(まもる)）\nうん うちの兄貴だよ", false, Some(&Brother));
        assert_eq!((&old[0].text, rubies(&old[0])), (&lines[0].text, rubies(&lines[0])));
    }

    #[test]
    fn without_a_dictionary_only_written_readings_show() {
        let mut t = Track::new(Format::Plain);
        let now = event("守(まもる)の兄貴");
        assert_eq!(rubies(&t.lines(&now, true, None)[0]), [("守", "まもる")]);
        // It is there now.
        assert_eq!(rubies(&t.lines(&now, true, Some(&Brother))[0]), [("守", "まもる"), ("兄貴", "あにき")]);
    }

    #[test]
    fn a_line_stands_where_mpv_would_draw_it() {
        let mut t = Track::new(Format::Plain);
        let s = shown(t.lines(&event("兄貴"), true, Some(&Brother)));
        let blocks = s.place(1280.0, 720.0, &FONT, &mut FixedMeasure);
        let [b] = &blocks[..] else { panic!("{blocks:?}") };
        // 55 high as mpv has it, with half of that for the readings, 22 over the edge.
        assert_eq!((b.laid.height, b.y + b.laid.height), (82.5, 698.0));
        assert_eq!(b.x + b.laid.width / 2.0, 640.0);
        let of = |kind| b.laid.runs.iter().filter(|r| r.kind == kind).map(|r| (r.text.as_str(), r.size)).collect::<Vec<_>>();
        assert_eq!((of(RunKind::Base), of(RunKind::Ruby)), (vec![("兄貴", 55.0)], vec![("あにき", 27.5)]));
        // Controls push it up, as they do with mpv's own lines.
        let up = Shown { pos: 83.1, ..s.clone() }.place(1280.0, 720.0, &FONT, &mut FixedMeasure);
        assert!((up[0].y + up[0].laid.height - 580.0).abs() < 1.0, "{}", up[0].y);
        // Without readings there is no room for them.
        let none = Shown { readings: Readings::Off, ..s }.place(1280.0, 720.0, &FONT, &mut FixedMeasure);
        assert_eq!(none[0].laid.height, 55.0);
        assert!(none[0].laid.runs.iter().all(|r| r.kind == RunKind::Base));
    }

    #[test]
    fn the_second_track_stands_below() {
        let mut t = Track::new(Format::Plain);
        let s = Shown { below: "What a brother".into(), ..shown(t.lines(&event("兄貴"), true, Some(&Brother))) };
        let blocks = s.place(1280.0, 720.0, &FONT, &mut FixedMeasure);
        let y = |kind| blocks[0].laid.runs.iter().find(|r| r.kind == kind).unwrap().y;
        assert!(y(RunKind::Lower) > y(RunKind::Base), "{blocks:?}");
        assert_eq!(blocks[0].y + blocks[0].laid.height, 698.0);
        // It may be there alone.
        let alone = Shown { lines: Vec::new(), ..s }.place(1280.0, 720.0, &FONT, &mut FixedMeasure);
        assert_eq!(alone[0].laid.runs.len(), 1);
        assert_eq!(shown(Vec::new()).place(1280.0, 720.0, &FONT, &mut FixedMeasure), []);
        assert_eq!(plain_text(&format!("{}\n{}", event(r"{\i1}What a{\i0}\Nbrother"), event("Yes")), true), "What a\nbrother\nYes");
    }

    const SCRIPT: &str = "[Script Info]\nPlayResX: 640\nPlayResY: 360\n\n[V4+ Styles]\n\
        Format: Name, Fontname, Fontsize, PrimaryColour, SecondaryColour, OutlineColour, BackColour, Bold, Italic, Underline, StrikeOut, ScaleX, ScaleY, Spacing, Angle, BorderStyle, Outline, Shadow, Alignment, MarginL, MarginR, MarginV, Encoding\n\
        Style: Default,Arial,30,&H00FFFFFF,&H00FFFFFF,&H00000000,&H00000000,0,0,0,0,100,100,0,0,1,2,0,2,10,10,20,1\n\
        Style: Signs,Arial,30,&H00FFFFFF,&H00FFFFFF,&H00000000,&H00000000,0,0,0,0,100,100,0,0,1,2,0,8,10,10,20,1\n\n[Events]\n\
        Format: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text\n";

    #[test]
    fn signs_stay_with_mpv() {
        let mut t = Track::new(Format::Ass);
        t.set_head(SCRIPT);
        assert_eq!(t.spoken_styles("scale"), Some(vec!["Default".to_owned()]));
        let now = format!("{}\n{}", event("兄貴"), event("看板").replace("Default", "Signs"));
        assert_eq!(t.lines(&now, true, Some(&Brother)).iter().map(|l| l.text.as_str()).collect::<Vec<_>>(), ["兄貴"]);
        // The styles cannot be told to hide: then everything is drawn here.
        assert_eq!(t.spoken_styles("no"), None);
        assert_eq!(t.lines(&now, true, Some(&Brother)).len(), 2);
        // A script without signs is drawn here as a whole.
        let mut all = Track::new(Format::Ass);
        all.set_head(&SCRIPT.replace("Style: Signs", "Style: Other"));
        assert_eq!(all.spoken_styles("scale"), None);
    }

    /// Its measures are those of the script, and of the picture: not of the black bars around it.
    #[test]
    fn a_styled_line_belongs_to_the_picture() {
        let mut t = Track::new(Format::Ass);
        t.set_head(&SCRIPT.replace("Style: Signs", "Style: Other"));
        let osd = OsdDims { w: 2560.0, h: 1600.0, mt: 80.0, mb: 80.0, ..Default::default() };
        let s = Shown { osd: Some(osd), info: t.info().clone(), ..shown(t.lines(&event("兄貴"), true, Some(&Brother))) };
        // The window has half of mpv's pixels.
        let blocks = s.place(1280.0, 800.0, &FONT, &mut FixedMeasure);
        let base = blocks[0].laid.runs.iter().find(|r| r.kind == RunKind::Base).unwrap();
        assert_eq!((base.size, blocks[0].style.outline), (60.0, 4.0));
        assert_eq!(blocks[0].y + blocks[0].laid.height, 800.0 - 40.0 - 40.0);
        // A line for the top stands there.
        let s = Shown { lines: t.lines(&event(r"{\an8}兄貴"), true, Some(&Brother)), ..s };
        assert_eq!(s.place(1280.0, 800.0, &FONT, &mut FixedMeasure)[0].y, 80.0);
    }

    /// mpv leaves out the readings a WebVTT file has. The file is asked for them.
    #[test]
    fn the_file_knows_the_readings_mpv_leaves_out() {
        let mut t = Track::new(Format::Vtt);
        t.set_file("WEBVTT\n\n00:00:01.000 --> 00:00:03.000\n<ruby>早川<rt>はやかわ</rt></ruby>だ\n");
        assert_eq!(rubies(&t.lines(&event("早川だ"), true, None)[0]), [("早川", "はやかわ")]);
        assert_eq!(t.is_japanese(), Some(true));
        let mut t = Track::new(Format::Plain);
        assert_eq!(t.is_japanese(), None);
        t.set_file("1\n00:00:01,000 --> 00:00:03,000\nWhat a brother\n");
        assert_eq!(t.is_japanese(), Some(false));
    }

    /// The line that came first stays where it is when another one comes.
    #[test]
    fn a_line_does_not_jump_when_another_comes() {
        let mut t = Track::new(Format::Plain);
        let (one, two) = (event("一つ"), event("二つ"));
        let first = shown(t.lines(&one, true, None)).place(1280.0, 720.0, &FONT, &mut FixedMeasure);
        // (mpv names the new one first.)
        let both = shown(t.lines(&format!("{two}\n{one}"), true, None)).place(1280.0, 720.0, &FONT, &mut FixedMeasure);
        let y = |blocks: &[Block], text: &str| blocks[0].y + blocks[0].laid.runs.iter().find(|r| r.text == text).unwrap().y;
        assert_eq!(y(&first, "一つ"), y(&both, "一つ"));
        assert!(y(&both, "二つ") < y(&both, "一つ"));
    }
}
