//! Time series of the playback info graphs: fixed-capacity rings of `(t, value)` (seconds since
//! the panel opened), time-weighted statistics (`stats.lua`'s method), min/max/last envelope
//! binning, "nice" scales and histograms.

/// Capacity of polled series: 5 min at 4 Hz.
pub const POLLED_CAP: usize = 1200;
/// Capacity of event series (observed properties).
pub const EVENT_CAP: usize = 4096;

/// A fixed-capacity ring buffer of `(t, value)` samples in arrival order.
#[derive(Debug, Clone)]
pub struct Ring {
    buf: Vec<(f32, f32)>,
    cap: usize,
    head: usize,
    len: usize,
}

impl Ring {
    pub fn new(cap: usize) -> Self {
        Ring { buf: Vec::with_capacity(cap.min(64)), cap: cap.max(1), head: 0, len: 0 }
    }

    /// Append a sample; NaN and infinities are dropped.
    pub fn push(&mut self, t: f32, v: f32) {
        if !t.is_finite() || !v.is_finite() {
            return;
        }
        if self.buf.len() < self.cap {
            self.buf.push((t, v));
            self.len = self.buf.len();
            return;
        }
        self.buf[self.head] = (t, v);
        self.head = (self.head + 1) % self.cap;
    }

    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.len
    }

    #[cfg(test)]
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub fn clear(&mut self) {
        self.buf.clear();
        self.head = 0;
        self.len = 0;
    }

    /// Samples, oldest first.
    pub fn iter(&self) -> impl Iterator<Item = (f32, f32)> + '_ {
        let (a, b) = self.buf.split_at(self.head.min(self.buf.len()));
        b.iter().chain(a.iter()).copied()
    }

    pub fn last(&self) -> Option<(f32, f32)> {
        if self.len == 0 {
            None
        } else if self.buf.len() < self.cap || self.head == 0 {
            self.buf.last().copied()
        } else {
            Some(self.buf[self.head - 1])
        }
    }

    /// Samples from `t0` on, plus the one sample before it (it holds into the window).
    pub fn since(&self, t0: f32) -> Vec<(f32, f32)> {
        let mut out = Vec::new();
        let mut before = None;
        for s in self.iter() {
            if s.0 < t0 {
                before = Some(s);
            } else {
                out.push(s);
            }
        }
        if let Some(b) = before {
            out.insert(0, b);
        }
        out
    }
}

/// Window statistics.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Summary {
    pub mean: f64,
    pub sd: f64,
    pub min: f64,
    pub max: f64,
    pub last: f64,
    pub n: usize,
}

/// Time-weighted statistics over `[t0, now]`: each sample holds until the next one (the last until
/// `now`), as `stats.lua` weighs its event-driven graphs. A sample before `t0` counts from `t0`.
pub fn time_weighted(samples: &[(f32, f32)], t0: f32, now: f32) -> Option<Summary> {
    let mut wsum = 0.0f64;
    let mut sum = 0.0f64;
    let mut sq = 0.0f64;
    let (mut min, mut max) = (f64::INFINITY, f64::NEG_INFINITY);
    let mut n = 0;
    for (i, (t, v)) in samples.iter().enumerate() {
        let start = t.max(t0) as f64;
        let end = samples.get(i + 1).map_or(now, |s| s.0).max(t0) as f64;
        let w = (end - start).max(0.0);
        let v = *v as f64;
        if *t >= t0 || w > 0.0 {
            min = min.min(v);
            max = max.max(v);
            n += 1;
        }
        wsum += w;
        sum += w * v;
        sq += w * v * v;
    }
    if n == 0 {
        return None;
    }
    let last = samples.last().map(|s| s.1 as f64).unwrap_or(0.0);
    if wsum <= 0.0 {
        return Some(Summary { mean: last, sd: 0.0, min, max, last, n });
    }
    let mean = sum / wsum;
    let var = (sq / wsum - mean * mean).max(0.0);
    Some(Summary { mean, sd: var.sqrt(), min, max, last, n })
}

