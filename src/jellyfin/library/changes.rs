//! What a message of the server changes about items that were read before: marks and positions
//! (LIB-196), recordings that are planned (LIB-197).

use std::collections::{HashMap, VecDeque};
use std::sync::Arc;

use jellyfin_api::models::BaseItemDto;
use serde_json::Value;

use crate::jellyfin::events::{self, UserDataChange, same_id};
use crate::jellyfin::rows::ItemRow;
use crate::jellyfin::session::Session;

pub(crate) enum Change {
    /// By id: a message can name thousands of items, and be about a list of thousands.
    UserData(HashMap<String, Vec<UserDataChange>>),
    Planned { program: String, timer: String },
    Cancelled { timer: String },
}

fn plain(id: &str) -> String {
    id.replace('-', "").to_ascii_lowercase()
}

impl Change {
    /// None: it is about nothing of this user's items.
    pub fn of(message: &Value, user_id: &str) -> Option<Change> {
        let data = &message["Data"];
        match message["MessageType"].as_str()? {
            "UserDataChanged" => {
                let (whose, changes) = events::parse_user_data(data);
                let mut by_id: HashMap<String, Vec<UserDataChange>> = HashMap::new();
                changes.into_iter().for_each(|c| by_id.entry(plain(&c.item_id)).or_default().push(c));
                (same_id(whose.as_deref(), Some(user_id)) && !by_id.is_empty()).then_some(Change::UserData(by_id))
            }
            "TimerCreated" => events::parse_timer_created(data).map(|(program, timer)| Change::Planned { program, timer }),
            "TimerCancelled" | "SeriesTimerCancelled" => events::parse_timer_id(data).map(|timer| Change::Cancelled { timer }),
            _ => None,
        }
    }

    /// Something was made a favourite, or is none any more.
    pub fn favorites(&self) -> bool {
        matches!(self, Change::UserData(by_id) if by_id.values().flatten().any(|c| c.is_favorite.is_some()))
    }

    pub fn is_user_data(&self) -> bool {
        matches!(self, Change::UserData(_))
    }

    pub fn touches(&self, item: &BaseItemDto) -> bool {
        match self {
            Change::UserData(by_id) => item.id.as_deref().is_some_and(|id| by_id.contains_key(&plain(id))),
            Change::Planned { program, .. } => same_id(item.id.as_deref(), Some(program)),
            Change::Cancelled { timer } => {
                same_id(item.timer_id.as_deref(), Some(timer)) || same_id(item.series_timer_id.as_deref(), Some(timer))
            }
        }
    }

    pub fn apply(&self, item: &mut BaseItemDto) {
        if !self.touches(item) {
            return;
        }
        match self {
            Change::UserData(by_id) => {
                for c in item.id.as_deref().and_then(|id| by_id.get(&plain(id))).into_iter().flatten() {
                    events::apply_user_data(item, c);
                }
            }
            Change::Planned { timer, .. } => item.timer_id = Some(timer.clone()),
            Change::Cancelled { .. } => (item.timer_id, item.series_timer_id) = (None, None),
        }
    }

    /// True: a row has such an item.
    pub fn apply_to_rows(&self, rows: &mut Arc<Vec<ItemRow>>) -> bool {
        let found = rows.iter().any(|r| r.items.iter().any(|i| self.touches(i)));
        if found {
            for row in Arc::make_mut(rows).iter_mut().filter(|r| r.items.iter().any(|i| self.touches(i))) {
                Arc::make_mut(&mut row.items).iter_mut().for_each(|i| self.apply(i));
            }
        }
        found
    }
}

/// As many changes are remembered for answers under way.
const LATELY: usize = 256;

/// What was told lately. An answer that is on its way does not have it yet.
#[derive(Default)]
pub(crate) struct Told {
    last: u64,
    changes: VecDeque<(u64, Arc<Change>)>,
}

