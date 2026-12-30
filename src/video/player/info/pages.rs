//! Every technical value of the playback info: nine pages, shown as the groups of the tab "All
//! data" ([`super::tabs`]) and written into the report. A row without a value is left out.

use jellyfin_api::models::{MediaStream, MediaStreamType, PlayMethod};
use mpv::Node;

use super::format;
use super::graph::{GraphId, Path};
use super::official as stats;
use super::output::{GlContextKind, HdrVerdict, OutputMode};
use super::renderer::{self, GraphicsApi, RenderState, Tone};
use super::snapshot::{self, Snapshot};
use super::source::{PropSource, node_text};

pub type Tr<'a> = &'a dyn Fn(&str) -> String;

/// The pages, in their order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Default)]
pub enum Page {
    #[default]
    Overview,
    Video,
    Audio,
    Graphics,
    Timing,
    Network,
    Jellyfin,
    Mpv,
    System,
}

impl Page {
    pub const ALL: [Page; 9] =
        [Page::Overview, Page::Video, Page::Audio, Page::Graphics, Page::Timing, Page::Network, Page::Jellyfin, Page::Mpv, Page::System];

    pub fn title_key(self) -> &'static str {
        match self {
            Page::Overview => "StatsPageOverview",
            Page::Video => "StatsPageVideo",
            Page::Audio => "StatsPageAudio",
            Page::Graphics => "StatsPageGraphics",
            Page::Timing => "StatsPageTiming",
            Page::Network => "StatsPageNetwork",
            Page::Jellyfin => "StatsPageJellyfin",
            Page::Mpv => "StatsPageMpv",
            Page::System => "StatsPageSystem",
        }
    }
    /// The pages of an item: audio-only items have no video pages (Video, Graphics, Timing).
    pub fn visible(audio_only: bool) -> Vec<Page> {
        Page::ALL.iter().copied().filter(|p| !audio_only || !matches!(p, Page::Video | Page::Graphics | Page::Timing)).collect()
    }
}

/// The gamut chart's source, target and display primaries (display: native output only).
pub fn gamut_triangles(s: &Snapshot) -> [Option<[(f64, f64); 4]>; 3] {
    let p = s.props;
    let display = s
        .renderer
        .output_now
        .as_ref()
        .or(s.renderer.output_at_start.as_ref())
        .map(|o| if o.colorspace.contains("P2020") { "bt.2020" } else { "bt.709" })
        .filter(|_| s.native())
        .and_then(super::graph::primaries_xy);
    [
        p.at_str("video-params", "primaries").and_then(super::graph::primaries_xy),
        p.at_str("video-target-params", "primaries").and_then(super::graph::primaries_xy),
        display,
    ]
}

