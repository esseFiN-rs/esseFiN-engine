//! The audio and subtitle lists of the panel, and choosing from them.

use std::path::{Path, PathBuf};
use std::rc::Rc;

use jellyfin_api::models::{MediaStream, MediaStreamType, SubtitleDeliveryMethod};

use super::desk::Desk;
use super::rules::{second_line_candidates, track_detail, track_name};
use super::snapshot::{PlayerEvent, Track, Tracks};
use crate::video::own_subtitles::{Added, Kind};
use crate::video::{own_subtitles, show_memory, subtitle_offset};

fn row(s: &MediaStream, chosen: i32, duplicate: bool) -> Track {
    let index = s.index.unwrap_or(-1);
    let name = track_name(s.display_title.as_deref().unwrap_or_default());
    Track { index, name, detail: track_detail(s, duplicate), chosen: index == chosen }
}

fn of_kind(streams: &[MediaStream], kind: MediaStreamType, chosen: i32) -> Vec<Track> {
    let list: Vec<_> = streams.iter().filter(|s| s.r#type.as_ref() == Some(&kind)).collect();
    let twice = |s: &MediaStream| list.iter().filter(|o| o.display_title == s.display_title).count() > 1;
    list.iter().map(|s| row(s, chosen, twice(s))).collect()
}

/// The three lists. `audio`, `subtitle`, `second`: what is on, -1 for nothing.
pub fn lists(streams: &[MediaStream], audio: i32, subtitle: i32, second: i32, off: &str) -> Tracks {
    let with_off = |list: Vec<Track>, chosen: i32| {
        let none = Track { index: -1, name: off.to_owned(), detail: String::new(), chosen: chosen < 0 };
        if list.is_empty() { list } else { std::iter::once(none).chain(list).collect() }
    };
    let all: Vec<_> = streams.iter().filter(|s| s.r#type == Some(MediaStreamType::Subtitle)).cloned().collect();
    let candidates = second_line_candidates(&all, subtitle);
    Tracks {
        audio: of_kind(streams, MediaStreamType::Audio, audio),
        subtitles: with_off(of_kind(streams, MediaStreamType::Subtitle, subtitle), subtitle),
        second: with_off(candidates.iter().map(|s| row(s, second, false)).collect(), second),
        fetching: None,
    }
}

/// mpv draws this subtitle, so that it can move in time (PLAY-168): it is not part of the picture.
pub fn can_move(streams: &[MediaStream], subtitle: Option<i32>) -> bool {
    subtitle.filter(|i| *i >= 0).is_some_and(|i| {
        let it = |s: &&MediaStream| s.index == Some(i) && s.r#type == Some(MediaStreamType::Subtitle);
        streams.iter().find(it).is_some_and(|s| s.delivery_method != Some(SubtitleDeliveryMethod::Encode))
    })
}

/// Pictures a second of the first video stream: the real number, else the average (DESK-125).
pub fn frame_rate(streams: &[MediaStream]) -> f64 {
    let video = streams.iter().find(|s| s.r#type == Some(MediaStreamType::Video));
    video.and_then(|s| s.real_frame_rate.filter(|f| *f > 0.0).or(s.average_frame_rate)).map_or(0.0, f64::from)
}

impl Desk {
    pub fn set_audio(&self, index: i32) {
        show_memory::audio_chosen(&self.ctx, index);
        self.ctx.playback.set_audio_stream_index(index);
        self.refresh_tracks_soon();
    }

    /// The first subtitle line; -1: none. A second line goes (PLAY-056).
    pub fn set_subtitle(&self, index: i32) {
        self.choose_subtitle(index);
        self.ctx.set_second_line(-1);
        show_memory::second_chosen(&self.ctx, -1, true);
        self.refresh_tracks_soon();
    }

    fn choose_subtitle(&self, index: i32) {
        if let Some(n) = self.now() {
            own_subtitles::chosen(&self.ctx, &n.item, n.source.id.as_deref(), index);
        }
        show_memory::subtitle_chosen(&self.ctx, index);
        if index >= 0 {
            self.last_subtitle.set(Some(index));
        }
        self.ctx.playback.set_subtitle_stream_index(index);
    }

    pub fn set_second_subtitle(&self, index: i32) {
        self.ctx.set_second_line(index);
        if let Some(n) = self.now() {
            own_subtitles::second_chosen(&self.ctx, &n.item, index);
        }
        show_memory::second_chosen(&self.ctx, index, false);
        self.refresh_tracks_soon();
    }

    /// Subtitles off, or the last that was on (else the first).
    pub fn cycle_subtitles(&self) {
        let Some(n) = self.now() else { return };
        let tracks = self.ctx.playback.tracks_of(MediaStreamType::Subtitle);
        if tracks.is_empty() {
            return;
        }
        let there = |i: &i32| tracks.iter().any(|t| t.index == Some(*i));
        let target = match n.subtitle_index.filter(|i| *i >= 0) {
            Some(i) => {
                self.last_subtitle.set(Some(i));
                -1
            }
            None => self.last_subtitle.get().filter(there).or(tracks[0].index).unwrap_or(-1),
        };
        let name = match tracks.iter().find(|t| target >= 0 && t.index == Some(target)) {
            Some(t) => track_name(t.display_title.as_deref().unwrap_or_default()),
            None => self.tr("Off"),
        };
        self.choose_subtitle(target);
        self.refresh_tracks_soon();
        self.flash(if target < 0 { "subtitles_off" } else { "closed_caption" }, &name);
    }

    pub fn cycle_audio(&self) {
        let Some(n) = self.now() else { return };
        let tracks = self.ctx.playback.tracks_of(MediaStreamType::Audio);
        if tracks.len() < 2 {
            return;
        }
        let at = tracks.iter().position(|t| t.index == n.audio_index).unwrap_or(0);
        let next = &tracks[(at + 1) % tracks.len()];
        if let Some(i) = next.index {
            self.set_audio(i);
            self.flash("audiotrack", &track_name(next.display_title.as_deref().unwrap_or_default()));
        }
    }

    /// Moves the subtitles by so many seconds (its keys), and opens the bar for it.
    pub fn nudge_subtitles(&self, secs: f64) {
        subtitle_offset::nudge(&self.ctx, secs);
        self.refresh_delay();
        if self.shown(|s| s.delay.possible) {
            self.show(|s| s.delay.open = true);
        } else {
            let now = subtitle_offset::text(self.ctx.core.subtitle_delay_secs());
            self.tell(PlayerEvent::Say(format!("{} {now}", self.tr("SubTiming"))));
        }
    }

    pub fn set_subtitle_delay(&self, secs: f64) {
        subtitle_offset::set(&self.ctx, secs);
        self.refresh_delay();
    }

    pub fn open_delay_bar(self: &Rc<Self>, on: bool) {
        self.show(|s| s.delay.open = on && s.delay.possible);
    }

    /// A subtitle file from this computer for what plays; it comes on at once.
    pub fn add_subtitles(self: &Rc<Self>, file: PathBuf) {
        let Some(now) = self.now().filter(|n| n.is_video()) else { return };
        let d = self.clone();
        tokio::task::spawn_local(async move {
            let source = now.source.id.as_deref();
            let read = tokio::task::spawn_blocking(move || read_subtitles(&file)).await;
            let added = match read.ok().flatten() {
                Some(a) => own_subtitles::add(&d.ctx, &now.item, source, a).await.map_err(|e| log::warn!("subtitle file: {e}")).ok(),
                None => None,
            };
            let Some(index) = added else { return d.tell(PlayerEvent::Say(d.tr("SubDropBad"))) };
            own_subtitles::chosen(&d.ctx, &now.item, source, index);
            let Some(now) = d.now().filter(|n| n.item.id == now.item.id) else { return };
            let here = |s: &MediaStream| s.index == Some(index);
            if !now.source.media_streams.iter().flatten().any(here)
                && let Some(s) = own_subtitles::streams(&d.ctx, &now.item, now.source.id.as_deref()).into_iter().find(here)
            {
                d.ctx.playback.add_stream(s);
            }
            d.set_subtitle(index);
            subtitle_offset::track_changed(&d.ctx);
            d.flash("subtitles", &d.tr("SubAdded"));
        });
    }
}

/// By the name of a file.
pub fn takes(name: &str) -> bool {
    !Kind::of(name).ext().is_empty()
}

/// None: it is no subtitle file, or too large for one.
fn read_subtitles(file: &Path) -> Option<Added> {
    const MOST: u64 = 200 << 20;
    let name = file.file_name()?.to_string_lossy().into_owned();
    let kind = Kind::of(&name);
    if kind.ext().is_empty() || file.metadata().ok()?.len() > MOST {
        return None;
    }
    Some(Added { lang: language_in(&name), name, kind, data: std::fs::read(file).ok()?, from: own_subtitles::From::File })
}

/// "Film.en.srt" is in English. (What the text itself says is looked at from stage 3 on.)
fn language_in(name: &str) -> Option<String> {
    let mut parts = name.rsplit('.').skip(1).take(3);
    let code = parts.find(|p| !["sdh", "cc", "forced", "default"].contains(&p.to_ascii_lowercase().as_str()))?;
    ((2..=3).contains(&code.len()) && code.chars().all(|c| c.is_ascii_alphabetic())).then(|| code.to_ascii_lowercase())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn which_files_are_subtitles() {
        assert!(["Film.srt", "film.en.ASS", "a.vtt", "b.sup"].iter().all(|n| takes(n)));
        // (An archive is not opened yet.)
        assert!(!["Film.mkv", "notes", "subs.zip", ""].iter().any(|n| takes(n)));
    }

    fn stream(index: i32, kind: MediaStreamType, title: &str) -> MediaStream {
        let codec = if kind == MediaStreamType::Subtitle { Some("subrip".into()) } else { None };
        MediaStream { index: Some(index), r#type: Some(kind), display_title: Some(title.into()), codec, ..Default::default() }
    }

    fn names(list: &[Track]) -> Vec<String> {
        list.iter().map(|t| format!("{}{}{}", if t.chosen { "*" } else { "" }, t.name, if t.detail.is_empty() { String::new() } else { format!(" ({})", t.detail) })).collect()
    }

    #[test]
    fn the_lists_of_the_panel() {
        use MediaStreamType as T;
        let streams = [
            stream(0, T::Video, "1080p"),
            stream(1, T::Audio, "English - TRUEHD"),
            stream(2, T::Audio, "French"),
            stream(3, T::Subtitle, "English"),
            stream(4, T::Subtitle, "English"),
            stream(5, T::Subtitle, "German"),
        ];
        let t = lists(&streams, 2, 3, -1, "Off");
        assert_eq!(names(&t.audio), ["English - TrueHD", "*French"]);
        assert_eq!(names(&t.subtitles), ["Off", "*English (#3)", "English (#4)", "German"]);
        assert_eq!(names(&t.second), ["*Off", "English", "German"]);
        assert_eq!(names(&lists(&streams, 1, -1, -1, "Off").subtitles)[0], "*Off");
        assert!(lists(&streams, 1, -1, -1, "Off").second.is_empty(), "no second line without a first");
        assert!(lists(&streams[..3], 1, -1, -1, "Off").subtitles.is_empty(), "nothing to switch off");
    }

    #[test]
    fn the_language_in_a_files_name() {
        let of = |n: &str| language_in(n);
        assert_eq!(of("Film.2019.en.srt").as_deref(), Some("en"));
        assert_eq!(of("Film.JPN.forced.ass").as_deref(), Some("jpn"));
        assert_eq!((of("Film.srt"), of("Film.2019.srt"), of("Some Film.srt")), (None, None, None));
    }

    #[test]
    fn what_can_move_in_time() {
        let burned = MediaStream { delivery_method: Some(SubtitleDeliveryMethod::Encode), ..stream(4, MediaStreamType::Subtitle, "x") };
        let streams = [stream(3, MediaStreamType::Subtitle, "x"), burned];
        assert_eq!([Some(3), Some(4), Some(-1), None, Some(9)].map(|i| can_move(&streams, i)), [true, false, false, false, false]);
    }

    #[test]
    fn the_frame_rate_of_the_video() {
        let video = |real: Option<f32>, average: Option<f32>| MediaStream { real_frame_rate: real, average_frame_rate: average, ..stream(0, MediaStreamType::Video, "") };
        let audio = stream(1, MediaStreamType::Audio, "");
        assert_eq!(frame_rate(&[audio.clone(), video(Some(23.976), Some(24.0))]) as f32, 23.976);
        assert_eq!(frame_rate(&[video(None, Some(25.0))]), 25.0);
        assert_eq!(frame_rate(&[audio]), 0.0);
    }
}