/// Plain (unweighted) statistics of polled samples.
pub fn plain(samples: &[(f32, f32)]) -> Option<Summary> {
    if samples.is_empty() {
        return None;
    }
    let n = samples.len() as f64;
    let mean = samples.iter().map(|s| s.1 as f64).sum::<f64>() / n;
    let var = samples.iter().map(|s| (s.1 as f64 - mean).powi(2)).sum::<f64>() / n;
    let min = samples.iter().map(|s| s.1 as f64).fold(f64::INFINITY, f64::min);
    let max = samples.iter().map(|s| s.1 as f64).fold(f64::NEG_INFINITY, f64::max);
    Some(Summary { mean, sd: var.sqrt(), min, max, last: samples[samples.len() - 1].1 as f64, n: samples.len() })
}

/// One envelope column: min, max and last value of the samples in it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Column {
    pub min: f32,
    pub max: f32,
    pub last: f32,
}

/// Bin samples into `cols` fixed-time columns over `[t0, t1]`. With `hold`, a column with no
/// sample repeats the previous value (event series hold their value until the next change), and
/// the sample before `t0` seeds the first columns. Spikes are never lost to decimation.
pub fn envelope(samples: &[(f32, f32)], t0: f32, t1: f32, cols: usize, hold: bool) -> Vec<Option<Column>> {
    let mut out: Vec<Option<Column>> = vec![None; cols];
    if cols == 0 || t1 <= t0 {
        return out;
    }
    let width = (t1 - t0) / cols as f32;
    let mut seed: Option<f32> = None;
    for &(t, v) in samples {
        if t < t0 {
            seed = Some(v);
            continue;
        }
        if t > t1 {
            break;
        }
        let i = (((t - t0) / width) as usize).min(cols - 1);
        out[i] = Some(match out[i] {
            Some(c) => Column { min: c.min.min(v), max: c.max.max(v), last: v },
            None => Column { min: v, max: v, last: v },
        });
    }
    if hold {
        let mut prev = seed;
        let first = samples.first().map(|s| s.0).unwrap_or(t1);
        for (i, c) in out.iter_mut().enumerate() {
            let col_end = t0 + width * (i + 1) as f32;
            match c {
                Some(col) => {
                    // The column also holds the previous value until its first sample.
                    if let Some(p) = prev {
                        col.min = col.min.min(p);
                        col.max = col.max.max(p);
                    }
                    prev = Some(col.last);
                }
                None if col_end > first || prev.is_some() => {
                    if let Some(p) = prev {
                        *c = Some(Column { min: p, max: p, last: p });
                    }
                }
                None => {}
            }
        }
    }
    out
}

/// The smallest 1/2/5 × 10ⁿ that is ≥ `x` (`x` > 0).
pub fn nice_ceil(x: f64) -> f64 {
    if x <= 0.0 || !x.is_finite() {
        return 1.0;
    }
    let exp = x.log10().floor();
    let base = 10f64.powf(exp);
    for m in [1.0, 2.0, 5.0, 10.0] {
        let v = m * base;
        if v >= x * (1.0 - 1e-9) {
            return v;
        }
    }
    10.0 * base
}

/// A "nice" gridline interval for a span: 1/2/5 × 10ⁿ giving at most `max_lines` lines.
pub fn nice_step(span: f64, max_lines: usize) -> f64 {
    nice_ceil(span / max_lines.max(1) as f64)
}

/// `NiceMax` scale: `0 … nice(max × 1.1)`; grows at once, shrinks only after the window max
/// stayed below 60 % of the scale for 5 s (no jumping).
#[derive(Debug, Clone, Default)]
pub struct NiceMax {
    top: f64,
    low_since: Option<f32>,
}

impl NiceMax {
    /// Update with the window's max at time `now`; `floor` is the smallest top. Returns the top.
    pub fn update(&mut self, window_max: f64, now: f32, floor: f64) -> f64 {
        let want = nice_ceil((window_max.max(0.0) * 1.1).max(floor));
        if want >= self.top || self.top == 0.0 {
            self.top = want;
            self.low_since = None;
        } else if window_max < self.top * 0.6 {
            let since = *self.low_since.get_or_insert(now);
            if now - since >= 5.0 {
                self.top = want;
                self.low_since = None;
            }
        } else {
            self.low_since = None;
        }
        self.top
    }

