//! When Windows HDR is switched for a video, and for which display. The switching itself is in the
//! app (`platform/hdr_switch`).

use jellyfin_api::models::{MediaStream, VideoRangeType};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Hdr {
    Off,
    On,
}

/// A display as Windows reports it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Display {
    /// `monitorDevicePath`: stays the same after a restart.
    pub path: String,
    pub supported: bool,
    /// The switch in the Windows settings.
    pub user_on: bool,
    /// What the display gets now: Windows can hold HDR back, for example on battery.
    pub active: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Want {
    /// "Turn on Windows HDR for HDR videos".
    pub setting: bool,
    /// "Pass HDR through to the display".
    pub passthrough: bool,
    /// Native or Native (composition): Embedded draws SDR in every case.
    pub d3d11: bool,
    pub content_hdr: bool,
    pub remote_session: bool,
    pub mirrored: bool,
}

/// The display whose HDR Kurara turned on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Owned {
    pub path: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Step {
    None,
    TurnOn,
    TurnOff { path: String },
    /// The user turned it off: forget the display, do not switch it back.
    Disown { path: String },
}

impl Want {
    pub fn hdr(&self) -> Hdr {
        if self.setting && self.passthrough && self.d3d11 && self.content_hdr && !self.remote_session && !self.mirrored {
            Hdr::On
        } else {
            Hdr::Off
        }
    }
}

/// The next step for the display under the window, `now`. After `TurnOff` it is asked again: the
/// window may have moved to a display that needs `TurnOn`. `given_up`: a display the user turned HDR off on
/// during this video.
pub fn decide(want: &Want, now: &Display, owned: Option<&Owned>, given_up: Option<&str>) -> Step {
    if let Some(o) = owned {
        if o.path != now.path {
            return Step::TurnOff { path: o.path.clone() };
        }
        return match want.hdr() {
            _ if !now.user_on => Step::Disown { path: o.path.clone() },
            Hdr::On => Step::None,
            Hdr::Off => Step::TurnOff { path: o.path.clone() },
        };
    }
    if want.hdr() == Hdr::On && now.supported && !now.user_on && given_up != Some(now.path.as_str()) { Step::TurnOn } else { Step::None }
}

/// From Jellyfin's stream, before loading. `None`: not known. Every Dolby Vision kind counts, also the
/// one with an SDR picture under it: mpv applies the Dolby Vision data, and the result is PQ.
pub fn stream_is_hdr(s: &MediaStream) -> Option<bool> {
    use VideoRangeType as R;
    match s.video_range_type.as_ref()? {
        R::Hdr10
        | R::Hdr10Plus
        | R::Hlg
        | R::Dovi
        | R::DoviWithHdr10
        | R::DoviWithHlg
        | R::DoviWithSdr
        | R::DoviWithEl
        | R::DoviWithHdr10Plus
        | R::DoviWithElhdr10Plus => Some(true),
        R::Sdr => Some(false),
        // DoviInvalid too: only mpv knows what it makes of it.
        _ => None,
    }
}

/// From mpv after decoding: `video-params/gamma`.
pub fn gamma_is_hdr(gamma: &str) -> bool {
    matches!(gamma, "pq" | "hlg")
}

/// What is known about the picture of the file that plays: the server's word, then mpv's first
/// frame. After that only SDR to HDR counts, so that a programme with SDR parts does not make the display
/// go black each time.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Content {
    hdr: Option<bool>,
    decoded: bool,
}

impl Content {
    pub fn new(server: Option<bool>) -> Self {
        Self { hdr: server, decoded: false }
    }

    /// `None`: not known yet.
    pub fn hdr(&self) -> Option<bool> {
        self.hdr
    }

