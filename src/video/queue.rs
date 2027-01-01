//! Play queue (PLAY-072…PLAY-081): items with stable playlist item ids, repeat and shuffle.

use jellyfin_api::models::BaseItemDto;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum RepeatMode {
    #[default]
    RepeatNone,
    RepeatAll,
    RepeatOne,
}

impl RepeatMode {
    pub fn as_str(self) -> &'static str {
        match self {
            RepeatMode::RepeatNone => "RepeatNone",
            RepeatMode::RepeatAll => "RepeatAll",
            RepeatMode::RepeatOne => "RepeatOne",
        }
    }
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "RepeatNone" => Some(RepeatMode::RepeatNone),
            "RepeatAll" => Some(RepeatMode::RepeatAll),
            "RepeatOne" => Some(RepeatMode::RepeatOne),
            _ => None,
        }
    }
    /// UI toggle order: RepeatAll → RepeatOne → RepeatNone → RepeatAll (PLAY-081).
    pub fn toggled(self) -> Self {
        match self {
            RepeatMode::RepeatAll => RepeatMode::RepeatOne,
            RepeatMode::RepeatOne => RepeatMode::RepeatNone,
            RepeatMode::RepeatNone => RepeatMode::RepeatAll,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ShuffleMode {
    #[default]
    Sorted,
    Shuffle,
}

#[derive(Debug, Clone, PartialEq)]
pub struct QueueItem {
    pub playlist_item_id: String,
    pub item: BaseItemDto,
}

#[derive(Debug, Default)]
pub struct PlayQueue {
    items: Vec<QueueItem>,
    sorted: Vec<QueueItem>,
    current: Option<String>,
    pub repeat: RepeatMode,
    shuffle: ShuffleMode,
    counter: u64,
    rng: u64,
    /// The entry that plays without the server being told, and the seconds played of it.
    quiet: Option<(String, f64)>,
}

impl PlayQueue {
    pub fn new() -> Self {
        let seed = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos() as u64).unwrap_or(1);
        PlayQueue { rng: seed | 1, ..Default::default() }
    }

    #[cfg(test)]
    fn with_seed(seed: u64) -> Self {
        PlayQueue { rng: seed | 1, ..Default::default() }
    }

    fn wrap(&mut self, item: BaseItemDto) -> QueueItem {
        self.counter += 1;
        QueueItem { playlist_item_id: format!("playlistItem{}", self.counter), item }
    }

    /// Replace the queue (repeat resets to RepeatNone, PLAY-072).
    pub fn set(&mut self, items: Vec<BaseItemDto>, start_index: usize) {
        let wrapped: Vec<QueueItem> = items.into_iter().map(|i| self.wrap(i)).collect();
        self.current = wrapped.get(start_index).or(wrapped.first()).map(|q| q.playlist_item_id.clone());
        self.sorted = wrapped.clone();
        self.items = wrapped;
        self.repeat = RepeatMode::RepeatNone;
        self.shuffle = ShuffleMode::Sorted;
        self.quiet = None;
    }

    /// The current entry is only looked at ("Play from here"). It belongs to the entry: a changed
    /// track, a second try and a reset keep it, the next entry does not have it.
    pub fn set_quiet(&mut self) {
        self.quiet = self.current.clone().map(|id| (id, 0.0));
    }

    pub fn is_quiet(&self) -> bool {
        self.quiet.as_ref().is_some_and(|(id, _)| Some(id) == self.current.as_ref())
    }

    /// `secs` more were played of the current entry. True once, when that was enough to be watching.
    pub fn play_quietly(&mut self, secs: f64) -> bool {
        let current = self.current.as_ref();
        let Some((_, played)) = self.quiet.as_mut().filter(|(id, _)| Some(id) == current) else { return false };
        *played += secs.max(0.0);
        let over = *played >= super::QUIET_SECS;
        if over {
            self.quiet = None;
        }
        over
    }

    /// Change the items in place, whatever order they are in. True when `f` changed one.
    pub fn update(&mut self, f: impl Fn(&mut BaseItemDto) -> bool) -> bool {
        let mut any = false;
        for q in self.items.iter_mut().chain(&mut self.sorted) {
            any |= f(&mut q.item);
        }
        any
    }

    pub fn items(&self) -> &[QueueItem] {
        &self.items
    }
    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }
    pub fn shuffle_mode(&self) -> ShuffleMode {
        self.shuffle
    }
    pub fn current_id(&self) -> Option<&str> {
        self.current.as_deref()
    }
    pub fn current_index(&self) -> Option<usize> {
        let c = self.current.as_deref()?;
        self.items.iter().position(|q| q.playlist_item_id == c)
    }
    pub fn current(&self) -> Option<&QueueItem> {
        self.current_index().map(|i| &self.items[i])
    }
    pub fn set_current(&mut self, playlist_item_id: &str) -> bool {
        if self.items.iter().any(|q| q.playlist_item_id == playlist_item_id) {
            self.current = Some(playlist_item_id.to_string());
            true
        } else {
            false
        }
    }

    /// Index of the item after the current one per repeat rules (PLAY-074).
    pub fn next_index(&self) -> Option<usize> {
        let i = self.current_index()?;
        match self.repeat {
            RepeatMode::RepeatOne => Some(i),
            RepeatMode::RepeatAll => Some((i + 1) % self.items.len()),
            RepeatMode::RepeatNone => (i + 1 < self.items.len()).then_some(i + 1),
        }
    }

    pub fn previous_index(&self) -> Option<usize> {
        let i = self.current_index()?;
        (i > 0).then(|| i - 1)
    }

    /// Append items (PlayLast / "Add to queue").
    pub fn append(&mut self, items: Vec<BaseItemDto>) -> Vec<String> {
        let wrapped: Vec<QueueItem> = items.into_iter().map(|i| self.wrap(i)).collect();
        let ids = wrapped.iter().map(|q| q.playlist_item_id.clone()).collect();
        self.sorted.extend(wrapped.iter().cloned());
        self.items.extend(wrapped);
        if self.current.is_none() {
            self.current = self.items.first().map(|q| q.playlist_item_id.clone());
        }
        ids
    }

    /// Insert items right after the current one (PlayNext / "Play next").
    pub fn insert_next(&mut self, items: Vec<BaseItemDto>) -> Vec<String> {
        let wrapped: Vec<QueueItem> = items.into_iter().map(|i| self.wrap(i)).collect();
        let ids = wrapped.iter().map(|q| q.playlist_item_id.clone()).collect();
        let at = self.current_index().map(|i| i + 1).unwrap_or(self.items.len());
        let sorted_at = self
            .current
            .as_deref()
            .and_then(|c| self.sorted.iter().position(|q| q.playlist_item_id == c))
            .map(|i| i + 1)
            .unwrap_or(self.sorted.len());
        for (n, q) in wrapped.into_iter().enumerate() {
            self.sorted.insert(sorted_at + n, q.clone());
            self.items.insert(at + n, q);
        }
        if self.current.is_none() {
            self.current = self.items.first().map(|q| q.playlist_item_id.clone());
        }
        ids
    }

    /// Items that came later than what they stand around: `before` in front of everything, `after`
    /// behind the entry `last` and what was put `next` meanwhile. False: `last` is gone.
    pub fn put_around(&mut self, last: &str, next: &[String], before: Vec<BaseItemDto>, after: Vec<BaseItemDto>) -> bool {
        let place = |id: &str| self.sorted.iter().position(|q| q.playlist_item_id == id);
        let Some(last) = place(last) else { return false };
        let at = next.iter().filter_map(|id| place(id)).fold(last, usize::max);
        let [before, after] = [before, after].map(|v| v.into_iter().map(|i| self.wrap(i)).collect::<Vec<_>>());
        self.sorted.splice(at + 1..at + 1, after);
        self.sorted.splice(..0, before);
        let mode = std::mem::take(&mut self.shuffle);
        self.items = self.sorted.clone();
        self.set_shuffle(mode);
        true
    }

    /// Items that play before the current one, beginning now. The entry of the one that waits.
    pub fn put_first(&mut self, items: Vec<BaseItemDto>) -> Option<String> {
        let waits = self.current_id()?.to_owned();
        let items: Vec<_> = items.into_iter().map(|i| self.wrap(i)).collect();
        let first = items.first()?.playlist_item_id.clone();
        for list in [&mut self.items, &mut self.sorted] {
            let at = list.iter().position(|q| q.playlist_item_id == waits)?;
            list.splice(at..at, items.iter().cloned());
        }
        self.set_current(&first);
        Some(waits)
    }

    fn next_rand(&mut self) -> u64 {
        // xorshift64*
        let mut x = self.rng;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.rng = x;
        x.wrapping_mul(0x2545F4914F6CDD1D)
    }

    /// Shuffle every item except the current one, which moves to index 0 (PLAY-073).
    pub fn set_shuffle(&mut self, mode: ShuffleMode) {
        if mode == self.shuffle {
            return;
        }
        self.shuffle = mode;
        match mode {
            ShuffleMode::Sorted => self.items = self.sorted.clone(),
            ShuffleMode::Shuffle => {
                let cur = self.current_index();
                let mut rest: Vec<QueueItem> =
                    self.items.iter().enumerate().filter(|(i, _)| Some(*i) != cur).map(|(_, q)| q.clone()).collect();
                for i in (1..rest.len()).rev() {
                    let j = (self.next_rand() % (i as u64 + 1)) as usize;
                    rest.swap(i, j);
                }
                let mut out = Vec::with_capacity(self.items.len());
                if let Some(c) = cur {
                    out.push(self.items[c].clone());
                }
                out.extend(rest);
                self.items = out;
            }
        }
    }

    /// Remove items; returns (removed_current, now_empty) (PLAY-078).
    pub fn remove(&mut self, ids: &[String]) -> (bool, bool) {
        let removed_current = self.current.as_ref().is_some_and(|c| ids.contains(c));
        self.items.retain(|q| !ids.contains(&q.playlist_item_id));
        self.sorted.retain(|q| !ids.contains(&q.playlist_item_id));
        if removed_current {
            self.current = self.items.first().map(|q| q.playlist_item_id.clone());
        }
        (removed_current, self.items.is_empty())
    }

    /// Where the entry stands: in the order it plays, and in the sorted one.
    pub fn place_of(&self, id: &str) -> Option<(QueueItem, usize, usize)> {
        let at = |v: &[QueueItem]| v.iter().position(|q| q.playlist_item_id == id);
        let i = at(&self.items)?;
        Some((self.items[i].clone(), i, at(&self.sorted).unwrap_or(self.sorted.len())))
    }

    /// Put back what [`Self::remove`] took, with [`Self::place_of`] from before it. False: nothing
    /// is left to put it in, or it is there.
    pub fn put_back(&mut self, (q, at, sorted_at): (QueueItem, usize, usize)) -> bool {
        if self.items.is_empty() || self.items.iter().any(|i| i.playlist_item_id == q.playlist_item_id) {
            return false;
        }
        // (The shuffle may have been switched off meanwhile.)
        let at = if self.shuffle == ShuffleMode::Sorted { sorted_at } else { at };
        self.items.insert(at.min(self.items.len()), q.clone());
        self.sorted.insert(sorted_at.min(self.sorted.len()), q);
        true
    }

    /// Move an item to a new index; false when unchanged (PLAY-079).
    pub fn move_item(&mut self, id: &str, new_index: usize) -> bool {
        let Some(old) = self.items.iter().position(|q| q.playlist_item_id == id) else { return false };
        let new_index = new_index.min(self.items.len() - 1);
        if old == new_index {
            return false;
        }
        let q = self.items.remove(old);
        self.items.insert(new_index, q);
        if self.shuffle == ShuffleMode::Sorted {
            self.sorted = self.items.clone();
        }
        true
    }

    /// Keep only the current item (PLAY-080).
    pub fn clear_except_current(&mut self) {
        let cur = self.current.clone();
        self.items.retain(|q| Some(&q.playlist_item_id) == cur.as_ref());
        self.sorted.retain(|q| Some(&q.playlist_item_id) == cur.as_ref());
    }

    pub fn clear(&mut self) {
        self.items.clear();
        self.sorted.clear();
        self.current = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn items(n: usize) -> Vec<BaseItemDto> {
        (0..n).map(|i| BaseItemDto { id: Some(format!("id{i}")), ..Default::default() }).collect()
    }
    fn ids(q: &PlayQueue) -> Vec<String> {
        q.items().iter().map(|i| i.item.id.clone().unwrap()).collect()
    }

    #[test]
    fn shuffle_keeps_current_first_and_unshuffle_restores() {
        let mut q = PlayQueue::with_seed(42);
        q.set(items(10), 3);
        q.set_shuffle(ShuffleMode::Shuffle);
        assert_eq!(ids(&q)[0], "id3");
        assert_eq!(q.current_index(), Some(0));
        let mut sorted = ids(&q);
        sorted.sort_by_key(|s| s[2..].parse::<u32>().unwrap());
        assert_eq!(sorted, (0..10).map(|i| format!("id{i}")).collect::<Vec<_>>());
        q.set_shuffle(ShuffleMode::Sorted);
        assert_eq!(ids(&q), (0..10).map(|i| format!("id{i}")).collect::<Vec<_>>());
        assert_eq!(q.current_index(), Some(3));
    }

    #[test]
    fn repeat_rules() {
        let mut q = PlayQueue::with_seed(1);
        q.set(items(3), 2);
        assert_eq!(q.next_index(), None);
        q.repeat = RepeatMode::RepeatAll;
        assert_eq!(q.next_index(), Some(0));
        q.repeat = RepeatMode::RepeatOne;
        assert_eq!(q.next_index(), Some(2));
        assert_eq!(RepeatMode::RepeatAll.toggled(), RepeatMode::RepeatOne);
        q.set(items(2), 0);
        assert_eq!(q.repeat, RepeatMode::RepeatNone);
        assert_eq!(q.previous_index(), None);
    }

    #[test]
    fn insert_next_remove_move_clear() {
        let mut q = PlayQueue::with_seed(1);
        q.set(items(3), 0);
        let added = q.insert_next(vec![BaseItemDto { id: Some("x".into()), ..Default::default() }]);
        assert_eq!(ids(&q), vec!["id0", "x", "id1", "id2"]);
        assert!(q.move_item(&added[0], 3));
        assert_eq!(ids(&q), vec!["id0", "id1", "id2", "x"]);
        assert!(!q.move_item(&added[0], 3));
        let cur = q.current_id().unwrap().to_string();
        let (removed_current, empty) = q.remove(&[cur]);
        assert!(removed_current && !empty);
        assert_eq!(q.current().unwrap().item.id.as_deref(), Some("id1"));
        q.clear_except_current();
        assert_eq!(ids(&q), vec!["id1"]);
        assert_eq!(q.items()[0].playlist_item_id, "playlistItem2");
    }

    #[test]
    fn an_intro_goes_before_what_was_to_begin() {
        let named = |ids: &[&str]| ids.iter().map(|i| BaseItemDto { id: Some((*i).into()), ..Default::default() }).collect::<Vec<_>>();
        let mut q = PlayQueue::with_seed(5);
        q.set(named(&["e1", "e2", "e3"]), 1);
        let main = q.current_id().map(str::to_owned);
        assert_eq!(q.put_first(Vec::new()), None);
        assert_eq!(q.put_first(named(&["intro", "trailer"])), main);
        assert_eq!((ids(&q), q.current_index()), (["e1", "intro", "trailer", "e2", "e3"].map(str::to_owned).to_vec(), Some(1)));
        // The order of a shuffled queue keeps it there as well.
        q.set(named(&["e1", "e2", "e3"]), 1);
        q.set_shuffle(ShuffleMode::Shuffle);
        q.put_first(named(&["intro"]));
        assert_eq!((ids(&q)[..2].to_vec(), q.current_index()), (["intro", "e2"].map(str::to_owned).to_vec(), Some(0)));
        q.set_shuffle(ShuffleMode::Sorted);
        assert_eq!(ids(&q), ["e1", "intro", "e2", "e3"]);
    }

    #[test]
    fn what_comes_later_stands_around_what_began() {
        let named = |ids: &[&str]| ids.iter().map(|i| BaseItemDto { id: Some((*i).into()), ..Default::default() }).collect::<Vec<_>>();
        let mut q = PlayQueue::with_seed(5);
        // An intro, the episode and its second part.
        q.set(named(&["intro", "e3", "e3b"]), 0);
        let last = q.items()[2].playlist_item_id.clone();
        assert!(q.put_around(&last, &[], named(&["e1", "e2"]), named(&["e4"])));
        assert_eq!(ids(&q), ["e1", "e2", "intro", "e3", "e3b", "e4"]);
        assert_eq!((q.current_index(), q.previous_index(), q.next_index()), (Some(2), Some(1), Some(3)));
        // Shuffled meanwhile: what plays stays in front, and the order comes back.
        q.set(named(&["e3"]), 0);
        let last = q.items()[0].playlist_item_id.clone();
        q.set_shuffle(ShuffleMode::Shuffle);
        assert!(q.put_around(&last, &[], named(&["e1", "e2"]), named(&["e4", "e5"])));
        assert_eq!((ids(&q)[0].as_str(), q.items().len(), q.shuffle_mode()), ("e3", 5, ShuffleMode::Shuffle));
        q.set_shuffle(ShuffleMode::Sorted);
        assert_eq!(ids(&q), ["e1", "e2", "e3", "e4", "e5"]);
        // What was to play next stays next.
        q.set(named(&["e3", "e3b"]), 0);
        let last = q.items()[1].playlist_item_id.clone();
        q.append(named(&["last"]));
        let next: Vec<_> = ["y", "x"].iter().flat_map(|n| q.insert_next(named(&[*n]))).collect();
        assert!(q.put_around(&last, &next, named(&["e2"]), named(&["e4"])));
        assert_eq!(ids(&q), ["e2", "e3", "x", "y", "e3b", "e4", "last"]);
        q.set(named(&["e3"]), 0);
        let last = q.items()[0].playlist_item_id.clone();
        let next: Vec<_> = ["y", "x"].iter().flat_map(|n| q.insert_next(named(&[*n]))).collect();
        assert!(q.put_around(&last, &next, Vec::new(), named(&["e4"])));
        assert_eq!(ids(&q), ["e3", "x", "y", "e4"]);
        // Another queue by now.
        q.set(named(&["film"]), 0);
        assert!(!q.put_around(&last, &[], named(&["e1"]), Vec::new()));
        assert_eq!(ids(&q), ["film"]);
    }

    #[test]
    fn a_removed_entry_comes_back_to_its_place() {
        let mut q = PlayQueue::with_seed(3);
        q.set(items(6), 0);
        q.set_shuffle(ShuffleMode::Shuffle);
        let (before, sorted) = (q.items.clone(), q.sorted.clone());
        for at in [1, 3, 5] {
            let id = before[at].playlist_item_id.clone();
            let place = q.place_of(&id).unwrap();
            assert_eq!(q.remove(std::slice::from_ref(&id)), (false, false));
            assert!(q.place_of(&id).is_none());
            assert!(q.put_back(place.clone()));
            assert_eq!((&q.items, &q.sorted), (&before, &sorted));
            assert!(!q.put_back(place), "only once");
        }
        // Others went meanwhile: at the end at most. And never into an empty queue.
        let place = q.place_of(&before[5].playlist_item_id).unwrap();
        let ids: Vec<String> = before[2..].iter().map(|i| i.playlist_item_id.clone()).collect();
        q.remove(&ids);
        assert!(q.put_back(place.clone()));
        assert_eq!(q.items().last().unwrap(), &before[5]);
        q.clear();
        assert!(!q.put_back(place));
    }

    #[test]
    fn an_entry_removed_while_shuffled_comes_back_to_the_order_of_now() {
        let mut q = PlayQueue::with_seed(3);
        q.set(items(6), 0);
        let sorted = q.items.clone();
        q.set_shuffle(ShuffleMode::Shuffle);
        for id in q.items[1..].iter().map(|i| i.playlist_item_id.clone()).collect::<Vec<_>>() {
            q.set_shuffle(ShuffleMode::Shuffle);
            let place = q.place_of(&id).unwrap();
            q.remove(std::slice::from_ref(&id));
            q.set_shuffle(ShuffleMode::Sorted);
            assert!(q.put_back(place));
            assert_eq!((&q.items, &q.sorted), (&sorted, &sorted));
        }
    }

    #[test]
    fn a_change_reaches_both_orders() {
        let mut q = PlayQueue::with_seed(3);
        q.set(items(4), 0);
        q.set_shuffle(ShuffleMode::Shuffle);
        let seen = |i: &mut BaseItemDto| {
            let it = i.id.as_deref() == Some("id2");
            if it {
                i.user_data.get_or_insert_with(Default::default).played = Some(true);
            }
            it
        };
        assert!(q.update(seen));
        assert!(!q.update(|_| false));
        for order in [ShuffleMode::Shuffle, ShuffleMode::Sorted] {
            q.set_shuffle(order);
            let played: Vec<_> = q.items().iter().filter(|q| q.item.user_data.as_ref().is_some_and(|u| u.played == Some(true))).map(|q| q.item.id.clone().unwrap()).collect();
            assert_eq!(played, ["id2"]);
        }
    }

    #[test]
    fn a_look_at_one_line_belongs_to_its_entry() {
        let mut q = PlayQueue::with_seed(1);
        q.set(items(2), 0);
        assert!(!q.is_quiet());
        q.set_quiet();
        assert!(q.is_quiet());
        // Four minutes are a look, five are watching; that is said once.
        assert!(!q.play_quietly(240.0));
        assert!(q.is_quiet());
        assert!(q.play_quietly(60.0));
        assert!(!q.is_quiet() && !q.play_quietly(1000.0));
        // The next entry does not have it, and neither has a new queue.
        q.set(items(2), 0);
        q.set_quiet();
        let next = q.items()[1].playlist_item_id.clone();
        assert!(q.set_current(&next));
        assert!(!q.is_quiet() && !q.play_quietly(1000.0));
        q.set(items(2), 0);
        assert!(!q.is_quiet());
    }
}
