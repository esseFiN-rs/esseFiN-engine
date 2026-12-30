//! Item helper rules shared by cards, details pages and context menus (X-053…X-097).

use jellyfin_api::models::{BaseItemDto, BaseItemKind as K, CollectionType, LocationType, MediaStream, MediaType, UserPolicy};

/// Note: Timer/SeriesTimer are separate DTOs (TimerInfoDto/SeriesTimerInfoDto), never `BaseItemDto`;
/// the rules jellyfin-web applies to them live in the Live TV module.
fn kind(item: &BaseItemDto) -> K {
    item.r#type.clone().unwrap_or(K::Unknown)
}

fn is(item: &BaseItemDto, kinds: &[K]) -> bool {
    kinds.contains(&kind(item))
}

fn media(item: &BaseItemDto) -> Option<&MediaType> {
    item.media_type.as_ref()
}

/// X-054: offline/synced items.
pub fn is_local(item: &BaseItemDto) -> bool {
    item.id.as_deref().is_some_and(|i| i.starts_with("local"))
}

fn incomplete_recording(item: &BaseItemDto) -> bool {
    kind(item) == K::Recording && item.status.as_deref() != Some("Completed")
}

fn admin(p: Option<&UserPolicy>) -> bool {
    p.and_then(|p| p.is_administrator).unwrap_or(false)
}

/// X-053: display name. `special` formats `ValueSpecialEpisodeName` ("Special - {0}").
pub fn display_name(item: &BaseItemDto, include_index: bool, include_parent: bool, special: &dyn Fn(&str) -> String) -> String {
    let k = kind(item);
    let mut name = if matches!(k, K::Program | K::Recording)
        && (item.is_series.unwrap_or(false) || item.episode_title.is_some())
    {
        item.episode_title.clone().or_else(|| item.name.clone()).unwrap_or_default()
    } else {
        item.name.clone().unwrap_or_default()
    };
    if k == K::TvChannel {
        if let Some(n) = item.channel_number.as_deref().filter(|n| !n.is_empty()) {
            return format!("{n} {name}");
        }
        return name;
    }
    if k == K::Episode && item.parent_index_number == Some(0) {
        return special(&name);
    }
    if matches!(k, K::Episode | K::Program | K::Recording) && include_index {
        if let (Some(ep), Some(season)) = (item.index_number, item.parent_index_number) {
            let range = item.index_number_end.map(|e| format!("-{e}")).unwrap_or_default();
            let num = if include_parent { format!("S{season}:E{ep}{range}") } else { format!("{ep}{range}") };
            name = if name.is_empty() {
                num
            } else if include_parent {
                format!("{num} - {name}")
            } else {
                format!("{num}. {name}")
            };
        }
    }
    name
}

/// X-055.
pub fn supports_adding_to_collection(item: &BaseItemDto) -> bool {
    !(is(item, &[K::Genre, K::MusicGenre, K::Studio, K::UserView, K::CollectionFolder, K::Audio, K::Program])
        || item.collection_type.is_some()
        || media(item) == Some(&MediaType::Photo)
        || is_local(item)
        || incomplete_recording(item))
}

/// X-055 plus the policy requirement of the context-menu entry.
pub fn can_add_to_collection(item: &BaseItemDto, p: Option<&UserPolicy>) -> bool {
    supports_adding_to_collection(item)
        && (admin(p) || p.and_then(|p| p.enable_collection_management).unwrap_or(false))
}

/// X-056.
pub fn supports_adding_to_playlist(item: &BaseItemDto) -> bool {
    if is(item, &[K::Program, K::TvChannel])
        || media(item) == Some(&MediaType::Photo)
        || incomplete_recording(item)
        || is_local(item)
        || item.collection_type == Some(CollectionType::Livetv)
    {
        return false;
    }
    media(item).is_some_and(|m| *m != MediaType::Unknown)
        || item.is_folder.unwrap_or(false)
        || is(item, &[K::Genre, K::MusicGenre, K::MusicArtist])
}

/// X-057.
pub fn can_edit(item: &BaseItemDto, p: Option<&UserPolicy>) -> bool {
    !(is(item, &[K::UserRootFolder, K::UserView, K::Program]) || incomplete_recording(item) || is_local(item))
        && admin(p)
}

/// X-058.
pub fn can_identify(item: &BaseItemDto, p: Option<&UserPolicy>) -> bool {
    is(item, &[K::Movie, K::Trailer, K::Series, K::BoxSet, K::Person, K::Book, K::MusicAlbum, K::MusicArtist, K::MusicVideo])
        && admin(p)
        && !is_local(item)
}

