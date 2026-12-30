//! Several items at once (LIB-210…LIB-212): what is selected and what can be done with it.

use std::collections::HashSet;

use jellyfin_api::models::UserPolicy;

/// What is selected, by id: a list that is read again keeps its selection, whatever moved.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Selection {
    active: bool,
    ids: HashSet<String>,
}

impl Selection {
    pub fn active(&self) -> bool {
        self.active
    }

    pub fn count(&self) -> usize {
        self.ids.len()
    }

    pub fn is_selected(&self, id: &str) -> bool {
        self.ids.contains(id)
    }

    /// In no order.
    pub fn ids(&self) -> impl Iterator<Item = &str> {
        self.ids.iter().map(String::as_str)
    }

    /// Starts with this item, or adds it, or takes it out; without the last one it ends (LIB-211).
    pub fn toggle(&mut self, id: &str) {
        if !self.ids.remove(id) {
            self.ids.insert(id.to_owned());
        }
        self.active = !self.ids.is_empty();
    }

    pub fn select_all(&mut self, ids: impl IntoIterator<Item = String>) {
        self.ids.extend(ids);
        self.active = !self.ids.is_empty();
    }

    /// These items are gone.
    pub fn forget(&mut self, gone: &[String]) {
        if self.active {
            gone.iter().for_each(|id| _ = self.ids.remove(id));
            self.active = !self.ids.is_empty();
        }
    }

    /// The end: by ✕, with another tab or other filters, after an action.
    pub fn stop(&mut self) {
        *self = Self::default();
    }
}

/// Options-sheet entries (LIB-212), in web order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BulkAction {
    SelectAll,
    Delete,
    MarkPlayed,
    MarkUnplayed,
}

impl BulkAction {
    pub fn id(self) -> &'static str {
        match self {
            BulkAction::SelectAll => "selectall",
            BulkAction::Delete => "delete",
            BulkAction::MarkPlayed => "markplayed",
            BulkAction::MarkUnplayed => "markunplayed",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            BulkAction::SelectAll => "SelectAll",
            BulkAction::Delete => "Delete",
            BulkAction::MarkPlayed => "MarkPlayed",
            BulkAction::MarkUnplayed => "MarkUnplayed",
        }
    }

    pub fn icon(self) -> &'static str {
        match self {
            BulkAction::SelectAll => "select_all",
            BulkAction::Delete => "delete",
            BulkAction::MarkPlayed => "check_box",
            BulkAction::MarkUnplayed => "check_box_outline_blank",
        }
    }

    pub fn from_id(id: &str) -> Option<BulkAction> {
        [
            BulkAction::SelectAll,
            BulkAction::Delete,
            BulkAction::MarkPlayed,
            BulkAction::MarkUnplayed,
        ]
        .into_iter()
        .find(|a| a.id() == id)
    }
}

/// What can be done with the selection (LIB-212). Adding to a playlist or collection, downloads,
/// versions and metadata come with their stages.
pub fn bulk_actions(policy: Option<&UserPolicy>) -> Vec<BulkAction> {
    let mut v = vec![BulkAction::SelectAll];
    if policy.and_then(|p| p.enable_content_deletion).unwrap_or(false) {
        v.push(BulkAction::Delete);
    }
    v.extend([BulkAction::MarkPlayed, BulkAction::MarkUnplayed]);
    v
}

/// Delete dialog keys for n items (`HeaderDeleteItem(s)`, `ConfirmDeleteItem(s)`).
pub fn delete_keys(n: usize) -> (&'static str, &'static str) {
    if n > 1 { ("HeaderDeleteItems", "ConfirmDeleteItems") } else { ("HeaderDeleteItem", "ConfirmDeleteItem") }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn from_the_first_to_the_last() {
        let mut s = Selection::default();
        s.toggle("a");
        assert!(s.active() && s.is_selected("a"));
        s.toggle("b");
        assert_eq!(s.count(), 2);
        s.toggle("a");
        assert!(s.active() && !s.is_selected("a"));
        s.toggle("b");
        assert!(!s.active(), "without the last one it ends");
        s.select_all(["a".into(), "b".into(), "c".into()]);
        s.forget(&["b".into()]);
        assert_eq!((s.active(), s.count()), (true, 2));
        s.stop();
        assert!(!s.active() && s.count() == 0);
        s.select_all([]);
        assert!(!s.active(), "there is nothing to select");
    }

    #[test]
    fn options_follow_policy() {
        assert_eq!(bulk_actions(Some(&UserPolicy::default())), vec![BulkAction::SelectAll, BulkAction::MarkPlayed, BulkAction::MarkUnplayed]);
        let may = UserPolicy { enable_content_deletion: Some(true), ..Default::default() };
        assert!(bulk_actions(Some(&may)).contains(&BulkAction::Delete));
        assert_eq!(BulkAction::from_id("markplayed"), Some(BulkAction::MarkPlayed));
        assert_eq!(delete_keys(2), ("HeaderDeleteItems", "ConfirmDeleteItems"));
    }
}
