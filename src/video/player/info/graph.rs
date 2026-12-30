//! Graphs of the playback info panel: what is collected ([`SeriesSet`]), and the lines, areas,
//! ticks and bars that come of it, in a fixed field of 1000 × 100 (y goes down).

use std::collections::HashMap;

use super::format;
use super::renderer::Tone;
use super::series::{self, NiceMax, Ring, Summary};

/// The field of every graph over time.
pub const VW: f32 = 1000.0;
pub const VH: f32 = 100.0;

/// Every graph the panel can draw.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum GraphId {
    #[default]
    Buffer,
    Network,
    CacheMemory,
    VideoBitrate,
    AudioBitrate,
    Seekable,
    ApiLatency,
    AvSync,
    PresentationDelay,
    Frames,
    Fps,
    Vsync,
    SpeedCorrection,
    Gpu,
    Passes,
    Luminance,
    Gamut,
    Transcode,
    Cpu,
    Memory,
}

/// How a graph is drawn.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum GraphKind {
    #[default]
    Line,
    /// Bars that are there as [`Graph::area`], one a second.
    Bars,
    /// [`Graph::bands`] on a line, and where the video is ([`Graph::now_y`], from the left).
    Range,
    /// [`Graph::bars`]: parts of a whole.
    Stacked,
    /// [`Graph::shapes`], 800 × 900: what can be seen, then the colours of the source, of the
    /// target and of the screen (red, green, blue, and a small square for white).
    Gamut,
    /// The title and the value only.
    None,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TickKind {
    Dropped,
    Late,
    Mistimed,
    /// The server did not answer.
    Failed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BandKind {
    /// The buffer was empty.
    Underrun,
    /// This part can be reached without the server.
    Cached,
}

/// Which line, area or triangle a name belongs to: the first, the second, the third.
pub type Style = usize;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Step {
    Move(f32, f32),
    Line(f32, f32),
    /// Back to the last `Move`.
    Close,
}

/// A line, or the edge of an area.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Path(pub Vec<Step>);

impl Path {
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    fn close(&mut self) {
        self.0.push(Step::Close);
    }
}

/// A graph, ready to be drawn. Lines are in a field of 1000 × 100 ([`Path`]), everything else goes
/// from 0 to 1, from the left and from the top.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Graph {
    pub id: GraphId,
    pub kind: GraphKind,
    pub title: String,
    pub value: String,
    pub stats: String,
    pub footer: String,
    /// Stands in the middle in place of the graph.
    pub empty: String,
    pub line: Path,
    pub line2: Path,
    pub area: Path,
    /// The highest and the lowest value at each place of the first line.
    pub band: Path,
    /// Lines across, with their names.
    pub refs: Vec<(f32, String)>,
    pub ticks: Vec<(f32, TickKind)>,
    pub bands: Vec<(f32, f32, BandKind)>,
    /// A name, its part of the whole, and the value.
    pub bars: Vec<(String, f32, String)>,
    /// How long the value was in each of these steps, from the lowest up.
    pub hist: Vec<f32>,
    pub shapes: Vec<Path>,
    /// How full the buffer is, beside the graph.
    pub gauge: Option<f32>,
    pub y_top: String,
    pub y_bottom: String,
    /// Lines down.
    pub grid: Vec<f32>,
    pub legend: Vec<(String, Style)>,
    /// The latest value.
    pub now_y: Option<f32>,
    pub tone: Tone,
    /// For a screen reader.
    pub desc: String,
    /// Where nothing is, when values can be below it.
    pub zero_y: Option<f32>,
}

impl Graph {
    fn new(title: String) -> Self {
        Graph { title, ..Default::default() }
    }

    /// With its numbers written by `loc`.
    pub(super) fn localized(&self, loc: &dyn Fn(&str) -> String) -> Self {
        Graph {
            value: loc(&self.value),
            stats: loc(&self.stats),
            footer: loc(&self.footer),
            refs: self.refs.iter().map(|(y, name)| (*y, loc(name))).collect(),
            bars: self.bars.iter().map(|(name, part, text)| (name.clone(), *part, loc(text))).collect(),
            y_top: loc(&self.y_top),
            y_bottom: loc(&self.y_bottom),
            desc: loc(&self.desc),
            ..self.clone()
        }
    }
}

// ------------------------------------------------------------------------------------ Series set

/// Every series the panel samples while open (dropped on close).
pub struct SeriesSet {
    pub buffer: Ring,
    pub fw_bytes: Ring,
    pub total_bytes: Ring,
    /// Bits per second.
    pub input_rate: Ring,
    /// 1 while `paused-for-cache` / underrun.
    pub underrun: Ring,
    pub paused: Ring,
    /// Seek starts (value unused).
    pub seeks: Ring,
    pub video_bitrate: Ring,
    pub audio_bitrate: Ring,
    pub avsync: Ring,
    pub presentation_delay: Ring,
    pub vsync_ratio: Ring,
    pub vsync_jitter: Ring,
    pub vspeed: Ring,
    pub aspeed: Ring,
    pub drops_vo: Ring,
    pub drops_dec: Ring,
    pub delayed: Ring,
    pub mistimed: Ring,
    pub vf_fps: Ring,
    pub display_fps: Ring,
    pub ui_fps: Ring,
    pub gpu_last: Ring,
    pub gpu_avg: Ring,
    pub gpu_peak: Ring,
    pub lum_max: Ring,
    pub lum_avg: Ring,
    pub api_latency: Ring,
    pub api_failed: Ring,
    pub transcode_speed: Ring,
    pub transcode_ahead: Ring,
    pub cpu: Ring,
    pub mem_ws: Ring,
    pub mem_private: Ring,
    /// Scales that remember their top (delayed shrink).
    pub scales: HashMap<(GraphId, u8), NiceMax>,
}

impl Default for SeriesSet {
    fn default() -> Self {
        let p = || Ring::new(series::POLLED_CAP);
        let e = || Ring::new(series::EVENT_CAP);
        SeriesSet {
            buffer: p(),
            fw_bytes: p(),
            total_bytes: p(),
            input_rate: p(),
            underrun: p(),
            paused: p(),
            seeks: Ring::new(256),
            video_bitrate: p(),
            audio_bitrate: p(),
            avsync: e(),
            presentation_delay: e(),
            vsync_ratio: e(),
            vsync_jitter: e(),
            vspeed: e(),
            aspeed: e(),
            drops_vo: e(),
            drops_dec: e(),
            delayed: e(),
            mistimed: e(),
            vf_fps: p(),
            display_fps: p(),
            ui_fps: p(),
            gpu_last: p(),
            gpu_avg: p(),
            gpu_peak: p(),
            lum_max: p(),
            lum_avg: p(),
            api_latency: Ring::new(512),
            api_failed: Ring::new(256),
            transcode_speed: Ring::new(512),
            transcode_ahead: Ring::new(512),
            cpu: p(),
            mem_ws: p(),
            mem_private: p(),
            scales: HashMap::new(),
        }
    }
}

impl SeriesSet {
    /// A new file: series and counters restart (scales too).
    pub fn clear(&mut self) {
        *self = SeriesSet::default();
    }

    /// The group that has the timing values observed was closed: what comes after a gap does not
    /// belong to what was before it.
    pub fn forget_timing(&mut self) {
        for r in [
            &mut self.presentation_delay,
            &mut self.vsync_ratio,
            &mut self.vsync_jitter,
            &mut self.vspeed,
            &mut self.aspeed,
            &mut self.delayed,
            &mut self.mistimed,
        ] {
            r.clear();
        }
    }

    /// For the copy report: the values of closed groups as they are at this moment (what is
    /// collected already stays as it is).
    pub fn read_once(&mut self, now: f32, p: &dyn super::source::PropSource, process: Option<super::process::ProcessStats>) {
        for (ring, name, scale) in [
            (&mut self.presentation_delay, "vo-presentation-delay", 1000.0),
            (&mut self.vsync_ratio, "vsync-ratio", 1.0),
            (&mut self.vsync_jitter, "vsync-jitter", 1.0),
            (&mut self.vspeed, "video-speed-correction", 1.0),
            (&mut self.aspeed, "audio-speed-correction", 1.0),
            (&mut self.delayed, "vo-delayed-frame-count", 1.0),
            (&mut self.mistimed, "mistimed-frame-count", 1.0),
        ] {
            if let Some(v) = p.f64(name).filter(|_| ring.last().is_none()) {
                ring.push(now, v as f32 * scale);
            }
        }
        let Some(m) = process else { return };
        for (ring, v) in [(&mut self.cpu, Some(m.cpu_all as f32)), (&mut self.mem_ws, m.working_set.map(|v| v as f32)), (&mut self.mem_private, m.private.map(|v| v as f32))] {
            // Not of an earlier look at the group.
            if ring.last().is_some_and(|l| now - l.0 > 3.0) {
                ring.clear();
            }
            if let Some(v) = v {
                ring.push(now, v);
            }
        }
    }

    fn scale(&mut self, id: GraphId, trace: u8, max: f64, now: f32, floor: f64) -> f64 {
        self.scales.entry((id, trace)).or_default().update(max, now, floor)
    }
}

