//! The user's own texts with words in braces: "{series} · {number}".
//!
//! A text is taken apart at the separators that stand in the pattern, never at those of a title.
//! A part whose words all have nothing to say goes, together with its letters and one separator.

use unicode_segmentation::UnicodeSegmentation;

/// The most a line on Discord holds, counted as JavaScript counts.
pub const LINE_MOST: usize = 128;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Word {
    Title,
    Series,
    Season,
    Episode,
    Number,
    Year,
    Artist,
    Album,
    Channel,
    Progress,
    Group,
}

impl Word {
    pub const ALL: [Word; 11] = [
        Word::Title,
        Word::Series,
        Word::Season,
        Word::Episode,
        Word::Number,
        Word::Year,
        Word::Artist,
        Word::Album,
        Word::Channel,
        Word::Progress,
        Word::Group,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Word::Title => "title",
            Word::Series => "series",
            Word::Season => "season",
            Word::Episode => "episode",
            Word::Number => "number",
            Word::Year => "year",
            Word::Artist => "artist",
            Word::Album => "album",
            Word::Channel => "channel",
            Word::Progress => "progress",
            Word::Group => "group",
        }
    }

    fn of(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|w| w.name().eq_ignore_ascii_case(name.trim()))
    }
}

#[derive(Clone, Debug, PartialEq)]
enum Piece {
    Text(String),
    Word(Word),
    /// In brackets: its marks and what is between them.
    Group(char, Vec<Part>, char),
}

#[derive(Clone, Debug, Default, PartialEq)]
struct Part {
    /// The separator in front of it.
    before: String,
    pieces: Vec<Piece>,
}

const SEPARATORS: [&str; 6] = [" · ", " | ", " - ", " – ", ", ", ": "];
const BRACKETS: [(char, char); 3] = [('(', ')'), ('[', ']'), ('（', '）')];

/// A pattern, taken apart.
#[derive(Clone, Debug, PartialEq)]
pub struct Pattern(Vec<Part>);

impl Pattern {
    pub fn new(text: &str) -> Self {
        Self(parts(text))
    }

    pub fn has(&self, word: Word) -> bool {
        fn has(parts: &[Part], word: Word) -> bool {
            parts.iter().flat_map(|p| &p.pieces).any(|p| match p {
                Piece::Word(w) => *w == word,
                Piece::Group(_, inner, _) => has(inner, word),
                Piece::Text(_) => false,
            })
        }
        has(&self.0, word)
    }

    /// The text for these values, `most` units long at the longest. Empty: there is nothing to say.
    /// What is too long shortens the longest value first, so a long title leaves the episode's
    /// number alone.
    pub fn render(&self, value: &dyn Fn(Word) -> String, most: usize) -> String {
        let values: Vec<(Word, String)> = Word::ALL.into_iter().filter(|w| self.has(*w)).map(|w| (w, clean(&value(w)))).collect();
        let with = |cap: usize| {
            let get = |w: Word| values.iter().find(|(v, _)| *v == w).map_or(String::new(), |(_, t)| cut(t, cap));
            tidy(&render(&self.0, &get).0)
        };
        let whole = with(usize::MAX);
        if units(&whole) <= most {
            return whole;
        }
        (1..most).rev().map(with).find(|t| units(t) <= most).unwrap_or_else(|| cut(&whole, most))
    }
}

/// Words in braces that do not exist. They stay in the text as they were typed.
pub fn unknown(text: &str) -> Vec<String> {
    let mut found = Vec::new();
    let mut rest = text;
    while let Some((_, after)) = rest.split_once('{') {
        let Some((name, next)) = after.split_once('}') else { break };
        if let Some(inner) = name.rfind('{') {
            rest = &after[inner..];
            continue;
        }
        if Word::of(name).is_none() {
            found.push(format!("{{{name}}}"));
        }
        rest = next;
    }
    found
}

fn parts(text: &str) -> Vec<Part> {
    let mut parts = vec![Part::default()];
    let mut plain = String::new();
    let mut rest = text;
    fn flush(plain: &mut String, parts: &mut [Part]) {
        if !plain.is_empty() {
            let text = std::mem::take(plain);
            parts.last_mut().expect("never empty").pieces.push(Piece::Text(text));
        }
    }
    while let Some(c) = rest.chars().next() {
        if let Some(sep) = SEPARATORS.iter().find(|s| rest.starts_with(**s)) {
            flush(&mut plain, &mut parts);
            parts.push(Part { before: sep.to_string(), pieces: Vec::new() });
            rest = &rest[sep.len()..];
            continue;
        }
        if c == '{' {
            let word = rest[1..].split_once('}').and_then(|(name, _)| Some((Word::of(name)?, name.len() + 2)));
            if let Some((word, len)) = word {
                flush(&mut plain, &mut parts);
                parts.last_mut().expect("never empty").pieces.push(Piece::Word(word));
                rest = &rest[len..];
                continue;
            }
        }
        if let Some(&(open, close)) = BRACKETS.iter().find(|b| b.0 == c) {
            let inner = &rest[open.len_utf8()..];
            if let Some(end) = closing(inner, open, close) {
                flush(&mut plain, &mut parts);
                parts.last_mut().expect("never empty").pieces.push(Piece::Group(open, self::parts(&inner[..end]), close));
                rest = &inner[end + close.len_utf8()..];
                continue;
            }
        }
        plain.push(c);
        rest = &rest[c.len_utf8()..];
    }
    flush(&mut plain, &mut parts);
    parts
}

