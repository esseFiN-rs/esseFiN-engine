//! Experimental playback warnings (`plugins/experimentalWarnings/plugin.js`, SHELL-137): before
//! an ISO, Blu-ray or DVD folder plays, the alert `UnsupportedPlayback` shows at most once per ISO
//! week per kind (the desktop host does not advertise native iso/bluray/dvd playback).

use chrono::Datelike;
use jellyfin_api::models::{BaseItemDto, VideoType};

/// The local user-settings key of this week's warning for `item`, if it needs one
/// (`isoexpirementalinfo2026-w51`; the upstream spelling is kept).
pub fn warning_key(item: &BaseItemDto, today: chrono::NaiveDate) -> Option<String> {
    let base = match item.video_type.as_ref()? {
        VideoType::Iso => "isoexpirementalinfo",
        VideoType::BluRay => "blurayexpirementalinfo",
        VideoType::Dvd => "dvdexpirementalinfo",
        _ => return None,
    };
    // `now.getFullYear() + '-w' + getISOWeek(now)`: calendar year, ISO week number.
    Some(format!("{base}{}-w{}", today.year(), today.iso_week().week()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_per_kind_and_week() {
        let d = chrono::NaiveDate::from_ymd_opt(2026, 12, 14).unwrap();
        let item = |v: VideoType| BaseItemDto { video_type: Some(v), ..Default::default() };
        assert_eq!(warning_key(&item(VideoType::Iso), d).as_deref(), Some("isoexpirementalinfo2026-w51"));
        assert_eq!(warning_key(&item(VideoType::BluRay), d).as_deref(), Some("blurayexpirementalinfo2026-w51"));
        assert_eq!(warning_key(&item(VideoType::Dvd), d).as_deref(), Some("dvdexpirementalinfo2026-w51"));
        assert_eq!(warning_key(&item(VideoType::VideoFile), d), None);
        assert_eq!(warning_key(&BaseItemDto::default(), d), None);
        // 1 January 2027 is in ISO week 53 of 2026, but the year part is the calendar year.
        let jan = chrono::NaiveDate::from_ymd_opt(2027, 1, 1).unwrap();
        assert_eq!(warning_key(&item(VideoType::Iso), jan).as_deref(), Some("isoexpirementalinfo2027-w53"));
    }
}
