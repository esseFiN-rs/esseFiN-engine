//! Live updates of items containers (LIB-195…LIB-197, LIB-206, LIB-207, LIB-164): parsing of
//! the websocket payloads and the refresh rules.

use jellyfin_api::models::{BaseItemDto, UserItemDataDto};
use serde_json::Value;

/// One entry of `UserDataChanged.UserDataList`.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct UserDataChange {
    pub item_id: String,
    pub played: Option<bool>,
    pub played_percentage: Option<f64>,
    pub playback_position_ticks: Option<i64>,
    pub unplayed_item_count: Option<i32>,
    pub is_favorite: Option<bool>,
}

fn s(v: &Value, k: &str) -> Option<String> {
    v.get(k).and_then(|x| x.as_str().map(str::to_string))
}

fn list(v: &Value, k: &str) -> Vec<String> {
    v.get(k).and_then(Value::as_array).map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_string)).collect()).unwrap_or_default()
}

/// Parse `UserDataChanged` (returns the user id and the changes).
pub fn parse_user_data(v: &Value) -> (Option<String>, Vec<UserDataChange>) {
    let changes = v
        .get("UserDataList")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(|e| {
                    Some(UserDataChange {
                        item_id: s(e, "ItemId")?,
                        played: e.get("Played").and_then(Value::as_bool),
                        played_percentage: e.get("PlayedPercentage").and_then(Value::as_f64),
                        playback_position_ticks: e.get("PlaybackPositionTicks").and_then(Value::as_i64),
                        unplayed_item_count: e.get("UnplayedItemCount").and_then(Value::as_i64).map(|n| n as i32),
                        is_favorite: e.get("IsFavorite").and_then(Value::as_bool),
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    (s(v, "UserId"), changes)
}

/// Apply a change to an item's user data (LIB-196). Series/BoxSet/Season drop a zero unplayed
/// count; ids are compared case-insensitively without dashes.
pub fn apply_user_data(item: &mut BaseItemDto, c: &UserDataChange) -> bool {
    if !same_id(item.id.as_deref(), Some(&c.item_id)) {
        return false;
    }
    let ud = item.user_data.get_or_insert_with(UserItemDataDto::default);
    ud.played = c.played.or(ud.played);
    ud.played_percentage = c.played_percentage.or(if c.played.is_some() { None } else { ud.played_percentage });
    ud.playback_position_ticks = c.playback_position_ticks.or(ud.playback_position_ticks);
    ud.is_favorite = c.is_favorite.or(ud.is_favorite);
    ud.unplayed_item_count = c.unplayed_item_count.or(ud.unplayed_item_count);
    true
}

/// Normalised id equality (`N` and `D` GUID formats).
pub fn same_id(a: Option<&str>, b: Option<&str>) -> bool {
    match (a, b) {
        (Some(a), Some(b)) => {
            let n = |x: &str| x.replace('-', "").to_ascii_lowercase();
            n(a) == n(b)
        }
        _ => false,
    }
}

/// `LibraryChanged` payload.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct LibraryChange {
    pub items_added: Vec<String>,
    pub items_removed: Vec<String>,
    pub folders_added_to: Vec<String>,
    pub folders_removed_from: Vec<String>,
    pub collection_folders: Vec<String>,
}

pub fn parse_library_changed(v: &Value) -> LibraryChange {
    LibraryChange {
        items_added: list(v, "ItemsAdded"),
        items_removed: list(v, "ItemsRemoved"),
        folders_added_to: list(v, "FoldersAddedTo"),
        folders_removed_from: list(v, "FoldersRemovedFrom"),
        collection_folders: list(v, "CollectionFolders"),
    }
}

/// LIB-206: refresh only on added/removed items, and (no parent, or the parent is among the
/// affected folders).
pub fn library_change_affects(c: &LibraryChange, parent_id: Option<&str>) -> bool {
    if c.items_added.is_empty() && c.items_removed.is_empty() {
        return false;
    }
    let Some(p) = parent_id.filter(|p| !p.is_empty()) else { return true };
    c.folders_added_to
        .iter()
        .chain(&c.folders_removed_from)
        .chain(&c.collection_folders)
        .any(|f| same_id(Some(f), Some(p)))
}

/// Refresh debounce of LibraryChanged (LIB-206).
pub const LIBRARY_REFRESH_DEBOUNCE_MS: u64 = 10_000;
/// Programs list auto refresh (LIB-164).
pub const PROGRAMS_REFRESH_MS: u64 = 300_000;

/// `RefreshProgress` (LIB-195): (item id, percent). The ring shows for 0 < p < 100.
pub fn parse_refresh_progress(v: &Value) -> Option<(String, f64)> {
    let id = s(v, "ItemId")?;
    let p = match v.get("Progress")? {
        Value::String(x) => x.parse().ok()?,
        x => x.as_f64()?,
    };
    Some((id, p))
}

pub fn refresh_ring_visible(p: f64) -> bool {
    p > 0.0 && p < 100.0
}

/// Timer events (LIB-197): (program id, timer id) for created; timer id for cancelled.
pub fn parse_timer_created(v: &Value) -> Option<(String, String)> {
    Some((s(v, "ProgramId")?, s(v, "Id")?))
}

pub fn parse_timer_id(v: &Value) -> Option<String> {
    s(v, "Id")
}

/// What a container monitors (`data-monitor`, LIB-207).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Monitor {
    VideoPlayback,
    AudioPlayback,
    MarkFavorite,
    MarkPlayed,
    Timers,
    SeriesTimers,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn user_data_parse_and_apply() {
        let v = json!({"UserId": "u1", "UserDataList": [{"ItemId": "ABC-1", "Played": true, "IsFavorite": false, "UnplayedItemCount": 0}]});
        let (uid, changes) = parse_user_data(&v);
        assert_eq!(uid.as_deref(), Some("u1"));
        let mut item = BaseItemDto { id: Some("abc1".into()), ..Default::default() };
        assert!(apply_user_data(&mut item, &changes[0]));
        let ud = item.user_data.unwrap();
        assert_eq!((ud.played, ud.is_favorite, ud.unplayed_item_count), (Some(true), Some(false), Some(0)));
        let mut other = BaseItemDto { id: Some("zzz".into()), ..Default::default() };
        assert!(!apply_user_data(&mut other, &changes[0]));
    }

    #[test]
    fn library_changed_rules() {
        let c = parse_library_changed(&json!({"ItemsAdded": ["i"], "FoldersAddedTo": ["F1"], "CollectionFolders": ["lib"]}));
        assert!(library_change_affects(&c, None));
        assert!(library_change_affects(&c, Some("lib")));
        assert!(library_change_affects(&c, Some("f1")));
        assert!(!library_change_affects(&c, Some("other")));
        let none = parse_library_changed(&json!({"ItemsUpdated": ["i"]}));
        assert!(!library_change_affects(&none, None));
    }

    #[test]
    fn progress_and_timers() {
        assert_eq!(parse_refresh_progress(&json!({"ItemId": "x", "Progress": "42.5"})), Some(("x".into(), 42.5)));
        assert!(refresh_ring_visible(42.5) && !refresh_ring_visible(100.0) && !refresh_ring_visible(0.0));
        assert_eq!(parse_timer_created(&json!({"Id": "t", "ProgramId": "p"})), Some(("p".into(), "t".into())));
    }
}