fn closing(text: &str, open: char, close: char) -> Option<usize> {
    let mut depth = 0;
    for (i, c) in text.char_indices() {
        if c == open {
            depth += 1;
        } else if c == close {
            if depth == 0 {
                return Some(i);
            }
            depth -= 1;
        }
    }
    None
}

/// The text, and whether it has words of which none had anything to say.
fn render(parts: &[Part], value: &dyn Fn(Word) -> String) -> (String, bool) {
    let mut out = String::new();
    let (mut words, mut said) = (false, false);
    for part in parts {
        let mut text = String::new();
        let (mut own, mut filled) = (false, false);
        let mut groups = String::new();
        for piece in &part.pieces {
            match piece {
                Piece::Text(t) => text.push_str(t),
                Piece::Word(w) => {
                    let v = value(*w);
                    own = true;
                    filled |= !v.is_empty();
                    text.push_str(&v);
                }
                Piece::Group(open, inner, close) => {
                    let (inner, empty) = render(inner, value);
                    if !empty && !inner.trim().is_empty() {
                        text.push_str(&format!("{open}{inner}{close}"));
                        // What is left when the rest of the part goes needs no brackets.
                        groups.push_str(if groups.is_empty() { "" } else { " " });
                        groups.push_str(&inner);
                    }
                }
            }
        }
        let gone = own && !filled;
        words |= own;
        said |= filled || !groups.is_empty();
        let text = if gone { groups } else { text };
        if text.trim().is_empty() {
            continue;
        }
        if !out.is_empty() {
            out.push_str(&part.before);
        }
        out.push_str(&text);
    }
    (out, words && !said)
}

/// One line without anything that turns, hides or breaks it. (U+200D holds families of emoji
/// together and stays.)
pub fn clean(text: &str) -> String {
    let bad = |c: char| c.is_control() || matches!(c, '\u{61c}' | '\u{200b}' | '\u{200e}' | '\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{2069}' | '\u{feff}');
    tidy(&text.chars().map(|c| if bad(c) { ' ' } else { c }).collect::<String>())
}

