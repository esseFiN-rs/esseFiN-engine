//! Values as text for the playback info. Every one is written with `.` before its decimals;
//! [`localize`] puts the sign of the language there on screen (the report keeps `.`).

/// Minus sign used for negative values on screen and in the report.
pub const MINUS: char = '\u{2212}';

/// "x.x Mbps" above 1 Mbps, else "N Kbps" (PLAY-163's `display_bitrate`).
pub fn bitrate(bps: f64) -> String {
    super::official::display_bitrate(bps)
}

/// "412.3 MB" (PLAY-164's size format).
pub fn bytes(b: f64) -> String {
    crate::text::format::readable_size(b.max(0.0), 1)
}

/// Seconds: 1 decimal under 100 s, then `m:ss` (`h:mm:ss` from an hour).
pub fn secs(s: f64) -> String {
    if !s.is_finite() {
        return String::new();
    }
    if s.abs() < 100.0 {
        return format!("{} s", fixed(s, 1));
    }
    clock(s)
}

/// `m:ss`, or `h:mm:ss` from an hour.
pub fn clock(s: f64) -> String {
    let neg = s < 0.0;
    let t = s.abs().floor() as i64;
    let (h, m, sec) = (t / 3600, (t % 3600) / 60, t % 60);
    let body = if h > 0 { format!("{h}:{m:02}:{sec:02}") } else { format!("{m}:{sec:02}") };
    if neg { format!("{MINUS}{body}") } else { body }
}

/// A number with `digits` decimals and a real minus sign.
pub fn fixed(v: f64, digits: usize) -> String {
    let s = format!("{:.*}", digits, v);
    // "-0.0" reads as zero.
    if let Some(rest) = s.strip_prefix('-') {
        return if rest.chars().all(|c| c == '0' || c == '.') { rest.to_string() } else { format!("{MINUS}{rest}") };
    }
    s
}

/// Signed with an explicit `+` (zero has none).
pub fn signed(v: f64, digits: usize) -> String {
    let s = fixed(v, digits);
    if s.starts_with(MINUS) || s.chars().all(|c| c == '0' || c == '.') { s } else { format!("+{s}") }
}

/// Signed milliseconds, 1 decimal: "+2.1 ms".
pub fn ms_signed(ms: f64) -> String {
    format!("{} ms", signed(ms, 1))
}

/// Milliseconds, 1 decimal: "8.3 ms".
pub fn ms(ms: f64) -> String {
    format!("{} ms", fixed(ms, 1))
}

/// Signed milliseconds with a deviation: "+2.1 ms ±0.4".
pub fn ms_with_sd(ms: f64, sd: f64) -> String {
    format!("{} ±{}", ms_signed(ms), fixed(sd, 1))
}

/// mpv seconds (e.g. `vo-presentation-delay`) shown in ms.
pub fn secs_as_ms(s: f64) -> String {
    ms(s * 1000.0)
}

/// `vsync-jitter` (a factor of the vsync interval) with its approximate duration.
pub fn jitter(factor: f64, display_fps: Option<f64>) -> String {
    let base = fixed(factor, 3);
    match display_fps.filter(|f| *f > 0.0) {
        Some(fps) => format!("{base} (≈ {})", ms(factor * 1000.0 / fps)),
        None => base,
    }
}

/// GPU time from nanoseconds: "812 µs" under 1 ms, else "3.41 ms".
pub fn gpu_ns(ns: f64) -> String {
    if ns < 1_000_000.0 { format!("{} µs", (ns / 1000.0).round() as i64) } else { format!("{} ms", fixed(ns / 1_000_000.0, 2)) }
}

/// Content frame rate, 3 decimals: "23.976".
pub fn fps(f: f64) -> String {
    fixed(f, 3)
}

/// Display refresh rate, 2 decimals: "119.88 Hz".
pub fn hz(f: f64) -> String {
    format!("{} Hz", fixed(f, 2))
}

/// A refresh rate without its unit and without trailing zeros: "60", "23.976", "59.94".
pub fn rate_short(f: f64) -> String {
    let t = format!("{f:.3}");
    let t = t.trim_end_matches('0').trim_end_matches('.');
    t.to_string()
}

