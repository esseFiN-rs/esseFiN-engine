//! Audio normalization (PLAY-044): the web audio player's gain rule, applied through an mpv
//! `volume` audio filter (the desktop mpv player ignored it; the native client honours the setting).

/// mpv filter label so the filter can be replaced/removed.
pub const FILTER_LABEL: &str = "@jfnorm";

/// Gain in dB for the user setting `selectAudioNormalization` ("TrackGain" default, "AlbumGain",
/// "Off"), falling back between track and album gain like `htmlAudioPlayer`.
pub fn gain_db(mode: &str, track_gain: Option<f64>, album_gain: Option<f64>) -> Option<f64> {
    match mode {
        "Off" => None,
        "AlbumGain" => album_gain.or(track_gain),
        _ => track_gain.or(album_gain),
    }
}

/// Linear gain factor 10^(dB/20) (what the web gain node uses).
pub fn linear(db: f64) -> f64 {
    10f64.powf(db / 20.0)
}

/// The mpv `af` filter string for a gain (`@jfnorm:volume=volume=-6.50dB`).
pub fn filter(db: f64) -> String {
    format!("{FILTER_LABEL}:volume=volume={db:.2}dB")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn modes_and_fallback() {
        assert_eq!(gain_db("TrackGain", Some(-3.0), Some(-5.0)), Some(-3.0));
        assert_eq!(gain_db("TrackGain", None, Some(-5.0)), Some(-5.0));
        assert_eq!(gain_db("AlbumGain", Some(-3.0), Some(-5.0)), Some(-5.0));
        assert_eq!(gain_db("AlbumGain", Some(-3.0), None), Some(-3.0));
        assert_eq!(gain_db("Off", Some(-3.0), Some(-5.0)), None);
        assert_eq!(gain_db("", None, None), None);
    }

    #[test]
    fn math_and_filter() {
        assert!((linear(-6.0) - 0.501).abs() < 0.001);
        assert_eq!(filter(-6.5), "@jfnorm:volume=volume=-6.50dB");
    }
}
