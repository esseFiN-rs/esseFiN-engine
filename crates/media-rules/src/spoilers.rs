//! "Hide spoilers for episodes you haven't watched" (audit item 29): which items it is about, and
//! what stands in place of their title, picture and description.

use jellyfin_api::models::{BaseItemDto, BaseItemKind};

/// Texts by key, with their arguments.
pub type Tr<'a> = &'a dyn Fn(&str, &[&str]) -> String;

/// An episode that was not watched to its end. One that is being watched counts as unwatched, and
/// so does one the server says nothing about.
pub fn unwatched_episode(item: &BaseItemDto) -> bool {
    item.r#type == Some(BaseItemKind::Episode) && !item.user_data.as_ref().and_then(|u| u.played).unwrap_or(false)
}

/// "Episode 7", in a list of several seasons "Season 2, Episode 7". (Specials get their prefix
/// where names are put together.)
pub fn title(item: &BaseItemDto, with_season: bool, tr: Tr) -> String {
    let Some(n) = item.index_number else { return tr("Episode", &[]) };
    let n = match item.index_number_end.filter(|e| *e > n) {
        Some(end) => format!("{n}-{end}"),
        None => n.to_string(),
    };
    match item.parent_index_number.filter(|s| with_season && *s > 0) {
        Some(s) => tr("SpoilerSeasonEpisode", &[&s.to_string(), &n]),
        None => tr("SpoilerEpisode", &[&n]),
    }
}

/// The item with [`title`] as its name and nothing left that is only about this episode: own
/// pictures, description, chapters. The pictures of its series and season stay, so whoever asks
/// for a picture gets one of those.
pub fn cover(item: &BaseItemDto, with_season: bool, tr: Tr) -> BaseItemDto {
    BaseItemDto {
        name: Some(title(item, with_season, tr)),
        original_title: None,
        sort_name: None,
        forced_sort_name: None,
        // (The number is in the name.)
        index_number: None,
        index_number_end: None,
        overview: Some(tr("SpoilerHidden", &[])),
        taglines: None,
        chapters: None,
        image_tags: None,
        backdrop_image_tags: None,
        ..item.clone()
    }
}

/// The name of a version or a file without the title in it; `None` when nothing else is left.
/// Dots, underscores and the case do not matter.
pub fn without_title(text: &str, title: &str) -> Option<String> {
    let plain = |s: &str| s.char_indices().filter(|(_, c)| c.is_alphanumeric()).flat_map(|(i, c)| c.to_lowercase().map(move |l| (i, l))).collect::<Vec<_>>();
    let (long, short) = (plain(text), plain(title));
    let at = (short.len() > 1).then(|| long.windows(short.len()).rposition(|w| w.iter().zip(&short).all(|(a, b)| a.1 == b.1))).flatten();
    let Some(at) = at else { return Some(text.to_owned()) };
    let last = long[at + short.len() - 1].0;
    let end = last + text[last..].chars().next().map_or(0, char::len_utf8);
    const JOINTS: [char; 5] = [' ', '-', '.', '_', '\u{2013}'];
    let (before, after) = (text[..long[at].0].trim_end_matches(JOINTS), text[end..].trim_start_matches(|c: char| JOINTS.contains(&c) || matches!(c, '!' | '?' | '\u{2026}')));
    let left = [before, after].into_iter().filter(|s| s.chars().any(char::is_alphanumeric)).collect::<Vec<_>>().join(" ");
    (!left.is_empty()).then_some(left)
}

#[cfg(test)]
mod tests {
    use super::*;
    use jellyfin_api::models::{ChapterInfo, UserItemDataDto};

    fn tr(k: &str, a: &[&str]) -> String {
        match k {
            "SpoilerEpisode" => format!("Episode {}", a[0]),
            "SpoilerSeasonEpisode" => format!("Season {}, Episode {}", a[0], a[1]),
            k => k.to_owned(),
        }
    }

    fn episode(season: i32, n: Option<i32>, played: Option<bool>) -> BaseItemDto {
        BaseItemDto {
            id: Some("e".into()),
            name: Some("The End".into()),
            r#type: Some(BaseItemKind::Episode),
            parent_index_number: Some(season),
            index_number: n,
            user_data: played.map(|p| UserItemDataDto { played: Some(p), ..Default::default() }),
            ..Default::default()
        }
    }