/// `vsync-ratio`, 3 decimals.
pub fn ratio(v: f64) -> String {
    fixed(v, 3)
}

/// Speed correction factor as a signed percentage: 1.0001 → "+0.010 %".
pub fn speed_correction(v: f64) -> String {
    format!("{} %", signed((v - 1.0) * 100.0, 3))
}

/// Grouped thousands with a narrow no-break space: "41 210".
pub fn count(n: i64) -> String {
    let digits = n.unsigned_abs().to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push('\u{202f}');
        }
        out.push(c);
    }
    if n < 0 { format!("{MINUS}{out}") } else { out }
}

/// "12.5 %".
pub fn percent(p: f64) -> String {
    format!("{} %", fixed(p, 1))
}

/// Small shares (frame drops): "0.61 %", 2 decimals.
pub fn percent_fine(p: f64) -> String {
    format!("{} %", fixed(p, 2))
}

/// Luminance: integer from 10 cd/m², two significant digits below.
pub fn nits(v: f64) -> String {
    if v >= 10.0 {
        format!("{} cd/m²", v.round() as i64)
    } else if v <= 0.0 {
        "0 cd/m²".into()
    } else {
        let digits = (1 - v.log10().floor() as i32).max(0) as usize;
        format!("{} cd/m²", fixed(v, digits))
    }
}

/// "3840×2160".
pub fn resolution(w: i64, h: i64) -> String {
    format!("{w}×{h}")
}

/// SMPTE ST 2084 (PQ) EOTF: signal value 0..1 → cd/m².
pub fn pq_to_nits(e: f64) -> f64 {
    let m1 = 2610.0 / 16384.0;
    let m2 = 2523.0 / 4096.0 * 128.0;
    let c1 = 3424.0 / 4096.0;
    let c2 = 2413.0 / 4096.0 * 32.0;
    let c3 = 2392.0 / 4096.0 * 32.0;
    let p = e.clamp(0.0, 1.0).powf(1.0 / m2);
    10000.0 * ((p - c1).max(0.0) / (c2 - c3 * p)).powf(1.0 / m1)
}

/// Inverse PQ: cd/m² → signal value 0..1.
pub fn nits_to_pq(y: f64) -> f64 {
    let m1 = 2610.0 / 16384.0;
    let m2 = 2523.0 / 4096.0 * 128.0;
    let c1 = 3424.0 / 4096.0;
    let c2 = 2413.0 / 4096.0 * 32.0;
    let c3 = 2392.0 / 4096.0 * 32.0;
    let l = (y / 10000.0).clamp(0.0, 1.0).powf(m1);
    ((c1 + c2 * l) / (1.0 + c3 * l)).powf(m2)
}

/// libass version (`libass-version`, BCD digits `0xMNNPPBBB`: `0x01703000`) → "0.17.3".
pub fn libass_version(v: i64) -> String {
    let hex = format!("{v:08x}");
    let num = |r: std::ops::Range<usize>| hex.get(r).and_then(|d| d.parse::<u32>().ok()).unwrap_or(0);
    format!("{}.{}.{}", num(0..1), num(1..3), num(3..5))
}

/// GL_VERSION → "OpenGL 4.6" / "OpenGL ES 3.0 (ANGLE)".
pub fn gl_version(version: &str, renderer: &str) -> String {
    let v = version.trim();
    let (es, rest) = match v.strip_prefix("OpenGL ES") {
        Some(r) => (true, r.trim_start().trim_start_matches(['-', 'C', 'M']).trim_start()),
        None => (false, v),
    };
    let num: String = rest.chars().take_while(|c| c.is_ascii_digit() || *c == '.').collect();
    let mut parts = num.split('.').filter(|p| !p.is_empty());
    let short = match (parts.next(), parts.next()) {
        (Some(a), Some(b)) => format!("{a}.{b}"),
        (Some(a), None) => a.to_string(),
        _ => String::new(),
    };
    let angle = renderer.contains("ANGLE") || v.contains("ANGLE");
    let base = if es { "OpenGL ES" } else { "OpenGL" };
    let mut out = if short.is_empty() { base.to_string() } else { format!("{base} {short}") };
    if angle {
        out.push_str(" (ANGLE)");
    }
    out
}