/// Without spaces around it and with single ones in it.
fn tidy(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

pub fn units(text: &str) -> usize {
    text.encode_utf16().count()
}

/// At most `most` units, cut between two characters as people see them, with "…".
pub fn cut(text: &str, most: usize) -> String {
    shorten(text, most, units)
}

/// The same, counted in bytes.
pub fn cut_bytes(text: &str, most: usize) -> String {
    shorten(text, most, str::len)
}

fn shorten(text: &str, most: usize, len: fn(&str) -> usize) -> String {
    if len(text) <= most {
        return text.to_owned();
    }
    let room = most.saturating_sub(len("…"));
    let mut used = 0;
    let end = text
        .grapheme_indices(true)
        .take_while(|(_, g)| {
            used += len(g);
            used <= room
        })
        .last()
        .map_or(0, |(i, g)| i + g.len());
    format!("{}…", text[..end].trim_end())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn say(pattern: &str, values: &[(Word, &str)]) -> String {
        Pattern::new(pattern).render(&|w| values.iter().find(|(v, _)| *v == w).map_or(String::new(), |(_, t)| t.to_string()), LINE_MOST)
    }

    #[test]
    fn a_part_with_nothing_to_say_goes_with_its_letters() {
        use Word::*;
        let all = [(Series, "Severance"), (Number, "S2 E7"), (Group, "with 2 others"), (Title, "Chikhai Bardo")];
        let p = "{series}: {number} · {group} · {title}";
        assert_eq!(say(p, &all), "Severance: S2 E7 · with 2 others · Chikhai Bardo");
        let without = |w: Word| say(p, &all.into_iter().filter(|(v, _)| *v != w).collect::<Vec<_>>());
        assert_eq!(without(Series), "S2 E7 · with 2 others · Chikhai Bardo");
        assert_eq!(without(Number), "Severance · with 2 others · Chikhai Bardo");
        assert_eq!(without(Group), "Severance: S2 E7 · Chikhai Bardo");
        assert_eq!(without(Title), "Severance: S2 E7 · with 2 others");
        assert_eq!(say(p, &[]), "");
        assert_eq!(say("Season {season}", &[]), "");
        assert_eq!(say("Season {season}, episode {episode}", &[(Episode, "7")]), "episode 7");
        assert_eq!(say("Season {season} {title}", &[(Title, "x")]), "Season x", "one part, one word is enough");
        assert_eq!(say("on my TV - {title}", &[]), "on my TV", "parts without words stay");
        assert_eq!(say("", &all), "");
    }

    #[test]
    fn every_word_empty_and_alone() {
        for w in Word::ALL {
            for p in ["{}", "a {}", "({})", "x · {}", "{} | x", "{} - {}", "[{}, {}]", "{}: x"] {
                let p = p.replace("{}", &format!("{{{}}}", w.name()));
                let text = say(&p, &[]);
                assert!(["", "x"].contains(&text.as_str()), "{p}: {text}");
                assert!(say(&p, &[(w, "Yes")]).contains("Yes"), "{p}");
            }
        }
    }

    #[test]
    fn brackets_go_with_what_was_in_them() {
        use Word::*;
        assert_eq!(say("{title} ({year})", &[(Title, "Dune"), (Year, "2024")]), "Dune (2024)");
        assert_eq!(say("{title} ({year})", &[(Title, "Dune")]), "Dune");
        assert_eq!(say("{title} ({year})", &[(Year, "2024")]), "2024");
        assert_eq!(say("{title} ({year}, {group}) now", &[(Title, "Dune"), (Group, "with 1 other")]), "Dune (with 1 other) now");
        assert_eq!(say("{title} [{channel} {year}]", &[(Title, "News")]), "News");
        assert_eq!(say("{title} :) (", &[(Title, "News")]), "News :) (", "a bracket that does not close is a letter");
    }

    #[test]
    fn values_are_never_taken_apart_or_read() {
        use Word::*;
        assert_eq!(say("{series} · {title}", &[(Series, "A · {title} - (B)"), (Title, "C, D: {x}")]), "A · {title} - (B) · C, D: {x}");
        assert_eq!(say("{Title} { title }", &[(Title, "x")]), "x x", "capitals and spaces are forgiven");
        assert_eq!(say("{titel} · {title", &[(Title, "x")]), "{titel} · {title");
        assert_eq!(unknown("{titel} {title} {a{b} {series} {"), ["{titel}", "{b}"]);
    }

    #[test]
    fn a_line_that_is_too_long_shortens_its_longest_value() {
        use Word::*;
        let long = "abcdefghi ".repeat(30);
        let t = say("{number} · {group} · {title}", &[(Number, "S2 E7"), (Group, "with 2 others"), (Title, &long)]);
        assert!(t.starts_with("S2 E7 · with 2 others · abcdefghi") && t.ends_with('…'));
        assert!((120..=128).contains(&units(&t)), "{}", units(&t));
        let t = say("{series}: {title}", &[(Series, &long), (Title, &long)]);
        assert!(units(&t) <= 128 && t.matches('…').count() == 2 && t.find(": ").unwrap() > 55, "{t}");
        let t = say(&format!("{} {{title}}", "x".repeat(200)), &[(Title, "y")]);
        assert_eq!((units(&t), t.ends_with('…')), (128, true), "the user's own text is too long by itself");
    }

    #[test]
    fn cut_between_whole_characters() {
        let family = "👨‍👩‍👧‍👦";
        let flag = "🇯🇵";
        for c in [family, flag, "é", "語", "e\u{301}"] {
            for most in 1..60 {
                let t = cut(&c.repeat(40), most);
                assert!(units(&t) <= most, "{c} {most}");
                let left = t.trim_end_matches('…');
                assert_eq!(left, c.repeat(left.len() / c.len()), "{most}");
                assert!(cut_bytes(&c.repeat(40), most.max(3)).len() <= most.max(3));
            }
        }
        assert_eq!(cut("語".repeat(200).as_str(), 128).chars().count(), 128, "characters, not bytes");
        assert_eq!(cut_bytes(&"語".repeat(200), 128).chars().count(), 42);
        assert_eq!(cut("one two three", 9), "one two…");
    }

    #[test]
    fn nothing_turns_or_breaks_the_line() {
        assert_eq!(clean(" a\r\nb\tc\u{202e}d\u{2067}e\u{0}f\u{2028}g\u{200f} "), "a b c d e f g");
        assert_eq!(clean("👩‍🚀 語"), "👩‍🚀 語");
    }
}
