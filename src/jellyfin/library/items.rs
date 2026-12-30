//! A list that is longer than what was read of it.

use std::ops::Range;
use std::sync::Arc;

use jellyfin_api::models::BaseItemDto;

use super::changes::Change;

/// Items are read in pieces of this many.
pub const PIECE: usize = 100;

/// The items of a list as far as they were read. Cheap to clone: the pieces are shared.
#[derive(Clone, Debug, Default)]
pub struct Items {
    len: usize,
    pieces: Arc<Vec<Option<Arc<Vec<BaseItemDto>>>>>,
}

impl Items {
    /// How many there are, read or not.
    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// None: not there, or not read yet.
    pub fn get(&self, i: usize) -> Option<&BaseItemDto> {
        self.pieces.get(i / PIECE)?.as_ref()?.get(i % PIECE)
    }

    /// What was read, with its place.
    pub fn iter(&self) -> impl Iterator<Item = (usize, &BaseItemDto)> {
        let read = self.pieces.iter().enumerate().filter_map(|(n, piece)| Some((n, piece.as_ref()?)));
        read.flat_map(|(n, piece)| piece.iter().enumerate().map(move |(i, item)| (n * PIECE + i, item)))
    }

    /// The first piece: it decides the shape of the cards.
    pub fn head(&self) -> &[BaseItemDto] {
        self.pieces.first().and_then(|p| p.as_ref()).map_or(&[], |p| p.as_slice())
    }

    /// Whether all of it was read.
    pub fn all_read(&self) -> bool {
        self.pieces.iter().all(Option::is_some)
    }

    pub(super) fn has(&self, piece: usize) -> bool {
        self.pieces.get(piece).is_some_and(Option::is_some)
    }

    /// The pieces that `range` needs, read or not.
    pub(super) fn pieces(&self, range: Range<usize>) -> Range<usize> {
        let end = range.end.min(self.len);
        if range.start >= end { 0..0 } else { range.start / PIECE..end.div_ceil(PIECE) }
    }

    /// Takes in piece `n` of a list with `total` items. The list may have become longer or
    /// shorter since the other pieces were read.
    pub(super) fn put(&mut self, n: usize, items: Vec<BaseItemDto>, total: usize) {
        let pieces = Arc::make_mut(&mut self.pieces);
        self.len = total;
        pieces.resize(total.div_ceil(PIECE), None);
        if let Some(place) = pieces.get_mut(n) {
            *place = Some(Arc::new(items));
        }
    }

    /// A list that was read in one go.
    pub(super) fn of(all: Vec<BaseItemDto>) -> Self {
        let len = all.len();
        let pieces = all.chunks(PIECE).map(|p| Some(Arc::new(p.to_vec()))).collect();
        Self { len, pieces: Arc::new(pieces) }
    }

    /// True: something is different now. Only the pieces with such an item are copied.
    pub(super) fn apply(&mut self, change: &Change) -> bool {
        let touched = |p: &Option<Arc<Vec<BaseItemDto>>>| p.as_ref().is_some_and(|p| p.iter().any(|i| change.touches(i)));
        let found = self.pieces.iter().any(touched);
        if found {
            for piece in Arc::make_mut(&mut self.pieces).iter_mut().filter(|p| touched(p)).flatten() {
                Arc::make_mut(piece).iter_mut().for_each(|i| change.apply(i));
            }
        }
        found
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn some(range: Range<usize>) -> Vec<BaseItemDto> {
        range.map(|n| BaseItemDto { id: Some(n.to_string()), ..Default::default() }).collect()
    }

    #[test]
    fn a_list_is_known_in_pieces() {
        let mut items = Items::default();
        assert!(items.pieces(0..50).is_empty(), "nothing is known of the list yet");
        items.put(0, some(0..100), 1234);
        assert_eq!((items.len(), items.all_read()), (1234, false));
        assert_eq!((items.pieces(0..100), items.pieces(90..210), items.pieces(1200..9999)), (0..1, 0..3, 12..13));
        assert!(items.pieces(2000..2100).is_empty());
        assert!(items.has(0) && !items.has(1) && !items.has(99));
        items.put(12, some(1200..1234), 1234);
        assert_eq!(items.get(1233).unwrap().id.as_deref(), Some("1233"));
        assert!(items.get(1234).is_none() && items.get(500).is_none());
        assert_eq!(items.iter().count(), 134);
        assert_eq!(items.iter().last().unwrap().0, 1233);
    }

    #[test]
    fn a_list_can_become_shorter() {
        let mut items = Items::default();
        items.put(0, some(0..100), 250);
        items.put(2, some(200..250), 250);
        items.put(0, some(0..100), 120);
        assert_eq!(items.len(), 120);
        assert!(items.get(210).is_none());
        assert!(!items.has(1) && !items.has(2));
    }

    #[test]
    fn marks_touch_only_their_piece() {
        let mut items = Items::of(some(0..250));
        assert!(items.all_read());
        let before = items.clone();
        let change = |id: &str| {
            let data = json!({ "UserId": "u", "UserDataList": [{ "ItemId": id, "Played": true }] });
            Change::of(&json!({ "MessageType": "UserDataChanged", "Data": data }), "u").unwrap()
        };
        assert!(items.apply(&change("120")));
        assert_eq!(items.get(120).unwrap().user_data.as_ref().unwrap().played, Some(true));
        assert!(before.get(120).unwrap().user_data.is_none(), "a snapshot stays as it was");
        assert!(Arc::ptr_eq(before.pieces[0].as_ref().unwrap(), items.pieces[0].as_ref().unwrap()));
        assert!(!items.apply(&change("999")));
    }
}