/// Whether a GL_VERSION string is OpenGL ES.
pub fn gl_is_es(version: &str) -> bool {
    version.trim_start().starts_with("OpenGL ES")
}

/// What the common pixel formats are: `p010` is `10-bit 4:2:0`.
pub fn pixel_format_desc(name: &str) -> Option<&'static str> {
    Some(match name {
        "nv12" | "yuv420p" | "yuvj420p" => "8-bit 4:2:0",
        "p010" | "yuv420p10" | "yuv420p10le" => "10-bit 4:2:0",
        "p012" | "yuv420p12" | "yuv420p12le" => "12-bit 4:2:0",
        "p016" | "yuv420p16" => "16-bit 4:2:0",
        "yuv422p" | "nv16" => "8-bit 4:2:2",
        "yuv422p10" | "yuv422p10le" | "p210" => "10-bit 4:2:2",
        "yuv444p" | "nv24" => "8-bit 4:4:4",
        "yuv444p10" | "yuv444p10le" | "p410" => "10-bit 4:4:4",
        "yuv444p12" | "yuv444p12le" => "12-bit 4:4:4",
        "rgba" | "bgra" | "rgb0" | "bgr0" | "rgb24" | "bgr24" => "8-bit RGB",
        "rgba64" | "rgba64le" => "16-bit RGBA",
        "gbrp10" | "gbrp10le" => "10-bit RGB",
        "gray" => "8-bit grey",
        "gray10" | "gray10le" => "10-bit grey",
        _ => return None,
    })
}

/// Bit depth of a pixel format (from its description), if known.
pub fn pixel_format_bits(name: &str) -> Option<u32> {
    let d = pixel_format_desc(name)?;
    d.split('-').next()?.parse().ok()
}

/// `DXGI_FORMAT_R10G10B10A2_UNORM` → `R10G10B10A2_UNORM`.
pub fn dxgi_name(s: &str) -> &str {
    s.strip_prefix("DXGI_FORMAT_").or_else(|| s.strip_prefix("DXGI_COLOR_SPACE_")).unwrap_or(s)
}

/// The driver part of a GL_VERSION string: "4.6.0 NVIDIA 566.36" → "NVIDIA 566.36",
/// "4.6 (Core Profile) Mesa 24.2" → "Mesa 24.2", "OpenGL ES 3.0.0 (ANGLE 2.1)" → "ANGLE 2.1".
pub fn gl_driver(version: &str) -> Option<String> {
    let v = version.trim().strip_prefix("OpenGL ES").unwrap_or(version).trim();
    let rest = v.split_once(' ')?.1.trim();
    let rest = rest.strip_prefix("(Core Profile)").or_else(|| rest.strip_prefix("(Compatibility Profile)")).unwrap_or(rest).trim();
    let rest = rest.trim_start_matches('(').trim_end_matches(')').trim();
    (!rest.is_empty()).then(|| rest.to_string())
}

/// A DXGI swapchain format in libplacebo's short naming ("rgb10a2", "rgba8", "rgba16f") for the
/// narrow pipeline table (the Graphics page keeps the full DXGI name).
pub fn dxgi_format_short(s: &str) -> String {
    match dxgi_name(s) {
        "R10G10B10A2_UNORM" => "rgb10a2".into(),
        "R8G8B8A8_UNORM" => "rgba8".into(),
        "R8G8B8A8_UNORM_SRGB" => "rgba8 sRGB".into(),
        "B8G8R8A8_UNORM" => "bgra8".into(),
        "B8G8R8A8_UNORM_SRGB" => "bgra8 sRGB".into(),
        "R16G16B16A16_FLOAT" => "rgba16f".into(),
        "R16G16B16A16_UNORM" => "rgba16".into(),
        other => other.to_lowercase(),
    }
}

/// A pipeline table cell on screen: one fact per line ("yuv420p · 8-bit" → two lines, "144.00 Hz
/// (from app)" → the note on its own line, a range split after its dash), so narrow columns wrap
/// between words, never inside one.
pub fn cell_lines(s: &str) -> String {
    s.replace(" · ", "\n").replace(" (", "\n(").replace(" – ", " –\n").replace(" → ", " →\n")
}