// ------------------------------------------------------------------------------------ Paths

/// (To a tenth: what looks the same is the same, and is not drawn again.)
fn pt(out: &mut Path, cmd: char, x: f32, y: f32) {
    let round = |v: f32| (v * 10.0).round() / 10.0;
    out.0.push(if cmd == 'M' { Step::Move(round(x), round(y)) } else { Step::Line(round(x), round(y)) });
}

/// y in the viewbox for `v` on the scale `[lo, hi]` (clamped).
pub fn y_of(v: f64, lo: f64, hi: f64) -> f32 {
    if hi <= lo || !v.is_finite() {
        return VH;
    }
    (VH as f64 * (1.0 - (v - lo) / (hi - lo))).clamp(0.0, VH as f64) as f32
}

fn col_x(i: usize, cols: usize) -> f32 {
    (i as f32 + 0.5) / cols as f32 * VW
}

/// Envelope polygon (max edge left → right, min edge back) and the polyline of last values,
/// for runs of non-empty columns. A column with min ≈ max adds no area.
pub fn envelope_paths(cols: &[Option<series::Column>], lo: f64, hi: f64) -> (Path, Path) {
    let mut env = Path::default();
    let mut line = Path::default();
    let n = cols.len();
    let mut i = 0;
    while i < n {
        if cols[i].is_none() {
            i += 1;
            continue;
        }
        let start = i;
        while i < n && cols[i].is_some() {
            i += 1;
        }
        let run = &cols[start..i];
        let spread = run.iter().flatten().any(|c| y_of(c.min as f64, lo, hi) - y_of(c.max as f64, lo, hi) > 0.5);
        if spread {
            for (k, c) in run.iter().enumerate() {
                let c = c.unwrap();
                pt(&mut env, if k == 0 { 'M' } else { 'L' }, col_x(start + k, n), y_of(c.max as f64, lo, hi));
            }
            for (k, c) in run.iter().enumerate().rev() {
                let c = c.unwrap();
                pt(&mut env, 'L', col_x(start + k, n), y_of(c.min as f64, lo, hi));
            }
            env.close();
        }
        for (k, c) in run.iter().enumerate() {
            let c = c.unwrap();
            pt(&mut line, if k == 0 { 'M' } else { 'L' }, col_x(start + k, n), y_of(c.last as f64, lo, hi));
        }
        if run.len() == 1 {
            // A single column: a short flat stroke so it shows.
            let c = run[0].unwrap();
            pt(&mut line, 'L', col_x(start, n) + 2.0, y_of(c.last as f64, lo, hi));
        }
    }
    (env, line)
}

/// Closed area under the last-value line, down to `base_y`.
pub fn area_path(cols: &[Option<series::Column>], lo: f64, hi: f64) -> Path {
    let mut out = Path::default();
    let n = cols.len();
    let base = y_of(lo.max(0.0).min(hi), lo, hi);
    let mut i = 0;
    while i < n {
        if cols[i].is_none() {
            i += 1;
            continue;
        }
        let start = i;
        while i < n && cols[i].is_some() {
            i += 1;
        }
        pt(&mut out, 'M', col_x(start, n), base);
        for (k, c) in cols.iter().enumerate().take(i).skip(start) {
            pt(&mut out, 'L', col_x(k, n), y_of(c.unwrap().last as f64, lo, hi));
        }
        pt(&mut out, 'L', col_x(i - 1, n), base);
        out.close();
    }
    out
}

/// A render pass's sparkline: its `vo-passes` samples (ns, oldest → newest as
/// `snapshot::Pass::ordered_samples` walks the ring) over
/// `0 … peak`, left to right across the viewbox. Fewer than two finite samples draw nothing.
pub fn samples_path(samples: &[f64], peak: f64) -> Path {
    let vals: Vec<f64> = samples.iter().copied().filter(|v| v.is_finite()).collect();
    let mut out = Path::default();
    if vals.len() < 2 {
        return out;
    }
    let max = vals.iter().copied().fold(0.0f64, f64::max);
    let hi = if peak.is_finite() && peak > 0.0 { peak.max(max) } else { max };
    if hi <= 0.0 {
        return out;
    }
    let last = (vals.len() - 1) as f32;
    for (i, v) in vals.iter().enumerate() {
        pt(&mut out, if i == 0 { 'M' } else { 'L' }, i as f32 / last * VW, y_of(*v, 0.0, hi));
    }
    out
}

/// A step line (horizontal, then vertical) of polled samples over `[t0, t1]`.
pub fn step_path(samples: &[(f32, f32)], t0: f32, t1: f32, lo: f64, hi: f64) -> Path {
    let mut out = Path::default();
    if t1 <= t0 {
        return out;
    }
    let x = |t: f32| ((t - t0) / (t1 - t0) * VW).clamp(0.0, VW);
    let mut prev_y: Option<f32> = None;
    for &(t, v) in samples {
        let y = y_of(v as f64, lo, hi);
        let xx = x(t);
        match prev_y {
            None => pt(&mut out, 'M', xx, y),
            Some(py) => {
                pt(&mut out, 'L', xx, py);
                pt(&mut out, 'L', xx, y);
            }
        }
        prev_y = Some(y);
    }
    if let Some(py) = prev_y {
        pt(&mut out, 'L', VW, py);
    }
    out
}

/// Vertical gridlines every "nice" interval back from now (at most 6), x in 0..1.
pub fn gridlines(window: f32) -> Vec<f32> {
    if window <= 0.0 {
        return Vec::new();
    }
    let step = series::nice_step(window as f64, 6) as f32;
    let mut out = Vec::new();
    let mut back = step;
    while back < window - 1e-3 {
        out.push(1.0 - back / window);
        back += step;
    }
    out
}

/// Ticks of a cumulative counter's increments in the window.
fn counter_ticks(r: &Ring, t0: f32, t1: f32, kind: TickKind, out: &mut Vec<(f32, TickKind)>) {
    let mut prev: Option<f32> = None;
    for (t, v) in r.iter() {
        if let Some(p) = prev
            && v > p && t >= t0 && t <= t1
        {
            out.push(((t - t0) / (t1 - t0), kind));
        }
        prev = Some(v);
    }
}

/// Bands where a 0/1 series is 1, x0..x1 in 0..1.
fn flag_bands(r: &Ring, t0: f32, t1: f32, kind: BandKind, out: &mut Vec<(f32, f32, BandKind)>) {
    let mut open: Option<f32> = None;
    let mut last_t = t0;
    for (t, v) in r.iter() {
        last_t = t;
        if v > 0.5 {
            if open.is_none() {
                open = Some(t.max(t0));
            }
        } else if let Some(s) = open.take()
            && t > t0
        {
            out.push((((s - t0) / (t1 - t0)).max(0.0), ((t - t0) / (t1 - t0)).min(1.0), kind));
        }
    }
    let _ = last_t;
    if let Some(s) = open {
        out.push((((s - t0) / (t1 - t0)).max(0.0), 1.0, kind));
    }
}

// ------------------------------------------------------------------------------------ Builders

type Tr<'a> = &'a dyn Fn(&str) -> String;

/// The ranges in the buffer, the position and the length (s).
pub type Seekable<'a> = (&'a [(f64, f64)], f64, f64);

/// What a builder may look at besides the series.
pub struct GraphCtx<'a> {
    pub now: f32,
    pub tr: Tr<'a>,
    /// Compact sparkline (fewer columns, no labels).
    pub spark: bool,
    /// Dropped frames only, not the late ones (outside "All data").
    pub drops_only: bool,
    /// Columns of a full card.
    pub cols: usize,
    pub native: bool,
    pub embedded: bool,
    pub display_sync: bool,
    /// Reference values.
    pub stream_bitrate: Option<f64>,
    pub demux_vbitrate: Option<f64>,
    pub demux_abitrate: Option<f64>,
    pub cache_limit: Option<f64>,
    pub cache_fill: Option<f64>,
    pub container_fps: Option<f64>,
    pub display_fps: Option<f64>,
    pub budget: Option<(f64, super::snapshot::BudgetKind)>,
    pub vsync_ms: Option<f64>,
    pub content_ms: Option<f64>,
    pub max_cll: Option<f64>,
    pub max_fall: Option<f64>,
    pub target_peak: Option<f64>,
    pub passes: Option<&'a super::snapshot::PassTimings>,
    pub passes_unavailable: bool,
    pub seekable: Option<Seekable<'a>>,
    pub transcode_bitrate: Option<f64>,
    pub frames_played: u64,
    /// Drops over the span of `frames_played` (mpv's counters run from the start of the file).
    pub drops_window: Option<i64>,
    pub source_primaries: Option<[(f64, f64); 4]>,
    pub target_primaries: Option<[(f64, f64); 4]>,
    pub display_primaries: Option<[(f64, f64); 4]>,
    pub avsync_passthrough: bool,
    pub input_estimated: bool,
    pub transcoding: bool,
}

impl GraphCtx<'_> {
    fn window(&self, full: f32, spark: f32) -> (f32, f32) {
        let w = if self.spark { spark } else { full };
        (self.now - w, self.now)
    }
    fn columns(&self) -> usize {
        if self.spark { 90 } else { self.cols.clamp(20, 240) }
    }
    fn t(&self, k: &str) -> String {
        (self.tr)(k)
    }
}

