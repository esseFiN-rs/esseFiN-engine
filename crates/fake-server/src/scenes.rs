//! Pictures for the pretend items: a landscape for each, in colours of its own, so that a page
//! of them looks like a page of films. The same item always gets the same one.

use image::{Rgba, RgbaImage};

type Colour = [f32; 3];

/// The sky above, the sky at the horizon, the sun, the farthest hills, the nearest; stars or not.
const PALETTES: [([u32; 5], bool); 12] = [
    ([0x1b1b3a, 0xf08a5d, 0xffd56b, 0x7a4562, 0x170f20], false),
    ([0x2b0a1a, 0xd7263d, 0xffb385, 0x7d1f35, 0x16050d], false),
    ([0x3b6ea5, 0xf6d186, 0xfff3c4, 0x9a7d58, 0x2a2520], false),
    ([0x061826, 0x1f7f88, 0xe8f1f2, 0x14505a, 0x031016], true),
    ([0x6b8f71, 0xdfe8d8, 0xffffff, 0x52755b, 0x12221a], false),
    ([0x120c2e, 0x8a4fff, 0xffc6ff, 0x4b2b88, 0x0b061c], true),
    ([0x2d5d8a, 0xd6ecf5, 0xffffff, 0x7fa6c0, 0x18324a], false),
    ([0x3a2e5c, 0xf4a259, 0xffe8b0, 0xb5562f, 0x361a16], false),
    ([0x030b1c, 0x0f6e58, 0xb8ffe0, 0x0c4446, 0x02080d], true),
    ([0x5b3a68, 0xf7a8b8, 0xfff0f3, 0x9c587f, 0x241129], false),
    ([0x0d1b2a, 0x778da9, 0xf4f1de, 0x415a77, 0x080f18], true),
    ([0x1d4e89, 0x00b2ca, 0xfcf6b1, 0x22789c, 0x0a2540], false),
];

fn colour(hex: u32) -> Colour {
    [(hex >> 16 & 255) as f32, (hex >> 8 & 255) as f32, (hex & 255) as f32]
}

fn mix(a: Colour, b: Colour, t: f32) -> Colour {
    let t = t.clamp(0., 1.);
    std::array::from_fn(|i| a[i] + (b[i] - a[i]) * t)
}

fn pixel(c: Colour) -> Rgba<u8> {
    Rgba([c[0] as u8, c[1] as u8, c[2] as u8, 255])
}

/// Evenly spread numbers from 0 to 1 that depend on `seed` alone.
fn random(seed: u32) -> impl FnMut() -> f32 {
    let mut state = seed.wrapping_mul(0x9e37_79b9) ^ 0x5bd1_e995;
    move || {
        state ^= state << 13;
        state ^= state >> 17;
        state ^= state << 5;
        (state % 10_000) as f32 / 10_000.
    }
}

/// How high a range of hills stands in each column, as a part of the picture's height.
fn ridge(width: u32, across: f32, base: f32, rough: f32, next: &mut impl FnMut() -> f32) -> Vec<f32> {
    let waves: Vec<(f32, f32, f32)> =
        (0..5).map(|n| (2f32.powi(n) * (1.2 + next()), next() * std::f32::consts::TAU, rough / 1.9f32.powi(n))).collect();
    (0..width)
        .map(|x| {
            let at = x as f32 / width as f32 * across;
            // The inside out of a wave has a sharp top, as a mountain has.
            base - waves.iter().map(|(often, from, high)| (1. - (at * often + from).sin().abs()) * high).sum::<f32>()
        })
        .collect()
}

