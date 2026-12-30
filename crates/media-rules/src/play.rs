//! What a Play button starts, where, and what it says
//! (docs/superpowers/specs/2026-12-26-ui-audit.md, items 1, 2 and 28).

use jellyfin_api::models::{BaseItemDto, LocationType, MediaType};

const TICKS_PER_SECOND: i64 = 10_000_000;
const TICKS_PER_MINUTE: i64 = 60 * TICKS_PER_SECOND;

/// The saved position, when there is one.
pub fn saved_position(item: &BaseItemDto) -> Option<i64> {
    item.user_data.as_ref().and_then(|u| u.playback_position_ticks).filter(|t| *t > 0)
}

fn watched(item: &BaseItemDto) -> bool {
    item.user_data.as_ref().and_then(|u| u.played).unwrap_or(false)
}

/// The caller's position, else the saved one of the episode chosen for a series or season
/// (`container`). "Play from beginning" asks for 0 and gets it.
pub fn start_position(asked: Option<i64>, container: bool, shuffle: bool, chosen: &BaseItemDto) -> Option<i64> {
    asked.or_else(|| if container && !shuffle { saved_position(chosen) } else { None })
}

/// The episode a Play button starts; `resume` from its saved position.
#[derive(Clone, Debug, PartialEq)]
pub struct PlayTarget {
    pub episode: BaseItemDto,
    pub resume: bool,
}

impl PlayTarget {
    pub fn new(episode: BaseItemDto) -> Self {
        let resume = saved_position(&episode).is_some();
        PlayTarget { episode, resume }
    }
}

/// Half watched, else first unwatched. Skips missing and future episodes (location type Virtual).
pub fn target_in_season(episodes: &[BaseItemDto]) -> Option<PlayTarget> {
    let there = || episodes.iter().filter(|e| e.id.is_some() && e.location_type != Some(LocationType::Virtual));
    there().find(|e| saved_position(e).is_some()).or_else(|| there().find(|e| !watched(e))).cloned().map(PlayTarget::new)
}

/// "2h 5m", "45m"; under a minute "1m" (as the app writes durations everywhere).
pub fn duration(ticks: i64) -> String {
    let minutes = ((ticks + TICKS_PER_MINUTE / 2) / TICKS_PER_MINUTE).max(1);
    if minutes >= 60 { format!("{}h {}m", minutes / 60, minutes % 60) } else { format!("{minutes}m") }
}

/// Button text and time left. An empty text is the plain "Play".
pub fn play_label(t: Option<&PlayTarget>, all_watched: bool, tr: &dyn Fn(&str, &[&str]) -> String) -> (String, String) {
    let none = String::new;
    let t = match t {
        Some(t) if t.resume || !all_watched => t,
        _ if all_watched => return (tr("WatchAgain", &[]), none()),
        _ => return (none(), none()),
    };
    let e = &t.episode;
    let text = match (e.parent_index_number, e.index_number) {
        (Some(0), _) => tr(if t.resume { "ResumeSpecial" } else { "PlaySpecial" }, &[]),
        (Some(s), Some(n)) => tr(if t.resume { "ResumeEpisodeCode" } else { "PlayEpisodeCode" }, &[&s.to_string(), &n.to_string()]),
        _ if t.resume => tr("ButtonResume", &[]),
        _ => none(),
    };
    let left = match (saved_position(e), e.run_time_ticks) {
        (Some(p), Some(r)) if t.resume && r > p => tr("TimeLeftValue", &[&duration(r - p)]),
        _ => none(),
    };
    (text, left)
}

/// The saved position less `back_secs`, never below 0.
pub fn resume_from(saved_ticks: i64, back_secs: u32) -> i64 {
    (saved_ticks - i64::from(back_secs) * TICKS_PER_SECOND).max(0)
}

/// Where playback of `chosen` begins: [`start_position`], and a saved position of a video goes back
/// `back_secs`. Saved is what a Resume button passes (`resume`) and what was found on the episode
/// of a series or season; a chapter or a line of the subtitles is not.
pub fn begin(asked: Option<i64>, resume: bool, container: bool, shuffle: bool, chosen: &BaseItemDto, back_secs: u32) -> Option<i64> {
    let at = start_position(asked, container, shuffle, chosen)?;
    let saved = resume || asked.is_none();
    Some(if saved && chosen.media_type == Some(MediaType::Video) { resume_from(at, back_secs) } else { at })
}