fn stats_text(s: &Summary, f: &dyn Fn(f64) -> String) -> String {
    format!("min {} · avg {} · max {}", f(s.min), f(s.mean), f(s.max))
}

/// A line graph from one series (polled or event), with the common anatomy.
#[allow(clippy::too_many_arguments)]
fn line_graph(
    sets: &mut SeriesSet,
    id: GraphId,
    g: &GraphCtx,
    title_key: &str,
    ring: fn(&SeriesSet) -> &Ring,
    window: (f32, f32),
    hold: bool,
    floor: f64,
    fmt: &dyn Fn(f64) -> String,
) -> Graph {
    let mut d = Graph::new(g.t(title_key));
    let (t0, t1) = g.window(window.0, window.1);
    let samples = ring(sets).since(t0);
    if samples.len() < 2 {
        d.empty = g.t("StatsEmptyCollecting");
        d.value = samples.last().map(|s| fmt(s.1 as f64)).unwrap_or_default();
        return d;
    }
    let sum = if hold { series::time_weighted(&samples, t0, t1) } else { series::plain(&samples[samples.iter().position(|s| s.0 >= t0).unwrap_or(0)..]) };
    let max = sum.map(|s| s.max).unwrap_or(0.0);
    let top = sets.scale(id, 0, max, g.now, floor);
    // Values below zero (a presentation delay can be negative) get room under a zero line
    // instead of being clipped.
    let min = sum.map(|s| s.min).unwrap_or(0.0).min(samples.iter().map(|s| s.1 as f64).fold(0.0, f64::min));
    let lo = if min < 0.0 { -series::nice_ceil(-min * 1.1) } else { 0.0 };
    let cols = series::envelope(&samples, t0, t1, g.columns(), true);
    let (env, line) = envelope_paths(&cols, lo, top);
    d.band = env;
    d.line = line;
    if let Some(s) = sum {
        d.value = fmt(s.last);
        d.stats = stats_text(&s, fmt);
        d.now_y = Some(y_of(s.last, lo, top) / VH);
    }
    d.y_top = fmt(top);
    d.y_bottom = fmt(lo);
    if lo < 0.0 {
        d.zero_y = Some(y_of(0.0, lo, top) / VH);
    }
    d.grid = gridlines(t1 - t0);
    d
}

pub fn build(id: GraphId, sets: &mut SeriesSet, g: &GraphCtx) -> Graph {
    Graph { id, ..draw(id, sets, g) }
}

