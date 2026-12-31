//! Splits text into words with one of the dictionaries the program fetched. [`Analyzer`] keeps the
//! rest independent of them (tests use a table of words).

use std::borrow::Cow;
use std::ops::Range;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::normalize::is_kana;

/// One morpheme of the analysed text.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Morpheme {
    /// Byte range in the analysed text.
    pub range: Range<usize>,
    pub surface: String,
    /// IPADIC part of speech, details 0–3 (`*` for none).
    pub pos: [String; 4],
    /// Conjugation type and form (details 4–5).
    pub conj_type: String,
    pub conj_form: String,
    /// Dictionary form (detail 6); the surface when unknown.
    pub base_form: String,
    /// Reading in katakana (detail 7); `None` for unknown words and `*`.
    pub reading: Option<String>,
}

impl Morpheme {
    /// A morpheme with only a surface and a reading (tests, merged tokens).
    pub fn simple(range: Range<usize>, surface: &str, reading: Option<&str>) -> Self {
        Morpheme {
            range,
            surface: surface.to_owned(),
            pos: ["*".into(), "*".into(), "*".into(), "*".into()],
            conj_type: "*".into(),
            conj_form: "*".into(),
            base_form: surface.to_owned(),
            reading: reading.map(str::to_owned),
        }
    }

    /// IPADIC "名詞,数": a numeral.
    pub fn is_number(&self) -> bool {
        self.pos[0] == "名詞" && self.pos[1] == "数"
    }

    /// IPADIC "…,助数詞": a counter suffix.
    pub fn is_counter(&self) -> bool {
        self.pos[2] == "助数詞"
    }
}

/// Splits text into morphemes. Implementations must cover every non-whitespace character of
/// `text` with ranges in ascending order (whitespace may be left out).
pub trait Analyzer {
    fn analyze(&self, text: &str) -> Vec<Morpheme>;
}

/// Whose fields the entries of a dictionary have.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Ipadic,
    Sudachi,
}

/// A dictionary that is open. Everything here reads its words in IPADIC's shape.
pub struct Reader {
    kind: Kind,
    segmenter: lindera::segmenter::Segmenter,
}

impl std::fmt::Debug for Reader {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Reader").field("kind", &self.kind).finish_non_exhaustive()
    }
}

impl Reader {
    /// Opens the dictionary in `folder`. That takes a while: not on a thread somebody waits for.
    pub fn open(kind: Kind, folder: &Path) -> Result<Self, String> {
        let dictionary = lindera::dictionary::load_fs_dictionary(folder).map_err(|e| format!("{}: {e}", folder.display()))?;
        Ok(Self { kind, segmenter: lindera::segmenter::Segmenter::new(lindera::mode::Mode::Normal, dictionary, None) })
    }
}

/// Morphemes from IPADIC details (`[pos0, pos1, pos2, pos3, conj_type, conj_form, base, reading,
/// pronunciation]`); unknown words carry fewer fields.
pub fn morpheme_from_details(range: Range<usize>, surface: &str, details: &[&str]) -> Morpheme {
    let field = |i: usize| details.get(i).map(|s| (*s).to_owned()).unwrap_or_else(|| "*".to_owned());
    let base = details.get(6).copied().filter(|b| !b.is_empty() && *b != "*").unwrap_or(surface).to_owned();
    let reading = details.get(7).copied().filter(|r| !r.is_empty() && *r != "*").map(str::to_owned);
    Morpheme {
        range,
        surface: surface.to_owned(),
        pos: [field(0), field(1), field(2), field(3)],
        conj_type: field(4),
        conj_form: field(5),
        base_form: base,
        reading,
    }
}

/// 何 is なん before these, and なに before everything else.
const AFTER_NAN: [&str; 17] = ["で", "だ", "と", "の", "て", "なら", "度", "回", "人", "年", "日", "時", "分", "枚", "本", "個", "歳"];

/// The same from an entry of SudachiDict: the form shown first, then the class, three sub-classes,
/// the conjugation type and form, the reading and the normal form.
fn morpheme_from_sudachi(range: Range<usize>, surface: &str, details: &[&str], before: Option<&Morpheme>, after: &str) -> Morpheme {
    let field = |i: usize| details.get(i).copied().unwrap_or("*");
    let (class, first, second) = (field(1), field(2), field(3));
    let counts = second == "助数詞" || second == "助数詞可能" && before.is_some_and(Morpheme::is_number);
    let (class, first, second) = match (class, first) {
        _ if counts => ("名詞", "接尾", "助数詞"),
        ("名詞", "数詞") => ("名詞", "数", "*"),
        ("接尾辞", _) => ("名詞", "接尾", second),
        _ => (class, first, second),
    };
    let reading = match (surface, field(7)) {
        ("何", "ナン") if !AFTER_NAN.iter().any(|word| after.starts_with(word)) => "ナニ",
        ("私", "ワタクシ") => "ワタシ",
        ("明日", "アス") => "アシタ",
        ("身体", "シンタイ") => "カラダ",
        // A sign is its own reading there.
        (_, reading) if reading == surface && !has_kana(reading) => "*",
        (_, reading) => reading,
    };
    morpheme_from_details(range, surface, &[class, first, second, field(4), field(5), field(6), field(8), reading])
}