/// X-059.
pub fn can_edit_images(item: &BaseItemDto, p: Option<&UserPolicy>) -> bool {
    if media(item) == Some(&MediaType::Photo) || incomplete_recording(item) {
        return false;
    }
    if kind(item) == K::UserView {
        return admin(p);
    }
    can_edit(item, p) && !is_local(item)
}

/// X-061.
pub fn can_edit_subtitles(item: &BaseItemDto, p: Option<&UserPolicy>) -> bool {
    media(item) == Some(&MediaType::Video)
        && !incomplete_recording(item)
        && !is(item, &[K::TvChannel, K::Program, K::UserRootFolder, K::UserView])
        && !is_local(item)
        && item.location_type != Some(LocationType::Virtual)
        && (p.and_then(|p| p.enable_subtitle_management).unwrap_or(false) || admin(p))
}

/// X-062.
pub fn can_edit_lyrics(item: &BaseItemDto, p: Option<&UserPolicy>) -> bool {
    media(item) == Some(&MediaType::Audio) && !is_local(item) && admin(p)
}

/// X-063 (`supports_sharing` = app feature; the native app has none, so sharing is hidden).
pub fn can_share(item: &BaseItemDto, p: Option<&UserPolicy>, supports_sharing: bool) -> bool {
    !(is(item, &[K::Program, K::TvChannel]) || incomplete_recording(item) || is_local(item))
        && p.and_then(|p| p.enable_public_sharing).unwrap_or(false)
        && supports_sharing
}

/// X-064.
pub fn enable_date_added_display(item: &BaseItemDto) -> bool {
    !item.is_folder.unwrap_or(false) && media(item).is_some() && !is(item, &[K::Program, K::TvChannel, K::Trailer])
}

/// X-065.
pub fn can_mark_played(item: &BaseItemDto) -> bool {
    if kind(item) == K::Program {
        return false;
    }
    match media(item) {
        Some(MediaType::Video) => return kind(item) != K::TvChannel,
        Some(MediaType::Audio) => return kind(item) == K::AudioBook,
        _ => {}
    }
    is(item, &[K::Series, K::Season, K::BoxSet, K::Folder]) || media(item) == Some(&MediaType::Book)
}

/// X-066.
pub fn can_rate(item: &BaseItemDto) -> bool {
    !is(item, &[K::Program, K::CollectionFolder, K::UserView, K::Channel]) && item.user_data.is_some()
}

/// X-067.
pub fn can_convert(item: &BaseItemDto, p: Option<&UserPolicy>) -> bool {
    p.and_then(|p| p.enable_media_conversion).unwrap_or(false)
        && !is_local(item)
        && !matches!(media(item), Some(MediaType::Book | MediaType::Photo | MediaType::Audio))
        && item.collection_type != Some(CollectionType::Livetv)
        && !is(item, &[K::Channel, K::Person, K::Year, K::Program])
        && !(item.location_type == Some(LocationType::Virtual) && !item.is_folder.unwrap_or(false))
        && !item.is_place_holder.unwrap_or(false)
}

/// X-068.
pub fn can_refresh_metadata(item: &BaseItemDto, p: Option<&UserPolicy>) -> bool {
    admin(p)
        && item.collection_type != Some(CollectionType::Livetv)
        && !is(item, &[K::Program, K::TvChannel])
        && !incomplete_recording(item)
        && !is_local(item)
}

/// X-069.
pub fn supports_media_source_selection(item: &BaseItemDto) -> bool {
    if media(item) != Some(&MediaType::Video) || kind(item) == K::TvChannel {
        return false;
    }
    let sources = item.media_sources.as_deref().unwrap_or_default();
    if sources.is_empty() || (sources.len() == 1 && sources[0].r#type == Some(jellyfin_api::models::MediaSourceType::Placeholder)) {
        return false;
    }
    if let Some(v) = item.enable_media_source_display {
        return v;
    }
    item.source_type.as_deref().is_none_or(|s| s.is_empty() || s == "Library")
}

/// X-070: internal before external, forced first, default first, then index.
pub fn sort_tracks(tracks: &mut [MediaStream]) {
    tracks.sort_by_key(|t| {
        (
            t.is_external.unwrap_or(false),
            !t.is_forced.unwrap_or(false),
            !t.is_default.unwrap_or(false),
            t.index.unwrap_or(i32::MAX),
        )
    });
}

fn parse_date(s: &str) -> Option<chrono::DateTime<chrono::Utc>> {
    chrono::DateTime::parse_from_rfc3339(s).ok().map(|d| d.with_timezone(&chrono::Utc)).or_else(|| {
        // Jellyfin sometimes omits the zone: treat as UTC.
        chrono::NaiveDateTime::parse_from_str(s.trim_end_matches('Z'), "%Y-%m-%dT%H:%M:%S%.f").ok().map(|n| n.and_utc())
    })
}