/// An audio-only item (music, an audio book) or a file without a video output.
pub fn audio_only(s: &Snapshot) -> bool {
    s.app.play.as_ref().is_some_and(|p| p.is_audio) || matches!(s.renderer.state, RenderState::AudioOnly)
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Row {
    pub label: String,
    pub value: String,
    pub tone: Tone,
    pub graph: Option<GraphId>,
    /// Raw mpv vocabulary: monospace.
    pub mono: bool,
    /// Emphasised (a non-default option, a selected track).
    pub strong: bool,
}

/// A line of a comparison: the file, and what is seen or heard. `same`: both are `left`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Pair {
    pub label: String,
    pub left: String,
    pub right: String,
    pub same: bool,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Table {
    pub columns: Vec<String>,
    /// Label, cells (text, tone; dim = unchanged from the stage before).
    pub rows: Vec<(String, Vec<(String, Tone)>)>,
    /// Per row (by index; missing = none): a share 0..1 drawn as a bar under the label (a render
    /// pass's part of the frame).
    pub shares: Vec<f32>,
    /// Per row: its last times as a small graph (empty: none).
    pub sparks: Vec<Path>,
    /// Per row: a tooltip on the label ("" or missing = none): the value of a column folded
    /// away under 520 px ("Decoded: …").
    pub tips: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Section {
    /// Stable id (collapsed state, section-driven polls).
    pub key: &'static str,
    /// The title of a group of sections ("All data").
    pub heading: bool,
    pub name: String,
    /// A comparison in two columns with their titles.
    pub left_title: String,
    pub right_title: String,
    pub pairs: Vec<Pair>,
    pub rows: Vec<Row>,
    pub table: Option<Table>,
    pub graphs: Vec<GraphId>,
    /// The graphs share one card.
    pub one_card: bool,
    pub collapsible: bool,
    pub collapsed: bool,
    /// One empty-state line instead of rows (a source off by design).
    pub empty: String,
    pub note: String,
    /// A "Show / Hide pass graphs" toggle under the table: None = no toggle, Some(on).
    pub graphs_toggle: Option<bool>,
}

impl Section {
    pub fn new(key: &'static str, name: String) -> Self {
        Section { key, name, ..Default::default() }
    }
    fn collapsible(mut self, collapsed: bool) -> Self {
        self.collapsible = true;
        self.collapsed = collapsed;
        self
    }
    /// With its numbers written by `loc`: not those in mpv's own words, which can be copied into its
    /// configuration. A cell of a table can have several lines.
    pub fn localized(&self, loc: &dyn Fn(&str) -> String) -> Self {
        let mut s = self.clone();
        for r in s.rows.iter_mut().filter(|r| !r.mono) {
            r.value = loc(&r.value);
        }
        for p in &mut s.pairs {
            (p.left, p.right) = (loc(&p.left), loc(&p.right));
        }
        if let Some(t) = &mut s.table {
            for (cell, _) in t.rows.iter_mut().flat_map(|r| &mut r.1) {
                *cell = loc(&format::cell_lines(cell));
            }
            t.tips.iter_mut().for_each(|tip| *tip = loc(tip));
        }
        s
    }
    pub fn is_empty(&self) -> bool {
        self.rows.is_empty() && self.pairs.is_empty() && self.table.is_none() && self.graphs.is_empty() && self.empty.is_empty() && self.note.is_empty()
    }
}

/// Row collector with the translator.
struct Rows<'a> {
    tr: Tr<'a>,
    rows: Vec<Row>,
}

impl<'a> Rows<'a> {
    fn new(tr: Tr<'a>) -> Self {
        Rows { tr, rows: Vec::new() }
    }
    fn push(&mut self, key: &str, value: impl Into<String>) -> &mut Row {
        self.push_t(key, value, Tone::Normal)
    }
    fn push_t(&mut self, key: &str, value: impl Into<String>, tone: Tone) -> &mut Row {
        self.rows.push(Row { label: (self.tr)(key), value: value.into(), tone, ..Default::default() });
        self.rows.last_mut().unwrap()
    }
    /// Push when the value is present and not empty.
    fn opt(&mut self, key: &str, value: Option<String>) {
        if let Some(v) = value.filter(|v| !v.trim().is_empty()) {
            self.push(key, v);
        }
    }
    fn opt_mono(&mut self, key: &str, value: Option<String>) {
        if let Some(v) = value.filter(|v| !v.trim().is_empty()) {
            self.push(key, v).mono = true;
        }
    }
    fn raw(&mut self, label: String, value: String) -> &mut Row {
        self.rows.push(Row { label, value, ..Default::default() });
        self.rows.last_mut().unwrap()
    }
}

pub fn tr_args(tr: Tr, key: &str, args: &[&str]) -> String {
    crate::text::format_positional(&tr(key), args)
}

fn join(parts: Vec<String>) -> Option<String> {
    let v: Vec<String> = parts.into_iter().filter(|s| !s.trim().is_empty()).collect();
    (!v.is_empty()).then(|| v.join(" · "))
}

/// An option value as a reader understands it: mpv's sentinels and empty defaults in words
/// ("cscale" empty = the `scale` filter, `video-aspect-override` −2 = no override, an empty
/// `audio-spdif` = no passthrough codecs). Raw values elsewhere.
pub fn option_display(name: &str, v: &str, tr: Tr) -> String {
    let empty = v.is_empty() || v == "\"\"";
    match name {
        "cscale" | "dscale" if empty || v == "0" => tr("StatsValueSameAsScale"),
        "video-aspect-override" => match v {
            "-2" | "-2.0" => tr("StatsValueNoOverride"),
            "-1" | "-1.0" => tr("StatsValueContainerAspect"),
            "0" => tr("StatsValueOff"),
            _ => v.to_string(),
        },
        "target-gamut" if empty => tr("StatsValueSameAsTargetPrim"),
        "audio-spdif" if empty => tr("StatsValueNoPassthrough"),
        _ if empty => tr("StatsValueUnset"),
        _ => v.to_string(),
    }
}

pub fn enum_str<T: serde::Serialize>(v: &T) -> String {
    serde_json::to_value(v).ok().and_then(|v| v.as_str().map(str::to_owned)).unwrap_or_default()
}

/// A codec's common name: `hevc` → "HEVC", `h264` → "H.264"; else the short description.
pub fn codec_name(codec: Option<&str>, desc: Option<&str>) -> Option<String> {
    let known = codec.and_then(|c| {
        Some(match c {
            "hevc" | "h265" => "HEVC",
            "h264" => "H.264",
            "av1" => "AV1",
            "vp9" => "VP9",
            "vp8" => "VP8",
            "mpeg2video" => "MPEG-2",
            "mpeg4" => "MPEG-4",
            "vc1" => "VC-1",
            "aac" => "AAC",
            "ac3" => "AC-3",
            "eac3" => "E-AC-3",
            "truehd" => "TrueHD",
            "dts" => "DTS",
            "flac" => "FLAC",
            "opus" => "Opus",
            "mp3" => "MP3",
            "vorbis" => "Vorbis",
            _ => return None,
        })
    });
    known.map(str::to_owned).or_else(|| desc.map(short_desc).or(codec).map(str::to_uppercase))
}

/// "HEVC (High Efficiency Video Coding)" → "HEVC".
fn short_desc(desc: &str) -> &str {
    desc.split(" (").next().unwrap_or(desc).trim()
}

fn yes_no(tr: Tr, b: bool) -> String {
    tr(if b { "StatsValueYes" } else { "StatsValueNo" })
}

/// The current Jellyfin streams of the play.
pub fn jf_stream(s: &Snapshot, kind: MediaStreamType) -> Option<MediaStream> {
    let play = s.app.play.as_ref()?;
    let streams = play.source.media_streams.as_ref()?;
    match kind {
        MediaStreamType::Video => streams.iter().find(|m| m.r#type == Some(MediaStreamType::Video)).cloned(),
        MediaStreamType::Audio => streams
            .iter()
            .find(|m| m.r#type == Some(MediaStreamType::Audio) && m.index == play.audio_index)
            .or_else(|| streams.iter().find(|m| m.r#type == Some(MediaStreamType::Audio)))
            .cloned(),
        MediaStreamType::Subtitle => {
            let idx = play.subtitle_index.filter(|i| *i >= 0)?;
            streams.iter().find(|m| m.r#type == Some(MediaStreamType::Subtitle) && m.index == Some(idx)).cloned()
        }
        _ => None,
    }
}

fn session_method(s: &Snapshot) -> Option<stats::DisplayPlayMethod> {
    s.app.session.as_ref().and_then(stats::display_play_method)
}

/// Play method as words (the session's when known, else the local decision).
fn method_text(s: &Snapshot, tr: Tr) -> Option<String> {
    use stats::DisplayPlayMethod as M;
    if let Some(m) = session_method(s) {
        return Some(tr(match m {
            M::DirectPlay => "StatsValueDirectPlay",
            M::Remux => "Remuxing",
            M::DirectStream => "StatsValueDirectStream",
            M::Transcode => "StatsValueTranscode",
        }));
    }
    let play = s.app.play.as_ref()?;
    Some(tr(match play.stream.play_method {
        PlayMethod::DirectPlay => "StatsValueDirectPlay",
        PlayMethod::DirectStream => "StatsValueDirectStream",
        PlayMethod::Transcode => "StatsValueTranscode",
        _ => "StatsValueDirectPlay",
    }))
}

pub fn is_transcoding(s: &Snapshot) -> bool {
    matches!(session_method(s), Some(stats::DisplayPlayMethod::Transcode))
        || s.app.play.as_ref().is_some_and(|p| p.stream.play_method == PlayMethod::Transcode)
}

/// Whether the audio output is S/PDIF passthrough.
pub fn passthrough(src: &dyn PropSource) -> bool {
    src.at_str("audio-out-params", "format").is_some_and(|f| f.starts_with("spdif-"))
}

/// The Jellyfin / app player name and play method (the web client's row "Player").
fn player_value(s: &Snapshot, tr: Tr) -> Option<String> {
    let play = s.app.play.as_ref()?;
    let session = s.app.session.clone().unwrap_or_default();
    let cats = stats::build(
        &stats::StatsInput {
            player_name: if play.is_audio { "MPV Audio Player" } else { "MPV Video Player" },
            url: &play.stream.url,
            is_video: play.is_video,
            session: &session,
            source: &play.source,
            audio_index: play.audio_index,
        },
        tr,
    );
    let v = cats.first()?.rows.first()?.1.clone();
    let tidy = v.split_whitespace().collect::<Vec<_>>().join(" ");
    Some(tidy.replace(" ()", ""))
}

// ------------------------------------------------------------------------------------ Overview

/// Decoder row: "HEVC Main 10 · d3d11va (zero-copy)".
fn decoder_value(s: &Snapshot, tr: Tr) -> Option<(String, Tone)> {
    let p = s.props;
    let name = codec_name(p.at_str("current-tracks/video", "codec"), p.at_str("current-tracks/video", "codec-desc"))?;
    let codec = match p.at_str("current-tracks/video", "codec-profile") {
        Some(prof) => format!("{name} {prof}"),
        None => name,
    };
    let current = p.str("hwdec-current").unwrap_or("no");
    let requested = p.option("hwdec").unwrap_or_default();
    let mut tone = Tone::Normal;
    let hw = if current == "no" || current.is_empty() {
        if !requested.is_empty() && requested != "no" {
            tone = Tone::Warn;
        }
        let threads = p.option("vd-lavc-threads").and_then(|t| t.parse::<i64>().ok()).unwrap_or(0);
        tr_args(tr, "StatsValueSoftwareThreads", &[&format::threads(threads)])
    } else if current.ends_with("-copy") {
        format!("{current} ({})", tr("StatsValueCopyBack"))
    } else {
        format!("{current} ({})", tr("StatsValueZeroCopy"))
    };
    if p.i64("decoder-frame-drop-count").unwrap_or(0) > 0 && tone == Tone::Normal {
        tone = Tone::Normal;
    }
    Some((format!("{codec} · {hw}"), tone))
}

/// Video row: "3840×2160 · 23.976 fps · 10-bit · HDR10".
fn video_value(s: &Snapshot) -> Option<String> {
    let p = s.props;
    let w = p.at_i64("video-params", "w")?;
    let h = p.at_i64("video-params", "h")?;
    let fps = p.f64("estimated-vf-fps").or_else(|| p.f64("container-fps"));
    let fmt = p.at_str("video-params", "hw-pixelformat").or(p.at_str("video-params", "pixelformat"));
    let bits = fmt.and_then(format::pixel_format_bits).map(|b| format!("{b}-bit"));
    let hdr = renderer::source_hdr(p).map(str::to_owned);
    join(vec![
        format::resolution(w, h),
        fps.map(|f| format!("{} fps", format::fps(f))).unwrap_or_default(),
        bits.unwrap_or_default(),
        hdr.unwrap_or_default(),
    ])
}

/// Scale of the video on screen: osd-dimensions video rect width ÷ display width.
pub fn video_scale(src: &dyn PropSource) -> Option<(f64, i64, i64, i64, i64)> {
    let w = src.at_i64("osd-dimensions", "w")?;
    let h = src.at_i64("osd-dimensions", "h")?;
    let ml = src.at_i64("osd-dimensions", "ml").unwrap_or(0);
    let mr = src.at_i64("osd-dimensions", "mr").unwrap_or(0);
    let mt = src.at_i64("osd-dimensions", "mt").unwrap_or(0);
    let mb = src.at_i64("osd-dimensions", "mb").unwrap_or(0);
    let vw = w - ml - mr;
    let vh = h - mt - mb;
    let dw = src.at_i64("video-params", "dw")?.max(1);
    Some((vw as f64 / dw as f64, vw, vh, ml, mt))
}

/// Audio row: "TrueHD 7.1 → passthrough (wasapi, exclusive)".
fn audio_value(s: &Snapshot, tr: Tr) -> Option<String> {
    let p = s.props;
    let name = codec_name(p.at_str("current-tracks/audio", "codec"), p.at_str("current-tracks/audio", "codec-desc"))?;
    let ch = p.at_str("audio-params", "hr-channels").unwrap_or("");
    let src = format!("{name} {ch}").trim().to_string();
    let out_fmt = p.at_str("audio-out-params", "format").unwrap_or("");
    let mut ao = vec![p.str("current-ao").unwrap_or("").to_string()];
    if p.option("audio-exclusive").as_deref() == Some("yes") {
        ao.push(tr("StatsValueExclusive"));
    }
    let ao = ao.into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(", ");
    let out = if out_fmt.starts_with("spdif-") {
        tr("StatsValuePassthrough")
    } else {
        let rate = p.at_i64("audio-out-params", "samplerate").map(|r| format!("{} kHz", format::fixed(r as f64 / 1000.0, if r % 1000 == 0 { 0 } else { 1 })));
        let och = p.at_str("audio-out-params", "hr-channels").unwrap_or("");
        join(vec![rate.unwrap_or_default(), och.to_string(), out_fmt.to_string()]).unwrap_or_default().replace(" · ", " ")
    };
    let mut v = if out.is_empty() { src } else { format!("{src} → {out}") };
    if !ao.is_empty() {
        v = format!("{v} ({ao})");
    }
    Some(v)
}

/// Readahead seconds and the cache fill fraction.
pub fn buffer_values(s: &Snapshot) -> (Option<f64>, Option<f64>) {
    let c = s.cache();
    let ahead = c.and_then(|c| c.readahead());
    let limit = s.props.option("demuxer-max-bytes").and_then(|v| v.parse::<f64>().ok()).filter(|v| *v > 0.0);
    let fill = match (c.and_then(|c| c.fw_bytes), limit) {
        (Some(fw), Some(l)) => Some((fw / l).clamp(0.0, 1.0)),
        _ => None,
    };
    (ahead, fill)
}

/// The rows of the overview.
pub fn overview_rows(s: &Snapshot, tr: Tr) -> Vec<Row> {
    let p = s.props;
    let mut r = Rows::new(tr);
    r.opt("LabelPlayer", player_value(s, tr));
    let (g, tone) = renderer::compact_line(s.renderer, tr);
    r.push_t("StatsGraphics", g, tone);
    if let Some((v, t)) = decoder_value(s, tr) {
        r.push_t("StatsDecoder", v, t);
    }
    r.opt("StatsVideo", video_value(s));
    if let Some(v) = renderer::hdr_verdict(p, s.renderer, tr) {
        let scale = video_scale(p).map(|(f, ..)| format!("×{}", format::fixed(f, 2))).unwrap_or_default();
        let text = join(vec![v.text, scale]).unwrap_or_default();
        r.push_t("StatsOutput", text, v.tone);
    }
    r.opt("StatsAudio", audio_value(s, tr));
    if let Some(m) = method_text(s, tr) {
        let play = s.app.play.as_ref();
        let bitrate = s
            .app
            .session
            .as_ref()
            .and_then(|x| x.transcoding_info.as_ref())
            .and_then(|t| t.bitrate)
            .filter(|_| is_transcoding(s))
            .or_else(|| play.and_then(|p| p.source.bitrate))
            .filter(|b| *b > 0)
            .map(|b| format::bitrate(b as f64));
        let net = s.app.endpoint.map(|e| tr(if e.is_in_network { "StatsValueLocalNetwork" } else { "StatsValueRemoteNetwork" }));
        r.push("StatsStream", join(vec![m, bitrate.unwrap_or_default(), net.unwrap_or_default()]).unwrap_or_default());
    }
    let (ahead, fill) = buffer_values(s);
    if let Some(a) = ahead {
        let playing = p.bool("pause") == Some(false);
        let buffering = p.bool("paused-for-cache") == Some(true);
        let (text, tone) = if buffering {
            let pct = p.i64("cache-buffering-state").unwrap_or(0);
            (tr_args(tr, "StatsValueBuffering", &[&pct.to_string()]), Tone::Warn)
        } else {
            let t = if a < 2.0 && playing && !s.cache().is_some_and(|c| c.eof) { Tone::Bad } else { Tone::Normal };
            (join(vec![format::secs(a), fill.map(|f| format!("{} %", (f * 100.0).round() as i64)).unwrap_or_default()]).unwrap_or_default(), t)
        };
        r.push_t("StatsBuffer", text, tone).graph = Some(GraphId::Buffer);
    }
    if let Some(rate) = s.derived.input_rate {
        let idle = s.cache().is_some_and(|c| c.idle);
        let text = if idle && rate <= 0.0 {
            tr("StatsValueIdleCacheFull")
        } else if s.derived.input_rate_estimated {
            format!("≈ {}", format::bitrate(rate))
        } else {
            format::bitrate(rate)
        };
        let tone = if s.cache().is_some_and(|c| c.underrun) { Tone::Bad } else { Tone::Normal };
        r.push_t("StatsNetwork", text, tone).graph = Some(GraphId::Network);
    }
    if p.node("frame-drop-count").is_some() || p.node("decoder-frame-drop-count").is_some() {
        // Drops and frames played over the same span (the panel may open late in a file).
        let total = p.i64("frame-drop-count").unwrap_or(0) + p.i64("decoder-frame-drop-count").unwrap_or(0);
        let drops = s.derived.drops_window.map(|(v, d)| v + d).unwrap_or(total);
        let played = s.derived.frames_played;
        let fps = p.f64("estimated-vf-fps").or_else(|| p.f64("container-fps")).filter(|f| *f > 0.0);
        let span = fps.map(|f| played as f64 / f).unwrap_or(0.0);
        let pct = if played > 0 { drops as f64 / played as f64 * 100.0 } else { 0.0 };
        let text = tr_args(tr, "StatsValueDroppedIn", &[&format::count(drops), &format::clock(span), &format!("{} %", format::fixed(pct, 2))]);
        let tone = if pct > 0.1 { Tone::Warn } else { Tone::Normal };
        r.push_t("StatsFrames", text, tone).graph = Some(GraphId::Frames);
    }
    if let Some(av) = s.derived.avsync.or_else(|| p.f64("avsync").map(|v| super::series::Summary { mean: v * 1000.0, last: v * 1000.0, ..Default::default() })) {
        let pt = passthrough(p);
        let tone = snapshot::avsync_tone(av.mean, av.sd, pt);
        let mut text = format::ms_signed(av.mean);
        if pt {
            text = format!("{text} ({})", tr("StatsValuePassthroughOffset"));
        }
        r.push_t("StatsAvSync", text, tone).graph = Some(GraphId::AvSync);
    }
    if s.renderer.is_native() && !s.embedded() {
        if let Some(passes) = s.derived.passes.as_ref().filter(|p| !p.fresh.is_empty()) {
            let (_, avg, _) = passes.totals();
            let ms = avg / 1e6;
            let budget = gpu_budget(s);
            let (text, tone) = match budget {
                Some((b, _)) => (format!("{} / {} ms", format::fixed(ms, 1), format::fixed(b, 1)), snapshot::budget_tone(ms, b)),
                None => (format!("{} ms", format::fixed(ms, 2)), Tone::Normal),
            };
            r.push_t("StatsGpu", text, tone).graph = Some(GraphId::Gpu);
        } else if s.derived.passes_unavailable {
            r.push_t("StatsGpu", tr("StatsEmptyNoPasses"), Tone::Dim);
        }
    }
    r.rows
}

/// Frames of the video a second as they are to be shown now: at twice the speed twice as many, but
/// never more than the display has time for.
pub fn shown_fps(p: &dyn PropSource) -> Option<f64> {
    let fps = p.f64("estimated-vf-fps").or_else(|| p.f64("container-fps")).filter(|f| *f > 0.0)?;
    let speed = p.f64("speed").filter(|s| *s > 0.0).unwrap_or(1.0);
    let display = p.f64("display-fps").filter(|d| *d > 0.0 && speed > 1.0).unwrap_or(f64::INFINITY);
    Some((fps * speed).min(display.max(fps)))
}

pub fn gpu_budget(s: &Snapshot) -> Option<(f64, snapshot::BudgetKind)> {
    let p = s.props;
    snapshot::frame_budget(
        p.f64("display-fps"),
        shown_fps(p),
        p.bool("display-sync-active") == Some(true),
        p.option("interpolation").as_deref() == Some("yes"),
    )
}

fn overview(s: &Snapshot, tr: Tr) -> Vec<Section> {
    let mut main = Section::new("overview", String::new());
    main.rows = overview_rows(s, tr);
    let mut graphs = Section::new("overview-graphs", tr("StatsSectionHealth"));
    graphs.graphs = vec![GraphId::Buffer, GraphId::Network, GraphId::Frames, GraphId::AvSync];
    graphs.one_card = true;
    vec![main, graphs]
}

// ------------------------------------------------------------------------------------ Video

/// Build a pipeline table: a cell equal to the cell on its left is dim.
fn pipeline_table(columns: Vec<String>, rows: Vec<(String, Vec<Option<String>>)>) -> Option<Table> {
    let mut out = Vec::new();
    for (label, cells) in rows {
        if cells.iter().all(|c| c.as_deref().is_none_or(str::is_empty)) {
            continue;
        }
        let mut prev: Option<String> = None;
        let mut row = Vec::new();
        for c in cells {
            let text = c.unwrap_or_default();
            let norm = text.to_lowercase();
            let tone = if !text.is_empty() && prev.as_deref() == Some(norm.as_str()) { Tone::Dim } else { Tone::Normal };
            if !text.is_empty() {
                prev = Some(norm);
            }
            row.push((text, tone));
        }
        out.push((label, row));
    }
    (!out.is_empty()).then_some(Table { columns, rows: out, ..Default::default() })
}

/// Under 520 px the video pipeline table shows at most three value columns: with a Filtered
/// column, it takes the Decoded column's place (the dim marks are recomputed for the new
/// neighbours) and each Decoded value becomes a tooltip on its row label ("Decoded: …"), so a
/// row whose only value was decoded (Content light) keeps its fact.
pub fn narrow_tables(sections: &mut [Section], tr: Tr) {
    for s in sections.iter_mut().filter(|s| s.key == "video-pipeline") {
        let Some(t) = s.table.as_mut() else { continue };
        if t.columns.len() < 4 {
            continue;
        }
        let folded = t.columns.remove(1);
        let mut tips = Vec::with_capacity(t.rows.len());
        for (i, (_, cells)) in t.rows.iter_mut().enumerate() {
            let decoded = if cells.len() > 1 { cells.remove(1).0 } else { String::new() };
            let old_tip = t.tips.get(i).cloned().unwrap_or_default();
            tips.push(if decoded.is_empty() { old_tip } else { tr_args(tr, "StatsValueLabelled", &[&folded, &decoded]) });
            let mut prev: Option<String> = None;
            for (text, tone) in cells.iter_mut() {
                let norm = text.to_lowercase();
                *tone = if !text.is_empty() && prev.as_deref() == Some(norm.as_str()) { Tone::Dim } else { Tone::Normal };
                if !text.is_empty() {
                    prev = Some(norm);
                }
            }
        }
        t.tips = tips;
    }
}

fn luma_range(src: &dyn PropSource, node: &str) -> Option<String> {
    let min = src.at_f64(node, "min-luma")?;
    let max = src.at_f64(node, "max-luma")?;
    // The SDR defaults say nothing.
    if (min - 0.203).abs() < 1e-3 && (max - 203.0).abs() < 1e-3 {
        return None;
    }
    Some(format!("{} – {}", format::nits(min), format::nits(max)))
}

fn video(s: &Snapshot, tr: Tr) -> Vec<Section> {
    let p = s.props;
    let mut out = Vec::new();
    let jf = jf_stream(s, MediaStreamType::Video);
    let filtered = p.node("vf").and_then(Node::as_array).is_some_and(|a| !a.is_empty())
        && p.node("video-out-params").is_some()
        && p.node("video-out-params") != p.node("video-dec-params");
    let size = |n: &str| Some(format::resolution(p.at_i64(n, "w")?, p.at_i64(n, "h")?));
    let dsize = |n: &str| {
        let (w, h) = (p.at_i64(n, "w")?, p.at_i64(n, "h")?);
        let (dw, dh) = (p.at_i64(n, "dw").unwrap_or(w), p.at_i64(n, "dh").unwrap_or(h));
        Some(if (dw, dh) != (w, h) { format!("{} → {}", format::resolution(w, h), format::resolution(dw, dh)) } else { format::resolution(w, h) })
    };
    let at = |n: &str, k: &str| p.at_str(n, k).map(str::to_owned);
    // The decoder's colour tags: mpv says "auto" for a tag the stream does not carry.
    let untagged = tr("StatsValueUntagged");
    let tag = |k: &str| at("video-dec-params", k).map(|v| if v == "auto" { untagged.clone() } else { v });
    let target = |k: &str| at("video-target-params", k).or_else(|| if s.embedded() { p.option(&format!("target-{}", if k == "gamma" { "trc" } else { "prim" })) } else { None });
    let mut cols = vec![tr("StatsColJellyfin"), tr("StatsColDecoded")];
    if filtered {
        cols.push(tr("StatsColFiltered"));
    }
    cols.push(tr("StatsColOutput"));
    let stage = |dec: Option<String>, flt: Option<String>, outp: Option<String>, j: Option<String>| -> Vec<Option<String>> {
        let mut v = vec![j, dec];
        if filtered {
            v.push(flt);
        }
        v.push(outp);
        v
    };
    let jv = jf.clone().unwrap_or_default();
    let scale = video_scale(p);
    let rows = vec![
        (
            tr("StatsCodec"),
            stage(
                join(vec![p.at_str("current-tracks/video", "codec").unwrap_or("").into(), at("current-tracks/video", "codec-profile").unwrap_or_default()]),
                None,
                None,
                join(vec![
                    jv.codec.clone().unwrap_or_default(),
                    jv.profile.clone().unwrap_or_default(),
                    jv.level.filter(|l| *l > 0.0).map(|l| format!("L{l}")).unwrap_or_default(),
                    jv.codec_tag.clone().unwrap_or_default(),
                ]),
            ),
        ),
        (
            tr("StatsSize"),
            stage(
                dsize("video-dec-params"),
                dsize("video-out-params"),
                scale.map(|(f, w, h, ..)| format!("{} ×{}", format::resolution(w, h), format::fixed(f, 2))),
                match (jv.width, jv.height) {
                    (Some(w), Some(h)) => Some(format!(
                        "{}{}",
                        format::resolution(w as i64, h as i64),
                        if jv.is_anamorphic == Some(true) { " (anamorphic)" } else { "" }
                    )),
                    _ => None,
                },
            ),
        ),
        (
            tr("StatsAspect"),
            stage(
                at("video-dec-params", "aspect-name").or_else(|| p.at_f64("video-dec-params", "aspect").map(|a| format::fixed(a, 3))),
                at("video-out-params", "aspect-name"),
                None,
                jv.aspect_ratio.clone(),
            ),
        ),
        (
            tr("StatsFrameRate"),
            stage(
                p.f64("container-fps").map(format::fps),
                p.f64("estimated-vf-fps").map(format::fps),
                p.f64("display-fps").map(|f| format!("{} ({})", format::hz(f), tr("StatsValueFromApp"))),
                jv.real_frame_rate.or(jv.average_frame_rate).map(|f| format::fps(f as f64)),
            ),
        ),
        (
            tr("StatsPixelFormat"),
            stage(
                at("video-dec-params", "hw-pixelformat").or_else(|| at("video-dec-params", "pixelformat")),
                at("video-out-params", "hw-pixelformat").or_else(|| at("video-out-params", "pixelformat")),
                s.renderer.swapchain_format.as_deref().map(format::dxgi_format_short),
                join(vec![jv.pixel_format.clone().unwrap_or_default(), jv.bit_depth.map(|b| format!("{b}-bit")).unwrap_or_default()]),
            ),
        ),
        (
            tr("StatsColourMatrix"),
            stage(
                tag("colormatrix").map(|m| if m == "dolbyvision" { "Dolby Vision IPTPQc2".into() } else { m }),
                at("video-out-params", "colormatrix"),
                p.node("video-target-params").map(|_| "rgb".into()),
                jv.color_space.clone(),
            ),
        ),
        (
            tr("StatsLevels"),
            stage(
                tag("colorlevels"),
                at("video-out-params", "colorlevels"),
                p.node("video-target-params").map(|_| "full".into()),
                jv.color_range.clone(),
            ),
        ),
        (tr("StatsPrimaries"), stage(tag("primaries"), at("video-out-params", "primaries"), target("primaries"), jv.color_primaries.clone())),
        (
            tr("StatsTransfer"),
            stage(
                join(vec![tag("gamma").unwrap_or_default(), at("video-dec-params", "light").filter(|l| l != "auto").unwrap_or_default()]),
                at("video-out-params", "gamma"),
                target("gamma"),
                join(vec![jv.color_transfer.clone().unwrap_or_default(), jv.video_range_type.as_ref().map(enum_str).unwrap_or_default()]),
            ),
        ),
        (
            tr("StatsMastering"),
            stage(luma_range(p, "video-params"), luma_range(p, "video-out-params"), luma_range(p, "video-target-params"), None),
        ),
        (
            tr("StatsContentLight"),
            stage(
                match (p.at_f64("video-params", "max-cll"), p.at_f64("video-params", "max-fall")) {
                    (Some(c), Some(f)) if c > 0.0 => Some(format!("MaxCLL {} · MaxFALL {}", format::nits(c), format::nits(f))),
                    (Some(c), _) if c > 0.0 => Some(format!("MaxCLL {}", format::nits(c))),
                    _ => None,
                },
                None,
                None,
                None,
            ),
        ),
        (tr("StatsChromaLocation"), stage(at("video-dec-params", "chroma-location"), at("video-out-params", "chroma-location"), None, None)),
        (
            tr("StatsRotation"),
            stage(
                p.at_i64("video-dec-params", "rotate").filter(|r| *r != 0).map(|r| format!("{r}°")),
                None,
                None,
                jv.rotation.filter(|r| *r != 0).map(|r| format!("{r}°")),
            ),
        ),
    ];
    let mut pipe = Section::new("video-pipeline", tr("StatsSectionPipeline"));
    pipe.table = pipeline_table(cols, rows);
    if size("video-params").is_some() || pipe.table.is_some() {
        out.push(pipe);
    }
    // Gamut chart: only when at least two different triangles are known; the card carries the
    // title.
    if super::graph::gamut_distinct(&gamut_triangles(s)) >= 2 {
        let mut gamut = Section::new("video-gamut", String::new());
        gamut.graphs = vec![GraphId::Gamut];
        out.push(gamut);
    }
    // Jellyfin extras.
    let mut r = Rows::new(tr);
    if let Some(v) = &jf {
        if let Some(prof) = v.dv_profile {
            let mut parts = vec![format!("Profile {prof}")];
            if let Some(l) = v.dv_level {
                parts.push(format!("level {l}"));
            }
            if v.rpu_present_flag == Some(1) {
                parts.push("RPU".into());
            }
            if v.el_present_flag == Some(1) {
                parts.push("EL".into());
            }
            if v.bl_present_flag == Some(1) {
                parts.push(match v.dv_bl_signal_compatibility_id {
                    Some(1) => "BL (HDR10-compatible)".into(),
                    Some(2) => "BL (SDR-compatible)".into(),
                    Some(4) => "BL (HLG-compatible)".into(),
                    Some(6) => "BL (Blu-ray)".into(),
                    _ => "BL".into(),
                });
            }
            r.push("StatsDolbyVision", parts.join(" · "));
        }
        if v.hdr10_plus_present_flag == Some(true) {
            r.push("StatsHdr10Plus", tr("StatsValuePresent"));
        }
        if let Some(rf) = v.ref_frames.filter(|r| *r > 0) {
            r.push("StatsRefFrames", format::count(rf as i64));
        }
    }
    if let (Some(r0), Some(g0), Some(b0)) = (p.at_f64("video-params", "scene-max-r"), p.at_f64("video-params", "scene-max-g"), p.at_f64("video-params", "scene-max-b")) {
        let avg = p.at_f64("video-params", "scene-avg").map(|a| format!(" · avg {}", format::nits(a))).unwrap_or_default();
        r.push("StatsHdr10PlusScene", format!("MaxRGB {} / {} / {}{avg}", r0.round(), g0.round(), b0.round()));
    }
    if p.node("video-frame-info").is_some() {
        let pic = at("video-frame-info", "picture-type");
        let inter = p.at_bool("video-frame-info", "interlaced").map(|i| if i { "interlaced" } else { "progressive" }.to_string());
        let tff = p.at_bool("video-frame-info", "tff").filter(|t| *t).map(|_| "tff".to_string());
        let rep = p.at_bool("video-frame-info", "repeat").filter(|t| *t).map(|_| "repeat".to_string());
        let tc = at("video-frame-info", "smpte-timecode");
        r.opt_mono("StatsFrameInfo", join(vec![pic.unwrap_or_default(), inter.unwrap_or_default(), tff.unwrap_or_default(), rep.unwrap_or_default(), tc.unwrap_or_default()]));
    }
    let mut extras = Section::new("video-extras", tr("StatsSectionVideoDetails"));
    extras.rows = r.rows;
    out.push(extras);
    // Container (mpv demuxer).
    let mut r = Rows::new(tr);
    let ct = "current-tracks/video";
    if p.node(ct).is_some() {
        let mut flags = Vec::new();
        for f in ["default", "forced", "external", "image", "albumart"] {
            if p.at_bool(ct, f) == Some(true) {
                flags.push(f.to_string());
            }
        }
        r.opt(
            "StatsTrack",
            join(vec![
                p.at_i64(ct, "id").map(|i| format!("#{i}")).unwrap_or_default(),
                p.at_i64(ct, "ff-index").map(|i| format!("ff {i}")).unwrap_or_default(),
                p.at_i64(ct, "src-id").map(|i| format!("src {i}")).unwrap_or_default(),
                at(ct, "lang").unwrap_or_default(),
                at(ct, "title").map(|t| super::redact::redact(&t)).unwrap_or_default(),
                flags.join(", "),
            ]),
        );
        let crop = match (p.at_i64(ct, "demux-crop-w"), p.at_i64(ct, "demux-crop-h")) {
            (Some(w), Some(h)) if w > 0 && h > 0 => format!(
                "crop {}+{}+{}",
                format::resolution(w, h),
                p.at_i64(ct, "demux-crop-x").unwrap_or(0),
                p.at_i64(ct, "demux-crop-y").unwrap_or(0)
            ),
            _ => String::new(),
        };
        r.opt(
            "StatsDemuxSize",
            join(vec![
                match (p.at_i64(ct, "demux-w"), p.at_i64(ct, "demux-h")) {
                    (Some(w), Some(h)) => format::resolution(w, h),
                    _ => String::new(),
                },
                crop,
                p.at_f64(ct, "demux-par").filter(|v| (*v - 1.0).abs() > 1e-6).map(|v| format!("PAR {}", format::fixed(v, 3))).unwrap_or_default(),
                p.at_i64(ct, "demux-rotation").filter(|r| *r != 0).map(|r| format!("{r}°")).unwrap_or_default(),
            ]),
        );
        r.opt("StatsDemuxRate", p.at_f64(ct, "demux-fps").map(|f| format!("{} fps", format::fps(f))));
        r.opt(
            "StatsDemuxBitrate",
            p.at_f64(ct, "demux-bitrate").or(p.at_f64(ct, "hls-bitrate")).filter(|b| *b > 0.0).map(format::bitrate),
        );
        r.opt_mono("StatsFfFormat", at(ct, "format-name"));
    }
    let mut cont = Section::new("video-container", tr("StatsSectionContainer"));
    cont.rows = r.rows;
    out.push(cont);
    // Decoder.
    let mut r = Rows::new(tr);
    r.opt_mono(
        "StatsDecoderName",
        at(ct, "decoder").map(|d| match at(ct, "decoder-desc") {
            Some(desc) => format!("{d} ({desc})"),
            None => d,
        }),
    );
    let requested = p.option("hwdec");
    let current = p.str("hwdec-current").map(str::to_owned);
    if requested.is_some() || current.is_some() {
        let cur = current.clone().unwrap_or_else(|| "no".into());
        let kind = if cur == "no" {
            tr("StatsValueSoftwareShort")
        } else if cur.ends_with("-copy") {
            // GLX has no VA-API interop: copy-back is the only way there.
            if cur.starts_with("vaapi") && matches!(s.renderer.api, GraphicsApi::OpenGl { ctx: renderer::GlCtx::Glx }) {
                tr("StatsValueCopyBackGlx")
            } else {
                tr("StatsValueCopyBack")
            }
        } else {
            tr("StatsValueZeroCopy")
        };
        let img = p.option("hwdec-image-format").filter(|v| v != "no" && !v.is_empty()).map(|v| format!(" · {v}")).unwrap_or_default();
        let tone = if cur == "no" && requested.as_deref().is_some_and(|r| r != "no") { Tone::Warn } else { Tone::Normal };
        r.push_t(
            "StatsHwdec",
            format!("{} {} → {cur} ({kind}){img}", tr("StatsValueRequested"), requested.unwrap_or_else(|| "no".into())),
            tone,
        )
        .mono = true;
    }
    if let Some(interop) = p.str("hwdec-interop") {
        let mut v = interop.to_string();
        if cfg!(windows) && s.embedded() && !(interop.contains("cuda") || interop.contains("dxva2")) {
            v = format!("{v} · {}", tr("StatsNoteWglInterop"));
        }
        r.push("StatsHwdecInterop", v).mono = true;
    }
    r.opt("StatsDecoderDrops", p.i64("decoder-frame-drop-count").map(format::count));
    r.opt(
        "StatsDirectRendering",
        join(vec![
            p.option("vd-lavc-dr").map(|v| format!("dr {v}")).unwrap_or_default(),
            p.option("vd-lavc-film-grain").map(|v| format!("film grain {v}")).unwrap_or_default(),
        ]),
    );
    if let Some(d) = p.option("deinterlace") {
        let active = p.bool("deinterlace-active").map(|a| format!(" ({})", tr(if a { "StatsValueActive" } else { "StatsValueInactive" }))).unwrap_or_default();
        r.push("StatsDeinterlace", format!("{d}{active}")).mono = true;
    }
    let mut dec = Section::new("video-decoder", tr("StatsSectionDecoder")).collapsible(false);
    dec.rows = r.rows;
    out.push(dec);
    // Filters.
    let mut r = Rows::new(tr);
    let filters = filter_lines(p.node("vf"), tr);
    r.push("StatsVideoFilters", if filters.is_empty() { tr("StatsValueNone") } else { filters.join("\n") }).mono = true;
    r.opt_mono(
        "StatsAspectOptions",
        join(vec![
            p.option("video-aspect-override").map(|v| format!("aspect {}", option_display("video-aspect-override", &v, tr))).unwrap_or_default(),
            p.option("panscan").map(|v| format!("panscan {v}")).unwrap_or_default(),
            p.option("video-zoom").map(|v| format!("zoom {v}")).unwrap_or_default(),
            p.option("video-unscaled").map(|v| format!("unscaled {v}")).unwrap_or_default(),
            p.option("keepaspect").map(|v| format!("keepaspect {v}")).unwrap_or_default(),
        ]),
    );
    let mut flt = Section::new("video-filters", tr("StatsSectionFilters")).collapsible(true);
    flt.rows = r.rows;
    out.push(flt);
    // Output.
    let mut r = Rows::new(tr);
    if let Some(v) = renderer::hdr_verdict(p, s.renderer, tr) {
        r.push_t("StatsHdrOutput", v.text, v.tone);
    }
    if !s.embedded() {
        if renderer::source_hdr(p).is_some() {
            // HDR passthrough in effect (hint mode `source`, nothing in the mpv configuration
            // that adapts the picture again): mpv does not tone-map, whatever the tone-mapping
            // option says.
            let passthrough = passthrough_in_effect(s);
            let mut tm = if passthrough {
                tr_args(tr, "StatsValueNoToneMapping", &["target-colorspace-hint-mode=source"])
            } else {
                p.option("tone-mapping").unwrap_or_else(|| "auto".into())
            };
            if s.app.output.hdr.is_some_and(|h| h.display_hdr == Some(false)) {
                tm = format!("{tm} · {}", tr("StatsValueHdrToneMappedSdr"));
            }
            let peak = match (p.option("hdr-compute-peak"), p.option("hdr-peak-percentile")) {
                // 0 = libplacebo's own percentile (the default).
                (Some(c), Some(pc)) if c != "no" && pc != "0" => format!("peak detect {c} ({pc} %)"),
                (Some(c), _) => format!("peak detect {c}"),
                _ => String::new(),
            };
            let hint = match (p.option("target-colorspace-hint"), p.option("target-colorspace-hint-mode"), p.option("target-colorspace-hint-strict")) {
                (Some(h), Some(m), Some(st)) => format!("hint {h} ({m}{})", if st == "yes" { ", strict" } else { "" }),
                (Some(h), _, _) => format!("hint {h}"),
                _ => String::new(),
            };
            let extra = join(vec![
                p.option("tone-mapping-mode").filter(|v| v != "auto").map(|v| format!("mode {v}")).unwrap_or_default(),
                p.option("gamut-mapping-mode").filter(|v| v != "auto").map(|v| format!("gamut {v}")).unwrap_or_default(),
                p.option("target-peak").filter(|v| v != "auto").map(|v| format!("target peak {v}")).unwrap_or_default(),
                p.option("target-contrast").filter(|v| v != "auto").map(|v| format!("contrast {v}")).unwrap_or_default(),
                p.option("hdr-reference-white").filter(|v| v != "auto").map(|v| format!("ref white {v}")).unwrap_or_default(),
                p.option("allow-delayed-peak-detect").map(|v| format!("delayed peak {v}")).unwrap_or_default(),
            ]);
            r.opt_mono("StatsToneMapping", join(vec![tm, peak, hint, extra.unwrap_or_default()]));
        }
        if let Some((f, vw, vh, ml, mt)) = scale {
            let (w, h) = (p.at_i64("osd-dimensions", "w").unwrap_or(0), p.at_i64("osd-dimensions", "h").unwrap_or(0));
            let dir = if (f - 1.0).abs() < 0.005 { tr("StatsValueNative1to1") } else if f > 1.0 { tr("StatsValueUpscale") } else { tr("StatsValueDownscale") };
            r.push(
                "StatsViewport",
                format!("{} {ml},{mt} {} {} · ×{} ({dir})", format::resolution(vw, vh), tr("StatsValueIn"), format::resolution(w, h), format::fixed(f, 3)),
            );
        }
        let up = scale.map(|(f, ..)| f >= 1.0).unwrap_or(true);
        let sc = |o: &str| option_display(o, &p.option(o).unwrap_or_default(), tr);
        if p.option("scale").is_some() {
            let (u, d) = (sc("scale"), sc("dscale"));
            r.push(
                "StatsScalers",
                format!(
                    "↑ {}{u}{} · chroma {} · ↓ {}{d}{} · tscale {} · interpolation {}",
                    if up { "[" } else { "" },
                    if up { "]" } else { "" },
                    sc("cscale"),
                    if !up { "[" } else { "" },
                    if !up { "]" } else { "" },
                    sc("tscale"),
                    sc("interpolation")
                ),
            )
            .mono = true;
        }
        r.opt_mono(
            "StatsImageOptions",
            join(vec![
                p.option("deband").map(|v| format!("deband {v}")).unwrap_or_default(),
                p.option("dither-depth").map(|v| format!("dither {v}")).unwrap_or_default(),
                p.option("icc-profile-auto").map(|v| format!("ICC {v}")).unwrap_or_default(),
                p.option("video-output-levels").map(|v| format!("levels {v}")).unwrap_or_default(),
            ]),
        );
    }
    let mut outp = Section::new("video-output", tr("StatsSectionOutput")).collapsible(true);
    outp.rows = r.rows;
    out.push(outp);
    // Display.
    let mut r = Rows::new(tr);
    r.opt("StatsDisplay", display_value(s, tr));
    if let Some(v) = display_hdr_value(s, tr) {
        r.push("StatsDisplayHdr", v);
    }
    r.push("StatsRefreshSwitch", refresh_switch_value(s, tr));
    let mut disp = Section::new("video-display", tr("StatsSectionDisplay")).collapsible(true);
    disp.rows = r.rows;
    out.push(disp);
    // Luminance (HDR sources).
    if renderer::source_hdr(p).is_some() {
        let mut lum = Section::new("video-luminance", tr("StatsGraphLuminance"));
        lum.graphs = vec![GraphId::Luminance];
        out.push(lum);
    }
    let mut br = Section::new("video-bitrate", tr("StatsGraphVideoBitrate"));
    br.graphs = vec![GraphId::VideoBitrate];
    out.push(br);
    // Subtitles.
    let mut r = Rows::new(tr);
    let jsub = jf_stream(s, MediaStreamType::Subtitle);
    for (key, node) in [("StatsSubtitleTrack", "current-tracks/sub"), ("StatsSecondarySubtitle", "current-tracks/sub2")] {
        if p.node(node).is_none() {
            continue;
        }
        let ext = p.at_bool(node, "external") == Some(true);
        let mut v = join(vec![
            p.at_str(node, "codec").map(|c| c.to_uppercase()).unwrap_or_default(),
            at(node, "lang").unwrap_or_default(),
            at(node, "title").map(|t| super::redact::redact(&t)).unwrap_or_default(),
            tr(if ext { "StatsValueExternal" } else { "StatsValueEmbedded" }),
        ])
        .unwrap_or_default();
        let mut tone = Tone::Normal;
        if key == "StatsSubtitleTrack"
            && let Some(dm) = jsub.as_ref().and_then(|j| j.delivery_method.as_ref())
        {
            // Jellyfin's delivery, only where it adds something (Embed / External repeat
            // what mpv already says).
            let extra = match enum_str(dm).as_str() {
                "Encode" => {
                    tone = Tone::Warn;
                    Some(tr("StatsValueBurnedIn"))
                }
                "Hls" => Some(tr("StatsValueSubHls")),
                "Drop" => Some(tr("StatsValueSubDropped")),
                "External" if !ext => Some(tr("StatsValueSubExternalFile")),
                _ => None,
            };
            if let Some(e) = extra {
                v = join(vec![v, e]).unwrap_or_default();
            }
        }
        r.push_t(key, v, tone);
    }
    if p.node("current-tracks/sub").is_none()
        && let Some(j) = jsub.as_ref().filter(|j| j.delivery_method.as_ref().is_some_and(|d| enum_str(d) == "Encode"))
    {
        r.push_t("StatsSubtitleTrack", format!("{} · {}", j.display_title.clone().unwrap_or_default(), tr("StatsValueBurnedIn")), Tone::Warn);
    }
    r.opt("StatsSubtitleDelay", p.f64("sub-delay").filter(|d| *d != 0.0).map(|d| format!("{} s", format::signed(d, 1))));
    if p.node("current-tracks/sub").is_some() {
        let codec = p.at_str("current-tracks/sub", "codec").unwrap_or("");
        let bitmap = matches!(codec, "hdmv_pgs_subtitle" | "dvd_subtitle" | "dvb_subtitle" | "pgs" | "vobsub");
        let v = if bitmap {
            tr("StatsValueBitmapMpv")
        } else {
            p.i64("libass-version").map(|v| format!("libass {}", format::libass_version(v))).unwrap_or_else(|| "libass".into())
        };
        r.push("StatsSubtitleRenderer", v);
    }
    r.opt("StatsSubtitleBitrate", p.f64("sub-bitrate").filter(|b| *b >= 1000.0).map(format::bitrate));
    let mut sub = Section::new("video-subtitles", tr("StatsSectionSubtitles"));
    sub.rows = r.rows;
    out.push(sub);
    out.retain(|s| !s.is_empty());
    out
}

/// The normalisation gain the app applied (`@label:volume=volume=-6.50dB` in `af`).
pub fn normalization_from_af(af: Option<&Node>) -> Option<f64> {
    let label = crate::video::normalization::FILTER_LABEL.trim_start_matches('@');
    let f = af.and_then(Node::as_array)?.iter().find(|f| f.get("label").and_then(Node::as_str) == Some(label))?;
    let v = f.get("params").and_then(|m| m.get("volume")).and_then(Node::as_str)?;
    v.trim().trim_end_matches("dB").trim().parse::<f64>().ok().filter(|d| d.is_finite())
}

/// `vf` / `af` nodes as `@label:name key=value` lines.
fn filter_lines(n: Option<&Node>, tr: Tr) -> Vec<String> {
    let Some(a) = n.and_then(Node::as_array) else { return Vec::new() };
    a.iter()
        .map(|f| {
            let name = f.get("name").and_then(Node::as_str).unwrap_or("?");
            let label = f.get("label").and_then(Node::as_str).map(|l| format!("@{l}:")).unwrap_or_default();
            let enabled = f.get("enabled").and_then(Node::as_bool).unwrap_or(true);
            let params = f
                .get("params")
                .and_then(Node::as_map)
                .map(|m| m.iter().filter_map(|(k, v)| Some(format!("{k}={}", node_text(v)?))).collect::<Vec<_>>().join(" "))
                .unwrap_or_default();
            let line = format!("{label}{name} {params}").trim().to_string();
            super::redact::redact(&if enabled { line } else { tr_args(tr, "StatsValueFilterDisabled", &[&line]) })
        })
        .collect()
}

fn display_value(s: &Snapshot, tr: Tr) -> Option<String> {
    let p = s.props;
    let name = p
        .node("display-names")
        .and_then(Node::as_array)
        .and_then(|a| a.first())
        .and_then(Node::as_str)
        .map(str::to_owned)
        .or_else(|| s.app.current_screen.clone());
    let size = match (p.i64("display-width"), p.i64("display-height")) {
        (Some(w), Some(h)) if w > 0 => Some(format::resolution(w, h)),
        _ => s.renderer.output_now.as_ref().or(s.renderer.output_at_start.as_ref()).map(|o| format::resolution(o.width, o.height)),
    };
    let fps = p.f64("display-fps").map(|f| format!("@ {} ({})", format::hz(f), tr("StatsValueFromApp")));
    let scale = p.f64("display-hidpi-scale").map(|v| format!("{} %", (v * 100.0).round() as i64));
    join(vec![name.unwrap_or_default(), [size.unwrap_or_default(), fps.unwrap_or_default()].join(" ").trim().to_string(), scale.unwrap_or_default()])
}

/// "switched 60 → 23.976 Hz (restores 60)" / "on, not switched" / "off".
fn refresh_switch_value(s: &Snapshot, tr: Tr) -> String {
    let now = s.props.f64("display-fps").filter(|f| *f > 0.0);
    match (s.app.refresh_restore, now) {
        (Some(from), Some(to)) => {
            let from = format::rate_short(from);
            tr_args(tr, "StatsValueRefreshSwitched", &[&from, &format::rate_short(to), &from])
        }
        (Some(from), None) => tr_args(tr, "StatsValueRefreshRestores", &[&format::rate_short(from)]),
        (None, _) if s.app.refresh_auto => tr("StatsValueRefreshNotSwitched"),
        (None, _) => tr("StatsValueOff"),
    }
}

fn display_hdr_value(s: &Snapshot, tr: Tr) -> Option<String> {
    let start = s.renderer.output_at_start.as_ref();
    let now = s.renderer.output_now.as_ref();
    if start.is_none() && now.is_none() {
        return None;
    }
    let word = |o: &renderer::OutputDisplay| tr(if o.hdr_on() { "StatsValueWindowsHdrOn" } else { "StatsValueWindowsHdrOff" });
    let mut parts = Vec::new();
    if let Some(o) = start {
        parts.push(format!("{} · {}-bit ({})", word(o), o.bits, tr("StatsValueAtVideoStart")));
    }
    if let Some(o) = now {
        let word = |o: &renderer::OutputDisplay| if o.hdr_on() && s.app.output.hdr_by_program { tr("StatsValueWindowsHdrOnByKurara") } else { word(o) };
        let lum = o.max_luminance.filter(|l| *l > 0.0).map(|l| format!(" · {}", format::nits(l))).unwrap_or_default();
        parts.push(format!("{} · {}-bit{lum} ({})", word(o), o.bits, tr("StatsValueNow")));
    }
    Some(parts.join("\n"))
}

// ------------------------------------------------------------------------------------ Audio

fn audio(s: &Snapshot, tr: Tr) -> Vec<Section> {
    let p = s.props;
    let mut out = Vec::new();
    let ja = jf_stream(s, MediaStreamType::Audio).unwrap_or_default();
    let at = |n: &str, k: &str| p.at_str(n, k).map(str::to_owned);
    let out_fmt = at("audio-out-params", "format");
    let ch = |n: &str| match (p.at_str(n, "hr-channels"), p.at_i64(n, "channel-count")) {
        (None, None) => None,
        (h, c) => Some(format::channels(h.unwrap_or(""), c)),
    };
    let rows = vec![
        (
            tr("StatsCodec"),
            vec![
                join(vec![
                    ja.codec.clone().unwrap_or_default().to_uppercase(),
                    ja.profile.clone().unwrap_or_default(),
                    ja.audio_spatial_format.as_ref().map(enum_str).filter(|s| s != "None").unwrap_or_default(),
                ]),
                join(vec![at("current-tracks/audio", "codec").unwrap_or_default(), at("current-tracks/audio", "codec-profile").unwrap_or_default()]),
                None,
            ],
        ),
        (
            tr("StatsSampleFormat"),
            vec![
                ja.bit_depth.map(|b| format!("{b}-bit")),
                at("audio-params", "format"),
                out_fmt.clone().map(|f| format::spdif_name(&f).unwrap_or(f)),
            ],
        ),
        (
            tr("StatsSampleRate"),
            vec![
                ja.sample_rate.map(|r| format!("{r} Hz")),
                p.at_i64("audio-params", "samplerate").map(|r| format!("{r} Hz")),
                p.at_i64("audio-out-params", "samplerate").map(|r| format!("{r} Hz")),
            ],
        ),
        (
            tr("StatsChannels"),
            vec![
                join(vec![ja.channel_layout.clone().unwrap_or_default(), ja.channels.map(|c| format!("({c} ch)")).unwrap_or_default()]).map(|s| s.replace(" · (", " (")),
                ch("audio-params"),
                ch("audio-out-params"),
            ],
        ),
        (
            tr("StatsBitrate"),
            vec![
                ja.bit_rate.filter(|b| *b > 0).map(|b| format::bitrate(b as f64)),
                p.at_f64("current-tracks/audio", "demux-bitrate").filter(|b| *b > 0.0).map(format::bitrate),
                None,
            ],
        ),
    ];
    let mut pipe = Section::new("audio-pipeline", tr("StatsSectionPipeline"));
    pipe.table = pipeline_table(vec![tr("StatsColJellyfin"), tr("StatsColDecoded"), tr("StatsColOutput")], rows);
    out.push(pipe);
    // Track and decoder.
    let mut r = Rows::new(tr);
    let ct = "current-tracks/audio";
    r.opt(
        "StatsTrack",
        join(vec![
            ja.display_title.clone().unwrap_or_default(),
            ja.language.clone().unwrap_or_default(),
            if ja.is_default == Some(true) { tr("StatsValueDefault") } else { String::new() },
            if ja.is_external == Some(true) { tr("StatsValueExternal") } else { String::new() },
        ]),
    );
    r.opt_mono("StatsDecoderName", at(ct, "decoder"));
    r.opt(
        "StatsDemuxAudio",
        join(vec![
            at(ct, "demux-channels").or_else(|| p.at_i64(ct, "demux-channel-count").map(|c| format!("{c} ch"))).unwrap_or_default(),
            p.at_i64(ct, "demux-samplerate").map(|r| format!("{r} Hz")).unwrap_or_default(),
        ]),
    );
    let rg = |k: &str| p.at_f64(ct, k);
    if rg("replaygain-track-gain").is_some() || rg("replaygain-album-gain").is_some() {
        r.push(
            "StatsReplayGain",
            join(vec![
                rg("replaygain-track-gain").map(|g| format!("track {} dB", format::signed(g, 2))).unwrap_or_default(),
                rg("replaygain-track-peak").map(|g| format!("peak {}", format::fixed(g, 3))).unwrap_or_default(),
                rg("replaygain-album-gain").map(|g| format!("album {} dB", format::signed(g, 2))).unwrap_or_default(),
                rg("replaygain-album-peak").map(|g| format!("peak {}", format::fixed(g, 3))).unwrap_or_default(),
            ])
            .unwrap_or_default(),
        );
    }
    let mut tr_sec = Section::new("audio-track", tr("StatsSectionTrack"));
    tr_sec.rows = r.rows;
    out.push(tr_sec);
    // Output device.
    let mut r = Rows::new(tr);
    let af = filter_lines(p.node("af"), tr);
    let ac3 = af.iter().any(|l| l.contains("@ac3"));
    if out_fmt.is_some() || ac3 {
        let v = match out_fmt.as_deref().and_then(format::spdif_name) {
            Some(n) if ac3 => format!("{n} · {}", tr("StatsValueReencodedAc3")),
            Some(n) => n,
            None if ac3 => tr("StatsValueReencodedAc3"),
            None => "PCM".into(),
        };
        let spdif = p.option("audio-spdif").filter(|v| !v.is_empty()).map(|v| format!(" · audio-spdif={v}")).unwrap_or_default();
        r.push("StatsPassthrough", format!("{v}{spdif}"));
    }
    if let Some(ao) = p.str("current-ao") {
        let dev = p.str("audio-device").unwrap_or("auto");
        let desc = p
            .node("audio-device-list")
            .and_then(Node::as_array)
            .and_then(|a| a.iter().find(|d| d.get("name").and_then(Node::as_str) == Some(dev)))
            .and_then(|d| d.get("description").and_then(Node::as_str))
            .unwrap_or(dev);
        let excl = if p.option("audio-exclusive").as_deref() == Some("yes") { tr("StatsValueExclusive") } else { String::new() };
        r.opt("StatsAudioOutput", join(vec![ao.to_string(), desc.to_string(), excl]));
    }
    r.push("StatsAudioFilters", if af.is_empty() { tr("StatsValueNone") } else { af.join("\n") }).mono = true;
    let vol = p.f64("volume").map(|v| format!("{} %", v.round() as i64));
    let muted = p.bool("mute") == Some(true);
    let dev_vol = p.f64("ao-volume").map(|v| format!("{} {} %", tr("StatsValueDevice"), v.round() as i64));
    let norm = s
        .app
        .normalization_db
        .or_else(|| normalization_from_af(p.node("af")))
        .map(|d| format!("{} {} dB", tr("StatsValueNormalisation"), format::signed(d, 1)));
    if vol.is_some() {
        r.push(
            "StatsVolume",
            join(vec![
                vol.unwrap_or_default(),
                if muted { tr("StatsValueMuted") } else { String::new() },
                dev_vol.unwrap_or_default(),
                norm.unwrap_or_default(),
            ])
            .unwrap_or_default(),
        );
    }
    if let Some(d) = p.f64("audio-delay") {
        let value = match s.app.audio_delay_setting_ms.filter(|v| *v != 0.0) {
            Some(v) => tr_args(tr, "StatsValueDelayWithSetting", &[&format::signed(d, 3), &format::signed(v, 0)]),
            None => format!("{} s", format::signed(d, 3)),
        };
        r.push("StatsAudioDelay", value);
    }
    if p.bool("display-sync-active") == Some(true) {
        r.opt("StatsAudioSpeed", p.f64("audio-speed-correction").map(format::speed_correction));
    }
    let mut dev = Section::new("audio-output", tr("StatsSectionOutputDevice"));
    dev.rows = r.rows;
    out.push(dev);
    let mut g = Section::new("audio-bitrate", tr("StatsGraphAudioBitrate"));
    g.graphs = vec![GraphId::AudioBitrate];
    out.push(g);
    out.retain(|s| !s.is_empty());
    out
}

// ------------------------------------------------------------------------------------ Graphics

/// The Graphics headline rows (also the copy report's Graphics block).
pub fn graphics_headline(s: &Snapshot, tr: Tr) -> Vec<Row> {
    let p = s.props;
    let info = s.renderer;
    let mut r = Rows::new(tr);
    let api = match &info.state {
        RenderState::Active => {
            let mut v = renderer::api_long(info);
            if info.api == GraphicsApi::Direct3D11 {
                let extras = join(vec![
                    info.feature_level.clone().map(|f| format!("feature level {f}")).unwrap_or_default(),
                    info.dxgi.clone().map(|d| format!("DXGI {d}")).unwrap_or_default(),
                    info.present_model.clone().map(|m| format!("{m} model")).unwrap_or_default(),
                ]);
                if let Some(e) = extras {
                    v = format!("{v} ({})", e.replace(" · ", ", "));
                }
            }
            (v, Tone::Normal)
        }
        _ => renderer::compact_line(info, tr),
    };
    let tone = if info.software_adapter { Tone::Bad } else if info.fell_back() { Tone::Warn } else { api.1 };
    r.push_t("StatsGraphicsApi", api.0, tone);
    if matches!(info.state, RenderState::Active) {
        let out = if info.is_libmpv() {
            let mut v = tr("StatsValueLibmpvOutput");
            if let Some(rn) = &info.renderer {
                v = format!("{v} · {rn} {}", tr("StatsValueRenderer"));
            }
            v
        } else if info.effective == OutputMode::Composition {
            tr_args(tr, "StatsValueCompositionOutput", &[info.vo.as_deref().unwrap_or("")])
        } else {
            tr_args(tr, "StatsValueNativeOutput", &[info.vo.as_deref().unwrap_or("")])
        };
        r.push("StatsVideoOutput", out);
        if info.effective == OutputMode::Composition {
            r.opt("StatsCompositionLayer", s.app.output.layer.clone());
        }
    }
    // Adapter: always answers.
    let adapter = if info.is_libmpv() {
        info.gl.as_ref().map(|g| join(vec![g.vendor.clone(), g.renderer.clone(), if g.glsl.is_empty() { String::new() } else { format!("GLSL {}", g.glsl) }]).unwrap_or_default())
    } else {
        info.adapter.as_ref().map(|a| {
            let mut v = a.value().clone();
            if let Some(id) = &info.device_id {
                v = format!("{v} · {id}");
            }
            if a.is_from_system() {
                v = format!("{v} ({})", tr("StatsValueFromWindows"));
            }
            v
        })
    };
    r.push_t(
        "StatsAdapter",
        adapter.unwrap_or_else(|| tr("StatsValueNotReported")),
        if info.software_adapter { Tone::Bad } else { Tone::Normal },
    );
    if let Some(d) = &info.driver {
        r.push("StatsDriver", if d.is_from_system() { format!("{} ({})", d.value(), tr("StatsValueFromWindows")) } else { d.value().clone() });
    } else if info.is_libmpv() {
        // The driver is what follows the version number in GL_VERSION ("4.6.0 NVIDIA 566.36").
        r.opt("StatsDriver", info.gl.as_ref().and_then(|g| format::gl_driver(&g.version)));
    }
    if let Some(f) = &info.swapchain_format {
        let cs = info.swapchain_colorspace.as_deref().map(|c| format::dxgi_colorspace_friendly(c).map(str::to_owned).unwrap_or_else(|| c.to_string()));
        let hint = if info.hdr_hint_applied { tr("StatsValueSetByHint") } else { String::new() };
        r.push("StatsSwapchain", join(vec![f.clone(), cs.unwrap_or_default(), hint]).unwrap_or_default()).mono = true;
    }
    if let Some(v) = renderer::hdr_verdict(p, info, tr) {
        let mode = if info.is_native() { p.option("target-colorspace-hint-mode").map(|m| format!(" · hint mode {m}")).unwrap_or_default() } else { String::new() };
        r.push_t("StatsHdrOutput", format!("{}{mode}", v.text), v.tone);
    }
    if let Some((text, tone)) = hdr_passthrough_value(s, tr) {
        r.push_t("StatsHdrPassthrough", text, tone);
    }
    // Dolby Vision: libplacebo applies the RPU and the swap chain gets HDR10 (mpv cannot send a
    // Dolby Vision signal on Windows).
    if renderer::source_hdr(p) == Some("Dolby Vision")
        && info.api == GraphicsApi::Direct3D11
        && p.at_str("video-target-params", "gamma") == Some("pq")
    {
        r.push("StatsDolbyVisionOutput", tr("StatsValueDolbyVisionAsHdr10"));
    }
    if let Some(d) = display_value(s, tr) {
        let hdr = display_hdr_value(s, tr).map(|h| format!("\n{h}")).unwrap_or_default();
        r.push("StatsDisplay", format!("{d}{hdr}"));
    }
    let ui = if info.ui.shares_opengl && !info.ui.software { tr("StatsValueSameContextUi") } else { info.ui.drawn_with(tr) };
    r.opt("StatsAppUi", Some(ui).filter(|u| !u.is_empty()));
    r.rows
}

/// The output mode HDR passthrough applies to (the render API when mpv fell back to it).
fn hdr_mode(s: &Snapshot) -> OutputMode {
    if s.renderer.is_libmpv() { OutputMode::Embedded } else { s.renderer.effective }
}

/// Options of the user's mpv configuration that undo HDR passthrough (`name=value`).
fn passthrough_conflicts(s: &Snapshot) -> Vec<String> {
    super::output::passthrough_conflicts(&|k: &str| s.props.option(k))
}

/// HDR passthrough really applies: the setting on, the display in HDR mode, a Direct3D 11 output,
/// mpv told to keep the source's colour space (`target-colorspace-hint-mode=source`, the hint
/// not off) and nothing in the mpv configuration that adapts the picture again.
fn passthrough_in_effect(s: &Snapshot) -> bool {
    let p = s.props;
    s.app.output.hdr.is_some_and(|h| h.active(hdr_mode(s)))
        && p.option("target-colorspace-hint-mode").as_deref() == Some("source")
        && p.option("target-colorspace-hint").as_deref() != Some("no")
        && passthrough_conflicts(s).is_empty()
}

/// The "HDR passthrough" row (Windows): whether HDR reaches the display untouched, and why not.
/// A warning only where it matters: an HDR video that gets tone-mapped. Checked against what
/// mpv really does: the hint options it has, the user's mpv configuration and, for an HDR video,
/// the swap chain's transfer (`video-target-params`).
fn hdr_passthrough_value(s: &Snapshot, tr: Tr) -> Option<(String, Tone)> {
    let hdr = s.app.output.hdr?;
    let p = s.props;
    let hdr_source = renderer::source_hdr(p).is_some();
    let tone_mapped = if hdr_source { Tone::Warn } else { Tone::Normal };
    let target_peak = || {
        p.at_f64("video-target-params", "max-luma")
            .filter(|l| *l > 0.0)
            .map(|l| format!(" · {}", tr_args(tr, "StatsValueTargetPeakNits", &[&format!("{}", l.round() as i64)])))
            .unwrap_or_default()
    };
    Some(match hdr.verdict(hdr_mode(s)) {
        HdrVerdict::PassedThrough => {
            let conflicts = passthrough_conflicts(s);
            let target_gamma = p.at_str("video-target-params", "gamma");
            if !conflicts.is_empty() {
                (tr_args(tr, "StatsValueHdrPassthroughOverridden", &[&conflicts.join(", ")]), tone_mapped)
            } else if p.option("target-colorspace-hint-mode").is_some_and(|m| m != "source") {
                // Not applied (yet): mpv still has the other hint mode.
                (tr("StatsValueHdrPassthroughPending"), Tone::Dim)
            } else if hdr_source && target_gamma.is_some_and(|g| g != "pq" && g != "hlg") {
                // The swap chain did not switch to HDR: mpv tone-maps after all.
                (format!("{}{}", tr("StatsValueHdrPassthroughNotHdr"), target_peak()), Tone::Warn)
            } else {
                (tr("StatsValueHdrPassedThrough"), if hdr_source { Tone::Good } else { Tone::Normal })
            }
        }
        HdrVerdict::Unknown => (tr("StatsValueHdrPassthroughPending"), Tone::Dim),
        HdrVerdict::SystemOff => (tr("StatsValueHdrToneMappedSdr"), tone_mapped),
        HdrVerdict::SettingOff => (format!("{}{}", tr("StatsValueHdrPassthroughSettingOff"), target_peak()), Tone::Normal),
        HdrVerdict::Embedded => (tr("StatsValueHdrPassthroughEmbedded"), tone_mapped),
    })
}

fn graphics(s: &Snapshot, tr: Tr) -> Vec<Section> {
    let p = s.props;
    let info = s.renderer;
    let mut out = Vec::new();
    let mut head = Section::new("graphics-renderer", tr("StatsSectionRenderer"));
    head.rows = graphics_headline(s, tr);
    let mut r = Rows::new(tr);
    let mode = |m: OutputMode| renderer::mode_label(m, tr);
    let mut om = format!("{} ({} {})", mode(info.effective), tr("StatsValueRequested"), mode(info.requested));
    let mut tone = Tone::Normal;
    if let Some(reason) = info.fallback_reason.as_ref().filter(|r| !r.is_empty()) {
        om = tr_args(tr, "StatsValueFellBackReasonLine", &[&om, &info.fell_back_from(tr), reason]);
        tone = Tone::Warn;
    }
    r.push_t("StatsOutputMode", om, tone);
    if let Some(vo) = &info.vo {
        r.push("StatsVo", format!("{vo}{}", p.option("vo").filter(|o| !o.is_empty()).map(|o| format!(" ({} {o})", tr("StatsValueConfigured"))).unwrap_or_default())).mono = true;
    }
    if let Some(c) = &info.gpu_context {
        let conf = join(vec![
            p.option("gpu-context").filter(|o| !o.is_empty()).map(|o| format!("gpu-context {o}")).unwrap_or_default(),
            p.option("gpu-api").filter(|o| !o.is_empty()).map(|o| format!("gpu-api {o}")).unwrap_or_default(),
        ]);
        r.push("StatsGpuContext", format!("{c}{}", conf.map(|c| format!(" ({} {c})", tr("StatsValueConfigured"))).unwrap_or_default())).mono = true;
    }
    if info.is_libmpv() {
        let ctx = info.gl.as_ref().map(|g| format!("{:?}", g.context).to_uppercase()).filter(|c| c != "UNKNOWN");
        r.push(
            "StatsRenderApi",
            join(vec![
                "MPV_RENDER_API_TYPE_OPENGL".into(),
                ctx.unwrap_or_default(),
                tr("StatsValueAdvancedControl"),
                info.renderer.clone().map(|rn| format!("{rn} {}", tr("StatsValueRenderer"))).unwrap_or_default(),
            ])
            .unwrap_or_default(),
        )
        .mono = true;
        if let Some(sess) = info.gl.as_ref().and_then(|g| g.session) {
            let ctx = info.gl.as_ref().map(|g| format!("{:?}", g.context).to_uppercase()).unwrap_or_default();
            r.push("StatsLinuxSession", format!("{ctx} · {sess:?}"));
        }
    }
    if info.api == GraphicsApi::Direct3D11 {
        let opts = [
            "d3d11-adapter",
            "d3d11-output-format",
            "d3d11-output-csp",
            "d3d11-flip",
            "d3d11-sync-interval",
            "d3d11-feature-level",
            "d3d11va-zero-copy",
            "swapchain-depth",
        ];
        let v: Vec<String> = opts.iter().map(|o| format!("{o}={}", option_display(o, &p.option(o).unwrap_or_default(), tr))).collect();
        // One option per line (no break inside a name).
        r.push("StatsD3d11Options", v.join("\n")).mono = true;
    }
    if info.software_adapter {
        r.push_t("StatsSoftware", tr("StatsValueSoftwareRendering"), Tone::Bad);
    }
    head.rows.extend(r.rows);
    out.push(head);
    // Render passes.
    let mut passes = Section::new("graphics-passes", tr("StatsSectionPasses"));
    if s.embedded() {
        passes.empty = tr("StatsEmptyEmbedded");
    } else if let Some(t) = s.derived.passes.as_ref().filter(|t| !t.is_empty()) {
        // Per-pass sparklines: off by default, "Show pass graphs" turns them on.
        let show_sparks = !s.report && (s.expanded)("graphics-pass-graphs");
        let mut rows = Vec::new();
        let mut shares = Vec::new();
        let mut sparks = Vec::new();
        for (kind, list) in [("fresh", &t.fresh), ("redraw", &t.redraw)] {
            if list.is_empty() {
                continue;
            }
            let (sl, sa, sp) = snapshot::totals(list);
            for pass in list.iter() {
                let share = if sl > 0.0 { pass.last / sl * 100.0 } else { 0.0 };
                let desc: String = if s.report || pass.desc.chars().count() <= 34 {
                    pass.desc.clone()
                } else {
                    format!("{}…", pass.desc.chars().take(33).collect::<String>())
                };
                shares.push((share / 100.0).clamp(0.0, 1.0) as f32);
                sparks.push(if show_sparks { super::graph::samples_path(pass.ordered_samples(), pass.peak) } else { Path::default() });
                rows.push((
                    format!("{kind} · {desc}"),
                    vec![
                        (format::gpu_ns(pass.last), Tone::Normal),
                        (format::gpu_ns(pass.avg), Tone::Normal),
                        (format::gpu_ns(pass.peak), Tone::Dim),
                        (format::percent(share), Tone::Dim),
                    ],
                ));
            }
            let budget = gpu_budget(s).map(|(b, _)| b);
            let tone = budget.map(|b| snapshot::budget_tone(sa / 1e6, b)).unwrap_or(Tone::Normal);
            shares.push(0.0);
            sparks.push(Path::default());
            rows.push((
                format!("{kind} · {}", tr("StatsTotal")),
                vec![(format::gpu_ns(sl), tone), (format::gpu_ns(sa), tone), (format::gpu_ns(sp), Tone::Dim), (String::new(), Tone::Normal)],
            ));
        }
        passes.table = Some(Table { columns: vec![tr("StatsColLast"), tr("StatsColAvg"), tr("StatsColPeak"), tr("StatsColShare")], rows, shares, sparks, tips: Vec::new() });
        passes.graphs_toggle = Some(show_sparks);
        passes.graphs = vec![GraphId::Passes, GraphId::Gpu];
    } else if s.derived.passes_unavailable {
        passes.empty = tr("StatsEmptyNoPasses");
    } else {
        passes.empty = tr("StatsEmptyCollecting");
    }
    out.push(passes);
    let mut log = Section::new("graphics-log", tr("StatsSectionRendererLog")).collapsible(true);
    for l in s.renderer_log() {
        log.rows.push(Row { label: String::new(), value: l.clone(), mono: true, ..Default::default() });
    }
    if log.rows.is_empty() {
        log.empty = tr("StatsEmptyNoLog");
    }
    out.push(log);
    out
}

// ------------------------------------------------------------------------------------ Timing

fn timing(s: &Snapshot, tr: Tr) -> Vec<Section> {
    let p = s.props;
    let mut r = Rows::new(tr);
    let ds = p.bool("display-sync-active");
    if let Some(vs) = p.option("video-sync") {
        let active = ds.map(|a| format!(" ({})", tr(if a { "StatsValueActive" } else { "StatsValueInactive" }))).unwrap_or_default();
        let tone = if vs.starts_with("display-") && ds == Some(false) { Tone::Warn } else { Tone::Normal };
        r.push_t("StatsVideoSync", format!("{vs}{active}"), tone).mono = true;
    }
    if let Some(i) = p.option("interpolation") {
        let ts = p.option("tscale").unwrap_or_default();
        let v = if i == "yes" {
            if ds == Some(true) { format!("{} ({ts})", tr("StatsValueOn")) } else { tr("StatsValueOnInactive") }
        } else {
            tr("StatsValueOff")
        };
        r.push("StatsInterpolation", v);
    }
    r.opt(
        "StatsFps",
        join(vec![
            p.f64("container-fps").map(|f| format!("{} ({})", format::fps(f), tr("StatsValueContainer"))).unwrap_or_default(),
            p.f64("estimated-vf-fps").map(|f| format!("{} ({})", format::fps(f), tr("StatsValueMeasured"))).unwrap_or_default(),
        ]),
    );
    r.opt(
        "StatsDisplayFps",
        join(vec![
            p.f64("display-fps").map(|f| format!("{} ({})", format::hz(f), tr("StatsValueFromApp"))).unwrap_or_default(),
            p.f64("estimated-display-fps").map(|f| format!("{} {}", tr("StatsValueMeasured"), format::fixed(f, 3))).unwrap_or_default(),
        ]),
    );
    if ds == Some(true) {
        r.opt("StatsVsyncRatio", p.f64("vsync-ratio").map(format::ratio));
        r.opt("StatsVsyncJitter", p.f64("vsync-jitter").map(|j| format::jitter(j, p.f64("display-fps"))));
        r.opt(
            "StatsSpeedCorrection",
            join(vec![
                p.f64("video-speed-correction").map(|v| format!("video {}", format::speed_correction(v))).unwrap_or_default(),
                p.f64("audio-speed-correction").map(|v| format!("audio {}", format::speed_correction(v))).unwrap_or_default(),
            ]),
        );
    }
    if let Some(av) = p.f64("avsync") {
        let total = p.f64("total-avsync-change").map(|t| format!(" ({} {})", tr("StatsValueTotalChange"), format::ms_signed(t * 1000.0))).unwrap_or_default();
        r.push("StatsAvSync", format!("{}{total}", format::ms_signed(av * 1000.0)));
    }
    if s.native() {
        r.opt("StatsPresentationDelay", p.f64("vo-presentation-delay").map(format::secs_as_ms));
    }
    let played = s.derived.frames_played;
    let pct = |n: i64| format::percent_fine(n as f64 / played as f64 * 100.0);
    r.opt(
        "StatsDroppedVo",
        p.i64("frame-drop-count").map(|n| {
            // mpv counts from the start of the file; frames played only while the panel is open.
            let window = s.derived.drops_window.map(|(v, _)| v);
            match window {
                _ if played == 0 => format::count(n),
                Some(w) if !s.derived.drops_whole_file && w != n => {
                    tr_args(tr, "StatsValueDroppedSinceOpen", &[&format::count(n), &format::count(w), &pct(w)])
                }
                _ => tr_args(tr, "StatsValueCountPercent", &[&format::count(n), &pct(window.unwrap_or(n))]),
            }
        }),
    );
    r.opt("StatsDroppedDecoder", p.i64("decoder-frame-drop-count").map(format::count));
    r.opt("StatsDelayed", p.i64("vo-delayed-frame-count").map(format::count));
    r.opt("StatsMistimed", p.i64("mistimed-frame-count").map(format::count));
    let pos = match (p.i64("estimated-frame-number"), p.i64("estimated-frame-count")) {
        (Some(n), Some(c)) => format!(" · {} ≈ {} / {}", tr("StatsValuePosition"), format::count(n), format::count(c)),
        (Some(n), None) => format!(" · {} ≈ {}", tr("StatsValuePosition"), format::count(n)),
        _ => String::new(),
    };
    r.push("StatsFramesPlayed", format!("{} {}{pos}", format::count(played as i64), tr("StatsValuePlayed")));
    if s.embedded() {
        r.opt("StatsUiFrames", s.app.ui_fps.map(|f| tr_args(tr, "StatsValueAppFrames", &[&format::fixed(f, 1)])));
    }
    let state = if p.bool("seeking") == Some(true) {
        tr("StatsValueSeeking")
    } else if p.bool("paused-for-cache") == Some(true) {
        tr("StatsValueBufferingWord")
    } else if p.bool("pause") == Some(true) {
        tr("StatsValuePaused")
    } else if p.bool("core-idle") == Some(true) {
        tr("StatsValueWaiting")
    } else {
        tr("StatsValuePlaying")
    };
    // mpv's speed is always known (1.00 until a change arrives).
    let speed = format!(" · {}×", format::fixed(p.f64("speed").unwrap_or(1.0), 2));
    r.push("StatsState", format!("{state}{speed}"));
    let mut rows = Section::new("timing", String::new());
    rows.rows = r.rows;
    let mut graphs = Section::new("timing-graphs", tr("StatsSectionGraphs"));
    graphs.graphs = vec![GraphId::AvSync];
    if s.native() {
        graphs.graphs.push(GraphId::PresentationDelay);
    }
    graphs.graphs.extend([GraphId::Frames, GraphId::Fps, GraphId::Vsync, GraphId::SpeedCorrection]);
    graphs.graphs.push(GraphId::Gpu);
    vec![rows, graphs]
}

// ------------------------------------------------------------------------------------ Network

fn network(s: &Snapshot, tr: Tr) -> Vec<Section> {
    let p = s.props;
    let mut out = Vec::new();
    let mut r = Rows::new(tr);
    let c = s.cache();
    if let Some(c) = c {
        let (text, tone) = if c.underrun {
            (tr("StatsValueUnderrun"), Tone::Bad)
        } else if p.bool("paused-for-cache") == Some(true) {
            (tr_args(tr, "StatsValueBuffering", &[&p.i64("cache-buffering-state").unwrap_or(0).to_string()]), Tone::Warn)
        } else if p.bool("seeking") == Some(true) {
            (tr("StatsValueSeeking"), Tone::Normal)
        } else if c.eof {
            (tr("StatsValueEndOfFile"), Tone::Normal)
        } else if c.idle {
            (tr("StatsValueIdleFull"), Tone::Normal)
        } else {
            (tr("StatsValueReading"), Tone::Normal)
        };
        r.push_t("StatsCacheState", text, tone);
        if let Some(a) = c.readahead() {
            r.push("StatsReadahead", tr_args(tr, "StatsValueAhead", &[&format::secs(a)]));
        }
        let limit = p.option("demuxer-max-bytes").and_then(|v| v.parse::<f64>().ok());
        if let (Some(fw), Some(l)) = (c.fw_bytes, limit) {
            r.push(
                "StatsCacheFill",
                format!("{} ({})", tr_args(tr, "StatsValueOfTotal", &[&format::bytes(fw), &format::bytes(l)]), format::percent(fw / l.max(1.0) * 100.0)),
            );
        }
        if !c.per_stream.is_empty() {
            r.push("StatsPerStream", c.per_stream.iter().map(|(t, d)| format!("{t} {}", format::secs(*d))).collect::<Vec<_>>().join(" · "));
        }
        let back = p.option("demuxer-max-back-bytes").and_then(|v| v.parse::<f64>().ok());
        r.opt(
            "StatsCacheMemory",
            join(vec![
                c.fw_bytes.map(|b| format!("{} {}", format::bytes(b), tr("StatsAhead"))).unwrap_or_default(),
                c.total_bytes.map(|b| format!("{} {}", format::bytes(b), tr("StatsTotal"))).unwrap_or_default(),
                match (limit, back) {
                    (Some(l), Some(b)) => format!("{} {} / {} {}", tr("StatsLimit"), format::bytes(l), format::bytes(b), tr("StatsValueBack")),
                    (Some(l), None) => format!("{} {}", tr("StatsLimit"), format::bytes(l)),
                    _ => String::new(),
                },
            ]),
        );
        if c.file_cache_bytes.is_some_and(|b| b > 0.0) || p.option("cache-on-disk").as_deref() == Some("yes") {
            r.opt("StatsDiskCache", c.file_cache_bytes.map(format::bytes));
        }
        if let Some(rate) = s.derived.input_rate {
            let v = if rate <= 0.0 && c.idle {
                tr("StatsValueIdleCacheFull")
            } else if s.derived.input_rate_estimated {
                format!("≈ {} ({})", format::bitrate(rate), tr("StatsValueEstimated"))
            } else {
                format::bitrate(rate)
            };
            r.push("StatsInputRate", v);
        }
        if c.low_level_seeks.is_some() || c.byte_level_seeks.is_some() {
            r.push(
                "StatsSeeks",
                join(vec![
                    c.low_level_seeks.map(|n| tr_args(tr, "StatsValueLowLevelSeeks", &[&format::count(n)])).unwrap_or_default(),
                    c.byte_level_seeks.map(|n| tr_args(tr, "StatsValueByteLevelSeeks", &[&format::count(n)])).unwrap_or_default(),
                    c.debug_seeking.filter(|b| *b).map(|_| tr("StatsValueSeeking")).unwrap_or_default(),
                ])
                .unwrap_or_default(),
            );
        }
    }
    r.opt(
        "StatsCacheBehaviour",
        join(vec![
            p.option("cache").map(|v| format!("cache {v}")).unwrap_or_default(),
            p.option("cache-pause").map(|v| format!("cache-pause {v}")).unwrap_or_default(),
            p.option("cache-pause-wait").map(|v| format!("wait {v} s")).unwrap_or_default(),
            p.option("cache-pause-initial").map(|v| format!("initial {v}")).unwrap_or_default(),
            p.option("demuxer-readahead-secs").map(|v| format!("readahead {v} s")).unwrap_or_default(),
            p.option("demuxer-hysteresis-secs").map(|v| format!("hysteresis {v} s")).unwrap_or_default(),
        ]),
    );
    if let (Some(sk), part) = (p.bool("seekable"), p.bool("partially-seekable").unwrap_or(false)) {
        let native = sk && !part;
        r.push("StatsNativeSeeking", if native { tr("StatsValueYes") } else { tr("StatsValueNoCacheOnly") });
    }
    if let Some(c) = c
        && (!c.seekable.is_empty() || c.bof_cached || c.eof_cached)
    {
        let mut v = if c.seekable.len() == 1 { tr("StatsValueRange") } else { tr_args(tr, "StatsValueRanges", &[&c.seekable.len().to_string()]) };
        if c.bof_cached {
            v = format!("{v} · {}", tr("StatsValueStartCached"));
        }
        if c.eof_cached {
            v = format!("{v} · {}", tr("StatsValueEndCached"));
        }
        r.push("StatsSeekable", v).graph = Some(GraphId::Seekable);
    }
    let hls = s.app.play.as_ref().is_some_and(|p| p.stream.is_hls);
    if !hls
        && let (Some(pos), Some(size)) = (p.f64("stream-pos"), p.f64("file-size").or_else(|| p.f64("stream-end")))
        && size > 0.0
    {
        r.push("StatsStreamPosition", format!("{} ({})", tr_args(tr, "StatsValueOfTotal", &[&format::bytes(pos), &format::bytes(size)]), format::percent(pos / size * 100.0)));
    }
    let mut cache = Section::new("network-cache", tr("StatsSectionCache"));
    cache.rows = r.rows;
    out.push(cache);
    // Stream.
    let mut r = Rows::new(tr);
    if let Some(play) = &s.app.play {
        let url = super::redact::redact(&play.stream.url);
        r.push("StatsUrl", if s.report { url } else { format::short_url(&url) }).mono = true;
        let proto = match play.stream.url.split_once("://") {
            Some((scheme, _)) => scheme.to_ascii_lowercase(),
            None => "file".into(),
        };
        r.push("LabelProtocol", proto);
    }
    r.opt_mono(
        "StatsContainerFormat",
        join(vec![
            p.str("file-format").unwrap_or("").to_string(),
            p.str("current-demuxer").map(|d| format!("({d})")).unwrap_or_default(),
            p.f64("demuxer-start-time").filter(|t| *t != 0.0).map(|t| format!("start {}", format::secs(t))).unwrap_or_default(),
        ])
        .map(|s| s.replace(" · (", " (")),
    );
    r.opt("StatsViaNetwork", p.bool("demuxer-via-network").map(|b| yes_no(tr, b)));
    if hls {
        let container = s.app.play.as_ref().and_then(|p| p.source.transcoding_container.clone()).unwrap_or_default();
        let segments = match container.as_str() {
            "mp4" => "HLS fMP4".to_string(),
            "ts" => "HLS MPEG-TS".to_string(),
            "" => "HLS".to_string(),
            other => format!("HLS {other}"),
        };
        let variant = p.at_f64("current-tracks/video", "hls-bitrate").map(|b| format!("variant {}", format::bitrate(b))).unwrap_or_default();
        r.opt("StatsHls", join(vec![segments, variant]));
    }
    r.opt("StatsLiveStream", s.app.play.as_ref().and_then(|p| p.stream.live_stream_id.as_deref().map(format::short_id)));
    let mut st = Section::new("network-stream", tr("StatsSectionStream"));
    st.rows = r.rows;
    out.push(st);
    // Connection.
    let mut r = Rows::new(tr);
    r.opt(
        "StatsServer",
        s.app.server_url.as_ref().map(|u| {
            let base = format::short_url(&super::redact::redact(u));
            match &s.app.connection_mode {
                Some(m) => format!("{base} · {m}"),
                None => base,
            }
        }),
    );
    if let Some(e) = s.app.endpoint {
        r.push(
            "StatsEndpoint",
            format!(
                "{} · {}",
                tr(if e.is_in_network { "StatsValueInNetwork" } else { "StatsValueNotInNetwork" }),
                tr(if e.is_local { "StatsValueLoopback" } else { "StatsValueNotLoopback" })
            ),
        );
    }
    r.opt("StatsClientAddress", s.app.session.as_ref().and_then(|x| x.remote_end_point.clone()));
    if let Some(play) = &s.app.play {
        let cap = play.max_bitrate.or(s.app.quality_cap).filter(|b| *b > 0).map(|b| format!("{} {}", tr("StatsValueCap"), format::bitrate(b as f64)));
        let mode = if play.auto_bitrate { tr("StatsValueAuto") } else { tr("StatsValueManual") };
        r.push("StatsQualitySetting", join(vec![mode, cap.unwrap_or_default()]).unwrap_or_default());
    }
    r.opt(
        "StatsBitrateTest",
        s.app.bitrate_test.map(|(bps, age)| format!("{} {} · {}", tr("StatsValueMeasured"), format::bitrate(bps), tr_args(tr, "StatsValueAgo", &[&format::age(age)]))),
    );
    if let (Some(last), Some(sum)) = (s.app.api_latency_last, s.app.api_latency) {
        r.push("StatsApiLatency", format!("{} ms ({} {}, {} {})", last.round() as i64, tr("StatsAvg"), sum.mean.round() as i64, tr("StatsMax"), sum.max.round() as i64))
            .graph = Some(GraphId::ApiLatency);
    }
    let mut conn = Section::new("network-connection", tr("StatsSectionConnection"));
    conn.rows = r.rows;
    out.push(conn);
    let mut graphs = Section::new("network-graphs", tr("StatsSectionGraphs"));
    graphs.graphs =
        vec![GraphId::Network, GraphId::Buffer, GraphId::CacheMemory, GraphId::VideoBitrate, GraphId::AudioBitrate, GraphId::Seekable, GraphId::ApiLatency];
    out.push(graphs);
    out.retain(|s| !s.is_empty());
    out
}

// ------------------------------------------------------------------------------------ Jellyfin

/// Jellyfin's own rows, exactly as `stats::build()` makes them (same labels, order).
pub fn legacy_categories(s: &Snapshot, tr: Tr) -> Vec<stats::Category> {
    let Some(play) = &s.app.play else { return Vec::new() };
    let session = s.app.session.clone().unwrap_or_default();
    stats::build(
        &stats::StatsInput {
            player_name: if play.is_audio { "MPV Audio Player" } else { "MPV Video Player" },
            url: &play.stream.url,
            is_video: play.is_video,
            session: &session,
            source: &play.source,
            audio_index: play.audio_index,
        },
        tr,
    )
}

fn jellyfin(s: &Snapshot, tr: Tr) -> Vec<Section> {
    let mut out = Vec::new();
    let tidy = |v: &str| v.split_whitespace().collect::<Vec<_>>().join(" ");
    for (i, c) in legacy_categories(s, tr).into_iter().enumerate() {
        let mut sec = Section::new(LEGACY_KEYS[i.min(LEGACY_KEYS.len() - 1)], c.name);
        sec.rows = c.rows.into_iter().map(|(l, v)| Row { label: tidy(&l), value: tidy(&v), ..Default::default() }).collect();
        out.push(sec);
    }
    let Some(play) = &s.app.play else { return out };
    let mut r = Rows::new(tr);
    let method_word = |m: &jellyfin_api::models::PlayMethod| match m {
        jellyfin_api::models::PlayMethod::DirectPlay => tr("StatsValueDirectPlay"),
        jellyfin_api::models::PlayMethod::DirectStream => tr("StatsValueDirectStream"),
        jellyfin_api::models::PlayMethod::Transcode => tr("StatsValueTranscode"),
        other => enum_str(other),
    };
    let local = method_word(&play.stream.play_method);
    let server = s.app.session.as_ref().and_then(|x| x.play_state.as_ref()).and_then(|p| p.play_method.as_ref());
    r.push(
        "StatsPlayMethodLocal",
        match server {
            Some(sv) if *sv == play.stream.play_method => tr_args(tr, "StatsValueServerAgreesFmt", &[&local]),
            Some(sv) => tr_args(tr, "StatsValueServerSaysFmt", &[&local, &method_word(sv)]),
            None => local.clone(),
        },
    );
    let ti = s.app.session.as_ref().and_then(|x| x.transcoding_info.clone());
    if ti.is_none()
        && let Some(reasons) = crate::video::stream::query_param(&play.stream.url, "TranscodeReasons")
    {
        let words: Vec<String> = reasons.split(',').filter(|r| !r.is_empty()).map(tr).collect();
        if !words.is_empty() {
            r.push("StatsTranscodeReasonsUrl", words.join("\n"));
        }
    }
    if let Some(t) = &ti {
        if let Some(hw) = &t.hardware_acceleration_type {
            let name = enum_str(hw);
            let video_transcode = !t.is_video_direct.unwrap_or(false) && t.video_codec.is_some();
            let (v, tone) = if name == "none" {
                (tr("StatsValueSoftwareTranscode"), if video_transcode { Tone::Warn } else { Tone::Normal })
            } else {
                (name.to_uppercase(), Tone::Normal)
            };
            r.push_t("StatsTranscodeHw", v, tone);
        }
        r.opt(
            "StatsTranscodeOutput",
            join(vec![
                t.container.clone().unwrap_or_default(),
                match (t.width, t.height) {
                    (Some(w), Some(h)) => format::resolution(w as i64, h as i64),
                    _ => String::new(),
                },
                t.bitrate.filter(|b| *b > 0).map(|b| format::bitrate(b as f64)).unwrap_or_default(),
                t.audio_channels.filter(|c| *c > 0).map(|c| format!("{c} ch")).unwrap_or_default(),
            ]),
        );
        if let Some(ahead) = transcode_ahead(s) {
            let tone = if ahead < 10.0 { Tone::Warn } else { Tone::Normal };
            r.push_t("StatsTranscodeAhead", tr_args(tr, "StatsValueAheadOfPlayback", &[&format::secs(ahead)]), tone).graph = Some(GraphId::Transcode);
        }
    }
    // Words, not ✓ / ✗ (the UI font has no ✗, and a mark alone is colour-free but word-free).
    let methods = [
        (play.source.supports_direct_play, tr("StatsValueDirectPlay")),
        (play.source.supports_direct_stream, tr("StatsValueDirectStream")),
        (play.source.supports_transcoding, tr("StatsValueTranscode")),
    ];
    let yes: Vec<String> = methods.iter().filter(|(b, _)| *b == Some(true)).map(|(_, w)| w.to_lowercase()).collect();
    let no: Vec<String> = methods.iter().filter(|(b, _)| *b != Some(true)).map(|(_, w)| w.to_lowercase()).collect();
    r.push(
        "StatsDirectSupport",
        match (yes.is_empty(), no.is_empty()) {
            (_, true) => yes.join(", "),
            (true, false) => tr("StatsValueNone"),
            (false, false) => tr_args(tr, "StatsValueSupportsNot", &[&yes.join(", "), &no.join(", ")]),
        },
    );
    r.opt(
        "StatsMediaSource",
        join(vec![
            play.source.name.clone().map(|n| format!("\"{}\"", super::redact::redact(&n))).unwrap_or_default(),
            play.source.protocol.as_ref().map(enum_str).unwrap_or_default(),
            match play.source.is_remote {
                Some(true) => tr("StatsValueRemote"),
                Some(false) => tr("StatsValueLocal"),
                None => String::new(),
            },
            play.source.video_type.as_ref().map(enum_str).unwrap_or_default(),
            if play.source.has_segments == Some(true) { tr("StatsValueHasSegments") } else { String::new() },
        ]),
    );
    let id = |i: &str| if s.report { i.to_string() } else { format::short_id(i) };
    r.opt(
        "StatsIds",
        join(vec![
            play.stream.play_session_id.as_deref().map(|i| format!("session {}", id(i))).unwrap_or_default(),
            play.stream.media_source_id.as_deref().or(play.source.id.as_deref()).map(|i| format!("source {}", id(i))).unwrap_or_default(),
            if play.item_id.is_empty() { String::new() } else { format!("item {}", id(&play.item_id)) },
        ]),
    );
    if let Some(prof) = &s.app.profile {
        r.opt("StatsDeviceProfile", device_profile_text(prof, s.app.native_output, tr));
    }
    r.opt("StatsServerVersion", s.app.server_version.clone());
    if let Some(at) = s.app.session.as_ref().and_then(|x| x.last_playback_check_in.as_deref())
        && let Ok(t) = chrono::DateTime::parse_from_rfc3339(at)
    {
        let age = (chrono::Utc::now() - t.with_timezone(&chrono::Utc)).num_milliseconds() as f64 / 1000.0;
        if (0.0..86400.0 * 365.0).contains(&age) {
            r.push("StatsLastCheckIn", tr_args(tr, "StatsValueAgo", &[&format::age(age)]));
        }
    }
    let mut det = Section::new("jellyfin-session", tr("StatsSessionDetails"));
    det.rows = r.rows;
    out.push(det);
    let mut g = Section::new("jellyfin-graphs", tr("StatsSectionGraphs"));
    if is_transcoding(s) {
        g.graphs.push(GraphId::Transcode);
    }
    g.graphs.push(GraphId::ApiLatency);
    out.push(g);
    out
}

const LEGACY_KEYS: &[&str] = &["legacy-0", "legacy-1", "legacy-2", "legacy-3", "legacy-4", "legacy-5"];

/// Transcoded position − playback position, in seconds.
pub fn transcode_ahead(s: &Snapshot) -> Option<f64> {
    let t = s.app.session.as_ref()?.transcoding_info.as_ref()?;
    let pct = t.completion_percentage?;
    let play = s.app.play.as_ref()?;
    let duration = play.duration;
    if duration <= 0.0 {
        return None;
    }
    let start = crate::video::stream::query_param(&play.stream.url, "StartTimeTicks")
        .and_then(|v| v.parse::<i64>().ok())
        .map(|t| t as f64 / 10_000_000.0)
        .unwrap_or(0.0);
    // CompletionPercentage covers the transcoded span from the start position.
    let transcoded = start + pct / 100.0 * (duration - start);
    let pos = s.props.f64("time-pos").unwrap_or(play.position) + play.stream.transcoding_offset_ticks as f64 / 10_000_000.0;
    Some(transcoded - pos)
}

fn device_profile_text(p: &crate::video::device_profile::ProfileSettings, native: bool, tr: Tr) -> Option<String> {
    let mut parts = Vec::new();
    if let Some(w) = p.max_video_width.filter(|w| *w > 0) {
        parts.push(format!("max {w} px"));
    }
    let prefers = [p.preferred_transcode_video_codec.clone().unwrap_or_default(), if p.prefer_transcode_to_h265 { "hevc".into() } else { String::new() }]
        .into_iter()
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>();
    if !prefers.is_empty() {
        parts.push(format!("prefers {}", prefers.join(",")));
    }
    if !p.audio_channels.is_empty() {
        parts.push(format!("{} ch", p.audio_channels));
    }
    if p.prefer_fmp4 {
        parts.push("fMP4".into());
    }
    if p.render_pgs {
        parts.push("PGS rendered".into());
    }
    if let Some(b) = p.max_streaming_bitrate.filter(|b| *b > 0) {
        parts.push(format!("max {}", format::bitrate(b as f64)));
    }
    for (on, name) in [
        (p.always_force_transcode, "force transcode"),
        (p.force_transcode_dovi, "force_transcode_dovi"),
        (p.force_transcode_hdr, "force_transcode_hdr"),
        (p.force_transcode_hi10p, "force_transcode_hi10p"),
        (p.force_transcode_hevc, "force_transcode_hevc"),
        (p.force_transcode_av1, "force_transcode_av1"),
        (p.force_transcode_4k, "force_transcode_4k"),
    ] {
        if on {
            parts.push(name.into());
        }
    }
    let mut v = parts.join(" · ");
    if native && p.force_transcode_dovi {
        v = format!("{v} ({})", tr("StatsNoteDoviIgnored"));
    }
    (!v.is_empty()).then_some(v)
}

// ------------------------------------------------------------------------------------ mpv

/// Options listed on the mpv page, by group.
pub const OPTION_GROUPS: &[(&str, &[&str])] = &[
    ("StatsOptOutput", &["vo", "gpu-api", "gpu-context", "swapchain-depth", "video-output-levels"]),
    ("StatsOptDecoding", &["hwdec", "hwdec-codecs", "hwdec-image-format", "vd-lavc-dr", "vd-lavc-threads", "vd-lavc-film-grain", "deinterlace"]),
    (
        "StatsOptTiming",
        &["video-sync", "display-fps-override", "interpolation", "tscale", "scale", "cscale", "dscale", "deband", "dither-depth"],
    ),
    ("StatsOptAspect", &["video-aspect-override", "panscan", "video-zoom", "video-unscaled", "keepaspect"]),
    (
        "StatsOptHdr",
        &[
            "tone-mapping",
            "tone-mapping-mode",
            "gamut-mapping-mode",
            "hdr-compute-peak",
            "hdr-peak-percentile",
            "allow-delayed-peak-detect",
            "target-colorspace-hint",
            "target-colorspace-hint-mode",
            "target-colorspace-hint-strict",
            "target-peak",
            "target-trc",
            "target-prim",
            "target-gamut",
            "target-contrast",
            "icc-profile-auto",
        ],
    ),
    (
        "StatsOptCache",
        &[
            "cache",
            "cache-secs",
            "cache-pause",
            "cache-pause-wait",
            "cache-pause-initial",
            "demuxer-max-bytes",
            "demuxer-max-back-bytes",
            "demuxer-readahead-secs",
            "demuxer-hysteresis-secs",
            "cache-on-disk",
        ],
    ),
    ("StatsOptAudioSubs", &["audio-spdif", "audio-exclusive", "audio-channels", "audio-device", "volume-max", "sub-ass-override", "blend-subtitles"]),
];

/// Options read by other rows (beyond the mpv page list).
pub const ROW_OPTIONS: &[&str] = &[
    "sub-use-margins",
    "hdr-reference-white",
    "target-colorspace-hint-strict",
    "d3d11-adapter",
    "d3d11-output-format",
    "d3d11-output-csp",
    "d3d11-flip",
    "d3d11-sync-interval",
    "d3d11-feature-level",
    "d3d11va-zero-copy",
    "vd-lavc-dr",
    "audio-delay",
];

/// Every option the panel reads.
pub fn all_options() -> Vec<&'static str> {
    let mut v: Vec<&'static str> = OPTION_GROUPS.iter().flat_map(|(_, o)| o.iter().copied()).collect();
    v.extend(ROW_OPTIONS.iter().copied());
    v.sort_unstable();
    v.dedup();
    v.retain(|o| !super::redact::is_denied(o));
    v
}

fn mpv_page(s: &Snapshot, tr: Tr) -> Vec<Section> {
    let p = s.props;
    let mut out = Vec::new();
    let mut r = Rows::new(tr);
    r.opt_mono("StatsMpvVersion", p.str("mpv-version").map(str::to_owned));
    r.opt_mono("StatsClientApi", s.app.client_api.clone());
    r.opt_mono("StatsFfmpegVersion", p.str("ffmpeg-version").map(str::to_owned));
    if p.has("libplacebo-version") {
        r.opt_mono("StatsLibplaceboVersion", p.str("libplacebo-version").map(str::to_owned));
    }
    r.opt_mono("StatsLibassVersion", p.i64("libass-version").map(format::libass_version));
    if p.has("subrandr-version") {
        r.opt_mono("StatsSubrandrVersion", p.str("subrandr-version").map(str::to_owned));
    }
    r.opt_mono("StatsMpvPlatform", p.str("platform").map(str::to_owned));
    r.opt_mono("StatsBuildConfig", p.str("mpv-configuration").map(super::redact::redact));
    r.opt_mono("StatsLibmpvPath", s.app.libmpv_path.clone());
    let mut ver = Section::new("mpv-versions", tr("StatsSectionVersions"));
    ver.rows = r.rows;
    out.push(ver);
    // Drivers.
    let mut r = Rows::new(tr);
    for (label, prop) in [
        ("current-vo", "current-vo"),
        ("current-gpu-context", "current-gpu-context"),
        ("current-ao", "current-ao"),
        ("hwdec-current", "hwdec-current"),
        ("hwdec-interop", "hwdec-interop"),
        ("current-demuxer", "current-demuxer"),
        ("player-operation-mode", "player-operation-mode"),
    ] {
        if let Some(v) = p.node(prop).and_then(node_text).filter(|v| !v.is_empty()) {
            let row = r.raw(label.to_string(), v);
            row.mono = true;
        }
    }
    let mut drv = Section::new("mpv-drivers", tr("StatsSectionDrivers"));
    drv.rows = r.rows;
    out.push(drv);
    // Options in effect.
    let mut r = Rows::new(tr);
    for (group, names) in OPTION_GROUPS {
        let mut any = false;
        for name in *names {
            let Some(v) = p.option(name) else { continue };
            if !any {
                r.raw(tr(group), String::new());
                any = true;
            }
            let default = p.node(&format!("option-info/{name}/default-value")).and_then(node_text);
            let row = r.raw(name.to_string(), super::redact::redact(&option_display(name, &v, tr)));
            row.mono = true;
            row.strong = default.is_some_and(|d| d != v);
        }
    }
    let mut opts = Section::new("mpv-options", tr("StatsSectionOptions"));
    opts.rows = r.rows;
    if let Some(n) = s.app.mpv_conf_options {
        opts.note = tr_args(tr, "StatsNoteMpvConf", &[&n.to_string()]);
    }
    out.push(opts);
    // Tracks.
    let mut r = Rows::new(tr);
    if let Some(list) = p.node("track-list").and_then(Node::as_array) {
        for t in list {
            let g = |k: &str| t.get(k).and_then(Node::as_str).unwrap_or("");
            let b = |k: &str| t.get(k).and_then(Node::as_bool).unwrap_or(false);
            let id = t.get("id").and_then(Node::as_i64).unwrap_or(0);
            let mut flags = Vec::new();
            if b("selected") {
                flags.push("●".to_string());
            }
            for f in ["default", "forced", "external", "image"] {
                if b(f) {
                    flags.push(f.to_string());
                }
            }
            let title = t.get("title").and_then(Node::as_str).map(|x| format!("\"{}\"", super::redact::redact(x))).unwrap_or_default();
            let ext = t.get("external-filename").and_then(Node::as_str).map(|x| format::short_source(&super::redact::redact(x))).unwrap_or_default();
            let v = [g("codec").to_string(), g("lang").to_string(), title, flags.join(" "), ext].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" ");
            let row = r.raw(format!("#{id} {}", g("type")), v);
            row.mono = true;
            row.strong = b("selected");
        }
    }
    let mut tracks = Section::new("mpv-tracks", tr("StatsSectionTracks"));
    tracks.rows = r.rows;
    out.push(tracks);
    // Chapters and editions.
    let mut r = Rows::new(tr);
    if let Some(n) = p.i64("chapters").filter(|n| *n > 0) {
        let cur = p.i64("chapter").unwrap_or(-1);
        let title = p
            .node("chapter-list")
            .and_then(Node::as_array)
            .and_then(|a| a.get(cur.max(0) as usize))
            .and_then(|c| c.get("title").and_then(Node::as_str))
            .map(|t| format!(" · \"{}\"", super::redact::redact(t)))
            .unwrap_or_default();
        r.push("StatsChapter", format!("{} / {n}{title}", cur + 1));
    }
    if let Some(n) = p.i64("editions").filter(|n| *n > 1) {
        r.push("StatsEdition", format!("{} / {n}", p.i64("current-edition").unwrap_or(0) + 1));
    }
    let mut ch = Section::new("mpv-chapters", tr("StatsSectionChapters"));
    ch.rows = r.rows;
    out.push(ch);
    // Metadata.
    let mut r = Rows::new(tr);
    for prop in ["filtered-metadata", "chapter-metadata"] {
        if let Some(m) = p.node(prop).and_then(Node::as_map) {
            for (k, v) in m {
                if let Some(t) = node_text(v) {
                    r.raw(k.clone(), super::redact::redact(&t)).mono = true;
                }
            }
        }
    }
    let mut meta = Section::new("mpv-metadata", tr("StatsSectionMetadata")).collapsible(true);
    meta.rows = r.rows;
    out.push(meta);
    // Key bindings (only when the property exists).
    if p.has("input-bindings") {
        let mut kb = Section::new("mpv-bindings", tr("StatsSectionKeyBindings")).collapsible(true);
        if (s.expanded)("mpv-bindings") {
            kb.rows = binding_rows(p.node("input-bindings"));
            if kb.rows.is_empty() {
                kb.empty = tr("StatsValueNone");
            }
        } else {
            kb.empty = tr("StatsNoteExpandToRead");
        }
        out.push(kb);
    }
    // mpv internals (opt-in).
    let mut perf = Section::new("mpv-internals", tr("StatsSectionInternals")).collapsible(true);
    perf.note = tr("StatsNotePerfInfo");
    if (s.expanded)("mpv-internals") {
        if let Some(a) = p.node("perf-info").and_then(Node::as_array) {
            for e in a {
                let name = e.get("name").and_then(Node::as_str).unwrap_or("?");
                let v = e.get("text").and_then(Node::as_str).map(str::to_owned).or_else(|| e.get("value").and_then(node_text)).unwrap_or_default();
                perf.rows.push(Row { label: name.to_string(), value: v, mono: true, ..Default::default() });
            }
        }
        if perf.rows.is_empty() {
            perf.empty = tr("StatsEmptyCollecting");
        }
    }
    out.push(perf);
    out.retain(|s| !s.is_empty());
    out
}

/// `input-bindings` sorted like `stats.lua`: by command subject, modifier count, key; the
/// builtin and default sections left out (default bindings are off).
pub fn binding_rows(n: Option<&Node>) -> Vec<Row> {
    let Some(a) = n.and_then(Node::as_array) else { return Vec::new() };
    let mut v: Vec<(String, String, String)> = a
        .iter()
        .filter_map(|b| {
            let section = b.get("section").and_then(Node::as_str).unwrap_or("");
            if section == "default" || section.starts_with("builtin") || b.get("is_weak").and_then(Node::as_bool) == Some(true) {
                return None;
            }
            let key = b.get("key").and_then(Node::as_str)?.to_string();
            let cmd = b.get("cmd").and_then(Node::as_str).unwrap_or("").to_string();
            let comment = b.get("comment").and_then(Node::as_str).unwrap_or("").to_string();
            Some((key, cmd, comment))
        })
        .collect();
    // The command's subject: the property of set / cycle / add…, else the command name.
    let subject = |cmd: &str| {
        let mut w = cmd.split_whitespace().filter(|w| !w.starts_with("no-osd") && !w.starts_with("osd-"));
        let first = w.next().unwrap_or("");
        if matches!(first, "set" | "cycle" | "add" | "multiply" | "cycle-values" | "toggle" | "change-list") {
            w.next().unwrap_or(first).to_string()
        } else {
            first.to_string()
        }
    };
    v.sort_by(|a, b| {
        subject(&a.1)
            .cmp(&subject(&b.1))
            .then(a.0.matches('+').count().cmp(&b.0.matches('+').count()))
            .then(a.0.cmp(&b.0))
    });
    v.into_iter()
        .map(|(k, c, comment)| Row {
            label: k,
            value: super::redact::redact(&if comment.is_empty() { c } else { format!("{c}  # {comment}") }),
            mono: true,
            ..Default::default()
        })
        .collect()
}

// ------------------------------------------------------------------------------------ System

/// Host rows (System page; the debug overlay's host facts come from the same values).
pub fn host_rows(s: &Snapshot, tr: Tr) -> Vec<Row> {
    let a = s.app;
    let mut r = Rows::new(tr);
    r.push("StatsAppVersion", s.app_version());
    r.opt("StatsPlatform", Some(a.platform.clone()));
    let ui = &s.renderer.ui;
    let way = if ui.software { tr("StatsValueSoftwareRenderer") } else { ui.graphics.clone() };
    r.opt("StatsToolkit", join(vec![ui.toolkit.clone(), way]));
    if let Some(g) = s.renderer.gl.as_ref().filter(|_| ui.shares_opengl) {
        let ctx = match g.context {
            GlContextKind::Wgl => "WGL",
            GlContextKind::Egl => "EGL",
            GlContextKind::Glx => "GLX",
            GlContextKind::Unknown => "",
        };
        r.push("StatsUiGl", join(vec![g.vendor.clone(), g.renderer.clone(), g.version.clone(), format!("GLSL {}", g.glsl), ctx.into()]).unwrap_or_default());
    }
    r.opt("StatsWindow", a.window.clone());
    if !a.screens.is_empty() {
        r.push("StatsScreens", a.screens.join("\n"));
    }
    if let Some(p) = &a.process {
        r.push(
            "StatsProcessCpu",
            format!(
                "{} ({} {}) · {} {}",
                format::percent(p.cpu_all),
                tr("StatsValueOfThreads"),
                p.cores,
                format::percent(p.cpu_core),
                tr("StatsValueOfOneCore")
            ),
        )
        .graph = Some(GraphId::Cpu);
        r.opt(
            "StatsProcessMemory",
            join(vec![
                p.working_set.map(|w| format!("{} {}", format::bytes(w), tr("StatsWorkingSetLower"))).unwrap_or_default(),
                p.private.map(|w| format!("{} {}", format::bytes(w), tr("StatsPrivateLower"))).unwrap_or_default(),
            ]),
        );
        r.opt("StatsThreads", p.threads.map(|t| t.to_string()));
        r.opt("StatsUptime", p.uptime.map(format::uptime));
    }
    r.opt_mono("StatsLogPath", (!ui.log_path.is_empty()).then(|| ui.log_path.clone()));
    r.opt("StatsUserAgent", (!a.user_agent.is_empty()).then(|| a.user_agent.clone()));
    r.rows
}

fn system(s: &Snapshot, tr: Tr) -> Vec<Section> {
    let mut sec = Section::new("system", String::new());
    sec.rows = host_rows(s, tr);
    sec.note = tr("StatsNoteProcess");
    let mut g = Section::new("system-graphs", tr("StatsSectionGraphs"));
    g.graphs = vec![GraphId::Cpu, GraphId::Memory];
    vec![sec, g]
}

/// Build a page.
pub fn build(page: Page, s: &Snapshot, tr: Tr) -> Vec<Section> {
    match page {
        Page::Overview => overview(s, tr),
        Page::Video => video(s, tr),
        Page::Audio => audio(s, tr),
        Page::Graphics => graphics(s, tr),
        Page::Timing => timing(s, tr),
        Page::Network => network(s, tr),
        Page::Jellyfin => jellyfin(s, tr),
        Page::Mpv => mpv_page(s, tr),
        Page::System => system(s, tr),
    }
}

/// Every graph a page shows (its sections' graphs and row graphs).
pub fn page_graphs(sections: &[Section]) -> Vec<GraphId> {
    let mut v = Vec::new();
    for s in sections {
        if s.collapsed {
            continue;
        }
        for g in &s.graphs {
            if !v.contains(g) {
                v.push(*g);
            }
        }
    }
    v
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::renderer::{DetectInput, OutputStatus, SniffState, detect};
    use crate::video::player::info::snapshot::{AppFacts, Derived, PlayFacts};
    use crate::video::player::info::source::MapSource;
    use super::super::output::{OutputMode, Program};
    use jellyfin_api::models::{MediaSourceInfo, PlayerStateInfo, SessionInfoDto, TranscodingInfo};
    use serde_json::json;

    fn en(k: &str) -> String {
        crate::text::english(k)
    }

    fn src() -> MapSource {
        MapSource::default()
            .with("current-vo", "gpu-next")
            .with("current-gpu-context", "d3d11")
            .with("vo-configured", Node::Flag(true))
            .node("video-params", json!({"w": 3840, "h": 2160, "dw": 3840, "dh": 2160, "pixelformat": "d3d11", "hw-pixelformat": "p010", "gamma": "pq", "primaries": "bt.2020", "max-luma": 1000.0, "min-luma": 0.005, "max-cll": 1000.0, "max-fall": 400.0}))
            .node("video-dec-params", json!({"w": 3840, "h": 2160, "pixelformat": "d3d11", "hw-pixelformat": "p010", "colormatrix": "bt.2020-ncl", "colorlevels": "limited", "primaries": "bt.2020", "gamma": "pq"}))
            .node("video-target-params", json!({"gamma": "pq", "primaries": "bt.2020", "max-luma": 800.0}))
            .node("current-tracks/video", json!({"id": 1, "codec": "hevc", "codec-desc": "HEVC (High Efficiency Video Coding)", "codec-profile": "Main 10", "decoder": "hevc"}))
            .node("osd-dimensions", json!({"w": 1920, "h": 1080, "ml": 0, "mr": 0, "mt": 0, "mb": 0}))
            .with("estimated-vf-fps", 23.976)
            .with("hwdec-current", "d3d11va")
            .with("options/hwdec", "auto-safe")
            .with("options/demuxer-max-bytes", Node::Int(75 * 1024 * 1024))
            .with("frame-drop-count", Node::Int(3))
            .with("decoder-frame-drop-count", Node::Int(0))
            .with("pause", Node::Flag(false))
    }

    fn info(src: &MapSource, status: OutputStatus) -> super::super::renderer::RendererInfo {
        detect(&DetectInput { src, status, sniff: &SniffState::default(), gl: None, card: None, has_file: true, ui: &Program { graphics: "OpenGL".into(), ..Default::default() } })
    }

    fn native() -> OutputStatus {
        OutputStatus { requested: OutputMode::Native, effective: OutputMode::Native, reason: None }
    }

    fn app() -> AppFacts {
        AppFacts {
            play: Some(PlayFacts {
                is_video: true,
                source: MediaSourceInfo {
                    container: Some("mkv".into()),
                    bitrate: Some(58_200_000),
                    media_streams: Some(vec![MediaStream {
                        r#type: Some(MediaStreamType::Video),
                        codec: Some("hevc".into()),
                        width: Some(3840),
                        height: Some(2160),
                        ..Default::default()
                    }]),
                    ..Default::default()
                },
                stream: crate::video::stream::StreamInfo {
                    url: format!("http://srv/Videos/1/stream.mkv?Static=true&api_key={}", "a".repeat(32)),
                    play_method: PlayMethod::DirectPlay,
                    play_session_id: None,
                    media_source_id: None,
                    live_stream_id: None,
                    transcoding_offset_ticks: 0,
                    is_hls: false,
                },
                duration: 7200.0,
                ..Default::default()
            }),
            endpoint: Some(crate::video::stream::Endpoint { is_in_network: true, is_local: false }),
            ..Default::default()
        }
    }

    fn with_snapshot<R>(src: &MapSource, app: &AppFacts, derived: &Derived, status: OutputStatus, f: impl FnOnce(&Snapshot) -> R) -> R {
        let info = info(src, status);
        let exp = |_: &str| false;
        let s = Snapshot { props: src, app, renderer: &info, derived, log_lines: &[], expanded: &exp, report: false };
        f(&s)
    }

    #[test]
    fn overview_rows_native_hdr() {
        let d = Derived { frames_played: 41_210, ..Default::default() };
        with_snapshot(&src(), &app(), &d, native(), |s| {
            let rows = overview_rows(s, &en);
            let get = |k: &str| rows.iter().find(|r| r.label == en(k)).map(|r| (r.value.clone(), r.tone));
            assert_eq!(get("StatsGraphics").unwrap().0, "Video D3D11 (gpu-next, native) · UI OpenGL");
            assert_eq!(get("StatsDecoder").unwrap().0, "HEVC Main 10 · d3d11va (zero-copy)");
            assert_eq!(get("StatsVideo").unwrap().0, "3840×2160 · 23.976 fps · 10-bit · HDR10");
            assert_eq!(get("StatsOutput").unwrap().0, "HDR10, tone-mapped to 800 cd/m² (display peak) · ×0.50");
            assert_eq!(get("StatsStream").unwrap().0, "Direct play · 58.2 Mbps · local network");
            let (frames, tone) = get("StatsFrames").unwrap();
            assert!(frames.starts_with("3 dropped in 28:38"), "{frames}");
            assert_eq!(tone, Tone::Normal);
            // Missing sources hide rows: no audio track, no cache state.
            assert!(get("StatsAudio").is_none());
            assert!(get("StatsBuffer").is_none());
            assert!(rows.iter().all(|r| !r.value.contains("N/A")));
        });
    }

    #[test]
    fn decoder_tones() {
        let sw = src().with("hwdec-current", "no").with("options/vd-lavc-threads", Node::Int(0));
        with_snapshot(&sw, &app(), &Derived::default(), native(), |s| {
            let (v, t) = decoder_value(s, &en).unwrap();
            assert_eq!(v, "HEVC Main 10 · software (auto threads)");
            assert_eq!(t, Tone::Warn);
        });
        let copy = src().with("hwdec-current", "d3d11va-copy");
        with_snapshot(&copy, &app(), &Derived::default(), native(), |s| {
            let (v, t) = decoder_value(s, &en).unwrap();
            assert!(v.ends_with("d3d11va-copy (copy-back)"), "{v}");
            assert_eq!(t, Tone::Normal);
        });
    }

    #[test]
    fn buffer_under_two_seconds_is_bad_and_readahead_has_no_target() {
        let d = Derived {
            cache: Some(snapshot::CacheState { cache_end: Some(11.5), reader_pts: Some(10.0), fw_bytes: Some(39_321_600.0), ..Default::default() }),
            ..Default::default()
        };
        with_snapshot(&src(), &app(), &d, native(), |s| {
            let rows = overview_rows(s, &en);
            let b = rows.iter().find(|r| r.label == en("StatsBuffer")).unwrap();
            assert_eq!(b.value, "1.5 s · 50 %");
            assert_eq!(b.tone, Tone::Bad);
            assert_eq!(b.graph, Some(GraphId::Buffer));
        });
    }

    #[test]
    fn pipeline_cells_dim_when_unchanged_and_filtered_only_with_vf() {
        let t = pipeline_table(
            vec!["J".into(), "D".into(), "O".into()],
            vec![("Primaries".into(), vec![Some("bt2020".into()), Some("bt2020".into()), Some("bt.709".into())]), ("Empty".into(), vec![None, None, None])],
        )
        .unwrap();
        assert_eq!(t.rows.len(), 1);
        assert_eq!(t.rows[0].1[1].1, Tone::Dim);
        assert_eq!(t.rows[0].1[2].1, Tone::Normal);
        with_snapshot(&src(), &app(), &Derived::default(), native(), |s| {
            let v = video(s, &en);
            let table = v.iter().find(|x| x.key == "video-pipeline").unwrap().table.clone().unwrap();
            assert_eq!(table.columns.len(), 3);
        });
        let vf = src()
            .node("vf", json!([{"name": "crop", "params": {"w": "100"}}]))
            .node("video-out-params", json!({"w": 100, "h": 2160}));
        with_snapshot(&vf, &app(), &Derived::default(), native(), |s| {
            let v = video(s, &en);
            let table = v.iter().find(|x| x.key == "video-pipeline").unwrap().table.clone().unwrap();
            assert_eq!(table.columns.len(), 4);
        });
    }

    #[test]
    fn narrow_tables_keep_three_value_columns() {
        let t = pipeline_table(
            vec!["J".into(), "D".into(), "F".into(), "O".into()],
            vec![
                ("Size".into(), vec![Some("100×100".into()), Some("200×200".into()), Some("100×100".into()), Some("100×100".into())]),
                ("Only decoded".into(), vec![None, Some("x".into()), None, None]),
            ],
        )
        .unwrap();
        let mut secs = vec![
            Section { key: "video-pipeline", table: Some(t.clone()), ..Default::default() },
            // The pass table also has four columns: untouched.
            Section { key: "graphics-passes", table: Some(t), ..Default::default() },
        ];
        narrow_tables(&mut secs, &en);
        let v = secs[0].table.as_ref().unwrap();
        assert_eq!(v.columns, vec!["J".to_string(), "F".into(), "O".into()]);
        // Decoded collapses to a tooltip on the row label: the row that only had a Decoded value
        // stays, its fact in the tip.
        assert_eq!(v.rows.len(), 2);
        assert_eq!(v.tips, vec!["D: 200×200".to_string(), "D: x".into()]);
        assert!(v.rows[1].1.iter().all(|c| c.0.is_empty()));
        // Filtered now sits next to Jellyfin: equal, so dim; Output equal to Filtered: dim.
        assert_eq!(v.rows[0].1.iter().map(|c| c.1).collect::<Vec<_>>(), vec![Tone::Normal, Tone::Dim, Tone::Dim]);
        assert_eq!(secs[1].table.as_ref().unwrap().columns.len(), 4);
        // Three columns stay as they are.
        let mut three = vec![Section {
            key: "video-pipeline",
            table: pipeline_table(vec!["J".into(), "D".into(), "O".into()], vec![("A".into(), vec![Some("a".into()), Some("b".into()), Some("b".into())])]),
            ..Default::default()
        }];
        narrow_tables(&mut three, &en);
        assert_eq!(three[0].table.as_ref().unwrap().columns.len(), 3);
        assert!(three[0].table.as_ref().unwrap().tips.is_empty());
    }

    #[test]
    fn vaapi_copy_back_under_glx_says_why() {
        let glx = MapSource::default()
            .with("current-vo", "gpu")
            .with("current-gpu-context", "x11")
            .with("vo-configured", Node::Flag(true))
            .with("hwdec-current", "vaapi-copy")
            .with("options/hwdec", "auto-copy");
        with_snapshot(&glx, &app(), &Derived::default(), native(), |s| {
            let v = video(s, &en);
            let dec = v.iter().find(|x| x.key == "video-decoder").unwrap();
            let hw = dec.rows.iter().find(|r| r.label == en("StatsHwdec")).unwrap();
            assert!(hw.value.contains("GLX has no VA-API interop"), "{}", hw.value);
            // One pair of brackets: "vaapi-copy (copy-back, GLX has no VA-API interop)".
            assert!(!hw.value.contains("(copy-back ("), "{}", hw.value);
        });
        let egl = glx.clone().with("current-gpu-context", "x11egl");
        with_snapshot(&egl, &app(), &Derived::default(), native(), |s| {
            let v = video(s, &en);
            let dec = v.iter().find(|x| x.key == "video-decoder").unwrap();
            let hw = dec.rows.iter().find(|r| r.label == en("StatsHwdec")).unwrap();
            assert!(!hw.value.contains("GLX") && hw.value.contains("copy-back"), "{}", hw.value);
        });
    }

    #[test]
    fn normalisation_gain_from_the_audio_filter() {
        let af = Node::from_json(&json!([{"name": "lavfi-volume", "label": "jfnorm", "enabled": true, "params": {"volume": "-6.50dB"}}]));
        assert_eq!(normalization_from_af(Some(&af)), Some(-6.5));
        let other = Node::from_json(&json!([{"name": "scaletempo2", "params": {}}]));
        assert_eq!(normalization_from_af(Some(&other)), None);
        assert_eq!(normalization_from_af(None), None);
    }

    #[test]
    fn embedded_graphics_page_has_no_passes() {
        let e = MapSource::default().with("current-vo", "libmpv").with("vo-configured", Node::Flag(true));
        let status = OutputStatus { requested: OutputMode::Native, effective: OutputMode::Embedded, reason: Some("no alpha".into()) };
        with_snapshot(&e, &app(), &Derived::default(), status, |s| {
            let g = graphics(s, &en);
            let passes = g.iter().find(|x| x.key == "graphics-passes").unwrap();
            assert_eq!(passes.empty, "Not available in embedded mode");
            let head = &g[0].rows;
            let mode = head.iter().find(|r| r.label == en("StatsOutputMode")).unwrap();
            assert_eq!(mode.tone, Tone::Warn);
            assert!(mode.value.contains("fell back from Direct3D 11: no alpha"), "{}", mode.value);
            assert!(head.iter().any(|r| r.label == en("StatsAdapter")));
        });
    }

    #[test]
    fn why_it_is_another_output() {
        let e = MapSource::default().with("current-vo", "libmpv").with("vo-configured", Node::Flag(true));
        let reason = "a wallpaper program draws there".to_string();
        let status = OutputStatus { requested: OutputMode::Native, effective: OutputMode::Embedded, reason: Some(reason.clone()) };
        with_snapshot(&e, &app(), &Derived::default(), status, |s| {
            let g = graphics(s, &en);
            let mode = g[0].rows.iter().find(|r| r.label == en("StatsOutputMode")).unwrap();
            assert_eq!(mode.tone, Tone::Warn);
            assert!(mode.value.contains(&reason), "{}", mode.value);
        });
    }

    #[test]
    fn native_composition_hdr_passthrough_rows() {
        use super::super::output::HdrState;
        let comp = || OutputStatus {
            requested: OutputMode::Native,
            effective: OutputMode::Composition,
            reason: Some("a wallpaper program draws there".into()),
        };
        let mut a = app();
        a.output.hdr = Some(HdrState { passthrough: true, display_hdr: Some(true) });
        a.output.layer = Some("AMD Radeon(TM) 8060S Graphics · UI WGL_NV_DX_interop2".into());
        // A Dolby Vision source, the swap chain in HDR10 / PQ, mpv told to keep the source's colours.
        let dovi = src()
            .node("video-params", json!({"w": 3840, "h": 2160, "colormatrix": "dolbyvision", "gamma": "pq", "primaries": "bt.2020"}))
            .with("options/target-colorspace-hint", "yes")
            .with("options/target-colorspace-hint-mode", "source");
        with_snapshot(&dovi, &a, &Derived::default(), comp(), |s| {
            let g = graphics(s, &en);
            let head = &g[0].rows;
            let get = |k: &str| head.iter().find(|r| r.label == en(k)).map(|r| (r.value.clone(), r.tone));
            assert_eq!(get("StatsHdrPassthrough"), Some((en("StatsValueHdrPassedThrough"), Tone::Good)));
            assert_eq!(get("StatsDolbyVisionOutput").map(|v| v.0), Some(en("StatsValueDolbyVisionAsHdr10")));
            assert!(get("StatsVideoOutput").unwrap().0.contains("composition"), "{:?}", get("StatsVideoOutput"));
            assert_eq!(get("StatsCompositionLayer").unwrap().0, "AMD Radeon(TM) 8060S Graphics · UI WGL_NV_DX_interop2");
            // Native fell back to native composition: still Direct3D 11, the native window is what was left.
            let (mode, tone) = get("StatsOutputMode").unwrap();
            assert_eq!(tone, Tone::Warn);
            assert!(mode.starts_with(&en("StatsValueNativeComposition")), "{mode}");
            assert!(mode.contains(&en("StatsValueNativeWindow")), "{mode}");
            // The tone-mapping row says that nothing is tone-mapped.
            let out = g.iter().flat_map(|sec| sec.rows.iter()).find(|r| r.label == en("StatsToneMapping"));
            if let Some(r) = out {
                assert!(r.value.starts_with(&tr_args(&en, "StatsValueNoToneMapping", &["target-colorspace-hint-mode=source"])), "{}", r.value);
            }
        });
        // Windows HDR off: said so, as a warning for an HDR video.
        a.output.hdr = Some(HdrState { passthrough: true, display_hdr: Some(false) });
        with_snapshot(&src(), &a, &Derived::default(), comp(), |s| {
            let head = graphics_headline(s, &en);
            let row = head.iter().find(|r| r.label == en("StatsHdrPassthrough")).unwrap();
            assert_eq!((row.value.as_str(), row.tone), (en("StatsValueHdrToneMappedSdr").as_str(), Tone::Warn));
            assert!(!head.iter().any(|r| r.label == en("StatsDolbyVisionOutput")));
        });
        // The setting off, and the embedded output.
        a.output.hdr = Some(HdrState { passthrough: false, display_hdr: Some(true) });
        with_snapshot(&src(), &a, &Derived::default(), native(), |s| {
            let head = graphics_headline(s, &en);
            let v = &head.iter().find(|r| r.label == en("StatsHdrPassthrough")).unwrap().value;
            // With the peak mpv really maps to (video-target-params).
            assert!(v.starts_with(&en("StatsValueHdrPassthroughSettingOff")), "{v}");
            assert!(v.ends_with(&tr_args(&en, "StatsValueTargetPeakNits", &["800"])), "{v}");
        });
        // Passthrough on, but the mpv configuration sets a target peak: not claimed as passed
        // through, and the tone-mapping row does not say "none".
        a.output.hdr = Some(HdrState { passthrough: true, display_hdr: Some(true) });
        let overridden = src().with("options/target-colorspace-hint-mode", "source").with("options/target-peak", "400");
        with_snapshot(&overridden, &a, &Derived::default(), native(), |s| {
            let head = graphics_headline(s, &en);
            let row = head.iter().find(|r| r.label == en("StatsHdrPassthrough")).unwrap();
            assert_eq!(row.value, tr_args(&en, "StatsValueHdrPassthroughOverridden", &["target-peak=400"]));
            assert_eq!(row.tone, Tone::Warn);
            assert!(!passthrough_in_effect(s));
        });
        // Passthrough on, but the swap chain stayed SDR for an HDR video: mpv tone-maps.
        let sdr_chain = src()
            .with("options/target-colorspace-hint-mode", "source")
            .node("video-target-params", json!({"gamma": "srgb", "primaries": "bt.709", "max-luma": 203.0}));
        with_snapshot(&sdr_chain, &a, &Derived::default(), native(), |s| {
            let head = graphics_headline(s, &en);
            let row = head.iter().find(|r| r.label == en("StatsHdrPassthrough")).unwrap();
            assert!(row.value.starts_with(&en("StatsValueHdrPassthroughNotHdr")), "{}", row.value);
            assert_eq!(row.tone, Tone::Warn);
        });
        let e = MapSource::default().with("current-vo", "libmpv").with("vo-configured", Node::Flag(true));
        let fell = OutputStatus { requested: OutputMode::Native, effective: OutputMode::Embedded, reason: Some("x".into()) };
        with_snapshot(&e, &a, &Derived::default(), fell, |s| {
            let head = graphics_headline(s, &en);
            assert_eq!(head.iter().find(|r| r.label == en("StatsHdrPassthrough")).unwrap().value, en("StatsValueHdrPassthroughEmbedded"));
        });
    }

    #[test]
    fn hls_hides_stream_position_and_uses_the_estimate() {
        let mut a = app();
        a.play.as_mut().unwrap().stream.is_hls = true;
        let p = src().with("stream-pos", 1000.0).with("file-size", 5000.0);
        let d = Derived { input_rate: Some(9_100_000.0), input_rate_estimated: true, cache: Some(Default::default()), ..Default::default() };
        with_snapshot(&p, &a, &d, native(), |s| {
            let n = network(s, &en);
            let rows: Vec<&Row> = n.iter().flat_map(|x| x.rows.iter()).collect();
            assert!(!rows.iter().any(|r| r.label == en("StatsStreamPosition")));
            let rate = rows.iter().find(|r| r.label == en("StatsInputRate")).unwrap();
            assert_eq!(rate.value, "≈ 9.1 Mbps (estimated)");
            // The URL is redacted and shortened.
            let url = rows.iter().find(|r| r.label == en("StatsUrl")).unwrap();
            assert_eq!(url.value, "http://srv/Videos/1/stream.mkv");
        });
    }

    #[test]
    fn legacy_categories_come_first_and_unchanged() {
        let mut a = app();
        a.session = Some(SessionInfoDto {
            now_playing_item: Some(Default::default()),
            play_state: Some(PlayerStateInfo { play_method: Some(PlayMethod::Transcode), ..Default::default() }),
            transcoding_info: Some(TranscodingInfo { video_codec: Some("h264".into()), bitrate: Some(8_000_000), ..Default::default() }),
            ..Default::default()
        });
        with_snapshot(&src(), &a, &Derived::default(), native(), |s| {
            let page = jellyfin(s, &en);
            let legacy = legacy_categories(s, &en);
            for (i, c) in legacy.iter().enumerate() {
                assert_eq!(page[i].name, c.name);
                assert_eq!(page[i].rows.len(), c.rows.len());
            }
            assert_eq!(page[legacy.len()].name, en("StatsSessionDetails"));
        });
    }

    #[test]
    fn every_page_builds_in_both_modes() {
        let e = MapSource::default().with("current-vo", "libmpv");
        for page in Page::ALL {
            with_snapshot(&src(), &app(), &Derived::default(), native(), |s| {
                let _ = build(page, s, &en);
            });
            with_snapshot(&e, &app(), &Derived::default(), OutputStatus::default(), |s| {
                let _ = build(page, s, &en);
            });
        }
    }

    #[test]
    fn bindings_sorted_and_defaults_hidden() {
        let n = Node::from_json(&json!([
            {"key": "Ctrl+x", "cmd": "seek 5", "section": "input.conf"},
            {"key": "x", "cmd": "seek 10", "section": "input.conf"},
            {"key": "a", "cmd": "cycle audio", "section": "input.conf"},
            {"key": "q", "cmd": "quit", "section": "default"}
        ]));
        let rows = binding_rows(Some(&n));
        let keys: Vec<&str> = rows.iter().map(|r| r.label.as_str()).collect();
        assert_eq!(keys, vec!["a", "x", "Ctrl+x"]);
    }

    #[test]
    fn option_list_has_no_denylisted_names() {
        let all = all_options();
        assert!(all.contains(&"hwdec"));
        assert!(!all.iter().any(|o| super::super::redact::is_denied(o)));
    }
}