    #[test]
    fn only_episodes_that_were_not_watched_to_the_end() {
        assert!(unwatched_episode(&episode(1, Some(1), Some(false))) && unwatched_episode(&episode(1, Some(1), None)));
        assert!(!unwatched_episode(&episode(1, Some(1), Some(true))));
        let half = UserItemDataDto { played: Some(false), playback_position_ticks: Some(5), ..Default::default() };
        assert!(unwatched_episode(&BaseItemDto { user_data: Some(half), ..episode(1, Some(1), None) }));
        for k in [BaseItemKind::Movie, BaseItemKind::Season, BaseItemKind::Series, BaseItemKind::Program] {
            assert!(!unwatched_episode(&BaseItemDto { r#type: Some(k), ..episode(1, Some(1), None) }));
        }
    }

    #[test]
    fn the_number_is_the_title() {
        let e = episode(2, Some(7), None);
        assert_eq!((title(&e, false, &tr), title(&e, true, &tr)), ("Episode 7".into(), "Season 2, Episode 7".into()));
        assert_eq!(title(&BaseItemDto { index_number_end: Some(8), ..e }, false, &tr), "Episode 7-8");
        assert_eq!(title(&episode(0, Some(3), None), true, &tr), "Episode 3");
        assert_eq!(title(&episode(2, None, None), true, &tr), "Episode");
    }

    #[test]
    fn nothing_of_the_episode_is_left() {
        let tags = |t: &str| serde_json::from_value(serde_json::json!({ "Primary": t })).unwrap();
        let e = BaseItemDto {
            original_title: Some("Das Ende: The End".into()),
            sort_name: Some("002 - 0007 - The End".into()),
            overview: Some("The End is near".into()),
            taglines: Some(vec!["The End".into()]),
            chapters: Some(vec![ChapterInfo { name: Some("The End".into()), ..Default::default() }]),
            image_tags: Some(tags("own")),
            backdrop_image_tags: Some(vec!["own".into()]),
            series_id: Some("s".into()),
            series_name: Some("Show".into()),
            series_primary_image_tag: Some("series".into()),
            parent_backdrop_image_tags: Some(vec!["parent".into()]),
            primary_image_aspect_ratio: Some(1.78),
            ..episode(2, Some(7), Some(false))
        };
        let c = cover(&e, false, &tr);
        assert!(!serde_json::to_string(&c).unwrap().contains("The End") && !serde_json::to_string(&c).unwrap().contains("own"));
        assert_eq!((c.name.as_deref(), c.overview.as_deref()), (Some("Episode 7"), Some("SpoilerHidden")));
        assert_eq!((c.id, c.series_primary_image_tag, c.parent_backdrop_image_tags), (e.id, e.series_primary_image_tag, e.parent_backdrop_image_tags));
        assert_eq!((c.parent_index_number, c.primary_image_aspect_ratio, c.user_data), (Some(2), Some(1.78), e.user_data));
    }

    #[test]
    fn a_title_in_a_file_name() {
        let w = |t: &str| without_title(t, "The End?");
        assert_eq!(w("Show - S02E07 - The End? - 1080p").as_deref(), Some("Show - S02E07 1080p"));
        assert_eq!(w("Show.S02E07.the.end.1080p").as_deref(), Some("Show.S02E07 1080p"));
        assert_eq!(w("S02E07 - The End").as_deref(), Some("S02E07"));
        assert_eq!((w("The End"), w("1080p").as_deref()), (None, Some("1080p")));
        // The show can have the same name; the title comes after it.
        assert_eq!(without_title("Lost S01E01 Lost 4K", "Lost").as_deref(), Some("Lost S01E01 4K"));
        // One letter or number is no title that could be found.
        assert_eq!(without_title("Show S01E07", "7").as_deref(), Some("Show S01E07"));
        assert_eq!(without_title("第7話 約束の海 [BD]", "約束の海").as_deref(), Some("第7話 [BD]"));
    }
}