fn draw(id: GraphId, sets: &mut SeriesSet, g: &GraphCtx) -> Graph {
    let mut d = match id {
        GraphId::Buffer => {
            let mut d = line_graph(sets, id, g, "StatsGraphBuffer", |s| &s.buffer, (60.0, 30.0), false, 1.0, &format::secs);
            let (t0, t1) = g.window(60.0, 30.0);
            if !d.empty.is_empty() {
                return d;
            }
            if !g.spark {
                d.area = area_from(&sets.buffer, t0, t1, g.columns(), sets.scales.get(&(id, 0)).map(|s| s.top()).unwrap_or(1.0), false);
            }
            flag_bands(&sets.underrun, t0, t1, BandKind::Underrun, &mut d.bands);
            d.gauge = g.cache_fill.map(|f| f.clamp(0.0, 1.0) as f32);
            if let Some(f) = g.cache_fill {
                d.footer = format!("{} {}", g.t("StatsCacheFillShort"), format::percent(f * 100.0));
            }
            d
        }
        GraphId::Network => {
            let fmt = |v: f64| format::bitrate(v);
            // The stream bitrate reference stays on the scale (a line pinned to the top edge
            // would misread).
            let reference = g.transcode_bitrate.or(g.stream_bitrate).filter(|b| *b > 0.0);
            let floor = reference.map(|r| r * 1.1).unwrap_or(0.0).max(1_000_000.0);
            let mut d = line_graph(sets, id, g, "StatsGraphNetwork", |s| &s.input_rate, (60.0, 60.0), false, floor, &fmt);
            if !d.empty.is_empty() {
                return d;
            }
            let (t0, t1) = g.window(60.0, 60.0);
            let top = sets.scales.get(&(id, 0)).map(|s| s.top()).unwrap_or(1.0);
            d.area = area_from(&sets.input_rate, t0, t1, g.columns(), top, true);
            if let Some(b) = g.transcode_bitrate.or(g.stream_bitrate).filter(|b| *b > 0.0) {
                d.refs.push((y_of(b, 0.0, top) / VH, format::bitrate(b)));
            }
            if g.input_estimated {
                d.value = format!("≈ {} ({})", d.value, g.t("StatsValueEstimated"));
            }
            // Average while reading, share of idle time.
            let s = sets.input_rate.since(t0);
            let reading: Vec<f64> = s.iter().filter(|x| x.1 > 0.0).map(|x| x.1 as f64).collect();
            if !reading.is_empty() && !g.spark {
                let avg = reading.iter().sum::<f64>() / reading.len() as f64;
                let idle = 100.0 * (1.0 - reading.len() as f64 / s.len().max(1) as f64);
                d.footer = format!("{} {} · {} {}", g.t("StatsAvgWhileReading"), format::bitrate(avg), g.t("StatsIdle"), format::percent(idle));
            }
            d
        }
        GraphId::CacheMemory => {
            let fmt = |v: f64| format::bytes(v);
            let floor = g.cache_limit.map(|l| l * 1.05).unwrap_or(1_000_000.0);
            let mut d = line_graph(sets, id, g, "StatsGraphCacheMemory", |s| &s.total_bytes, (60.0, 60.0), false, floor, &fmt);
            if !d.empty.is_empty() {
                return d;
            }
            let (t0, t1) = g.window(60.0, 60.0);
            let top = sets.scales.get(&(id, 0)).map(|s| s.top()).unwrap_or(1.0);
            let cols = series::envelope(&sets.fw_bytes.since(t0), t0, t1, g.columns(), true);
            d.line2 = envelope_paths(&cols, 0.0, top).1;
            if let Some(l) = g.cache_limit {
                d.refs.push((y_of(l, 0.0, top) / VH, format!("{} {}", g.t("StatsLimit"), format::bytes(l))));
            }
            d.legend = vec![(g.t("StatsTotal"), 0), (g.t("StatsAhead"), 1)];
            d
        }
        GraphId::VideoBitrate | GraphId::AudioBitrate => {
            let video = id == GraphId::VideoBitrate;
            let key = if video { "StatsGraphVideoBitrate" } else { "StatsGraphAudioBitrate" };
            let ring: fn(&SeriesSet) -> &Ring = if video { |s| &s.video_bitrate } else { |s| &s.audio_bitrate };
            let mut d = Graph::new(g.t(key));
            let (t0, t1) = g.window(120.0, 60.0);
            let samples = ring(sets).since(t0);
            if samples.len() < 2 {
                d.empty = g.t("StatsEmptyCollecting");
                return d;
            }
            let inside = &samples[samples.iter().position(|s| s.0 >= t0).unwrap_or(0)..];
            let sum = series::plain(inside).unwrap_or_default();
            let reference = if video { g.demux_vbitrate } else { g.demux_abitrate };
            let floor = reference.map(|r| r * 1.25).unwrap_or(64_000.0);
            let top = sets.scale(id, 0, sum.max, g.now, floor);
            d.line = step_path(&samples, t0, t1, 0.0, top);
            d.value = format::bitrate(sum.last);
            d.stats = stats_text(&sum, &|v| format::bitrate(v));
            d.y_top = format::bitrate(top);
            d.y_bottom = "0".into();
            if let Some(r) = reference.filter(|r| *r > 0.0) {
                d.refs.push((y_of(r, 0.0, top) / VH, format!("{} {}", g.t("StatsContainer"), format::bitrate(r))));
            }
            d.grid = gridlines(t1 - t0);
            d.now_y = Some(y_of(sum.last, 0.0, top) / VH);
            d
        }
        GraphId::Seekable => {
            let mut d = Graph::new(g.t("StatsGraphSeekable"));
            d.kind = GraphKind::Range;
            match g.seekable {
                Some((ranges, pos, dur)) if dur > 0.0 => {
                    for (s, e) in ranges {
                        d.bands.push(((*s / dur).clamp(0.0, 1.0) as f32, (*e / dur).clamp(0.0, 1.0) as f32, BandKind::Cached));
                    }
                    d.now_y = Some((pos / dur).clamp(0.0, 1.0) as f32);
                    let total: f64 = ranges.iter().map(|(s, e)| (e - s).max(0.0)).sum();
                    d.value = format::secs(total);
                    d.stats = format!("{} {}", ranges.len(), g.t("StatsRanges"));
                }
                _ => d.empty = g.t("StatsEmptyCollecting"),
            }
            d
        }
        GraphId::ApiLatency => {
            let fmt = |v: f64| format!("{} ms", v.round() as i64);
            let mut d = line_graph(sets, id, g, "StatsGraphApiLatency", |s| &s.api_latency, (300.0, 300.0), false, 100.0, &fmt);
            let (t0, t1) = g.window(300.0, 300.0);
            for (t, _) in sets.api_failed.since(t0) {
                if t >= t0 {
                    d.ticks.push(((t - t0) / (t1 - t0), TickKind::Failed));
                }
            }
            d
        }
        GraphId::AvSync => {
            let mut d = Graph::new(g.t("StatsGraphAvSync"));
            let (t0, t1) = g.window(10.0, 10.0);
            let samples = sets.avsync.since(t0);
            if samples.len() < 2 {
                d.empty = g.t("StatsEmptyCollecting");
                return d;
            }
            let sum = series::time_weighted(&samples, t0, t1).unwrap_or_default();
            let maxabs = sum.max.abs().max(sum.min.abs());
            let s = series::symmetric(maxabs, 5.0);
            let cols = series::envelope(&samples, t0, t1, g.columns(), true);
            let (env, line) = envelope_paths(&cols, -s, s);
            d.band = env;
            d.line = line;
            d.zero_y = Some(0.5);
            d.value = format::ms_signed(sum.last);
            d.stats = format!("{} {}", g.t("StatsMean"), format::ms_with_sd(sum.mean, sum.sd));
            d.y_top = format::ms_signed(s);
            d.y_bottom = format::ms_signed(-s);
            d.now_y = Some(y_of(sum.last, -s, s) / VH);
            d.tone = super::snapshot::avsync_tone(sum.mean, sum.sd, g.avsync_passthrough);
            if !g.spark {
                d.hist = series::histogram(&samples, t0, t1, -s as f32, s as f32, 20);
                // mean ± σ band
                let (top, bottom) = (y_of(sum.mean + sum.sd, -s, s), y_of(sum.mean - sum.sd, -s, s));
                let mut a = Path::default();
                pt(&mut a, 'M', 0.0, top);
                pt(&mut a, 'L', VW, top);
                pt(&mut a, 'L', VW, bottom);
                pt(&mut a, 'L', 0.0, bottom);
                a.close();
                d.area = a;
                d.grid = gridlines(t1 - t0);
            }
            drop_ticks(sets, t0, t1, &mut d.ticks);
            d
        }
        GraphId::PresentationDelay => {
            if !g.native {
                let mut d = Graph::new(g.t("StatsGraphPresentationDelay"));
                d.empty = g.t("StatsEmptyEmbedded");
                return d;
            }
            if g.display_sync {
                let mut d = Graph::new(g.t("StatsGraphPresentationDelay"));
                d.empty = g.t("StatsEmptyNotDisplaySync");
                return d;
            }
            let fmt = |v: f64| format::ms(v);
            let mut d = line_graph(sets, id, g, "StatsGraphPresentationDelay", |s| &s.presentation_delay, (10.0, 10.0), true, 2.0, &fmt);
            if d.empty.is_empty() && !g.spark {
                let (t0, t1) = g.window(10.0, 10.0);
                let top = sets.scales.get(&(id, 0)).map(|s| s.top()).unwrap_or(2.0);
                d.hist = series::histogram(&sets.presentation_delay.since(t0), t0, t1, 0.0, top as f32, 20);
            }
            d
        }
        GraphId::Frames => {
            let mut d = Graph::new(g.t("StatsGraphFrames"));
            d.kind = GraphKind::Bars;
            let (t0, t1) = g.window(60.0, 60.0);
            let mut total = series::deltas_per_second(&sets.drops_vo.since(t0), t0, t1);
            let more: &[&Ring] = if g.drops_only { &[&sets.drops_dec] } else { &[&sets.drops_dec, &sets.delayed, &sets.mistimed] };
            for r in more {
                for (i, (_, c)) in series::deltas_per_second(&r.since(t0), t0, t1).into_iter().enumerate() {
                    if let Some(b) = total.get_mut(i) {
                        b.1 += c;
                    }
                }
            }
            let max = total.iter().map(|b| b.1 as f64).fold(0.0, f64::max);
            let top = sets.scale(id, 0, max, g.now, 5.0);
            // Bars as a path of rectangles (one per second).
            let n = total.len().max(1) as f32;
            let mut path = Path::default();
            for (i, (_, c)) in total.iter().enumerate() {
                if *c <= 0.0 {
                    continue;
                }
                let x0 = i as f32 / n * VW;
                let x1 = (i as f32 + 0.8) / n * VW;
                let y = y_of(*c as f64, 0.0, top);
                pt(&mut path, 'M', x0, VH);
                pt(&mut path, 'L', x0, y);
                pt(&mut path, 'L', x1, y);
                pt(&mut path, 'L', x1, VH);
                path.close();
            }
            d.area = path;
            drop_ticks(sets, t0, t1, &mut d.ticks);
            if !g.drops_only {
                counter_ticks(&sets.delayed, t0, t1, TickKind::Late, &mut d.ticks);
                counter_ticks(&sets.mistimed, t0, t1, TickKind::Mistimed, &mut d.ticks);
            }
            let last = |r: &Ring| r.last().map(|v| v.1 as i64).unwrap_or(0);
            let (vo, dec) = (last(&sets.drops_vo), last(&sets.drops_dec));
            // Drops of the same span as the frames played (not since the file started).
            let window = g.drops_window.unwrap_or(vo + dec);
            d.value = format::count(vo + dec);
            // Late frames are only counted while the timing group is open: no 0 for "not known".
            let counts = [
                ("StatsDropped", Some(window)),
                ("StatsDelayedShort", sets.delayed.last().map(|v| v.1 as i64)),
                ("StatsMistimedShort", sets.mistimed.last().map(|v| v.1 as i64)),
                ("StatsPlayedShort", Some(g.frames_played as i64)),
            ];
            d.footer = counts.iter().filter_map(|(k, n)| Some(format!("{} {}", g.t(k), format::count((*n)?)))).collect::<Vec<_>>().join(" · ");
            d.y_top = format!("{}/s", top as i64);
            d.y_bottom = "0".into();
            d.grid = gridlines(t1 - t0);
            if g.frames_played > 0 && window as f64 / g.frames_played as f64 > 0.001 {
                d.tone = Tone::Warn;
            }
            d
        }
        GraphId::Fps => {
            let mut d = Graph::new(g.t("StatsGraphFps"));
            let (t0, t1) = g.window(60.0, 60.0);
            let vf = sets.vf_fps.since(t0);
            if vf.len() < 2 {
                d.empty = g.t("StatsEmptyCollecting");
                return d;
            }
            let sum = series::plain(&vf[vf.iter().position(|s| s.0 >= t0).unwrap_or(0)..]).unwrap_or_default();
            // A range around the video rate (and the container rate), so its variations show:
            // 0…200 would draw 24 fps as a flat line along the bottom.
            let (mut a, mut b) = (sum.min, sum.max);
            if let Some(c) = g.container_fps.filter(|c| *c > 0.0) {
                a = a.min(c);
                b = b.max(c);
            }
            let half = series::nice_ceil(((b - a) * 0.6).max(1.0));
            let mid = (a + b) / 2.0;
            let (lo, hi) = (((mid - half) / half).floor().mul_add(half, 0.0).max(0.0), ((mid + half) / half).ceil() * half);
            let cols = series::envelope(&vf, t0, t1, g.columns(), true);
            let (env, line) = envelope_paths(&cols, lo, hi);
            d.band = env;
            d.line = line;
            // The display / app rate: a second trace only when it falls in that range (display
            // sync at the content rate); otherwise its value in the footer.
            let other = if g.embedded { sets.ui_fps.since(t0) } else { sets.display_fps.since(t0) };
            let other_word = if g.embedded { g.t("StatsAppFramesShort") } else { g.t("StatsDisplayFpsShort") };
            if let Some(o) = series::plain(&other) {
                if o.min >= lo && o.max <= hi {
                    // Two traces: a legend tells them apart.
                    d.line2 = envelope_paths(&series::envelope(&other, t0, t1, g.columns(), true), lo, hi).1;
                    d.legend = vec![(g.t("StatsVideoFps"), 0), (other_word.clone(), 1)];
                }
                d.footer = format!("{other_word} {}", if g.embedded { format!("{} fps", format::fixed(o.last, 1)) } else { format::hz(o.last) });
            }
            d.value = format::fps(sum.last);
            d.stats = stats_text(&sum, &|v| format::fps(v));
            d.now_y = Some(y_of(sum.last, lo, hi) / VH);
            d.y_top = format::rate_short(hi);
            d.y_bottom = format::rate_short(lo);
            if let Some(c) = g.container_fps.filter(|c| *c > 0.0) {
                d.refs.push((y_of(c, lo, hi) / VH, format!("{} {}", g.t("StatsContainer"), format::fps(c))));
            }
            d.grid = gridlines(t1 - t0);
            d
        }
        GraphId::Vsync => {
            let mut d = Graph::new(g.t("StatsGraphVsync"));
            if !g.display_sync {
                d.empty = g.t("StatsEmptyNotDisplaySync");
                return d;
            }
            let (t0, t1) = g.window(10.0, 10.0);
            let r = sets.vsync_ratio.since(t0);
            if r.len() < 2 {
                d.empty = g.t("StatsEmptyCollecting");
                d.value = r.last().map(|v| format::ratio(v.1 as f64)).unwrap_or_default();
                d.stats = sets.vsync_jitter.last().map(|j| format!("{} {}", g.t("StatsJitter"), format::jitter(j.1 as f64, g.display_fps))).unwrap_or_default();
                return d;
            }
            let sum = series::time_weighted(&r, t0, t1).unwrap_or_default();
            let half = series::nice_ceil((sum.max - sum.min).abs().max(0.02) * 0.6);
            let (lo, hi) = (sum.mean - half, sum.mean + half);
            let cols = series::envelope(&r, t0, t1, g.columns(), true);
            let (env, line) = envelope_paths(&cols, lo, hi);
            d.band = env;
            d.line = line;
            let j = sets.vsync_jitter.since(t0);
            let jsum = series::time_weighted(&j, t0, t1);
            let jtop = sets.scale(id, 1, jsum.map(|s| s.max).unwrap_or(0.0), g.now, 0.05);
            let jcols = series::envelope(&j, t0, t1, g.columns(), true);
            d.line2 = envelope_paths(&jcols, 0.0, jtop).1;
            d.value = format::ratio(sum.last);
            d.stats = format!("{} {}", g.t("StatsJitter"), jsum.map(|s| format::jitter(s.last, g.display_fps)).unwrap_or_default());
            d.y_top = format::ratio(hi);
            d.y_bottom = format::ratio(lo);
            d.legend = vec![(g.t("StatsVsyncRatio"), 0), (g.t("StatsJitter"), 1)];
            d.grid = gridlines(t1 - t0);
            d
        }
        GraphId::SpeedCorrection => {
            let mut d = Graph::new(g.t("StatsGraphSpeedCorrection"));
            if !g.display_sync {
                d.empty = g.t("StatsEmptyNotDisplaySync");
                return d;
            }
            let (t0, t1) = g.window(10.0, 10.0);
            let v: Vec<(f32, f32)> = sets.vspeed.since(t0).into_iter().map(|(t, x)| (t, (x - 1.0) * 100.0)).collect();
            let a: Vec<(f32, f32)> = sets.aspeed.since(t0).into_iter().map(|(t, x)| (t, (x - 1.0) * 100.0)).collect();
            if v.len() < 2 && a.len() < 2 {
                d.empty = g.t("StatsEmptyCollecting");
                d.value = v.last().map(|x| format!("{} %", format::signed(x.1 as f64, 3))).unwrap_or_default();
                return d;
            }
            let maxabs = v.iter().chain(a.iter()).map(|s| s.1.abs() as f64).fold(0.0, f64::max);
            let s = series::symmetric(maxabs, 0.05);
            d.line = envelope_paths(&series::envelope(&v, t0, t1, g.columns(), true), -s, s).1;
            d.line2 = envelope_paths(&series::envelope(&a, t0, t1, g.columns(), true), -s, s).1;
            d.zero_y = Some(0.5);
            d.value = v.last().map(|x| format!("{} %", format::signed(x.1 as f64, 3))).unwrap_or_default();
            d.y_top = format!("{} %", format::signed(s, 2));
            d.y_bottom = format!("{} %", format::signed(-s, 2));
            d.legend = vec![(g.t("StatsVideoShort"), 0), (g.t("StatsAudioShort"), 1)];
            d.grid = gridlines(t1 - t0);
            d
        }
        GraphId::Gpu => {
            let mut d = Graph::new(g.t("StatsGraphGpu"));
            if g.embedded {
                d.empty = g.t("StatsEmptyEmbedded");
                return d;
            }
            if g.passes_unavailable {
                d.empty = g.t("StatsEmptyNoPasses");
                return d;
            }
            let (t0, t1) = g.window(120.0, 60.0);
            let last = sets.gpu_last.since(t0);
            if last.len() < 2 {
                d.empty = g.t("StatsEmptyCollecting");
                return d;
            }
            let inside = &last[last.iter().position(|s| s.0 >= t0).unwrap_or(0)..];
            let sum = series::plain(inside).unwrap_or_default();
            let budget = g.budget.map(|b| b.0).unwrap_or(0.0);
            // Scaled to the frame times themselves (a 0.25 ms trace on a 0…100 ms axis is a flat
            // line); the budget lines show only when they fall inside, the value names it anyway.
            let avg_max = sets.gpu_avg.since(t0).iter().map(|s| s.1 as f64).fold(0.0, f64::max);
            let top = sets.scale(id, 0, sum.max.max(avg_max), g.now, 0.5);
            let cols = series::envelope(&last, t0, t1, g.columns(), true);
            let (env, line) = envelope_paths(&cols, 0.0, top);
            d.band = env;
            d.line = line;
            let avg = sets.gpu_avg.since(t0);
            d.line2 = envelope_paths(&series::envelope(&avg, t0, t1, g.columns(), true), 0.0, top).1;
            let fmt = |v: f64| format!("{} ms", format::fixed(v, 2));
            // As the compact row: "3.4 / 41.7 ms".
            d.value = match g.budget {
                Some((b, _)) => format!("{} / {} ms", format::fixed(sum.last, 1), format::fixed(b, 1)),
                None => fmt(sum.last),
            };
            if let Some(peak) = sets.gpu_peak.last() {
                d.stats = format!("{} {} · {} {}", g.t("StatsAvg"), fmt(sum.mean), g.t("StatsPeak"), fmt(peak.1 as f64));
            }
            if let Some(v) = g.vsync_ms.filter(|v| *v <= top) {
                d.refs.push((y_of(v, 0.0, top) / VH, format!("{} {}", g.t("StatsVsyncShort"), fmt(v))));
            }
            if let Some(c) = g.content_ms.filter(|c| *c <= top)
                && g.vsync_ms.is_none_or(|v| (v - c).abs() > 0.05)
            {
                d.refs.push((y_of(c, 0.0, top) / VH, format!("{} {}", g.t("StatsFrameShort"), fmt(c))));
            }
            if budget > top {
                d.footer = format!("{} {}", g.t("StatsBudget"), fmt(budget));
            }
            d.tone = super::snapshot::budget_tone(sum.last, budget);
            d.y_top = fmt(top);
            d.y_bottom = "0".into();
            d.now_y = Some(y_of(sum.last, 0.0, top) / VH);
            d.legend = vec![(g.t("StatsLast"), 0), (g.t("StatsAvg"), 1)];
            d.grid = gridlines(t1 - t0);
            d
        }
        GraphId::Passes => {
            let mut d = Graph::new(g.t("StatsGraphPasses"));
            d.kind = GraphKind::Stacked;
            if g.embedded {
                d.empty = g.t("StatsEmptyEmbedded");
                return d;
            }
            let Some(p) = g.passes.filter(|p| !p.fresh.is_empty()) else {
                d.empty = if g.passes_unavailable { g.t("StatsEmptyNoPasses") } else { g.t("StatsEmptyCollecting") };
                return d;
            };
            let mut by_avg: Vec<&super::snapshot::Pass> = p.fresh.iter().collect();
            by_avg.sort_by(|a, b| b.avg.partial_cmp(&a.avg).unwrap_or(std::cmp::Ordering::Equal));
            let total: f64 = by_avg.iter().map(|p| p.avg).sum();
            if total <= 0.0 {
                d.empty = g.t("StatsEmptyNoPasses");
                return d;
            }
            for p in by_avg.iter().take(8) {
                d.bars.push((p.desc.clone(), (p.avg / total) as f32, format::gpu_ns(p.avg)));
            }
            let rest: f64 = by_avg.iter().skip(8).map(|p| p.avg).sum();
            if rest > 0.0 {
                d.bars.push((g.t("StatsOther"), (rest / total) as f32, format::gpu_ns(rest)));
            }
            d.value = format::gpu_ns(total);
            d
        }
        GraphId::Luminance => {
            let mut d = Graph::new(g.t("StatsGraphLuminance"));
            let (t0, t1) = g.window(30.0, 30.0);
            let mx = sets.lum_max.since(t0);
            if mx.len() < 2 {
                d.empty = g.t("StatsEmptyToneMapping");
                return d;
            }
            let cols = series::envelope(&mx, t0, t1, g.columns(), true);
            let (env, line) = envelope_paths(&cols, 0.0, 1.0);
            d.band = env;
            d.line = line;
            let avg = sets.lum_avg.since(t0);
            d.line2 = envelope_paths(&series::envelope(&avg, t0, t1, g.columns(), true), 0.0, 1.0).1;
            for (nits, label) in [(100.0, "100"), (1000.0, "1000"), (4000.0, "4000")] {
                d.refs.push((y_of(format::nits_to_pq(nits), 0.0, 1.0) / VH, format!("{label} cd/m²")));
            }
            if let Some(c) = g.max_cll.filter(|c| *c > 0.0) {
                d.refs.push((y_of(format::nits_to_pq(c), 0.0, 1.0) / VH, format!("MaxCLL {}", format::nits(c))));
            }
            if let Some(f) = g.max_fall.filter(|c| *c > 0.0) {
                d.refs.push((y_of(format::nits_to_pq(f), 0.0, 1.0) / VH, format!("MaxFALL {}", format::nits(f))));
            }
            if let Some(p) = g.target_peak.filter(|c| *c > 0.0) {
                d.refs.push((y_of(format::nits_to_pq(p), 0.0, 1.0) / VH, format!("{} {}", g.t("StatsTargetPeak"), format::nits(p))));
            }
            let last_max = mx.last().map(|s| format::pq_to_nits(s.1 as f64)).unwrap_or(0.0);
            let last_avg = avg.last().map(|s| format::pq_to_nits(s.1 as f64)).unwrap_or(0.0);
            d.value = format::nits(last_max);
            d.footer = format!("{} {} · {} {}", g.t("StatsPeak"), format::nits(last_max), g.t("StatsAvg"), format::nits(last_avg));
            d.y_top = "10000 cd/m²".into();
            d.y_bottom = "0".into();
            d.legend = vec![(g.t("StatsPeak"), 0), (g.t("StatsAvg"), 1)];
            d.grid = gridlines(t1 - t0);
            d
        }
        GraphId::Gamut => {
            let mut d = Graph::new(g.t("StatsGraphGamut"));
            d.kind = GraphKind::Gamut;
            let tris = [(g.source_primaries, "StatsSource"), (g.target_primaries, "StatsTarget"), (g.display_primaries, "StatsDisplayShort")];
            // Identical triangles are drawn once, their names joined in one legend entry
            // ("Source = Display"); one distinct triangle says nothing: no chart.
            let distinct = gamut_distinct(&tris.map(|(p, _)| p));
            if distinct < 2 {
                d.empty = g.t("StatsEmptyCollecting");
                return d;
            }
            d.shapes.push(locus_path());
            for (i, (p, _)) in tris.iter().enumerate() {
                let first = p.is_some() && !tris[..i].iter().any(|(q, _)| q == p);
                match p {
                    Some(p) if first => {
                        d.shapes.push(triangle_path(p));
                        let names: Vec<String> = tris.iter().filter(|(q, _)| q.as_ref() == Some(p)).map(|(_, k)| g.t(k)).collect();
                        d.legend.push((names.join(" = "), i));
                    }
                    _ => d.shapes.push(Path::default()),
                }
            }
            d.desc = d.legend.iter().map(|(n, _)| n.as_str()).collect::<Vec<_>>().join(", ");
            d
        }
        GraphId::Transcode => {
            let mut d = Graph::new(g.t("StatsGraphTranscode"));
            if !g.transcoding {
                d.empty = g.t("StatsEmptyNotTranscoding");
                return d;
            }
            let (t0, t1) = g.window(300.0, 300.0);
            let sp = sets.transcode_speed.since(t0);
            if sp.len() < 2 {
                d.empty = g.t("StatsEmptyCollecting");
                return d;
            }
            let max = sp.iter().map(|s| s.1 as f64).fold(0.0, f64::max);
            let top = sets.scale(id, 0, max, g.now, 1.25);
            d.line = step_path(&sp, t0, t1, 0.0, top);
            let ah = sets.transcode_ahead.since(t0);
            let atop = sets.scale(id, 1, ah.iter().map(|s| s.1 as f64).fold(0.0, f64::max), g.now, 10.0);
            d.line2 = step_path(&ah, t0, t1, 0.0, atop);
            d.refs.push((y_of(1.0, 0.0, top) / VH, "×1.0".into()));
            d.value = sp.last().map(|s| format!("×{}", format::fixed(s.1 as f64, 2))).unwrap_or_default();
            if let Some(a) = ah.last() {
                d.stats = format!("{} {}", format::secs(a.1 as f64), g.t("StatsAheadShort"));
            }
            d.y_top = format!("×{}", format::fixed(top, 1));
            d.y_bottom = "0".into();
            d.legend = vec![(g.t("StatsSpeed"), 0), (g.t("StatsAheadOfPlayback"), 1)];
            d.grid = gridlines(t1 - t0);
            d
        }
        GraphId::Cpu => {
            let mut d = Graph::new(g.t("StatsGraphCpu"));
            let (t0, t1) = g.window(120.0, 120.0);
            let s = sets.cpu.since(t0);
            if s.len() < 2 {
                d.empty = g.t("StatsEmptyCollecting");
                d.value = s.last().map(|v| format::percent(v.1 as f64)).unwrap_or_default();
                return d;
            }
            let inside = &s[s.iter().position(|x| x.0 >= t0).unwrap_or(0)..];
            let sum = series::plain(inside).unwrap_or_default();
            // Fixed 0–100 %, zoomed to a nice max while it stays under 25 %.
            let top = if sum.max < 25.0 { sets.scale(id, 0, sum.max, g.now, 5.0) } else { 100.0 };
            let cols = series::envelope(&s, t0, t1, g.columns(), true);
            let (env, line) = envelope_paths(&cols, 0.0, top);
            d.band = env;
            d.line = line;
            d.area = area_from(&sets.cpu, t0, t1, g.columns(), top, true);
            d.value = format::percent(sum.last);
            d.stats = stats_text(&sum, &format::percent);
            d.y_top = format::percent(top).replace(".0 ", " ");
            d.y_bottom = "0".into();
            d.now_y = Some(y_of(sum.last, 0.0, top) / VH);
            d.grid = gridlines(t1 - t0);
            d
        }
        GraphId::Memory => {
            let fmt = |v: f64| format::bytes(v);
            let mut d = line_graph(sets, id, g, "StatsGraphMemory", |s| &s.mem_ws, (120.0, 120.0), false, 64.0 * 1024.0 * 1024.0, &fmt);
            if !d.empty.is_empty() {
                return d;
            }
            let (t0, t1) = g.window(120.0, 120.0);
            let top = sets.scales.get(&(id, 0)).map(|s| s.top()).unwrap_or(1.0);
            let p = sets.mem_private.since(t0);
            if p.len() >= 2 {
                d.line2 = envelope_paths(&series::envelope(&p, t0, t1, g.columns(), true), 0.0, top).1;
                d.legend = vec![(g.t("StatsWorkingSet"), 0), (g.t("StatsPrivate"), 1)];
            }
            d
        }
    };
    if d.desc.is_empty() {
        d.desc = [d.title.as_str(), d.value.as_str(), d.stats.as_str()].iter().filter(|s| !s.is_empty()).cloned().collect::<Vec<_>>().join(", ");
    }
    d
}