/// X-071.
pub fn can_play(item: &BaseItemDto, now: chrono::DateTime<chrono::Utc>) -> bool {
    if is(item, &[K::Book, K::PhotoAlbum, K::MusicGenre, K::Season, K::Series, K::BoxSet, K::MusicAlbum, K::MusicArtist, K::Playlist]) {
        return true;
    }
    if kind(item) == K::Program {
        let (Some(s), Some(e)) = (item.start_date.as_deref().and_then(parse_date), item.end_date.as_deref().and_then(parse_date))
        else {
            return false;
        };
        return s <= now && now < e;
    }
    if item.location_type == Some(LocationType::Virtual) {
        return false;
    }
    matches!(media(item), Some(MediaType::Audio | MediaType::Video | MediaType::Photo | MediaType::Book))
        || kind(item) == K::TvChannel
}

/// X-088: show the played check.
pub fn show_played_indicator(item: &BaseItemDto) -> bool {
    let ud = item.user_data.as_ref();
    can_mark_played(item)
        && ud.and_then(|u| u.unplayed_item_count).unwrap_or(0) == 0
        && (ud.and_then(|u| u.played_percentage).unwrap_or(0.0) >= 100.0 || ud.and_then(|u| u.played).unwrap_or(false))
}

/// X-089: unplayed-count badge text (empty = none).
pub fn unplayed_badge(item: &BaseItemDto) -> String {
    let n = item.user_data.as_ref().and_then(|u| u.unplayed_item_count).unwrap_or(0);
    if !can_mark_played(item) || n <= 0 {
        String::new()
    } else if n >= 100 {
        "99+".into()
    } else {
        n.to_string()
    }
}

/// X-092: resume progress 0..1, or None.
pub fn resume_progress(item: &BaseItemDto) -> Option<f32> {
    let video_like = (media(item) == Some(&MediaType::Video) && kind(item) != K::TvChannel)
        || is(item, &[K::Book, K::AudioBook]);
    if !video_like || kind(item) == K::Recording {
        return None;
    }
    let pct = item.user_data.as_ref()?.played_percentage?;
    (pct > 0.0 && pct < 100.0).then_some((pct / 100.0) as f32)
}

/// X-093: live progress for programs, timers and recordings.
pub fn time_progress(item: &BaseItemDto, now: chrono::DateTime<chrono::Utc>) -> Option<f32> {
    if !is(item, &[K::Program, K::Recording]) {
        return None;
    }
    let s = item.start_date.as_deref().and_then(parse_date)?;
    let e = item.end_date.as_deref().and_then(parse_date)?;
    let total = (e - s).num_milliseconds() as f64;
    if total <= 0.0 {
        return None;
    }
    let pct = (now - s).num_milliseconds() as f64 / total;
    (pct > 0.0 && pct < 1.0).then_some(pct as f32)
}

/// X-097: "Missing"/"Unaired" for virtual episodes (hard-coded English upstream).
pub fn missing_indicator(item: &BaseItemDto, now: chrono::DateTime<chrono::Utc>) -> Option<&'static str> {
    if kind(item) != K::Episode || item.location_type != Some(LocationType::Virtual) {
        return None;
    }
    let future = item.premiere_date.as_deref().and_then(parse_date).is_some_and(|d| d > now);
    Some(if future { "Unaired" } else { "Missing" })
}

/// X-073: (title key, text key, button key) for the delete confirmation.
pub fn delete_dialog_keys(item: &BaseItemDto) -> (&'static str, &'static str, &'static str) {
    match kind(item) {
        K::Series => ("HeaderDeleteSeries", "ConfirmDeleteSeries", "DeleteEntireSeries"),
        K::BoxSet => ("HeaderDeleteCollection", "ConfirmDeleteCollection", "Delete"),
        K::Playlist => ("HeaderDeletePlaylist", "ConfirmDeletePlaylist", "Delete"),
        _ => ("HeaderDeleteItem", "ConfirmDeleteItemByName", "Delete"),
    }
}

/// X-074: where to go after deleting.
pub fn parent_after_delete(item: &BaseItemDto) -> Option<String> {
    item.season_id.clone().or_else(|| item.series_id.clone()).or_else(|| item.parent_id.clone())
}