/// A landscape `width` by `height` for the item with this number.
pub fn landscape(n: u32, kind: &str, width: u32, height: u32) -> RgbaImage {
    let ([above, horizon, sun, far, near], stars) = PALETTES[(n.wrapping_mul(5) % 12) as usize];
    let [above, horizon, sun, far, near] = [above, horizon, sun, far, near].map(colour);
    let mut next = random(n.wrapping_add(kind.bytes().map(u32::from).sum::<u32>() * 977));
    let across = width as f32 / height as f32;
    let (sun_x, sun_y, sun_size) = (across * (0.35 + next() * 0.45), 0.22 + next() * 0.22, 0.05 + next() * 0.06);
    let ranges: Vec<Vec<f32>> =
        (0..5).map(|r| ridge(width, across, 0.72 + r as f32 * 0.085, 0.17 - r as f32 * 0.024, &mut next)).collect();
    let mut sky = RgbaImage::from_fn(width, height, |x, y| {
        let (fx, fy) = (x as f32 / width as f32 * across, y as f32 / height as f32);
        if let Some(range) = (0..5).rev().find(|r| fy > ranges[*r][x as usize]) {
            let hill = mix(far, near, range as f32 / 4.);
            // Mist lies at the foot of each range.
            let depth = (fy - ranges[range][x as usize]) * 2.2;
            return pixel(mix(hill, horizon, (depth * (0.55 - range as f32 * 0.13)).max(0.)));
        }
        let away = ((fx - sun_x).powi(2) + (fy - sun_y).powi(2)).sqrt();
        let sky = mix(above, horizon, (fy / 0.7).powf(1.3));
        if away < sun_size { pixel(sun) } else { pixel(mix(sky, sun, 0.5 * (1. - (away - sun_size) * 2.4).max(0.).powi(3))) }
    });
    if stars {
        for _ in 0..140 {
            let (x, y) = (next(), next() * 0.45);
            let at = ((x * width as f32) as u32, (y * height as f32) as u32);
            if at.0 < width && y < ranges[0][at.0 as usize] - 0.02 {
                let behind = sky.get_pixel(at.0, at.1).0;
                let behind = [behind[0] as f32, behind[1] as f32, behind[2] as f32];
                sky.put_pixel(at.0, at.1, pixel(mix(behind, [255.; 3], 0.3 + next() * 0.6)));
            }
        }
    }
    sky
}

/// Somebody: head and shoulders before a plain wall.
pub fn portrait(n: u32, width: u32, height: u32) -> RgbaImage {
    let ([above, horizon, _, _, near], _) = PALETTES[(n.wrapping_mul(5) % 12) as usize];
    let [above, horizon, near] = [above, horizon, near].map(colour);
    let across = width as f32 / height as f32;
    RgbaImage::from_fn(width, height, |x, y| {
        let (fx, fy) = ((x as f32 / width as f32 - 0.5) * across, y as f32 / height as f32);
        let head = (fx / 0.15).powi(2) + ((fy - 0.4) / 0.19).powi(2) < 1.;
        let body = (fx / 0.36).powi(2) + ((fy - 1.02) / 0.36).powi(2) < 1.;
        pixel(if head || body { mix(near, above, 0.25 + 0.3 * (1. - fy)) } else { mix(horizon, above, fy * 0.7) })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mean(picture: &RgbaImage) -> [i64; 3] {
        let many = i64::from(picture.width() * picture.height());
        std::array::from_fn(|c| picture.pixels().map(|p| i64::from(p.0[c])).sum::<i64>() / many)
    }

    #[test]
    fn an_item_keeps_its_picture() {
        assert_eq!(landscape(101, "Backdrop", 64, 36), landscape(101, "Backdrop", 64, 36));
        assert_ne!(landscape(101, "Backdrop", 64, 36), landscape(101, "Thumb", 64, 36));
        assert_eq!(landscape(101, "Primary", 30, 45).dimensions(), (30, 45));
    }

    #[test]
    fn neighbours_differ_in_colour() {
        let means: Vec<_> = (100..106).map(|n| mean(&landscape(n, "Primary", 60, 90))).collect();
        for (a, b) in means.iter().zip(&means[1..]) {
            let apart: i64 = (0..3).map(|c| (a[c] - b[c]).abs()).sum();
            assert!(apart > 40, "{a:?} and {b:?}");
        }
    }
}
