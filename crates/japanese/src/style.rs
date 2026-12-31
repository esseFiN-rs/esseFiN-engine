//! The effective style of the app-drawn line: mpv's subtitle options for plain-text tracks, the
//! script's own style (scaled the way libass scales it) for ASS dialogue, the video rectangle
//! from `osd-dimensions`, and the libass-size → em-size correction.

use crate::cues::{AssStyle, ScriptInfo};

/// A colour with straight alpha (255 = opaque).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Rgba {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: u8,
}

impl Rgba {
    pub const WHITE: Rgba = Rgba { r: 255, g: 255, b: 255, a: 255 };
    pub const BLACK: Rgba = Rgba { r: 0, g: 0, b: 0, a: 255 };
    pub const TRANSPARENT: Rgba = Rgba { r: 0, g: 0, b: 0, a: 0 };
}

/// mpv colour option text: `#AARRGGBB`, `#RRGGBB`, or `r/g/b[/a]` floats 0–1 (a grey `v`).
pub fn parse_mpv_color(s: &str) -> Option<Rgba> {
    let s = s.trim();
    if let Some(hex) = s.strip_prefix('#') {
        let v = u32::from_str_radix(hex, 16).ok()?;
        return match hex.len() {
            8 => Some(Rgba { a: (v >> 24) as u8, r: (v >> 16) as u8, g: (v >> 8) as u8, b: v as u8 }),
            6 => Some(Rgba { a: 255, r: (v >> 16) as u8, g: (v >> 8) as u8, b: v as u8 }),
            _ => None,
        };
    }
    let f: Vec<f64> = s.split('/').map(|p| p.trim().parse::<f64>()).collect::<Result<_, _>>().ok()?;
    let c = |v: f64| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
    match f.as_slice() {
        [v] => Some(Rgba { r: c(*v), g: c(*v), b: c(*v), a: 255 }),
        [v, a] => Some(Rgba { r: c(*v), g: c(*v), b: c(*v), a: c(*a) }),
        [r, g, b] => Some(Rgba { r: c(*r), g: c(*g), b: c(*b), a: 255 }),
        [r, g, b, a] => Some(Rgba { r: c(*r), g: c(*g), b: c(*b), a: c(*a) }),
        _ => None,
    }
}

/// ASS colour: `&HAABBGGRR&` (alpha 00 = opaque), `&HBBGGRR`, or a decimal number.
pub fn parse_ass_color(s: &str) -> Option<Rgba> {
    let t = s.trim().trim_start_matches('&').trim_end_matches('&');
    let v = match t.strip_prefix(['H', 'h']) {
        Some(hex) => u32::from_str_radix(hex.trim(), 16).ok()?,
        None => t.parse::<i64>().ok()? as u32,
    };
    Some(Rgba { r: v as u8, g: (v >> 8) as u8, b: (v >> 16) as u8, a: 255 - (v >> 24) as u8 })
}

/// `sub-border-style` (mpv-docs.json): what is drawn behind / around the text.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum BorderStyle {
    /// Outline in `sub-outline-color`, shadow in `sub-back-color`; no box.
    #[default]
    OutlineAndShadow,
    /// One box per line in `sub-outline-color` padded by the outline size, a shadow box in
    /// `sub-back-color`; no text outline.
    OpaqueBox,
    /// One box around the whole block in `sub-back-color`; the outline stays.
    BackgroundBox,
}

