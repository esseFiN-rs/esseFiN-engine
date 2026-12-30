//! Where somebody speaks, roughly. A match sums hundreds of lines, so mistakes that have nothing
//! to do with the lines cancel out.

use std::f64::consts::PI;

/// Samples a second that [`voice`] expects, and the values a second it gives.
pub const SAMPLES: usize = 8_000;
pub const VALUES: usize = 50;

const FRAME: usize = SAMPLES / VALUES;
/// Frames before and after one that its loudness is measured against: 5 s.
const AROUND: usize = 5 * VALUES;
/// Below this it is silence, in dB of the full scale.
const SILENCE: f32 = -80.0;

/// A filter of the second order (the usual "cookbook" form).
struct Filter {
    b: [f64; 3],
    a: [f64; 2],
    x: [f64; 2],
    y: [f64; 2],
}

impl Filter {
    fn new(at: f64, high_pass: bool) -> Self {
        let w = 2.0 * PI * at / SAMPLES as f64;
        let (cos, alpha) = (w.cos(), w.sin() / 2f64.sqrt());
        let edge = if high_pass { 1.0 + cos } else { 1.0 - cos };
        let middle = if high_pass { -edge } else { edge };
        let a0 = 1.0 + alpha;
        Self { b: [edge / 2.0 / a0, middle / a0, edge / 2.0 / a0], a: [-2.0 * cos / a0, (1.0 - alpha) / a0], x: [0.0; 2], y: [0.0; 2] }
    }

    fn next(&mut self, x: f64) -> f64 {
        let y = self.b[0] * x + self.b[1] * self.x[0] + self.b[2] * self.x[1] - self.a[0] * self.y[0] - self.a[1] * self.y[1];
        self.x = [x, self.x[0]];
        self.y = [y, self.y[0]];
        y
    }
}

/// Loudness of each 20 ms between 250 and 3400 Hz, in dB.
fn loudness(samples: &[i16]) -> Vec<f32> {
    let (mut low, mut high) = (Filter::new(250.0, true), Filter::new(3_400.0, false));
    samples
        .as_chunks::<FRAME>()
        .0
        .iter()
        .map(|frame| {
            let sum: f64 = frame.iter().map(|s| high.next(low.next(*s as f64 / 32_768.0)).powi(2)).sum();
            ((10.0 * (sum / FRAME as f64).log10()) as f32).max(SILENCE)
        })
        .collect()
}

/// Counts of loudness values in steps of half a dB, to read a percentile off a moving window.
struct Window {
    steps: [u32; 170],
    count: u32,
}

impl Window {
    fn step(db: f32) -> usize {
        ((db - SILENCE) * 2.0).round().clamp(0.0, 169.0) as usize
    }

    fn add(&mut self, db: f32) {
        self.steps[Self::step(db)] += 1;
        self.count += 1;
    }

    fn remove(&mut self, db: f32) {
        self.steps[Self::step(db)] -= 1;
        self.count -= 1;
    }

    fn percentile(&self, p: f32) -> f32 {
        let mut left = (self.count as f32 * p) as u32;
        for (i, n) in self.steps.iter().enumerate() {
            if left < *n {
                return SILENCE + i as f32 / 2.0;
            }
            left -= n;
        }
        SILENCE
    }
}

/// 50 values a second, 0 (no voice) to 1. The input is 8 kHz, one channel.
pub fn voice(samples: &[i16]) -> Vec<f32> {
    let loud = loudness(samples);
    let n = loud.len();
    // How fast the loudness changes: speech several times a second, held music and noise do not.
    let change = |i: usize| (loud[i] - loud[i.saturating_sub(3)]).abs();
    let mut window = Window { steps: [0; 170], count: 0 };
    loud.iter().take(AROUND).for_each(|db| window.add(*db));
    let (half, mut lively) = (VALUES / 4, 0.0f64);
    (0..half.min(n)).for_each(|i| lively += change(i) as f64);
    let mut out = Vec::with_capacity(n);
    for i in 0..n {
        if i + AROUND < n {
            window.add(loud[i + AROUND]);
        }
        if i > AROUND {
            window.remove(loud[i - AROUND - 1]);
        }
        if i + half < n {
            lively += change(i + half) as f64;
        }
        if i > half {
            lively -= change(i - half - 1) as f64;
        }
        let seen = (i + half + 1).min(n) - i.saturating_sub(half);
        let (floor, top) = (window.percentile(0.15), window.percentile(0.95));
        let above = ((loud[i] - floor - 4.0) / (top - floor).max(12.0)).clamp(0.0, 1.0);
        let liveliness = ((lively / seen as f64) as f32 / 6.0).clamp(0.0, 1.0);
        out.push(above * (0.4 + 0.6 * liveliness));
    }
    out
}

/// Made-up sounds for the tests here and in `align`.
#[cfg(test)]
pub(crate) mod sounds {
    use super::SAMPLES;

