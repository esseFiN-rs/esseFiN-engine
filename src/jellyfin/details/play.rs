//! The buttons under the title (ITEM-040…ITEM-044): what Play starts and what it says.

use jellyfin_api::models::{BaseItemDto, BaseItemKind as K, MediaSourceType, SeriesTimerInfoDto, UserPolicy};
use media_rules::play::{PlayTarget, play_label, saved_position, target_in_season};

use super::rules;
use super::tracks::{self, Picked};
use crate::jellyfin::items;
use crate::jellyfin::mediainfo::Ctx;
use crate::jellyfin::start::Start;
use crate::text::format;

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Buttons {
    pub play: Option<Play>,
    pub shuffle: bool,
    pub instant_mix: bool,
    pub trailer: bool,
    pub played: Option<Played>,
    /// None: this cannot be a favourite.
    pub favorite: Option<bool>,
    /// The versions can be made items of their own again (administrators).
    pub split: bool,
    /// For stage 2, downloads: the item can be kept on this device.
    pub download: bool,
    /// For stage 4, live TV: a planned series can be called off.
    pub cancel_series: bool,
    /// For stage 4, live TV: it is being recorded right now.
    pub stop_recording: bool,
    /// For stage 4, live TV: a program can be recorded.
    pub record: bool,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Play {
    /// "Resume S1 E4", "Watch again", "Play".
    pub text: String,
    /// "1h 41m left", or "".
    pub left: String,
    /// The item was stopped halfway: there is a button "From the beginning" too.
    pub resume: bool,
    /// How much of it was watched, from 0 to 1.
    pub progress: Option<f32>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Played {
    pub played: bool,
    pub text_key: &'static str,
}

fn is_played(item: &BaseItemDto) -> bool {
    item.user_data.as_ref().and_then(|u| u.played).unwrap_or(false)
}

/// The episode that Play starts: of a series the first of `next_up`, of a season one of its
/// `episodes`. None: there is none, or they are not here yet.
pub fn target(item: &BaseItemDto, next_up: &[BaseItemDto], episodes: &[BaseItemDto]) -> Option<PlayTarget> {
    match item.r#type {
        Some(K::Series) => next_up.first().cloned().map(PlayTarget::new),
        Some(K::Season) => target_in_season(episodes),
        _ => None,
    }
}

/// `policy`: what the user may do; `admin`: everything.
pub fn buttons(item: &BaseItemDto, timer: Option<&SeriesTimerInfoDto>, target: Option<&PlayTarget>, policy: &UserPolicy, admin: bool, c: &Ctx) -> Buttons {
    let kind = item.r#type.clone().unwrap_or(K::Unknown);
    let can_play = timer.is_none() && items::can_play(item, c.now);
    let library = can_play && kind != K::Program;
    let manages_tv = policy.enable_live_tv_management == Some(true);
    let folder = item.is_folder == Some(true);
    let recording = kind == K::Recording && item.timer_id.is_some() && item.status.as_deref() == Some("InProgress");
    Buttons {
        play: can_play.then(|| play(item, target, c)),
        shuffle: library && (folder || matches!(kind, K::MusicAlbum | K::MusicGenre | K::MusicArtist)),
        instant_mix: library && matches!(kind, K::Audio | K::MusicAlbum | K::MusicGenre | K::MusicArtist),
        trailer: item.local_trailer_count.is_some_and(|n| n > 0) || item.remote_trailers.as_ref().is_some_and(|t| !t.is_empty()),
        played: items::can_mark_played(item).then(|| Played { played: is_played(item), text_key: rules::played_key(item, is_played(item)) }),
        favorite: items::can_rate(item).then(|| item.user_data.as_ref().and_then(|u| u.is_favorite).unwrap_or(false)),
        split: admin && item.media_sources.iter().flatten().any(|s| s.r#type == Some(MediaSourceType::Grouping)),
        download: policy.enable_content_downloading == Some(true) && can_keep(item),
        cancel_series: timer.is_some() && manages_tv,
        stop_recording: recording && manages_tv,
        record: kind == K::Program && manages_tv,
    }
}

/// Whether a copy of it can be kept on this device.
pub fn can_keep(item: &BaseItemDto) -> bool {
    let kinds = [
        K::Movie, K::Episode, K::Season, K::Series, K::BoxSet, K::Playlist, K::MusicAlbum, K::MusicArtist, K::Audio, K::AudioBook, K::Book, K::MusicVideo, K::Video,
    ];
    item.r#type.as_ref().is_some_and(|k| kinds.contains(k)) && (item.is_folder == Some(true) || item.can_download == Some(true))
}

fn play(item: &BaseItemDto, target: Option<&PlayTarget>, c: &Ctx) -> Play {
    let or_play = |text: String| if text.is_empty() { (c.tr)("Play") } else { text };
    if matches!(item.r#type, Some(K::Series | K::Season)) {
        let (text, left) = play_label(target, is_played(item), c.tr_args);
        return Play { text: or_play(text), left, resume: false, progress: None };
    }
    let at = saved_position(item).filter(|_| item.r#type != Some(K::Program));
    let left = at.and_then(|at| Some(item.run_time_ticks? - at)).filter(|left| *left > 0);
    let text = match (at, &item.r#type) {
        (Some(_), _) => (c.tr)("ButtonResume"),
        (None, Some(K::Book)) => (c.tr)("ReadBook"),
        _ => String::new(),
    };
    Play {
        text: or_play(text),
        left: left.map(|left| (c.tr_args)("TimeLeftValue", &[&format::display_duration(left)])).unwrap_or_default(),
        resume: at.is_some(),
        progress: at.and_then(|_| items::resume_progress(item)),
    }
}

/// What Play starts. Not for a program: there it is the channel that plays.
pub fn start(item: &BaseItemDto, target: Option<PlayTarget>, picked: &Picked, from_beginning: bool, now: chrono::DateTime<chrono::Utc>) -> Start {
    if matches!(item.r#type, Some(K::Series | K::Season)) {
        // The episode the button names.
        let again = is_played(item);
        return match target.filter(|t| t.resume || !again) {
            Some(t) => Start::resume(t.episode),
            None if again => Start::from_beginning(item.clone()),
            None => Start::from(item.clone()),
        };
    }
    let start = if from_beginning || saved_position(item).is_none() { Start::from_beginning(item.clone()) } else { Start::resume(item.clone()) };
    if !tracks::has_choice(item, now) {
        return start;
    }
    let source = tracks::version(item, picked).and_then(|s| s.id.clone());
    Start { source, audio: picked.audio, subtitle: picked.subtitle, ..start }
}

#[cfg(test)]
mod tests {
    use chrono::Utc;
    use jellyfin_api::models::{MediaSourceInfo, MediaType, MediaUrl, UserItemDataDto};

    use super::*;

    const HOUR: i64 = 36_000_000_000;

    fn tr(k: &str) -> String {
        k.into()
    }

    fn tr_args(k: &str, a: &[&str]) -> String {
        if a.is_empty() { k.into() } else { format!("{k}({})", a.join(",")) }
    }

    fn of(item: &BaseItemDto, target: Option<&PlayTarget>) -> Buttons {
        let c = Ctx { tr: &tr, tr_args: &tr_args, locale: "en-US", now: Utc::now(), guide_indicator: &|_| false };
        buttons(item, None, target, &UserPolicy { enable_live_tv_management: Some(true), enable_content_downloading: Some(true), ..Default::default() }, true, &c)
    }

    fn item(kind: K, position: i64, played: bool) -> BaseItemDto {
        let data = UserItemDataDto { playback_position_ticks: Some(position), played: Some(played), played_percentage: Some(25.0), ..Default::default() };
        BaseItemDto { id: Some("i".into()), r#type: Some(kind), media_type: Some(MediaType::Video), run_time_ticks: Some(2 * HOUR), user_data: Some(data), ..Default::default() }
    }

    fn episode(n: i32, position: i64) -> BaseItemDto {
        BaseItemDto { id: Some(format!("e{n}")), index_number: Some(n), parent_index_number: Some(1), ..item(K::Episode, position, false) }
    }

    fn says(b: &Buttons) -> (&str, &str, bool) {
        let p = b.play.as_ref().unwrap();
        (&p.text, &p.left, p.resume)
    }

    #[test]
    fn a_film_resumes_with_the_time_left() {
        let b = of(&item(K::Movie, HOUR / 2, false), None);
        assert_eq!(says(&b), ("ButtonResume", "TimeLeftValue(1h 30m)", true));
        assert_eq!(b.play.unwrap().progress, Some(0.25));
        assert_eq!(says(&of(&item(K::Movie, 0, false), None)), ("Play", "", false));
        assert_eq!(says(&of(&item(K::Book, 0, false), None)).0, "ReadBook");
    }

    #[test]
    fn a_series_names_the_episode_it_starts() {
        let series = item(K::Series, 0, false);
        let next = target(&series, &[episode(4, HOUR)], &[]);
        assert_eq!(says(&of(&series, next.as_ref())), ("ResumeEpisodeCode(1,4)", "TimeLeftValue(1h 0m)", false));
        let s = start(&series, next, &Picked::default(), false, Utc::now());
        assert_eq!((s.items[0].id.as_deref(), s.at, s.resume), (Some("e4"), Some(HOUR), true));
        // Before the answer, or without one.
        assert_eq!(says(&of(&series, None)).0, "Play");
        let s = start(&series, None, &Picked::default(), false, Utc::now());
        assert_eq!((s.items[0].id.as_deref(), s.at), (Some("i"), None));
        let seen = item(K::Series, 0, true);
        assert_eq!(says(&of(&seen, None)).0, "WatchAgain");
        assert_eq!(start(&seen, None, &Picked::default(), false, Utc::now()).at, Some(0));
    }

    #[test]
    fn a_season_looks_at_its_own_episodes() {
        let season = item(K::Season, 0, false);
        let t = target(&season, &[episode(9, 0)], &[episode(1, 0), episode(2, HOUR)]);
        assert_eq!(says(&of(&season, t.as_ref())).0, "ResumeEpisodeCode(1,2)");
    }

    #[test]
    fn it_starts_with_what_was_picked() {
        let source = |id: &str| MediaSourceInfo { id: Some(id.into()), ..Default::default() };
        let film = BaseItemDto { media_sources: Some(vec![source("a"), source("b")]), ..item(K::Movie, HOUR, false) };
        let picked = Picked { version: Some("b".into()), audio: Some(2), subtitle: Some(-1) };
        let s = start(&film, None, &picked, false, Utc::now());
        assert_eq!((s.at, s.resume, s.source.as_deref(), s.audio, s.subtitle), (Some(HOUR), true, Some("b"), Some(2), Some(-1)));
        let s = start(&film, None, &Picked::default(), true, Utc::now());
        assert_eq!((s.at, s.resume, s.source.as_deref(), s.audio, s.subtitle), (Some(0), false, Some("a"), None, None));
        let song = item(K::Audio, 0, false);
        assert_eq!(start(&song, None, &picked, false, Utc::now()).source, None);
    }

    #[test]
    fn which_buttons_there_are() {
        let album = BaseItemDto { is_folder: Some(true), ..item(K::MusicAlbum, 0, false) };
        let b = of(&album, None);
        assert!(b.shuffle && b.instant_mix && !b.trailer && b.download && !b.split);
        let grouped = MediaSourceInfo { r#type: Some(MediaSourceType::Grouping), ..Default::default() };
        let film = BaseItemDto { remote_trailers: Some(vec![MediaUrl::default()]), media_sources: Some(vec![grouped]), ..item(K::Movie, 0, true) };
        let b = of(&film, None);
        assert!(!b.shuffle && !b.instant_mix && b.trailer && b.split && !b.download);
        assert_eq!((b.played, b.favorite), (Some(Played { played: true, text_key: "Watched" }), Some(false)));
        let later = BaseItemDto { start_date: Some("2999-01-01T00:00:00Z".into()), ..item(K::Program, 0, false) };
        let b = of(&later, None);
        assert!(b.play.is_none() && b.record);
        let recording = BaseItemDto { timer_id: Some("t".into()), status: Some("InProgress".into()), ..item(K::Recording, 0, false) };
        assert!(of(&recording, None).stop_recording);
    }
}