/// Friendly name of a DXGI colour space.
pub fn dxgi_colorspace_friendly(s: &str) -> Option<&'static str> {
    Some(match dxgi_name(s) {
        "RGB_FULL_G22_NONE_P709" => "sRGB (SDR)",
        "RGB_FULL_G22_NONE_P2020" => "Wide-gamut SDR (BT.2020, gamma 2.2)",
        "RGB_FULL_G2084_NONE_P2020" => "HDR10 (PQ, BT.2020)",
        "RGB_FULL_G10_NONE_P709" => "scRGB (linear)",
        _ => return None,
    })
}

/// Channel layout and count: "7.1 (8 ch)".
pub fn channels(hr: &str, count: Option<i64>) -> String {
    match (hr.is_empty(), count) {
        (false, Some(n)) if !hr.contains("ch") => format!("{hr} ({n} ch)"),
        (false, _) => hr.to_string(),
        (true, Some(n)) => format!("{n} ch"),
        (true, None) => String::new(),
    }
}

/// `spdif-truehd` → "TrueHD passthrough"; `None` for PCM formats.
pub fn spdif_name(format: &str) -> Option<String> {
    let codec = format.strip_prefix("spdif-")?;
    let name = match codec {
        "truehd" => "TrueHD",
        "eac3" => "E-AC-3",
        "ac3" => "AC-3",
        "dts" => "DTS",
        "dts-hd" | "dtshd" => "DTS-HD",
        other => return Some(format!("{} passthrough", other.to_uppercase())),
    };
    Some(format!("{name} passthrough"))
}

/// `vd-lavc-threads`: 0 → "auto".
pub fn threads(n: i64) -> String {
    if n <= 0 { "auto".into() } else { n.to_string() }
}

/// An age in seconds: "12 s" / "4 min" / "2 h" (the caller wraps it in "{0} ago").
pub fn age(secs: f64) -> String {
    let s = secs.max(0.0);
    if s < 60.0 {
        format!("{} s", s.round() as i64)
    } else if s < 3600.0 {
        format!("{} min", (s / 60.0).round() as i64)
    } else {
        format!("{} h", (s / 3600.0).round() as i64)
    }
}

/// Uptime: "1 h 12 min" / "4 min" / "12 s".
pub fn uptime(secs: f64) -> String {
    let s = secs.max(0.0) as i64;
    if s >= 3600 {
        format!("{} h {} min", s / 3600, (s % 3600) / 60)
    } else if s >= 60 {
        format!("{} min", s / 60)
    } else {
        format!("{s} s")
    }
}

/// A URL shortened for the screen: scheme + host + path, the query dropped.
pub fn short_url(url: &str) -> String {
    let no_query = url.split(['?', '#']).next().unwrap_or(url);
    no_query.to_string()
}

/// Where a track comes from: [`short_url`], or the name alone of a file on this computer (an added
/// subtitle file lies in the user's folder).
pub fn short_source(source: &str) -> String {
    if source.contains("://") { short_url(source) } else { source.rsplit(['/', '\\']).next().unwrap_or(source).to_string() }
}

/// Shorten an id to 8 characters for the screen.
pub fn short_id(id: &str) -> String {
    if id.chars().count() > 8 { format!("{}…", id.chars().take(8).collect::<String>()) } else { id.to_string() }
}

/// The locale's decimal separator ('.' or ',').
pub fn decimal_separator(locale: &str) -> char {
    if crate::text::format::format_decimal(1.5, locale).contains(',') { ',' } else { '.' }
}