    pub fn top(&self) -> f64 {
        self.top
    }
}

/// `Symmetric` scale half-span: nice(max |v| × 1.2), at least `min_span`.
pub fn symmetric(max_abs: f64, min_span: f64) -> f64 {
    nice_ceil((max_abs.abs() * 1.2).max(min_span))
}

/// Per-second increments of a cumulative counter over `[t0, t1]`: `(bin start, count)` for each
/// whole second. A counter that goes down (a new file) restarts from its new value.
pub fn deltas_per_second(counter: &[(f32, f32)], t0: f32, t1: f32) -> Vec<(f32, f32)> {
    let bins = ((t1 - t0).max(0.0).ceil() as usize).max(1);
    let mut out: Vec<(f32, f32)> = (0..bins).map(|i| (t0 + i as f32, 0.0)).collect();
    let mut prev: Option<f32> = None;
    for &(t, v) in counter {
        if let Some(p) = prev {
            let d = if v >= p { v - p } else { 0.0 };
            if d > 0.0 && t >= t0 && t <= t1 {
                let i = ((t - t0) as usize).min(bins - 1);
                out[i].1 += d;
            }
        }
        prev = Some(v);
    }
    out
}

/// Time spent at each value: `bins` bins over `[lo, hi]` (values outside are clamped to the edge
/// bins), time-weighted over `[t0, now]`, normalised to the largest bin.
pub fn histogram(samples: &[(f32, f32)], t0: f32, now: f32, lo: f32, hi: f32, bins: usize) -> Vec<f32> {
    let mut out = vec![0.0f32; bins];
    if bins == 0 || hi <= lo {
        return out;
    }
    for (i, &(t, v)) in samples.iter().enumerate() {
        let start = t.max(t0);
        let end = samples.get(i + 1).map_or(now, |s| s.0).max(t0);
        let w = (end - start).max(0.0);
        let b = (((v - lo) / (hi - lo) * bins as f32).floor() as i64).clamp(0, bins as i64 - 1) as usize;
        out[b] += w;
    }
    let max = out.iter().cloned().fold(0.0, f32::max);
    if max > 0.0 {
        for b in &mut out {
            *b /= max;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ring_wraps_at_capacity() {
        let mut r = Ring::new(3);
        for i in 0..5 {
            r.push(i as f32, i as f32 * 10.0);
        }
        assert_eq!(r.len(), 3);
        assert_eq!(r.iter().collect::<Vec<_>>(), vec![(2.0, 20.0), (3.0, 30.0), (4.0, 40.0)]);
        assert_eq!(r.last(), Some((4.0, 40.0)));
        r.push(f32::NAN, 1.0);
        r.push(5.0, f32::INFINITY);
        assert_eq!(r.len(), 3);
        r.clear();
        assert!(r.is_empty());
        assert_eq!(r.last(), None);
    }

    #[test]
    fn since_keeps_the_sample_before_the_window() {
        let mut r = Ring::new(10);
        for i in 0..5 {
            r.push(i as f32, i as f32);
        }
        assert_eq!(r.since(2.5), vec![(2.0, 2.0), (3.0, 3.0), (4.0, 4.0)]);
    }

    #[test]
    fn time_weighted_mean_and_sd_match_a_hand_computation() {
        // 0 for 1 s, 10 for 3 s: mean 7.5, variance (1·56.25 + 3·6.25)/4 = 18.75.
        let s = [(0.0, 0.0), (1.0, 10.0)];
        let sum = time_weighted(&s, 0.0, 4.0).unwrap();
        assert!((sum.mean - 7.5).abs() < 1e-9);
        assert!((sum.sd - 18.75f64.sqrt()).abs() < 1e-9);
        assert_eq!((sum.min, sum.max, sum.last), (0.0, 10.0, 10.0));
        // A sample before the window only counts from t0.
        let sum = time_weighted(&s, 2.0, 4.0).unwrap();
        assert!((sum.mean - 10.0).abs() < 1e-9);
    }

    #[test]
    fn envelope_keeps_spikes_and_last_values() {
        let s: Vec<(f32, f32)> = (0..100).map(|i| (i as f32 * 0.1, if i == 37 { 50.0 } else { 1.0 })).collect();
        let cols = envelope(&s, 0.0, 10.0, 5, false);
        assert_eq!(cols.len(), 5);
        assert_eq!(cols[1].unwrap().max, 50.0);
        assert_eq!(cols[1].unwrap().min, 1.0);
        assert_eq!(cols[4].unwrap().last, 1.0);
        // Empty columns stay empty without hold.
        let sparse = [(0.5, 3.0), (9.5, 4.0)];
        let cols = envelope(&sparse, 0.0, 10.0, 10, false);
        assert!(cols[5].is_none());
        // With hold the value carries forward.
        let cols = envelope(&sparse, 0.0, 10.0, 10, true);
        assert_eq!(cols[5].unwrap().last, 3.0);
        assert_eq!(cols[9].unwrap().max, 4.0);
        assert_eq!(cols[9].unwrap().min, 3.0);
    }

    #[test]
    fn envelope_hold_seeds_from_before_the_window() {
        let s = [(-5.0, 7.0), (5.0, 8.0)];
        let cols = envelope(&s, 0.0, 10.0, 10, true);
        assert_eq!(cols[0].unwrap().last, 7.0);
        assert_eq!(cols[6].unwrap().last, 8.0);
    }

    #[test]
    fn nice_values() {
        assert_eq!(nice_ceil(0.9), 1.0);
        assert_eq!(nice_ceil(1.1), 2.0);
        assert_eq!(nice_ceil(3.0), 5.0);
        assert_eq!(nice_ceil(212.0), 500.0);
        assert_eq!(nice_ceil(1000.0), 1000.0);
        assert_eq!(nice_step(60.0, 6), 10.0);
        assert_eq!(nice_step(10.0, 6), 2.0);
    }

    #[test]
    fn nice_max_grows_at_once_and_shrinks_late() {
        let mut s = NiceMax::default();
        assert_eq!(s.update(90.0, 0.0, 0.0), 100.0);
        assert_eq!(s.update(150.0, 1.0, 0.0), 200.0);
        // Drops below 60 %: kept for 5 s.
        assert_eq!(s.update(10.0, 2.0, 0.0), 200.0);
        assert_eq!(s.update(10.0, 6.9, 0.0), 200.0);
        assert_eq!(s.update(10.0, 7.1, 0.0), 20.0);
        // A floor keeps a minimum scale.
        let mut f = NiceMax::default();
        assert_eq!(f.update(1.0, 0.0, 100.0), 100.0);
    }

    #[test]
    fn symmetric_has_a_minimum_span() {
        assert_eq!(symmetric(0.5, 5.0), 5.0);
        assert_eq!(symmetric(9.0, 5.0), 20.0);
        assert_eq!(symmetric(-9.0, 5.0), 20.0);
    }

    #[test]
    fn per_second_deltas_handle_a_counter_reset() {
        let c = [(0.2, 0.0), (0.8, 2.0), (1.5, 3.0), (2.5, 0.0), (2.7, 1.0)];
        let d = deltas_per_second(&c, 0.0, 3.0);
        assert_eq!(d, vec![(0.0, 2.0), (1.0, 1.0), (2.0, 1.0)]);
    }

    #[test]
    fn histogram_bins_are_time_weighted() {
        let s = [(0.0, -1.0), (1.0, 1.0)];
        let h = histogram(&s, 0.0, 4.0, -2.0, 2.0, 4);
        assert_eq!(h, vec![0.0, 1.0 / 3.0, 0.0, 1.0]);
        // Out-of-range values land in the edge bins.
        let h = histogram(&[(0.0, 100.0)], 0.0, 1.0, -2.0, 2.0, 4);
        assert_eq!(h[3], 1.0);
    }
}
