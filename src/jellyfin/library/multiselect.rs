//! Several items at once (LIB-210…LIB-212): what is selected and what can be done with it.

use std::collections::BTreeSet;

use jellyfin_api::models::UserPolicy;

/// Selection state of one items container.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Selection {
    active: bool,
    /// Selected indices into the container's items.
    selected: BTreeSet<usize>,
}

impl Selection {
    pub fn active(&self) -> bool {
        self.active
    }

    pub fn count(&self) -> usize {
        self.selected.len()
    }

    pub fn is_selected(&self, i: usize) -> bool {
        self.selected.contains(&i)
    }

    pub fn indices(&self) -> Vec<usize> {
        self.selected.iter().copied().collect()
    }

    /// Enter selection mode with the long-pressed card checked.
    pub fn start(&mut self, index: usize) {
        self.active = true;
        self.selected.clear();
        self.selected.insert(index);
    }

    /// Click in selection mode toggles; deselecting the last item exits (LIB-211). Returns
    /// whether the mode is still active.
    pub fn toggle(&mut self, index: usize) -> bool {
        if !self.active {
            return false;
        }
        if !self.selected.remove(&index) {
            self.selected.insert(index);
        }
        if self.selected.is_empty() {
            self.active = false;
        }
        self.active
    }

    /// "Select All" checks every visible card.
    pub fn select_all(&mut self, count: usize) {
        self.active = true;
        self.selected = (0..count).collect();
    }

    /// Exit (✕, page hide, filters applied, after an action).
    pub fn stop(&mut self) {
        self.active = false;
        self.selected.clear();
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
    fn selection_lifecycle() {
        let mut s = Selection::default();
        assert!(!s.toggle(1));
        s.start(3);
        assert!(s.active() && s.is_selected(3));
        assert!(s.toggle(4));
        assert_eq!(s.count(), 2);
        assert!(s.toggle(3));
        assert!(!s.toggle(4), "deselecting the last exits");
        s.select_all(5);
        assert_eq!(s.indices(), vec![0, 1, 2, 3, 4]);
        s.stop();
        assert!(!s.active() && s.count() == 0);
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