fn area_from(r: &Ring, t0: f32, t1: f32, cols: usize, top: f64, hold: bool) -> Path {
    area_path(&series::envelope(&r.since(t0), t0, t1, cols, hold), 0.0, top)
}

fn drop_ticks(sets: &SeriesSet, t0: f32, t1: f32, out: &mut Vec<(f32, TickKind)>) {
    counter_ticks(&sets.drops_vo, t0, t1, TickKind::Dropped, out);
    counter_ticks(&sets.drops_dec, t0, t1, TickKind::Dropped, out);
}

// ------------------------------------------------------------------------------------ Gamut

/// Gamut chart viewbox: x 0..0.8, y 0..0.9 → 800 × 900 (y down).
fn gx(x: f64) -> f32 {
    (x * 1000.0) as f32
}
fn gy(y: f64) -> f32 {
    ((0.9 - y) * 1000.0) as f32
}

/// CIE 1931 2° spectral locus (380–700 nm), closed by the line of purples.
const LOCUS: &[(f64, f64)] = &[
    (0.1741, 0.0050),
    (0.1740, 0.0050),
    (0.1733, 0.0048),
    (0.1726, 0.0048),
    (0.1714, 0.0051),
    (0.1689, 0.0069),
    (0.1644, 0.0109),
    (0.1566, 0.0177),
    (0.1440, 0.0297),
    (0.1241, 0.0578),
    (0.0913, 0.1327),
    (0.0687, 0.2007),
    (0.0454, 0.2950),
    (0.0235, 0.4127),
    (0.0082, 0.5384),
    (0.0039, 0.6548),
    (0.0139, 0.7502),
    (0.0389, 0.8120),
    (0.0743, 0.8338),
    (0.1142, 0.8262),
    (0.1547, 0.8059),
    (0.1929, 0.7816),
    (0.2296, 0.7543),
    (0.2658, 0.7243),
    (0.3016, 0.6923),
    (0.3373, 0.6589),
    (0.3731, 0.6245),
    (0.4087, 0.5896),
    (0.4441, 0.5547),
    (0.4788, 0.5202),
    (0.5125, 0.4866),
    (0.5448, 0.4544),
    (0.5752, 0.4242),
    (0.6029, 0.3965),
    (0.6270, 0.3725),
    (0.6482, 0.3514),
    (0.6658, 0.3340),
    (0.6801, 0.3197),
    (0.6915, 0.3083),
    (0.7006, 0.2993),
    (0.7079, 0.2920),
    (0.7140, 0.2859),
    (0.7190, 0.2809),
    (0.7230, 0.2770),
    (0.7260, 0.2740),
    (0.7283, 0.2717),
    (0.7300, 0.2700),
    (0.7347, 0.2653),
];