/// The episodes "Mark earlier episodes as played" marks: every unwatched one before `current` in
/// the series' order, without specials and missing ones. An episode with several numbers or none
/// keeps its place in the list, which the server sorts.
pub fn earlier_episodes<'a>(episodes: &'a [BaseItemDto], current: &BaseItemDto) -> Vec<&'a BaseItemDto> {
    let place = (current.parent_index_number, current.index_number);
    episodes
        .iter()
        .take_while(|e| e.id != current.id)
        .filter(|e| e.id.is_some() && e.parent_index_number != Some(0) && e.location_type != Some(LocationType::Virtual) && !watched(e))
        .filter(|e| match (place, (e.parent_index_number, e.index_number)) {
            ((Some(s), Some(n)), (Some(es), Some(en))) => (es, en) < (s, n),
            _ => true,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use jellyfin_api::models::UserItemDataDto;

    const MIN: i64 = TICKS_PER_MINUTE;

    fn ep(season: i32, n: i32, position: i64, played: bool) -> BaseItemDto {
        BaseItemDto {
            id: Some(format!("s{season}e{n}")),
            parent_index_number: Some(season),
            index_number: Some(n),
            run_time_ticks: Some(24 * MIN),
            user_data: Some(UserItemDataDto { playback_position_ticks: Some(position), played: Some(played), ..Default::default() }),
            ..Default::default()
        }
    }

    fn tr(k: &str, a: &[&str]) -> String {
        if a.is_empty() { k.to_string() } else { format!("{k}({})", a.join(",")) }
    }

    fn label(t: Option<PlayTarget>, all_watched: bool) -> (String, String) {
        play_label(t.as_ref(), all_watched, &tr)
    }

    #[test]
    fn a_series_starts_where_its_episode_stopped() {
        let half = ep(1, 2, 5 * MIN, false);
        let new = ep(1, 3, 0, false);
        // (asked, container, shuffle, episode) -> start
        for (asked, container, shuffle, e, want) in [
            (None, true, false, &half, Some(5 * MIN)),
            (None, true, false, &new, None),
            (None, true, true, &half, None),
            (None, false, false, &half, None),
            (Some(0), true, false, &half, Some(0)),
            (Some(MIN), true, false, &half, Some(MIN)),
            (Some(MIN), false, true, &half, Some(MIN)),
        ] {
            assert_eq!(start_position(asked, container, shuffle, e), want, "{asked:?} {container} {shuffle}");
        }
        assert_eq!(start_position(None, true, false, &BaseItemDto::default()), None);
    }

    #[test]
    fn a_season_plays_the_half_watched_then_the_first_unwatched_episode() {
        let id = |v: &[BaseItemDto]| target_in_season(v).map(|t| (t.episode.id.unwrap(), t.resume));
        assert_eq!(id(&[ep(1, 1, 0, true), ep(1, 2, 0, false), ep(1, 3, 5 * MIN, false)]), Some(("s1e3".into(), true)));
        assert_eq!(id(&[ep(1, 1, 0, true), ep(1, 2, 0, false), ep(1, 3, 0, false)]), Some(("s1e2".into(), false)));
        assert_eq!(id(&[ep(1, 1, 0, true)]), None);
        assert_eq!(id(&[]), None);
        // Missing and future episodes are in the list too.
        let missing = BaseItemDto { location_type: Some(LocationType::Virtual), ..ep(1, 1, 0, false) };
        assert_eq!(id(&[missing.clone(), ep(1, 2, 0, false)]), Some(("s1e2".into(), false)));
        assert_eq!(id(&[missing]), None);
    }

    #[test]
    fn labels() {
        let t = |s, n, p| Some(PlayTarget::new(ep(s, n, p, false)));
        let s = |a: &str, b: &str| (a.to_string(), b.to_string());
        assert_eq!(label(t(2, 6, 0), false), s("PlayEpisodeCode(2,6)", ""));
        assert_eq!(label(t(2, 5, 10 * MIN), false), s("ResumeEpisodeCode(2,5)", "TimeLeftValue(14m)"));
        assert_eq!(label(t(0, 1, 0), false), s("PlaySpecial", ""));
        assert_eq!(label(t(0, 1, 10 * MIN), false), s("ResumeSpecial", "TimeLeftValue(14m)"));
        // No answer yet, or a failed one: the plain "Play".
        assert_eq!(label(None, false), s("", ""));
        assert_eq!(label(None, true), s("WatchAgain", ""));
        // Watching it again: a half-watched episode is worth more than "again".
        assert_eq!(label(t(1, 1, 0), true), s("WatchAgain", ""));
        assert_eq!(label(t(1, 1, MIN), true).0, "ResumeEpisodeCode(1,1)");
        // Without numbers there is nothing to name.
        let bare = BaseItemDto { parent_index_number: None, ..ep(1, 1, 0, false) };
        assert_eq!(label(Some(PlayTarget::new(bare)), false), s("", ""));
        let bare = BaseItemDto { index_number: None, run_time_ticks: None, ..ep(1, 1, MIN, false) };
        assert_eq!(label(Some(PlayTarget::new(bare)), false), s("ButtonResume", ""));
    }

    #[test]
    fn durations_read_as_everywhere() {
        assert_eq!(duration(0), "1m");
        assert_eq!(duration(45 * MIN), "45m");
        assert_eq!(duration(125 * MIN), "2h 5m");
        assert_eq!(duration(60 * MIN - 1), "1h 0m");
    }

    #[test]
    fn going_back_never_starts_before_the_beginning() {
        assert_eq!(resume_from(100 * TICKS_PER_SECOND, 5), 95 * TICKS_PER_SECOND);
        assert_eq!(resume_from(3 * TICKS_PER_SECOND, 5), 0);
        assert_eq!(resume_from(3 * TICKS_PER_SECOND, 0), 3 * TICKS_PER_SECOND);
    }

    #[test]
    fn only_a_saved_position_of_a_video_goes_back() {
        let sec = |s: i64| Some(s * TICKS_PER_SECOND);
        let video = BaseItemDto { media_type: Some(MediaType::Video), ..ep(1, 1, 100 * TICKS_PER_SECOND, false) };
        let music = BaseItemDto { media_type: Some(MediaType::Audio), ..video.clone() };
        // (asked, resume, container, item) -> start
        for (asked, resume, container, item, want) in [
            (sec(100), true, false, &video, sec(95)),
            (None, false, true, &video, sec(95)),
            (sec(3), true, false, &video, sec(0)),
            // A chapter, a line, another position the caller chose.
            (sec(100), false, false, &video, sec(100)),
            (Some(0), false, true, &video, sec(0)),
            (None, false, false, &video, None),
            (sec(100), true, false, &music, sec(100)),
        ] {
            assert_eq!(begin(asked, resume, container, false, item, 5), want, "{asked:?} {resume} {container}");
        }
        assert_eq!(begin(sec(100), true, false, false, &video, 0), sec(100), "switched off");
    }

    #[test]
    fn earlier_episodes_leave_out_specials_missing_and_watched_ones() {
        let missing = BaseItemDto { location_type: Some(LocationType::Virtual), ..ep(1, 3, 0, false) };
        let all = [ep(0, 1, 0, false), ep(1, 1, 0, true), ep(1, 2, 5 * MIN, false), missing, ep(1, 4, 0, false), ep(2, 1, 0, false), ep(2, 2, 0, false)];
        let ids = |cur: &BaseItemDto| earlier_episodes(&all, cur).iter().map(|e| e.id.clone().unwrap()).collect::<Vec<_>>();
        assert_eq!(ids(&all[5]), ["s1e2", "s1e4"]);
        assert_eq!(ids(&all[1]), [] as [&str; 0]);
        // An episode that is not in the list any more is still placed by its numbers.
        assert_eq!(ids(&ep(1, 4, 0, false)), ["s1e2"]);
        assert_eq!(ids(&BaseItemDto { id: Some("gone".into()), ..ep(2, 1, 0, false) }), ["s1e2", "s1e4"]);
    }
}