/// When something was asked for.
#[derive(Clone)]
pub(crate) struct Since {
    change: u64,
    /// Marks that were on their way to the server.
    under_way: Option<Arc<Change>>,
}

impl Told {
    pub fn tell(&mut self, change: Arc<Change>) {
        self.last += 1;
        self.changes.push_back((self.last, change));
        if self.changes.len() > LATELY {
            self.changes.pop_front();
        }
    }

    pub fn now(&self, session: &Session) -> Since {
        let under_way = session.marks.under_way().and_then(|m| Change::of(&m, &session.user_id()));
        Since { change: self.last, under_way: under_way.map(Arc::new) }
    }

    /// What changed while the server answered belongs on the answer.
    pub fn fresh(&self, session: &Session, items: &mut [BaseItemDto], since: &Since) {
        let told = self.changes.iter().filter(|(n, _)| *n > since.change).map(|(_, change)| change);
        for change in since.under_way.iter().chain(told) {
            items.iter_mut().for_each(|item| change.apply(item));
        }
        session.marks.overlay(items);
    }

    pub fn fresh_rows(&self, session: &Session, rows: &mut [ItemRow], since: &Since) {
        rows.iter_mut().for_each(|r| self.fresh(session, Arc::make_mut(&mut r.items).as_mut_slice(), since));
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn message(kind: &str, data: Value) -> Value {
        json!({ "MessageType": kind, "Data": data })
    }

    #[test]
    fn marks_find_their_item_however_its_id_is_written() {
        let m = message("UserDataChanged", json!({ "UserId": "U-1", "UserDataList": [{ "ItemId": "AB-CD", "IsFavorite": true }] }));
        let change = Change::of(&m, "u1").unwrap();
        assert!(change.favorites());
        let (mut a, mut b) = (BaseItemDto { id: Some("abcd".into()), ..Default::default() }, BaseItemDto { id: Some("x".into()), ..Default::default() });
        change.apply(&mut a);
        change.apply(&mut b);
        assert_eq!(a.user_data.unwrap().is_favorite, Some(true));
        assert!(b.user_data.is_none());
        assert!(Change::of(&m, "someone").is_none());
        assert!(Change::of(&message("LibraryChanged", json!({})), "u1").is_none());
    }

    #[test]
    fn recordings_come_and_go() {
        let mut show = BaseItemDto { id: Some("p".into()), ..Default::default() };
        let planned = Change::of(&message("TimerCreated", json!({ "ProgramId": "p", "Id": "t" })), "u").unwrap();
        planned.apply(&mut show);
        assert_eq!(show.timer_id.as_deref(), Some("t"));
        Change::of(&message("TimerCancelled", json!({ "Id": "other" })), "u").unwrap().apply(&mut show);
        assert!(show.timer_id.is_some());
        Change::of(&message("TimerCancelled", json!({ "Id": "t" })), "u").unwrap().apply(&mut show);
        assert!(show.timer_id.is_none());
    }

    #[test]
    fn only_rows_with_the_item_are_copied() {
        let row = |id: &str| ItemRow {
            id: id.into(),
            title: Default::default(),
            link: None,
            items: Arc::new(vec![BaseItemDto { id: Some(id.into()), ..Default::default() }]),
            card: Default::default(),
            click: Default::default(),
        };
        let mut rows = Arc::new(vec![row("a"), row("b")]);
        let before = rows.clone();
        let change = |id: &str| Change::of(&message("UserDataChanged", json!({ "UserId": "u", "UserDataList": [{ "ItemId": id, "Played": true }] })), "u").unwrap();
        assert!(!change("c").apply_to_rows(&mut rows) && Arc::ptr_eq(&rows, &before));
        assert!(change("b").apply_to_rows(&mut rows));
        assert!(before[1].items[0].user_data.is_none() && rows[1].items[0].user_data.is_some());
        assert!(Arc::ptr_eq(&before[0].items, &rows[0].items));
    }
}