/// How many different triangles are known.
pub fn gamut_distinct(tris: &[Option<[(f64, f64); 4]>]) -> usize {
    let mut seen: Vec<&[(f64, f64); 4]> = Vec::new();
    for p in tris.iter().flatten() {
        if !seen.contains(&p) {
            seen.push(p);
        }
    }
    seen.len()
}

pub fn locus_path() -> Path {
    let mut out = Path::default();
    for (i, (x, y)) in LOCUS.iter().enumerate() {
        pt(&mut out, if i == 0 { 'M' } else { 'L' }, gx(*x), gy(*y));
    }
    out.close();
    out
}

/// Red, green, blue and white point.
pub fn triangle_path(p: &[(f64, f64); 4]) -> Path {
    let mut out = Path::default();
    for (i, (x, y)) in p[..3].iter().enumerate() {
        pt(&mut out, if i == 0 { 'M' } else { 'L' }, gx(*x), gy(*y));
    }
    out.close();
    // The white point as a tiny closed square (drawn with the stroke).
    let (wx, wy) = (gx(p[3].0), gy(p[3].1));
    pt(&mut out, 'M', wx - 6.0, wy - 6.0);
    pt(&mut out, 'L', wx + 6.0, wy - 6.0);
    pt(&mut out, 'L', wx + 6.0, wy + 6.0);
    pt(&mut out, 'L', wx - 6.0, wy + 6.0);
    out.close();
    out
}

