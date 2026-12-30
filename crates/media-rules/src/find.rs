//! Searching the settings: what matches a text, best first.

/// One setting the search knows.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Entry {
    /// The page it is on, for the app to open.
    pub page: String,
    /// Its key on that page.
    pub key: String,
    pub label: String,
    /// Where it is, as shown ("Client settings > Audio").
    pub place: String,
    pub help: String,
    /// Other words for it, and its choices.
    pub words: String,
}

/// The entries that match every word of `text`: label starts with the text, then all words in the
/// label, then also in the extra words and the place, then also in the help. The order of the index
/// stays within each of these.
pub fn find<'a>(index: &'a [Entry], text: &str) -> Vec<&'a Entry> {
    let text = fold(text);
    let words: Vec<&str> = text.split_whitespace().collect();
    if words.is_empty() {
        return Vec::new();
    }
    let whole = words.join(" ");
    let rank = |e: &Entry| {
        let label = fold(&e.label);
        if label.starts_with(&whole) {
            return Some(0);
        }
        let mut hay = String::new();
        [label, format!("{} {}", fold(&e.words), fold(&e.place)), fold(&e.help)].iter().enumerate().find_map(|(i, part)| {
            hay.push(' ');
            hay.push_str(part);
            words.iter().all(|w| hay.contains(w)).then_some(i + 1)
        })
    };
    let mut hits: Vec<(usize, &Entry)> = index.iter().filter_map(|e| rank(e).map(|r| (r, e))).collect();
    hits.sort_by_key(|(r, _)| *r);
    hits.into_iter().map(|(_, e)| e).collect()
}

/// Lower case, and the full-width letters of a Japanese input method as plain ones.
fn fold(s: &str) -> String {
    s.chars()
        .map(|c| match c {
            '\u{ff01}'..='\u{ff5e}' => char::from_u32(c as u32 - 0xfee0).unwrap_or(c),
            '\u{3000}' => ' ',
            '\u{2019}' => '\'',
            c => c,
        })
        .flat_map(char::to_lowercase)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn e(key: &str, label: &str, words: &str, help: &str) -> Entry {
        Entry { page: "p".into(), key: key.into(), label: label.into(), place: "Playback".into(), help: help.into(), words: words.into() }
    }

    fn keys(index: &[Entry], text: &str) -> Vec<String> {
        find(index, text).into_iter().map(|e| e.key.clone()).collect()
    }

    #[test]
    fn the_best_match_comes_first() {
        let index = [
            e("help", "Quality", "", "Also sets how long to skip back."),
            e("words", "Rewind", "skip back", ""),
            e("in", "When to skip back", "", ""),
            e("start", "Skip back length", "", ""),
            e("none", "Volume", "", ""),
        ];
        assert_eq!(keys(&index, "Skip BACK"), ["start", "in", "words", "help"]);
        // Every word has to be there, in any order.
        assert_eq!(keys(&index, "length skip"), ["start"]);
        assert_eq!(keys(&index, "playback volume"), ["none"]);
        assert!(keys(&index, "subtitle").is_empty());
    }

    #[test]
    fn no_text_finds_nothing_and_full_width_letters_count() {
        let index = [e("a", "Don\u{2019}t show 4K", "", "")];
        assert!(find(&index, "").is_empty() && find(&index, "  ").is_empty());
        assert_eq!(keys(&index, "\u{ff14}\u{ff2b}"), ["a"]);
        assert_eq!(keys(&index, "don't"), ["a"]);
    }
}
