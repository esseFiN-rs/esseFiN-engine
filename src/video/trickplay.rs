//! Trickplay thumbnails for the seek bubble (PLAY-119), from `video/index.js updateTrickplayBubbleHtml`.

use std::collections::HashMap;

use jellyfin_api::models::TrickplayInfoDto;

/// Pick the resolution: the highest width ≤ 20% of the screen width × DPR, else the smallest.
pub fn choose<'a>(infos: &'a HashMap<String, TrickplayInfoDto>, screen_px: f64) -> Option<&'a TrickplayInfoDto> {
    let max = screen_px * 0.2;
    let mut all: Vec<&TrickplayInfoDto> = infos.values().filter(|i| i.width.unwrap_or(0) > 0).collect();
    all.sort_by_key(|i| i.width.unwrap_or(0));
    all.iter().rev().find(|i| i.width.unwrap_or(0) as f64 <= max).copied().or_else(|| all.first().copied())
}

/// Where a thumbnail sits: the sheet image index and the tile rectangle inside it (pixels).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Tile {
    pub sheet: i32,
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

/// The tile for position `ms`: index = floor(ms / Interval), sheet = index / (TileWidth×TileHeight).
pub fn tile_at(info: &TrickplayInfoDto, ms: f64) -> Option<Tile> {
    let interval = info.interval.filter(|v| *v > 0)? as f64;
    let (tw, th) = (info.tile_width.filter(|v| *v > 0)?, info.tile_height.filter(|v| *v > 0)?);
    let (w, h) = (info.width.unwrap_or(0), info.height.unwrap_or(0));
    let mut index = (ms.max(0.0) / interval).floor() as i32;
    if let Some(n) = info.thumbnail_count.filter(|n| *n > 0) {
        index = index.min(n - 1);
    }
    let per_sheet = tw * th;
    let sheet = index / per_sheet;
    let in_sheet = index % per_sheet;
    Some(Tile { sheet, x: (in_sheet % tw) * w, y: (in_sheet / tw) * h, w, h })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn info(w: i32) -> TrickplayInfoDto {
        TrickplayInfoDto {
            width: Some(w),
            height: Some(w * 9 / 16),
            tile_width: Some(10),
            tile_height: Some(10),
            thumbnail_count: Some(250),
            interval: Some(10_000),
            ..Default::default()
        }
    }

    #[test]
    fn resolution_choice() {
        let mut m = HashMap::new();
        m.insert("320".into(), info(320));
        m.insert("640".into(), info(640));
        assert_eq!(choose(&m, 3840.0).unwrap().width, Some(640));
        assert_eq!(choose(&m, 1920.0).unwrap().width, Some(320));
        assert_eq!(choose(&m, 1000.0).unwrap().width, Some(320)); // none fits → smallest
        assert!(choose(&HashMap::new(), 1000.0).is_none());
    }

    #[test]
    fn tile_math() {
        let i = info(320);
        assert_eq!(tile_at(&i, 0.0), Some(Tile { sheet: 0, x: 0, y: 0, w: 320, h: 180 }));
        // 125 s → index 12 → row 1, col 2.
        assert_eq!(tile_at(&i, 125_000.0), Some(Tile { sheet: 0, x: 640, y: 180, w: 320, h: 180 }));
        // index 105 → sheet 1, index 5 within.
        assert_eq!(tile_at(&i, 1_050_000.0), Some(Tile { sheet: 1, x: 1600, y: 0, w: 320, h: 180 }));
        // Clamped to the last thumbnail.
        assert_eq!(tile_at(&i, 1e9).unwrap().sheet, 2);
    }
}