impl BorderStyle {
    pub fn parse(s: &str) -> Self {
        match s.trim() {
            "opaque-box" => BorderStyle::OpaqueBox,
            "background-box" => BorderStyle::BackgroundBox,
            _ => BorderStyle::OutlineAndShadow,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            BorderStyle::OutlineAndShadow => "outline-and-shadow",
            BorderStyle::OpaqueBox => "opaque-box",
            BorderStyle::BackgroundBox => "background-box",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AlignX {
    Left,
    #[default]
    Center,
    Right,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AlignY {
    Top,
    Center,
    #[default]
    Bottom,
}

/// Numpad alignment → (x, y).
pub fn numpad_align(a: i32) -> (AlignX, AlignY) {
    let x = match (a - 1).rem_euclid(3) {
        0 => AlignX::Left,
        2 => AlignX::Right,
        _ => AlignX::Center,
    };
    let y = match a {
        7..=9 => AlignY::Top,
        4..=6 => AlignY::Center,
        _ => AlignY::Bottom,
    };
    (x, y)
}

/// A rectangle in logical pixels.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

/// mpv `osd-dimensions` in logical pixels: the window and the margins around the video.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct OsdDims {
    pub w: f32,
    pub h: f32,
    pub ml: f32,
    pub mr: f32,
    pub mt: f32,
    pub mb: f32,
}

impl OsdDims {
    /// From the property's map (physical pixels) and the window scale factor. `None` before the
    /// VO is configured (w or h of 0).
    pub fn from_node(n: &mpv::Node, scale: f32) -> Option<Self> {
        let f = |k: &str| n.get(k).and_then(mpv::Node::as_f64).unwrap_or(0.0) as f32 / scale.max(0.1);
        let d = OsdDims { w: f("w"), h: f("h"), ml: f("ml"), mr: f("mr"), mt: f("mt"), mb: f("mb") };
        (d.w > 0.0 && d.h > 0.0).then_some(d)
    }

    pub fn window(&self) -> Rect {
        Rect { x: 0.0, y: 0.0, w: self.w, h: self.h }
    }

    /// The video rectangle (ASS placement is relative to it).
    pub fn video(&self) -> Rect {
        Rect { x: self.ml, y: self.mt, w: (self.w - self.ml - self.mr).max(1.0), h: (self.h - self.mt - self.mb).max(1.0) }
    }
}

/// mpv's subtitle options as read after `apply_subtitle_style` (current option names; the old
/// `sub-border-*` / `sub-shadow-color` names are aliases).
#[derive(Debug, Clone, PartialEq)]
pub struct MpvSubOptions {
    pub font: String,
    pub font_size: f32,
    pub scale: f32,
    pub scale_by_window: bool,
    pub bold: bool,
    pub italic: bool,
    pub color: Rgba,
    pub outline_color: Rgba,
    pub outline_size: f32,
    pub shadow_offset: f32,
    pub back_color: Rgba,
    pub border_style: BorderStyle,
    pub margin_x: f32,
    pub margin_y: f32,
    pub margin_y_offset: f32,
    pub align_x: AlignX,
    pub align_y: AlignY,
    pub spacing: f32,
    pub justify: String,
    pub ass_override: String,
    /// `ScaledBorderAndShadow` forced through `sub-ass-style-overrides` (the app adds
    /// `ScaledBorderAndShadow=yes` by default): libass uses it instead of the script's value.
    pub scaled_border: Option<bool>,
}

impl Default for MpvSubOptions {
    /// The values `subtitle_reset_options` sets before the user's style is applied.
    fn default() -> Self {
        MpvSubOptions {
            font: "sans-serif".into(),
            font_size: 55.0,
            scale: 1.0,
            scale_by_window: true,
            bold: false,
            italic: false,
            color: Rgba::WHITE,
            outline_color: Rgba::BLACK,
            outline_size: 3.0,
            shadow_offset: 0.0,
            back_color: Rgba::TRANSPARENT,
            border_style: BorderStyle::OutlineAndShadow,
            margin_x: 25.0,
            margin_y: 22.0,
            margin_y_offset: 0.0,
            align_x: AlignX::Center,
            align_y: AlignY::Bottom,
            spacing: 0.0,
            justify: "auto".into(),
            ass_override: "scale".into(),
            scaled_border: None,
        }
    }
}

/// The options this module reads from mpv.
pub const READ_OPTIONS: &[&str] = &[
    "sub-font",
    "sub-font-size",
    "sub-scale",
    "sub-scale-by-window",
    "sub-bold",
    "sub-italic",
    "sub-color",
    "sub-outline-color",
    "sub-outline-size",
    "sub-shadow-offset",
    "sub-back-color",
    "sub-border-style",
    "sub-margin-x",
    "sub-margin-y",
    "sub-margin-y-offset",
    "sub-align-x",
    "sub-align-y",
    "sub-spacing",
    "sub-justify",
    "sub-ass-override",
    "sub-ass-style-overrides",
];

fn flag(v: &str) -> bool {
    matches!(v.trim(), "yes" | "true" | "1")
}

/// `ScaledBorderAndShadow` in a `sub-ass-style-overrides` value (comma-separated, as mpv prints
/// the list); the last entry wins, as when libass applies them in order. Entries for a style
/// (`Style.Field=…`) do not count.
pub fn scaled_border_override(list: &str) -> Option<bool> {
    list.split(',')
        .filter_map(|e| e.split_once('='))
        .filter(|(k, _)| k.trim().eq_ignore_ascii_case("ScaledBorderAndShadow"))
        .map(|(_, v)| {
            let v = v.trim();
            v.eq_ignore_ascii_case("yes") || v.parse::<i64>().is_ok_and(|n| n != 0)
        })
        .next_back()
}

/// Read the options through `get` (mpv `get_string`; `None` keeps the default).
pub fn read_options(get: &dyn Fn(&str) -> Option<String>) -> MpvSubOptions {
    let d = MpvSubOptions::default();
    let num = |k: &str, d: f32| get(k).and_then(|v| v.trim().parse::<f32>().ok()).unwrap_or(d);
    let color = |k: &str, d: Rgba| get(k).and_then(|v| parse_mpv_color(&v)).unwrap_or(d);
    MpvSubOptions {
        font: get("sub-font").unwrap_or(d.font),
        font_size: num("sub-font-size", d.font_size),
        scale: num("sub-scale", d.scale),
        scale_by_window: get("sub-scale-by-window").map(|v| flag(&v)).unwrap_or(d.scale_by_window),
        bold: get("sub-bold").map(|v| flag(&v)).unwrap_or(d.bold),
        italic: get("sub-italic").map(|v| flag(&v)).unwrap_or(d.italic),
        color: color("sub-color", d.color),
        outline_color: color("sub-outline-color", d.outline_color),
        outline_size: num("sub-outline-size", d.outline_size),
        shadow_offset: num("sub-shadow-offset", d.shadow_offset),
        back_color: color("sub-back-color", d.back_color),
        border_style: get("sub-border-style").map(|v| BorderStyle::parse(&v)).unwrap_or(d.border_style),
        margin_x: num("sub-margin-x", d.margin_x),
        margin_y: num("sub-margin-y", d.margin_y),
        margin_y_offset: num("sub-margin-y-offset", d.margin_y_offset),
        align_x: match get("sub-align-x").as_deref().map(str::trim) {
            Some("left") => AlignX::Left,
            Some("right") => AlignX::Right,
            _ => AlignX::Center,
        },
        align_y: match get("sub-align-y").as_deref().map(str::trim) {
            Some("top") => AlignY::Top,
            Some("center") => AlignY::Center,
            _ => AlignY::Bottom,
        },
        spacing: num("sub-spacing", d.spacing),
        justify: get("sub-justify").unwrap_or(d.justify),
        ass_override: get("sub-ass-override").unwrap_or(d.ass_override),
        scaled_border: get("sub-ass-style-overrides").and_then(|v| scaled_border_override(&v)),
    }
}

/// The style the app draws a block with. Sizes are logical pixels; `size` is libass's font
/// size (convert with [`em_size`] before drawing).
#[derive(Debug, Clone, PartialEq)]
pub struct EffStyle {
    pub size: f32,
    pub bold: bool,
    pub italic: bool,
    pub color: Rgba,
    pub outline_color: Rgba,
    pub outline: f32,
    pub shadow: f32,
    pub back_color: Rgba,
    pub border_style: BorderStyle,
    pub margin_l: f32,
    pub margin_r: f32,
    pub margin_v: f32,
    pub align_x: AlignX,
    pub align_y: AlignY,
    /// ASS WrapStyle: 0 smart (even lines), 1 end of line, 2 only `\N`, 3 smart (lower wider).
    pub wrap_style: u8,
    /// Where the block is placed: the window (plain text) or the video rectangle (ASS).
    pub region: Rect,
}

/// Plain-text tracks (SRT, VTT, mov_text): mpv's options. libass font size in pixels is
/// `sub-font-size × sub-scale × H ÷ 720`, `H` the window height with `sub-scale-by-window`
/// (default) and the video height otherwise; margins and borders are in the same scaled pixels.
/// The margins at the sides are meant for a 16:9 window: a narrow, tall one keeps their share of
/// its width, or nearly nothing would be left for the line.
pub fn plain_style(o: &MpvSubOptions, osd: &OsdDims) -> EffStyle {
    let h = if o.scale_by_window { osd.h } else { osd.video().h };
    let k = h / 720.0;
    let side = o.margin_x * k.min(osd.w / 1280.0);
    EffStyle {
        size: o.font_size * o.scale * k,
        bold: o.bold,
        italic: o.italic,
        color: o.color,
        outline_color: o.outline_color,
        outline: o.outline_size * k,
        shadow: o.shadow_offset * k,
        back_color: o.back_color,
        border_style: o.border_style,
        margin_l: side,
        margin_r: side,
        margin_v: (o.margin_y + o.margin_y_offset) * k,
        align_x: o.align_x,
        align_y: o.align_y,
        wrap_style: 0,
        region: osd.window(),
    }
}

/// ASS dialogue: the script's style scaled like libass (size × video height ÷ PlayResY, × sub-scale
/// only with `sub-ass-override` scale or force; borders scaled with ScaledBorderAndShadow;
/// margins by video width ÷ PlayResX and height ÷ PlayResY).
pub fn ass_style(st: &AssStyle, info: &ScriptInfo, o: &MpvSubOptions, osd: &OsdDims) -> EffStyle {
    let video = osd.video();
    let (prx, pry) = info.play_res();
    let sx = video.w / prx as f32;
    let sy = video.h / pry as f32;
    let user_scale = if matches!(o.ass_override.trim(), "scale" | "force") { o.scale } else { 1.0 };
    let border_k = if o.scaled_border.unwrap_or(info.scaled_border) { sy } else { 1.0 };
    let (align_x, align_y) = numpad_align(st.alignment);
    EffStyle {
        size: st.fontsize as f32 * sy * user_scale,
        bold: st.bold,
        italic: st.italic,
        color: st.primary,
        outline_color: st.outline_colour,
        outline: st.outline as f32 * border_k,
        shadow: st.shadow as f32 * border_k,
        back_color: st.back,
        border_style: match st.border_style {
            3 => BorderStyle::OpaqueBox,
            4 => BorderStyle::BackgroundBox,
            _ => BorderStyle::OutlineAndShadow,
        },
        margin_l: st.margin_l as f32 * sx,
        margin_r: st.margin_r as f32 * sx,
        margin_v: st.margin_v as f32 * sy,
        align_x,
        align_y,
        wrap_style: info.wrap_style,
        region: video,
    }
}

/// The few font metrics the layout needs (font units).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FontMetrics {
    pub units_per_em: f32,
    pub win_ascent: f32,
    pub win_descent: f32,
    pub ascender: f32,
    /// Negative below the baseline (hhea).
    pub descender: f32,
    pub line_gap: f32,
}

impl FontMetrics {
    /// Noto Sans JP's values, used when the bundled font cannot be read.
    pub const NOTO_SANS_JP: FontMetrics =
        FontMetrics { units_per_em: 1000.0, win_ascent: 1160.0, win_descent: 288.0, ascender: 1160.0, descender: -288.0, line_gap: 0.0 };

    /// Read `head`, `hhea` and `OS/2` from a TrueType / OpenType file.
    pub fn read(data: &[u8]) -> Option<FontMetrics> {
        let u16_at = |o: usize| data.get(o..o + 2).map(|b| u16::from_be_bytes([b[0], b[1]]));
        let u32_at = |o: usize| data.get(o..o + 4).map(|b| u32::from_be_bytes([b[0], b[1], b[2], b[3]]));
        let tables = u16_at(4)? as usize;
        let mut head = None;
        let mut hhea = None;
        let mut os2 = None;
        for i in 0..tables {
            let rec = 12 + 16 * i;
            let tag = data.get(rec..rec + 4)?;
            let off = u32_at(rec + 8)? as usize;
            match tag {
                b"head" => head = Some(off),
                b"hhea" => hhea = Some(off),
                b"OS/2" => os2 = Some(off),
                _ => {}
            }
        }
        let (head, hhea, os2) = (head?, hhea?, os2?);
        let i16_at = |o: usize| u16_at(o).map(|v| v as i16 as f32);
        Some(FontMetrics {
            units_per_em: u16_at(head + 18)? as f32,
            ascender: i16_at(hhea + 4)?,
            descender: i16_at(hhea + 6)?,
            line_gap: i16_at(hhea + 8)?,
            win_ascent: u16_at(os2 + 74)? as f32,
            win_descent: u16_at(os2 + 76)? as f32,
        })
    }

    /// How high a line of this font is, relative to its size.
    pub fn line_height(&self) -> f32 {
        (self.ascender - self.descender + self.line_gap) / self.units_per_em
    }
}

/// libass scales a font so that `usWinAscent + usWinDescent` equals the requested size (VSFilter
/// compatibility), while everybody else means the em: the em size that draws a line as
/// large as libass would.
pub fn em_size(libass_size: f32, m: &FontMetrics) -> f32 {
    let total = m.win_ascent + m.win_descent;
    if total <= 0.0 { libass_size } else { libass_size * m.units_per_em / total }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colours() {
        assert_eq!(parse_mpv_color("#FFFFFFFF"), Some(Rgba::WHITE));
        assert_eq!(parse_mpv_color("#80FF0000"), Some(Rgba { r: 255, g: 0, b: 0, a: 0x80 }));
        assert_eq!(parse_mpv_color("#00FF00"), Some(Rgba { r: 0, g: 255, b: 0, a: 255 }));
        assert_eq!(parse_mpv_color("1.0/0.0/0.0/0.5"), Some(Rgba { r: 255, g: 0, b: 0, a: 128 }));
        assert_eq!(parse_mpv_color("bogus"), None);
        assert_eq!(parse_ass_color("&H00FFFFFF"), Some(Rgba::WHITE));
        assert_eq!(parse_ass_color("&H80000000"), Some(Rgba { r: 0, g: 0, b: 0, a: 0x7f }));
        assert_eq!(parse_ass_color("&H0000FF&"), Some(Rgba { r: 255, g: 0, b: 0, a: 255 }));
        assert_eq!(parse_ass_color("&HFF000000"), Some(Rgba::TRANSPARENT));
    }

    #[test]
    fn alignment() {
        assert_eq!(numpad_align(2), (AlignX::Center, AlignY::Bottom));
        assert_eq!(numpad_align(7), (AlignX::Left, AlignY::Top));
        assert_eq!(numpad_align(9), (AlignX::Right, AlignY::Top));
        assert_eq!(numpad_align(5), (AlignX::Center, AlignY::Center));
    }

    #[test]
    fn options_are_read_with_defaults() {
        let get = |k: &str| -> Option<String> {
            match k {
                "sub-font-size" => Some("60".into()),
                "sub-border-style" => Some("opaque-box".into()),
                "sub-scale-by-window" => Some("no".into()),
                "sub-outline-color" => Some("#FF102030".into()),
                _ => None,
            }
        };
        let o = read_options(&get);
        assert_eq!(o.font_size, 60.0);
        assert_eq!(o.border_style, BorderStyle::OpaqueBox);
        assert!(!o.scale_by_window);
        assert_eq!(o.outline_color, Rgba { r: 0x10, g: 0x20, b: 0x30, a: 255 });
        assert_eq!(o.margin_y, 22.0);
    }

    #[test]
    fn plain_text_size_follows_the_window() {
        let o = MpvSubOptions::default();
        let osd = OsdDims { w: 1920.0, h: 1080.0, ..Default::default() };
        let s = plain_style(&o, &osd);
        assert!((s.size - 55.0 * 1.5).abs() < 1e-3);
        assert!((s.margin_v - 33.0).abs() < 1e-3);
        // The sides: as before in a 16:9 window or a wider one, less in a narrow, tall one.
        let o = MpvSubOptions { margin_x: 160.0, ..Default::default() };
        let side = |w: f32, h: f32| {
            let s = plain_style(&o, &OsdDims { w, h, ..Default::default() });
            assert_eq!(s.margin_l, s.margin_r);
            s.margin_l
        };
        assert_eq!((side(1280.0, 720.0), side(3440.0, 1440.0)), (160.0, 320.0));
        assert_eq!(side(480.0, 800.0), 60.0);
        // Letterboxed video with scale-by-window off: the video height decides.
        let o = MpvSubOptions { scale_by_window: false, scale: 2.0, ..Default::default() };
        let osd = OsdDims { w: 1280.0, h: 720.0, mt: 90.0, mb: 90.0, ..Default::default() };
        assert!((plain_style(&o, &osd).size - 55.0 * 2.0 * 540.0 / 720.0).abs() < 1e-3);
    }

    #[test]
    fn ass_style_scales_like_libass() {
        let st = AssStyle { fontsize: 72.0, margin_v: 60.0, margin_l: 90.0, outline: 3.0, ..Default::default() };
        let info = ScriptInfo { play_res_x: 1920.0, play_res_y: 1080.0, ..Default::default() };
        let osd = OsdDims { w: 1280.0, h: 720.0, ..Default::default() };
        let o = MpvSubOptions { scale: 1.5, ..Default::default() };
        let s = ass_style(&st, &info, &o, &osd);
        // ×720/1080 and × sub-scale (override "scale").
        assert!((s.size - 72.0 * (720.0 / 1080.0) * 1.5).abs() < 1e-3);
        assert!((s.margin_v - 40.0).abs() < 1e-3);
        assert!((s.margin_l - 60.0).abs() < 1e-3);
        assert!((s.outline - 2.0).abs() < 1e-3);
        let o = MpvSubOptions { scale: 1.5, ass_override: "yes".into(), ..Default::default() };
        assert!((ass_style(&st, &info, &o, &osd).size - 48.0).abs() < 1e-3);
        // ScaledBorderAndShadow: no in the script, forced to yes by the style overrides.
        let unscaled = ScriptInfo { scaled_border: false, ..info.clone() };
        assert!((ass_style(&st, &unscaled, &MpvSubOptions::default(), &osd).outline - 3.0).abs() < 1e-3);
        let forced = MpvSubOptions { scaled_border: Some(true), ..Default::default() };
        assert!((ass_style(&st, &unscaled, &forced, &osd).outline - 2.0).abs() < 1e-3);
        let off = MpvSubOptions { scaled_border: Some(false), ..Default::default() };
        assert!((ass_style(&st, &info, &off, &osd).outline - 3.0).abs() < 1e-3);
    }

    #[test]
    fn scaled_border_from_the_override_list() {
        assert_eq!(scaled_border_override("ScaledBorderAndShadow=yes"), Some(true));
        assert_eq!(scaled_border_override("ScaledBorderAndShadow=no,Default.Fontname=Mine"), Some(false));
        assert_eq!(scaled_border_override("scaledborderandshadow=1,ScaledBorderAndShadow=no"), Some(false));
        assert_eq!(scaled_border_override("Default.ScaledBorderAndShadow=yes"), None);
        assert_eq!(scaled_border_override(""), None);
        let o = read_options(&|k| (k == "sub-ass-style-overrides").then(|| "ScaledBorderAndShadow=yes".to_string()));
        assert_eq!(o.scaled_border, Some(true));
    }

    #[test]
    fn em_size_correction() {
        let m = FontMetrics::NOTO_SANS_JP;
        let em = em_size(100.0, &m);
        assert!((em - 69.06).abs() < 0.01, "{em}");
        assert!((m.line_height() - 1.448).abs() < 1e-3);
        let zero = FontMetrics { win_ascent: 0.0, win_descent: 0.0, ..m };
        assert_eq!(em_size(40.0, &zero), 40.0);
    }

    #[test]
    fn metrics_parse_from_a_minimal_font() {
        // Offset table with three records followed by the tables.
        let mut f = vec![0u8; 12 + 16 * 3];
        f[4..6].copy_from_slice(&3u16.to_be_bytes());
        let put_table = |f: &mut Vec<u8>, i: usize, tag: &[u8; 4], body: Vec<u8>| {
            let off = f.len() as u32;
            let rec = 12 + 16 * i;
            f[rec..rec + 4].copy_from_slice(tag);
            f[rec + 8..rec + 12].copy_from_slice(&off.to_be_bytes());
            f.extend(body);
        };
        let mut head = vec![0u8; 54];
        head[18..20].copy_from_slice(&2048u16.to_be_bytes());
        let mut hhea = vec![0u8; 36];
        hhea[4..6].copy_from_slice(&1900i16.to_be_bytes());
        hhea[6..8].copy_from_slice(&(-500i16).to_be_bytes());
        let mut os2 = vec![0u8; 96];
        os2[74..76].copy_from_slice(&2000u16.to_be_bytes());
        os2[76..78].copy_from_slice(&600u16.to_be_bytes());
        put_table(&mut f, 0, b"head", head);
        put_table(&mut f, 1, b"hhea", hhea);
        put_table(&mut f, 2, b"OS/2", os2);
        let m = FontMetrics::read(&f).unwrap();
        assert_eq!(m.units_per_em, 2048.0);
        assert_eq!(m.descender, -500.0);
        assert_eq!((m.win_ascent, m.win_descent), (2000.0, 600.0));
        assert_eq!(FontMetrics::read(&[0u8; 4]), None);
    }
}