/// Chromaticities of mpv's named primaries (with the D65 white point; DCI-P3 uses its own).
pub fn primaries_xy(name: &str) -> Option<[(f64, f64); 4]> {
    let d65 = (0.3127, 0.3290);
    Some(match name {
        "bt.709" | "srgb" => [(0.64, 0.33), (0.30, 0.60), (0.15, 0.06), d65],
        "bt.2020" => [(0.708, 0.292), (0.170, 0.797), (0.131, 0.046), d65],
        "dci-p3" => [(0.680, 0.320), (0.265, 0.690), (0.150, 0.060), (0.314, 0.351)],
        "display-p3" => [(0.680, 0.320), (0.265, 0.690), (0.150, 0.060), d65],
        "bt.601-525" => [(0.630, 0.340), (0.310, 0.595), (0.155, 0.070), d65],
        "bt.601-625" | "bt.470m" => [(0.640, 0.330), (0.290, 0.600), (0.150, 0.060), d65],
        "adobe" => [(0.640, 0.330), (0.210, 0.710), (0.150, 0.060), d65],
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::series::Column;

    fn text(p: &Path) -> String {
        let step = |s: &Step| match s {
            Step::Move(x, y) => format!("M {x} {y}"),
            Step::Line(x, y) => format!("L {x} {y}"),
            Step::Close => "Z".into(),
        };
        p.0.iter().map(step).collect::<Vec<_>>().join(" ")
    }

    #[test]
    fn golden_envelope_paths() {
        let c = |min: f32, max: f32, last: f32| Some(Column { min, max, last });
        let cols = vec![c(0.0, 10.0, 5.0), c(5.0, 5.0, 5.0), None, c(2.0, 2.0, 2.0)];
        let (env, line) = envelope_paths(&cols, 0.0, 10.0);
        assert_eq!(text(&env), "M 125 0 L 375 50 L 375 50 L 125 100 Z");
        assert_eq!(text(&line), "M 125 50 L 375 50 M 875 80 L 877 80");
        // A flat run adds no envelope.
        let (env, _) = envelope_paths(&[c(1.0, 1.0, 1.0), c(1.0, 1.0, 1.0)], 0.0, 10.0);
        assert!(env.is_empty());
        assert_eq!(text(&area_path(&[c(5.0, 5.0, 5.0), c(5.0, 5.0, 5.0)], 0.0, 10.0)), "M 250 100 L 250 50 L 750 50 L 750 100 Z");
    }

    #[test]
    fn empty_series_and_clamping() {
        let (env, line) = envelope_paths(&[None, None], 0.0, 1.0);
        assert!(env.is_empty() && line.is_empty());
        assert_eq!(y_of(20.0, 0.0, 10.0), 0.0);
        assert_eq!(y_of(-5.0, 0.0, 10.0), 100.0);
        assert_eq!(y_of(f64::NAN, 0.0, 10.0), 100.0);
    }

    #[test]
    fn pass_sparklines_scale_to_the_peak() {
        assert_eq!(text(&samples_path(&[0.0, 100.0, 200.0], 200.0)), "M 0 100 L 500 50 L 1000 0");
        // The peak is the top unless a sample is higher; without a peak the samples' max is.
        assert_eq!(text(&samples_path(&[0.0, 100.0], 400.0)), "M 0 100 L 1000 75");
        assert_eq!(text(&samples_path(&[50.0, 100.0], 0.0)), "M 0 50 L 1000 0");
        // Too few or unusable samples draw nothing.
        assert!(samples_path(&[10.0], 10.0).is_empty());
        assert!(samples_path(&[f64::NAN, 1.0], 1.0).is_empty());
        assert!(samples_path(&[0.0, 0.0], 0.0).is_empty());
    }

    #[test]
    fn step_lines_and_grid() {
        assert_eq!(text(&step_path(&[(0.0, 1.0), (5.0, 2.0)], 0.0, 10.0, 0.0, 2.0)), "M 0 50 L 500 50 L 500 0 L 1000 0");
        assert_eq!(gridlines(60.0), vec![1.0 - 10.0 / 60.0, 1.0 - 20.0 / 60.0, 0.5, 1.0 - 40.0 / 60.0, 1.0 - 50.0 / 60.0]);
        assert!(gridlines(0.0).is_empty());
    }

    #[test]
    fn ticks_and_bands_map_to_x() {
        let mut r = Ring::new(16);
        r.push(1.0, 0.0);
        r.push(5.0, 1.0);
        r.push(7.5, 1.0);
        let mut t = Vec::new();
        counter_ticks(&r, 0.0, 10.0, TickKind::Dropped, &mut t);
        assert_eq!(t, vec![(0.5, TickKind::Dropped)]);
        let mut f = Ring::new(16);
        f.push(2.0, 1.0);
        f.push(4.0, 0.0);
        f.push(8.0, 1.0);
        let mut b = Vec::new();
        flag_bands(&f, 0.0, 10.0, BandKind::Underrun, &mut b);
        assert_eq!(b, vec![(0.2, 0.4, BandKind::Underrun), (0.8, 1.0, BandKind::Underrun)]);
    }

    #[test]
    fn gamut_triangles() {
        let p = primaries_xy("bt.709").unwrap();
        let s = text(&triangle_path(&p));
        assert!(s.starts_with("M 640 570 L 300 300 L 150 840 Z"), "{s}");
        assert!(primaries_xy("bt.2020").is_some());
        assert!(primaries_xy("nonsense").is_none());
        assert_eq!(locus_path().0.last(), Some(&Step::Close));
    }

    fn ctx<'a>(tr: &'a dyn Fn(&str) -> String, now: f32) -> GraphCtx<'a> {
        GraphCtx {
            now,
            tr,
            spark: false,
            drops_only: false,
            cols: 100,
            native: true,
            embedded: false,
            display_sync: false,
            stream_bitrate: Some(8_000_000.0),
            demux_vbitrate: None,
            demux_abitrate: None,
            cache_limit: Some(75.0 * 1024.0 * 1024.0),
            cache_fill: Some(0.5),
            container_fps: Some(23.976),
            display_fps: Some(60.0),
            budget: Some((41.7, super::super::snapshot::BudgetKind::Content)),
            vsync_ms: Some(16.7),
            content_ms: Some(41.7),
            max_cll: None,
            max_fall: None,
            target_peak: None,
            passes: None,
            passes_unavailable: false,
            seekable: None,
            transcode_bitrate: None,
            frames_played: 1000,
            drops_window: None,
            source_primaries: None,
            target_primaries: None,
            display_primaries: None,
            avsync_passthrough: false,
            input_estimated: false,
            transcoding: false,
        }
    }

    #[test]
    fn builders_have_empty_states() {
        let tr = |k: &str| crate::text::english(k);
        let mut sets = SeriesSet::default();
        let g = ctx(&tr, 10.0);
        assert_eq!(build(GraphId::AvSync, &mut sets, &g).empty, "Collecting…");
        let mut e = ctx(&tr, 10.0);
        e.embedded = true;
        e.native = false;
        assert_eq!(build(GraphId::Gpu, &mut sets, &e).empty, "Not available in embedded mode");
        assert_eq!(build(GraphId::Vsync, &mut sets, &g).empty, "Only while display sync is active (video-sync = audio)");
        assert_eq!(build(GraphId::Luminance, &mut sets, &g).empty, "Only while mpv tone-maps");
    }

    /// The late frames are counted by a group that may be closed: "0" would be a lie.
    #[test]
    fn late_frames_are_only_told_when_they_were_read() {
        use super::super::{process::ProcessStats, source::MapSource};
        let tr = |k: &str| crate::text::english(k);
        let mut sets = SeriesSet::default();
        sets.drops_vo.push(1.0, 3.0);
        let mut g = ctx(&tr, 100.0);
        g.display_sync = true;
        assert_eq!(build(GraphId::Frames, &mut sets, &g).footer, "dropped 3 · played 1\u{202f}000");
        // For the copy report they are read once; one value has no statistics.
        let read = MapSource::default()
            .with("vo-delayed-frame-count", mpv::Node::Int(7))
            .with("mistimed-frame-count", mpv::Node::Int(2))
            .with("vsync-ratio", 2.5)
            .with("vsync-jitter", 0.01)
            .with("video-speed-correction", 1.001);
        sets.cpu.push(20.0, 80.0);
        sets.read_once(100.0, &read, Some(ProcessStats { cpu_all: 7.0, working_set: Some(4e8), ..Default::default() }));
        assert_eq!(build(GraphId::Frames, &mut sets, &g).footer, "dropped 3 · delayed 7 · mistimed 2 · played 1\u{202f}000");
        for id in [GraphId::Vsync, GraphId::SpeedCorrection, GraphId::Cpu, GraphId::Memory] {
            let d = build(id, &mut sets, &g);
            assert!(!d.value.is_empty() && !d.empty.is_empty() && !d.stats.contains("avg"), "{id:?}: {d:?}");
        }
        assert!(build(GraphId::Cpu, &mut sets, &g).value.starts_with('7'));
        // What is collected all the time stays.
        sets.vsync_ratio.push(101.0, 2.0);
        sets.read_once(102.0, &read, None);
        assert_eq!(sets.vsync_ratio.last(), Some((101.0, 2.0)));
        sets.forget_timing();
        assert!(sets.vsync_ratio.last().is_none() && sets.delayed.last().is_none());
    }

    #[test]
    fn buffer_and_avsync_graphs_from_samples() {
        let tr = |k: &str| crate::text::english(k);
        let mut sets = SeriesSet::default();
        for i in 0..40 {
            let t = i as f32 * 0.25;
            sets.buffer.push(t, 9.0 + (i % 3) as f32 * 0.1);
            sets.avsync.push(t, if i == 20 { 4.0 } else { 1.0 });
        }
        sets.drops_vo.push(2.0, 0.0);
        sets.drops_vo.push(5.0, 1.0);
        let g = ctx(&tr, 10.0);
        let b = build(GraphId::Buffer, &mut sets, &g);
        assert!(b.empty.is_empty());
        assert!(matches!(b.line.0[0], Step::Move(..)));
        assert_eq!(b.y_top, "20.0 s");
        assert_eq!(b.gauge, Some(0.5));
        let a = build(GraphId::AvSync, &mut sets, &g);
        assert_eq!(a.zero_y, Some(0.5));
        assert_eq!(a.y_top, "+5.0 ms");
        assert_eq!(a.hist.len(), 20);
        assert_eq!(a.ticks, vec![(0.5, TickKind::Dropped)]);
        assert!(a.desc.starts_with("A–V sync"), "{}", a.desc);
    }

    #[test]
    fn golden_line_graph_and_reference_position() {
        let tr = |k: &str| crate::text::english(k);
        let mut sets = SeriesSet::default();
        // 2 Mbps for 10 s on a 60 s window: the 8 Mbps stream reference sits at y = 1 − 8/10.
        for i in 0..=40 {
            sets.input_rate.push(i as f32 * 0.25, 2_000_000.0);
        }
        let mut g = ctx(&tr, 10.0);
        g.cols = 10;
        let d = build(GraphId::Network, &mut sets, &g);
        assert_eq!(d.y_top, "10.0 Mbps");
        assert_eq!(d.y_bottom, "0 Kbps");
        assert_eq!(d.refs.len(), 1);
        assert!((d.refs[0].0 - 0.2).abs() < 1e-6, "{:?}", d.refs);
        assert_eq!(d.refs[0].1, "8.0 Mbps");
        // At least 20 columns over the 60 s window: 10 s of samples fill the last 4 column
        // centres; earlier columns are empty; a flat trace has no envelope polygon.
        assert!(d.band.is_empty());
        assert_eq!(text(&d.line), "M 825 80 L 875 80 L 925 80 L 975 80");
        assert_eq!(d.area.0.last(), Some(&Step::Close));
    }

    #[test]
    fn negative_values_get_a_zero_line_instead_of_clipping() {
        let tr = |k: &str| crate::text::english(k);
        let mut sets = SeriesSet::default();
        for i in 0..40 {
            sets.presentation_delay.push(i as f32 * 0.25, if i % 4 == 0 { -5.6 } else { 2.1 });
        }
        let d = build(GraphId::PresentationDelay, &mut sets, &ctx(&tr, 10.0));
        assert!(d.empty.is_empty(), "{}", d.empty);
        assert!(d.y_bottom.starts_with('−') || d.y_bottom.starts_with('-'), "{}", d.y_bottom);
        assert!(d.zero_y.is_some_and(|y| y > 0.0 && y < 1.0), "{:?}", d.zero_y);
        // Nothing sits on the bottom edge: the lowest samples are inside the plot.
        assert!(!text(&d.line).contains(" 100"), "{}", text(&d.line));
    }

    #[test]
    fn frame_rates_zoom_on_the_video_rate() {
        let tr = |k: &str| crate::text::english(k);
        let mut sets = SeriesSet::default();
        for i in 0..40 {
            let t = i as f32 * 0.25;
            sets.vf_fps.push(t, 23.976);
            sets.display_fps.push(t, 144.0);
        }
        let d = build(GraphId::Fps, &mut sets, &ctx(&tr, 10.0));
        let (top, bottom): (f64, f64) = (d.y_top.parse().unwrap(), d.y_bottom.parse().unwrap());
        assert!(top <= 26.0 && bottom >= 22.0, "{top} … {bottom}");
        // The 144 Hz display is outside that range: no second trace, its rate in the footer.
        assert!(d.line2.is_empty());
        assert!(d.legend.is_empty());
        assert!(d.footer.contains("144.00 Hz"), "{}", d.footer);
        // Display sync at the content rate: both traces, a legend.
        let mut sets = SeriesSet::default();
        for i in 0..40 {
            let t = i as f32 * 0.25;
            sets.vf_fps.push(t, 23.976);
            sets.display_fps.push(t, 23.976);
        }
        let d = build(GraphId::Fps, &mut sets, &ctx(&tr, 10.0));
        assert!(!d.line2.is_empty());
        assert_eq!(d.legend.len(), 2);
    }

    #[test]
    fn gpu_time_scales_to_the_frame_times() {
        let tr = |k: &str| crate::text::english(k);
        let mut sets = SeriesSet::default();
        for i in 0..20 {
            let t = i as f32 * 0.5;
            sets.gpu_last.push(t, 0.26);
            sets.gpu_avg.push(t, 0.24);
        }
        sets.gpu_peak.push(9.5, 0.4);
        let d = build(GraphId::Gpu, &mut sets, &ctx(&tr, 10.0));
        assert_eq!(d.y_top, "0.50 ms");
        // The 16.7 / 41.7 ms budget lines are off the scale: named in the footer instead.
        assert!(d.refs.is_empty(), "{:?}", d.refs);
        assert!(d.footer.contains("41.70 ms"), "{}", d.footer);
        assert_eq!(d.value, "0.3 / 41.7 ms");
    }

    #[test]
    fn gamut_draws_distinct_triangles_only() {
        let tr = |k: &str| crate::text::english(k);
        let mut sets = SeriesSet::default();
        let bt709 = primaries_xy("bt.709");
        let bt2020 = primaries_xy("bt.2020");
        let mut g = ctx(&tr, 10.0);
        g.source_primaries = bt709;
        g.target_primaries = bt709;
        g.display_primaries = bt709;
        // An SDR BT.709 source on a BT.709 display: one triangle, no chart.
        assert_eq!(gamut_distinct(&[bt709, bt709, bt709]), 1);
        assert!(!build(GraphId::Gamut, &mut sets, &g).empty.is_empty());
        // A BT.2020 source on a BT.709 target and display: two triangles, the shared one named
        // once with both names.
        g.source_primaries = bt2020;
        let d = build(GraphId::Gamut, &mut sets, &g);
        assert!(d.empty.is_empty());
        assert_eq!(d.shapes.len(), 4);
        assert!(!d.shapes[1].is_empty() && !d.shapes[2].is_empty() && d.shapes[3].is_empty());
        assert_eq!(d.legend, vec![("Source".to_string(), 0), ("Target = Display".to_string(), 1)]);
    }

    #[test]
    fn non_finite_samples_never_reach_a_path() {
        let mut r = Ring::new(8);
        r.push(1.0, f32::NAN);
        r.push(f32::INFINITY, 1.0);
        r.push(2.0, 1.0);
        assert_eq!(r.since(0.0), vec![(2.0, 1.0)]);
        let cols = series::envelope(&[(0.0, 1.0), (5.0, 3.0)], 0.0, 10.0, 4, false);
        let line = text(&envelope_paths(&cols, 0.0, 4.0).1);
        assert!(!line.contains("NaN") && !line.contains("inf"), "{line}");
    }
}