fn has_kana(text: &str) -> bool {
    text.chars().any(is_kana)
}

impl Analyzer for Reader {
    fn analyze(&self, text: &str) -> Vec<Morpheme> {
        let mut out: Vec<Morpheme> = Vec::new();
        let mut start = 0;
        // Neither dictionary knows ASCII punctuation: each takes it for a noun, and the word after
        // it for the end of a compound.
        for part in text.split_inclusive(|c: char| c.is_ascii_punctuation()) {
            let words = part.trim_end_matches(|c: char| c.is_ascii_punctuation());
            match self.segmenter.segment(Cow::Borrowed(words)) {
                Ok(tokens) => {
                    for mut t in tokens {
                        let range = start + t.byte_start..start + t.byte_end;
                        let surface = t.surface.to_string();
                        let details = t.details();
                        out.push(match self.kind {
                            Kind::Ipadic => morpheme_from_details(range, &surface, &details),
                            Kind::Sudachi => morpheme_from_sudachi(range.clone(), &surface, &details, out.last(), &text[range.end..]),
                        });
                    }
                }
                Err(e) => log::warn!("tokenizer: {e}"),
            }
            if words.len() < part.len() {
                out.push(Morpheme::simple(start + words.len()..start + part.len(), &part[words.len()..], None));
            }
            start += part.len();
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn details_are_read_by_position() {
        let d = ["名詞", "一般", "*", "*", "*", "*", "漢字", "カンジ", "カンジ"];
        let m = morpheme_from_details(0..6, "漢字", &d);
        assert_eq!(m.reading.as_deref(), Some("カンジ"));
        assert_eq!(m.base_form, "漢字");
        assert_eq!(m.pos[0], "名詞");
        // Unknown words: no reading, the surface as base form.
        let m = morpheme_from_details(0..3, "Ｘ", &["UNK"]);
        assert_eq!(m.reading, None);
        assert_eq!(m.base_form, "Ｘ");
        let m = morpheme_from_details(0..3, "ほげ", &["名詞", "一般", "*", "*", "*", "*", "*", "*", "*"]);
        assert_eq!(m.reading, None);
    }

    fn sudachi(surface: &str, details: &[&str], before: Option<&Morpheme>, after: &str) -> Morpheme {
        morpheme_from_sudachi(0..surface.len(), surface, details, before, after)
    }

    #[test]
    fn sudachis_entries_have_their_fields_elsewhere() {
        let m = sudachi("食べ", &["食べ", "動詞", "一般", "*", "*", "下一段-バ行", "連用形-一般", "タベ", "食べる"], None, "た");
        assert_eq!((m.pos[0].as_str(), m.reading.as_deref(), m.base_form.as_str()), ("動詞", Some("タベ"), "食べる"));
        assert_eq!(m.conj_type, "下一段-バ行");
        // A sign has its own name for a reading there.
        let m = sudachi("。", &["。", "補助記号", "句点", "*", "*", "*", "*", "。", "。"], None, "");
        assert_eq!(m.reading, None);
    }

    #[test]
    fn sudachis_numbers_count_things() {
        let three = sudachi("三", &["三", "名詞", "数詞", "*", "*", "*", "*", "サン", "三"], None, "本");
        assert!(three.is_number());
        let suffix = ["本", "接尾辞", "名詞的", "助数詞", "*", "*", "*", "ホン", "本"];
        assert!(sudachi("本", &suffix, Some(&three), "").is_counter());
        // It says of a noun only that it may count.
        let year = ["年", "名詞", "普通名詞", "助数詞可能", "*", "*", "*", "ネン", "年"];
        assert!(sudachi("年", &year, Some(&three), "").is_counter());
        assert!(!sudachi("年", &year, None, "").is_counter());
    }

    /// It gives the formal reading, which nobody says in a film.
    #[test]
    fn sudachis_formal_readings_are_not_taken() {
        let read = |surface: &str, reading: &str, after: &str| {
            sudachi(surface, &[surface, "名詞", "普通名詞", "一般", "*", "*", "*", reading, surface], None, after).reading.unwrap()
        };
        assert_eq!(read("私", "ワタクシ", "は"), "ワタシ");
        assert_eq!(read("明日", "アス", "は"), "アシタ");
        assert_eq!(read("何", "ナン", "を"), "ナニ");
        assert_eq!(read("何", "ナン", "だ"), "ナン");
        assert_eq!(read("何", "ナン", "人"), "ナン");
        assert_eq!(read("兄貴", "アニキ", "だ"), "アニキ");
    }
}
