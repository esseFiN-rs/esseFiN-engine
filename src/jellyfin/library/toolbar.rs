//! What stands above a library or a list: how many there are, pages for those who want them
//! (LIB-096), the letters (LIB-098, LIB-099, LIB-162) and which buttons (LIB-060…LIB-071).

use crate::jellyfin::rows::Title;

/// The letters to choose from; `#` is everything before them.
pub const LETTERS: [&str; 27] =
    ["#", "A", "B", "C", "D", "E", "F", "G", "H", "I", "J", "K", "L", "M", "N", "O", "P", "Q", "R", "S", "T", "U", "V", "W", "X", "Y", "Z"];

/// The chosen letter again takes it away.
pub fn pick_letter(current: Option<&str>, picked: &str) -> Option<String> {
    (current != Some(picked)).then(|| picked.to_owned())
}

/// Letters are of use when there is something to go through. One that is chosen stays, or it
/// could not be taken away.
pub fn letters_useful(total: Option<usize>, chosen: bool) -> bool {
    chosen || total.is_none_or(|n| n > 1)
}

/// The part of a list that is shown at once, where the user has set a size for it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Paging {
    pub start: usize,
    pub size: usize,
    pub total: usize,
}

impl Paging {
    /// There is more than one page.
    pub fn needed(&self) -> bool {
        self.size < self.total
    }

    pub fn has_previous(&self) -> bool {
        self.needed() && self.start > 0
    }

    pub fn has_next(&self) -> bool {
        self.start + self.size < self.total
    }

    /// Where the next page starts, or the one before.
    pub fn turned(&self, forward: bool) -> usize {
        if forward { self.start + self.size } else { self.start.saturating_sub(self.size) }
    }

    /// Where the last page starts.
    pub fn last(&self) -> usize {
        self.total.saturating_sub(1) / self.size.max(1) * self.size
    }
}

/// "1-100 of 250", "One item", "12 items" (LIB-061).
pub fn count(total: Option<usize>, paging: Option<Paging>) -> Title {
    let args = |numbers: &[usize]| numbers.iter().map(usize::to_string).collect();
    match (total, paging.filter(Paging::needed)) {
        (None, _) => Title::None,
        (Some(_), Some(p)) => Title::KeyArgs("ListPaging", args(&[p.start + 1, (p.start + p.size).min(p.total), p.total])),
        (Some(1), _) => Title::Key("OneItem"),
        (Some(n), _) => Title::KeyArgs("ItemCount", args(&[n])),
    }
}

/// Which buttons there are.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Buttons {
    pub play_all: bool,
    pub shuffle: bool,
    /// Only while something plays.
    pub queue: bool,
    pub sort: bool,
    pub filter: bool,
    /// Something is filtered: a dot on the button.
    pub filtered: bool,
    /// "Reset filters": they or a letter are set.
    pub reset: bool,
    pub look: bool,
    pub new_collection: bool,
    pub new_playlist: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pages() {
        let p = Paging { start: 0, size: 100, total: 250 };
        assert!(p.needed() && !p.has_previous() && p.has_next());
        assert_eq!(count(Some(250), Some(p)), Title::KeyArgs("ListPaging", vec!["1".into(), "100".into(), "250".into()]));
        let last = Paging { start: p.last(), ..p };
        assert_eq!((last.start, last.has_next(), last.turned(false)), (200, false, 100));
        assert_eq!(count(Some(250), Some(last)), Title::KeyArgs("ListPaging", vec!["201".into(), "250".into(), "250".into()]));
        let one = Paging { start: 0, size: 100, total: 100 };
        assert!(!one.needed() && !one.has_next() && one.last() == 0);
        assert_eq!(count(Some(100), Some(one)), Title::KeyArgs("ItemCount", vec!["100".into()]));
        assert_eq!(Paging { start: 0, size: 100, total: 0 }.last(), 0);
    }

    #[test]
    fn how_many() {
        assert_eq!(count(Some(1), None), Title::Key("OneItem"));
        assert_eq!(count(Some(0), None), Title::KeyArgs("ItemCount", vec!["0".into()]));
        assert_eq!(count(None, None), Title::None);
    }

    #[test]
    fn letters() {
        assert_eq!(pick_letter(None, "B"), Some("B".into()));
        assert_eq!(pick_letter(Some("A"), "B"), Some("B".into()));
        assert_eq!(pick_letter(Some("B"), "B"), None);
        assert!(!letters_useful(Some(1), false) && letters_useful(Some(1), true) && letters_useful(Some(2), false));
        assert!(letters_useful(None, false), "nobody knows yet how many there are");
    }
}