    /// mpv decoded a picture. True when this changes the answer.
    pub fn decoded(&mut self, hdr: bool) -> bool {
        let next = hdr || (self.decoded && self.hdr == Some(true));
        self.decoded = true;
        self.hdr.replace(next) != Some(next)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const WANT: Want = Want { setting: true, passthrough: true, d3d11: true, content_hdr: true, remote_session: false, mirrored: false };

    fn display(path: &str, supported: bool, user_on: bool, active: bool) -> Display {
        Display { path: path.into(), supported, user_on, active }
    }

    fn off(path: &str) -> Step {
        Step::TurnOff { path: path.into() }
    }

    #[test]
    fn every_row_of_the_design() {
        let (sdr, hdr_off) = (display("a", false, false, false), display("a", true, false, false));
        let hdr_on = display("a", true, true, true);
        let held_back = display("a", true, true, false);
        let other = display("b", true, false, false);
        let mine = Owned { path: "a".into() };
        let o = Some(&mine);
        let sdr_video = Want { content_hdr: false, ..WANT };
        #[allow(clippy::type_complexity)]
        let rows: Vec<(&str, Want, &Display, Option<&Owned>, Option<&str>, Step)> = vec![
            ("an HDR video on an HDR display that is off", WANT, &hdr_off, None, None, Step::TurnOn),
            ("a display without HDR", WANT, &sdr, None, None, Step::None),
            ("an SDR video", sdr_video, &hdr_off, None, None, Step::None),
            ("the setting off", Want { setting: false, ..WANT }, &hdr_off, None, None, Step::None),
            ("the player maps by itself", Want { passthrough: false, ..WANT }, &hdr_off, None, None, Step::None),
            ("the embedded output", Want { d3d11: false, ..WANT }, &hdr_off, None, None, Step::None),
            ("Remote Desktop", Want { remote_session: true, ..WANT }, &hdr_off, None, None, Step::None),
            ("mirrored displays", Want { mirrored: true, ..WANT }, &hdr_off, None, None, Step::None),
            ("on already, by anyone", WANT, &hdr_on, None, None, Step::None),
            ("on already, and an SDR video", sdr_video, &hdr_on, None, None, Step::None),
            ("the user has it on, Windows holds it back", WANT, &held_back, None, None, Step::None),
            ("the next episode, HDR too", WANT, &hdr_on, o, None, Step::None),
            ("a reset or another try", WANT, &hdr_on, o, None, Step::None),
            ("then an SDR episode", sdr_video, &hdr_on, o, None, off("a")),
            ("the setting is turned off during the video", Want { setting: false, ..WANT }, &hdr_on, o, None, off("a")),
            ("Native falls back to Embedded", Want { d3d11: false, ..WANT }, &hdr_on, o, None, off("a")),
            ("Windows holds back what Kurara turned on", WANT, &held_back, o, None, Step::None),
            ("moved to another display", WANT, &other, o, None, off("a")),
            ("moved there, the first one put back", WANT, &other, None, None, Step::TurnOn),
            ("the user turned it off", WANT, &hdr_off, o, None, Step::Disown { path: "a".into() }),
            ("the user turned it off, and SDR follows", sdr_video, &hdr_off, o, None, Step::Disown { path: "a".into() }),
            ("still the same video", WANT, &hdr_off, None, Some("a"), Step::None),
            ("the same video on another display", WANT, &other, None, Some("a"), Step::TurnOn),
        ];
        for (what, want, now, owned, given_up, step) in rows {
            assert_eq!(decide(&want, now, owned, given_up), step, "{what}");
        }
    }

    #[test]
    fn what_the_server_says() {
        let s = |r: Option<VideoRangeType>| MediaStream { video_range_type: r, ..Default::default() };
        for r in [VideoRangeType::Hdr10, VideoRangeType::Hdr10Plus, VideoRangeType::Hlg, VideoRangeType::Dovi, VideoRangeType::DoviWithSdr] {
            assert_eq!(stream_is_hdr(&s(Some(r.clone()))), Some(true), "{r:?}");
        }
        assert_eq!(stream_is_hdr(&s(Some(VideoRangeType::Sdr))), Some(false));
        assert_eq!(stream_is_hdr(&s(Some(VideoRangeType::Unknown))), None);
        assert_eq!(stream_is_hdr(&s(None)), None);
    }

    #[test]
    fn mpv_has_the_last_word() {
        assert!(gamma_is_hdr("pq") && gamma_is_hdr("hlg"));
        assert!(!gamma_is_hdr("bt.1886") && !gamma_is_hdr("srgb") && !gamma_is_hdr(""));

        // The server knew: nothing changes.
        let mut c = Content::new(Some(true));
        assert!(!c.decoded(true));
        // Not known before (transcoded).
        let mut c = Content::new(None);
        assert_eq!(c.hdr(), None);
        assert!(c.decoded(true));
        assert_eq!(c.hdr(), Some(true));
        // An SDR part afterwards does not switch.
        assert!(!c.decoded(false));
        assert_eq!(c.hdr(), Some(true));
        // The server was wrong.
        let mut c = Content::new(Some(true));
        assert!(c.decoded(false));
        assert_eq!(c.hdr(), Some(false));
        // HDR after an SDR opening.
        assert!(c.decoded(true));
        assert_eq!(c.hdr(), Some(true));
    }
}