/// Swap the decimal point of numbers in `s` for `sep` (only a `.` between two digits).
pub fn localize(s: &str, sep: char) -> String {
    if sep == '.' || !s.contains('.') {
        return s.to_string();
    }
    let chars: Vec<char> = s.chars().collect();
    let mut out = String::with_capacity(s.len());
    for (i, c) in chars.iter().enumerate() {
        let between = *c == '.'
            && i > 0
            && i + 1 < chars.len()
            && chars[i - 1].is_ascii_digit()
            && chars[i + 1].is_ascii_digit();
        // Keep versions ("4.6.0", "0.17.3"): only a single dot inside the number is a decimal.
        let version = between && {
            let start = chars[..i].iter().rposition(|c| !(c.is_ascii_digit() || *c == '.')).map_or(0, |p| p + 1);
            let end = chars[i + 1..].iter().position(|c| !(c.is_ascii_digit() || *c == '.')).map_or(chars.len(), |p| p + i + 1);
            chars[start..end].iter().filter(|c| **c == '.').count() > 1 || (start > 0 && chars[start - 1].is_ascii_alphabetic())
        };
        out.push(if between && !version { sep } else { *c });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gl_drivers_and_table_cells() {
        assert_eq!(gl_driver("4.6.0 NVIDIA 566.36").as_deref(), Some("NVIDIA 566.36"));
        assert_eq!(gl_driver("4.6 (Core Profile) Mesa 24.2").as_deref(), Some("Mesa 24.2"));
        assert_eq!(gl_driver("OpenGL ES 3.0.0 (ANGLE 2.1.0)").as_deref(), Some("ANGLE 2.1.0"));
        assert_eq!(gl_driver("4.6"), None);
        assert_eq!(cell_lines("yuv420p · 8-bit"), "yuv420p\n8-bit");
        assert_eq!(cell_lines("144.00 Hz (from app)"), "144.00 Hz\n(from app)");
        assert_eq!(dxgi_format_short("DXGI_FORMAT_R10G10B10A2_UNORM"), "rgb10a2");
        assert_eq!(rate_short(60.0), "60");
        assert_eq!(rate_short(23.976), "23.976");
        assert_eq!(percent_fine(0.6089), "0.61 %");
    }

    #[test]
    fn bitrates_and_bytes() {
        assert_eq!(bitrate(58_200_000.0), "58.2 Mbps");
        assert_eq!(bitrate(640_000.0), "640 Kbps");
        assert_eq!(bytes(412.3 * 1024.0 * 1024.0), "412.3 MiB");
    }

    #[test]
    fn seconds_and_clock() {
        assert_eq!(secs(9.84), "9.8 s");
        assert_eq!(secs(252.0), "4:12");
        assert_eq!(secs(3725.0), "1:02:05");
        assert_eq!(clock(-61.0), "\u{2212}1:01");
    }

    #[test]
    fn signed_milliseconds() {
        assert_eq!(ms_signed(2.14), "+2.1 ms");
        assert_eq!(ms_signed(-0.44), "\u{2212}0.4 ms");
        assert_eq!(ms_signed(-0.01), "0.0 ms");
        assert_eq!(ms_with_sd(2.1, 0.4), "+2.1 ms ±0.4");
        assert_eq!(secs_as_ms(0.0083), "8.3 ms");
    }

    #[test]
    fn jitter_and_gpu_times() {
        assert_eq!(jitter(0.012, Some(120.0)), "0.012 (≈ 0.1 ms)");
        assert_eq!(jitter(0.012, None), "0.012");
        assert_eq!(gpu_ns(812_000.0), "812 µs");
        assert_eq!(gpu_ns(3_410_000.0), "3.41 ms");
    }

    #[test]
    fn rates_and_ratios() {
        assert_eq!(fps(23.976_023), "23.976");
        assert_eq!(hz(119.88), "119.88 Hz");
        assert_eq!(ratio(2.5), "2.500");
        assert_eq!(speed_correction(1.0001), "+0.010 %");
        assert_eq!(speed_correction(0.9999), "\u{2212}0.010 %");
        assert_eq!(percent(12.53), "12.5 %");
    }

    #[test]
    fn counts_are_grouped() {
        assert_eq!(count(41_210), "41\u{202f}210");
        assert_eq!(count(999), "999");
        assert_eq!(count(1_234_567), "1\u{202f}234\u{202f}567");
    }

    #[test]
    fn pq_eotf() {
        assert!((pq_to_nits(0.5081) - 100.0).abs() < 1.0, "{}", pq_to_nits(0.5081));
        assert!((pq_to_nits(0.7518) - 1000.0).abs() < 10.0, "{}", pq_to_nits(0.7518));
        assert!((pq_to_nits(1.0) - 10000.0).abs() < 0.5);
        assert!((nits_to_pq(1000.0) - 0.7518).abs() < 0.001);
    }

    #[test]
    fn luminance() {
        assert_eq!(nits(1000.0), "1000 cd/m²");
        assert_eq!(nits(0.005), "0.0050 cd/m²");
        assert_eq!(nits(0.2), "0.20 cd/m²");
    }

    #[test]
    fn libass_bcd() {
        assert_eq!(libass_version(0x01703000), "0.17.3");
        assert_eq!(libass_version(0x01600000), "0.16.0");
    }

    #[test]
    fn dxgi_names() {
        assert_eq!(dxgi_name("DXGI_FORMAT_R10G10B10A2_UNORM"), "R10G10B10A2_UNORM");
        assert_eq!(dxgi_colorspace_friendly("DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020"), Some("HDR10 (PQ, BT.2020)"));
        assert_eq!(dxgi_colorspace_friendly("RGB_FULL_G22_NONE_P2020"), Some("Wide-gamut SDR (BT.2020, gamma 2.2)"));
        assert_eq!(dxgi_colorspace_friendly("RGB_FULL_G22_NONE_P709"), Some("sRGB (SDR)"));
        assert_eq!(dxgi_colorspace_friendly("RGB_FULL_G10_NONE_P709"), Some("scRGB (linear)"));
    }

    #[test]
    fn gl_versions() {
        assert_eq!(gl_version("4.6.0 NVIDIA 566.36", "NVIDIA GeForce RTX 4080/PCIe/SSE2"), "OpenGL 4.6");
        assert_eq!(gl_version("4.6 (Core Profile) Mesa 24.2.8", "llvmpipe"), "OpenGL 4.6");
        assert_eq!(gl_version("OpenGL ES 3.0.0 (ANGLE 2.1.0 git hash: abc)", "ANGLE (NVIDIA, D3D11)"), "OpenGL ES 3.0 (ANGLE)");
        assert_eq!(gl_version("OpenGL ES 3.2 Mesa 24.0", "Mali"), "OpenGL ES 3.2");
        assert!(gl_is_es("OpenGL ES 3.2"));
        assert!(!gl_is_es("4.6.0"));
    }

    #[test]
    fn audio_names() {
        assert_eq!(channels("7.1", Some(8)), "7.1 (8 ch)");
        assert_eq!(channels("", Some(2)), "2 ch");
        assert_eq!(spdif_name("spdif-truehd").as_deref(), Some("TrueHD passthrough"));
        assert_eq!(spdif_name("spdif-eac3").as_deref(), Some("E-AC-3 passthrough"));
        assert_eq!(spdif_name("floatp"), None);
    }

    #[test]
    fn pixel_formats_and_threads() {
        assert_eq!(pixel_format_desc("p010"), Some("10-bit 4:2:0"));
        assert_eq!(pixel_format_desc("yuv444p"), Some("8-bit 4:4:4"));
        assert_eq!(pixel_format_desc("weird"), None);
        assert_eq!(pixel_format_bits("p010"), Some(10));
        assert_eq!(threads(0), "auto");
        assert_eq!(threads(8), "8");
    }

    #[test]
    fn colour_sets() {
    }

    #[test]
    fn locale_decimal_separator_on_screen_only() {
        assert_eq!(localize("+2.1 ms ±0.4", ','), "+2,1 ms ±0,4");
        assert_eq!(localize("OpenGL 4.6.0 · 23.976 fps", ','), "OpenGL 4.6.0 · 23,976 fps");
        assert_eq!(localize("+2.1 ms", '.'), "+2.1 ms");
        assert_eq!(localize("mpv v0.42.0", ','), "mpv v0.42.0");
    }

    #[test]
    fn urls_and_ids() {
        assert_eq!(short_source(r"C:\Users\me\app\subtitles\a1.ass"), "a1.ass");
        assert_eq!(short_source("https://jf.example.net/a.srt?api_key=x"), "https://jf.example.net/a.srt");
        assert_eq!(short_url("https://jf.example.net/Videos/1/stream.mkv?api_key=x&Static=true"), "https://jf.example.net/Videos/1/stream.mkv");
        assert_eq!(short_id("0123456789abcdef"), "01234567…");
        assert_eq!(age(12.0), "12 s");
        assert_eq!(age(240.0), "4 min");
        assert_eq!(uptime(4320.0), "1 h 12 min");
    }
}