    /// The same numbers in every run.
    pub struct Dice(pub u64);

    impl Dice {
        /// 0 to 1.
        pub fn roll(&mut self) -> f64 {
            self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
            let mut z = self.0;
            z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
            z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
            ((z ^ (z >> 31)) >> 11) as f64 / (1u64 << 53) as f64
        }

        pub fn between(&mut self, a: f64, b: f64) -> f64 {
            a + (b - a) * self.roll()
        }
    }

    /// Room noise of this loudness.
    pub fn noise(secs: f64, level: f64, dice: &mut Dice) -> Vec<i16> {
        (0..(secs * SAMPLES as f64) as usize).map(|_| (dice.between(-1.0, 1.0) * level * 32_767.0) as i16).collect()
    }

    fn mix(into: &mut [i16], from: f64, to: f64, mut wave: impl FnMut(f64) -> f64) {
        let at = |t: f64| ((t.max(0.0) * SAMPLES as f64) as usize).min(into.len());
        let (a, b) = (at(from), at(to));
        for (i, s) in into[a..b].iter_mut().enumerate() {
            *s = (*s as f64 + wave(i as f64 / SAMPLES as f64) * 32_767.0).clamp(-32_768.0, 32_767.0) as i16;
        }
    }

    /// Syllables of 90 to 220 ms with short gaps: a buzz with overtones, loud and quiet ones.
    pub fn speak(into: &mut [i16], from: f64, to: f64, dice: &mut Dice) {
        let pitch = dice.between(110.0, 240.0);
        let mut t = from;
        while t < to {
            let end = (t + dice.between(0.09, 0.22)).min(to);
            let (level, len) = (dice.between(0.08, 0.25), end - t);
            mix(into, t, end, |x| {
                let edge = (x / 0.02).min((len - x) / 0.03).clamp(0.0, 1.0);
                let tone: f64 = (2..12).map(|k| (std::f64::consts::TAU * pitch * k as f64 * x).sin() / k as f64).sum();
                tone * edge * level
            });
            t = end + dice.between(0.02, 0.09);
        }
    }

    /// Held chords that change every two seconds.
    pub fn music(into: &mut [i16], from: f64, to: f64, level: f64) {
        mix(into, from, to, |x| {
            let root = [262.0, 349.0, 392.0, 330.0][(x / 2.0) as usize % 4];
            [1.0, 1.25, 1.5, 2.0].iter().map(|k| (std::f64::consts::TAU * root * k * x).sin()).sum::<f64>() / 4.0 * level
        });
    }
}

#[cfg(test)]
mod tests {
    use super::sounds::*;
    use super::*;

    fn mean(v: &[f32], from: f64, to: f64) -> f32 {
        let part = &v[(from * 50.0) as usize..(to * 50.0) as usize];
        part.iter().sum::<f32>() / part.len() as f32
    }

    #[test]
    fn speech_in_a_quiet_room() {
        let mut dice = Dice(1);
        let mut s = noise(30.0, 0.003, &mut dice);
        speak(&mut s, 10.0, 13.0, &mut dice);
        speak(&mut s, 20.0, 22.0, &mut dice);
        let v = voice(&s);
        assert_eq!(v.len(), 1500);
        assert!(v.iter().all(|x| (0.0..=1.0).contains(x)));
        for (from, to, spoken) in [(1.0, 9.0, false), (10.0, 13.0, true), (14.0, 19.0, false), (20.0, 22.0, true), (23.0, 30.0, false)] {
            let m = mean(&v, from, to);
            assert!(if spoken { m > 0.35 } else { m < 0.05 }, "{from}: {m}");
        }
    }

    #[test]
    fn steady_sounds_are_no_voice() {
        let mut dice = Dice(2);
        assert!(mean(&voice(&noise(30.0, 0.3, &mut dice)), 0.0, 30.0) < 0.05, "loud steady noise");
        let mut s = noise(40.0, 0.003, &mut dice);
        music(&mut s, 0.0, 40.0, 0.4);
        assert!(mean(&voice(&s), 0.0, 40.0) < 0.1, "a held chord");
        // Speech over quieter music is still heard.
        let mut s = noise(40.0, 0.003, &mut dice);
        music(&mut s, 0.0, 40.0, 0.03);
        speak(&mut s, 15.0, 18.0, &mut dice);
        let v = voice(&s);
        assert!(mean(&v, 15.0, 18.0) > 3.0 * mean(&v, 3.0, 13.0) + 0.05, "{} {}", mean(&v, 15.0, 18.0), mean(&v, 3.0, 13.0));
    }

    #[test]
    fn nothing_to_hear() {
        assert!(voice(&[]).is_empty());
        assert!(voice(&[5; 159]).is_empty());
        assert!(voice(&vec![0; 80_000]).iter().all(|v| *v == 0.0));
        assert!(voice(&vec![i16::MIN; 80_000]).iter().all(|v| v.is_finite()));
    }
}