/// Convert a series timer to a `BaseItemDto` for the card builder (same JSON field names).
/// A series timer as a card item. `RecordAnyTime` / `RecordAnyChannel` have no BaseItemDto
/// field: "any time" drops the start date and "any channel" the channel, which is what the card
/// lines key on (LIB-182: "Anytime", "All channels").
pub fn series_timer_item(t: &jellyfin_api::models::SeriesTimerInfoDto) -> BaseItemDto {
    let mut item: BaseItemDto = serde_json::to_value(t).ok().and_then(|v| serde_json::from_value(v).ok()).unwrap_or_default();
    if t.record_any_time == Some(true) {
        item.start_date = None;
    }
    if t.record_any_channel == Some(true) {
        item.channel_id = None;
        item.channel_name = None;
    } else if item.channel_id.is_none() {
        item.channel_id = Some(String::new());
    }
    item
}

#[cfg(test)]
mod tests {
    use super::*;
    use jellyfin_api::models::UserItemDataDto;

    fn item(k: K) -> BaseItemDto {
        BaseItemDto { r#type: Some(k), id: Some("abc".into()), name: Some("Pilot".into()), ..Default::default() }
    }
    fn admin_policy() -> UserPolicy {
        UserPolicy { is_administrator: Some(true), ..Default::default() }
    }
    fn special(n: &str) -> String {
        format!("Special - {n}")
    }

    #[test]
    fn display_names() {
        let mut e = item(K::Episode);
        e.index_number = Some(3);
        e.parent_index_number = Some(1);
        assert_eq!(display_name(&e, true, true, &special), "S1:E3 - Pilot");
        e.index_number_end = Some(4);
        assert_eq!(display_name(&e, true, false, &special), "3-4. Pilot");
        e.parent_index_number = Some(0);
        assert_eq!(display_name(&e, true, true, &special), "Special - Pilot");
        let mut c = item(K::TvChannel);
        c.channel_number = Some("5.1".into());
        assert_eq!(display_name(&c, true, true, &special), "5.1 Pilot");
    }

    #[test]
    fn permissions() {
        let p = admin_policy();
        let mut movie = item(K::Movie);
        movie.media_type = Some(MediaType::Video);
        assert!(can_edit(&movie, Some(&p)) && can_identify(&movie, Some(&p)) && can_edit_subtitles(&movie, Some(&p)));
        assert!(!can_edit(&movie, None));
        let mut rec = item(K::Recording);
        rec.status = Some("InProgress".into());
        assert!(!can_edit(&rec, Some(&p)) && !supports_adding_to_playlist(&rec));
        let mut local = movie.clone();
        local.id = Some("local:1".into());
        assert!(!can_edit(&local, Some(&p)));
        assert!(supports_adding_to_collection(&movie) && !supports_adding_to_collection(&item(K::Audio)));
    }

    #[test]
    fn played_rules_and_badges() {
        let mut ep = item(K::Episode);
        ep.media_type = Some(MediaType::Video);
        ep.user_data = Some(UserItemDataDto { played: Some(true), played_percentage: Some(30.0), ..Default::default() });
        assert!(show_played_indicator(&ep));
        assert_eq!(resume_progress(&ep), Some(0.3));
        let mut series = item(K::Series);
        series.user_data = Some(UserItemDataDto { unplayed_item_count: Some(150), ..Default::default() });
        assert_eq!(unplayed_badge(&series), "99+");
        assert!(!show_played_indicator(&series));
        let mut song = item(K::Audio);
        song.media_type = Some(MediaType::Audio);
        assert!(!can_mark_played(&song));
    }

    #[test]
    fn program_playability_and_progress() {
        let now = chrono::DateTime::parse_from_rfc3339("2026-01-01T12:30:00Z").unwrap().with_timezone(&chrono::Utc);
        let mut p = item(K::Program);
        p.start_date = Some("2026-01-01T12:00:00.0000000Z".into());
        p.end_date = Some("2026-01-01T13:00:00.0000000Z".into());
        assert!(can_play(&p, now));
        assert_eq!(time_progress(&p, now), Some(0.5));
        let mut v = item(K::Episode);
        v.location_type = Some(LocationType::Virtual);
        v.premiere_date = Some("2027-01-01T00:00:00Z".into());
        assert!(!can_play(&v, now));
        assert_eq!(missing_indicator(&v, now), Some("Unaired"));
    }

    #[test]
    fn track_sorting() {
        let t = |i, ext, forced, def| MediaStream {
            index: Some(i),
            is_external: Some(ext),
            is_forced: Some(forced),
            is_default: Some(def),
            ..Default::default()
        };
        let mut v = vec![t(5, true, false, false), t(3, false, false, false), t(4, false, false, true), t(2, false, true, false)];
        sort_tracks(&mut v);
        assert_eq!(v.iter().map(|s| s.index.unwrap()).collect::<Vec<_>>(), vec![2, 4, 3, 5]);
    }
}
