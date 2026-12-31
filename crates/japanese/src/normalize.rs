//! Character classes of Japanese text and kana conversion.
//!
//! "Kana" here is what can stand next to a reading unchanged: hiragana, katakana and the
//! prolonged sound mark ー. The small katakana ヵ and ヶ, the iteration mark 々 and 〆 behave like
//! kanji (they are read as part of the kanji around them), so they count as non-kana and take
//! ruby with their neighbours.

/// Hiragana letters (ぁ…ゖ) and the hiragana iteration marks ゝゞ, plus ゟ.
pub fn is_hiragana(c: char) -> bool {
    matches!(c, '\u{3041}'..='\u{3096}' | '\u{309D}'..='\u{309F}')
}

/// Katakana letters (ァ…ヺ, without ヵ and ヶ), ー, the katakana iteration marks and the
/// half-width katakana block.
pub fn is_katakana(c: char) -> bool {
    match c {
        '\u{30F5}' | '\u{30F6}' => false,
        '\u{30A1}'..='\u{30FA}' | '\u{30FC}'..='\u{30FF}' => true,
        // Phonetic extensions (small ㇰ…ㇿ).
        '\u{31F0}'..='\u{31FF}' => true,
        // Half-width katakana ｦ…ﾟ (including the half-width prolonged sound mark).
        '\u{FF66}'..='\u{FF9F}' => true,
        _ => false,
    }
}

/// Hiragana or katakana (including ー); see the module notes for what is not kana.
pub fn is_kana(c: char) -> bool {
    is_hiragana(c) || is_katakana(c)
}

/// CJK ideographs and the marks that are read together with them (々, 〆, ヵ, ヶ, 〇).
pub fn is_kanji(c: char) -> bool {
    matches!(
        c,
        '\u{4E00}'..='\u{9FFF}'
            | '\u{3400}'..='\u{4DBF}'
            | '\u{F900}'..='\u{FAFF}'
            | '\u{20000}'..='\u{2A6DF}'
            | '\u{2A700}'..='\u{2EBEF}'
            | '\u{30000}'..='\u{3134F}'
            | '\u{3005}'
            | '\u{3006}'
            | '\u{3007}'
            | '\u{30F5}'
            | '\u{30F6}'
    )
}

/// Katakana → hiragana by the 0x60 offset (ァ…ヶ); everything else, ー included, is kept.
pub fn kata_to_hira(c: char) -> char {
    match c {
        '\u{30A1}'..='\u{30F6}' | '\u{30FD}'..='\u{30FE}' => char::from_u32(c as u32 - 0x60).unwrap_or(c),
        _ => c,
    }
}

/// A whole string in hiragana (see [`kata_to_hira`]).
pub fn to_hiragana(s: &str) -> String {
    s.chars().map(kata_to_hira).collect()
}

/// True when `s` is not empty and every character is kana.
pub fn is_all_kana(s: &str) -> bool {
    !s.is_empty() && s.chars().all(is_kana)
}

/// True when `s` contains a kanji (see [`is_kanji`]).
pub fn has_kanji(s: &str) -> bool {
    s.chars().any(is_kanji)
}

/// Small kana that never start a line (ぁぃぅぇぉっゃゅょゎ and their katakana forms, ゕゖ, ヵヶ).
pub fn is_small_kana(c: char) -> bool {
    matches!(
        c,
        'ぁ' | 'ぃ'
            | 'ぅ'
            | 'ぇ'
            | 'ぉ'
            | 'っ'
            | 'ゃ'
            | 'ゅ'
            | 'ょ'
            | 'ゎ'
            | 'ゕ'
            | 'ゖ'
            | 'ァ'
            | 'ィ'
            | 'ゥ'
            | 'ェ'
            | 'ォ'
            | 'ッ'
            | 'ャ'
            | 'ュ'
            | 'ョ'
            | 'ヮ'
            | 'ヵ'
            | 'ヶ'
            | '\u{31F0}'..='\u{31FF}'
            | 'ｧ'..='ｯ'
    )
}

/// Letter counts used to tell a Japanese text track from others.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ScriptCounts {
    pub kana: usize,
    pub kanji: usize,
    /// Every alphabetic character (kana and kanji included).
    pub letters: usize,
}

impl ScriptCounts {
    pub fn of(text: &str) -> Self {
        let mut c = ScriptCounts::default();
        for ch in text.chars() {
            if is_kana(ch) && ch != 'ー' {
                c.kana += 1;
                c.letters += 1;
            } else if is_kanji(ch) {
                c.kanji += 1;
                c.letters += 1;
            } else if ch.is_alphabetic() {
                c.letters += 1;
            }
        }
        c
    }
}

/// The language test for a subtitle track without a language tag: among the sampled events, at
/// least one contains kana and, over all of them, kana plus kanji make up at least 30 % of the
/// letters. Requiring kana keeps Chinese tracks (kanji only) out.
pub fn looks_japanese<'a>(events: impl IntoIterator<Item = &'a str>) -> bool {
    let mut any_kana = false;
    let mut total = ScriptCounts::default();
    for e in events {
        let c = ScriptCounts::of(e);
        any_kana |= c.kana > 0;
        total.kana += c.kana;
        total.kanji += c.kanji;
        total.letters += c.letters;
    }
    any_kana && total.letters > 0 && (total.kana + total.kanji) * 10 >= total.letters * 3
}

/// A language tag of a Japanese track (`jpn`, `ja`, `jp`, also `ja-JP` style tags).
pub fn is_japanese_language(tag: &str) -> bool {
    let t = tag.trim().to_ascii_lowercase();
    let primary = t.split(['-', '_']).next().unwrap_or("");
    matches!(primary, "jpn" | "ja" | "jp")
}

/// A missing language tag (`""` or `und`).
pub fn is_unknown_language(tag: &str) -> bool {
    let t = tag.trim().to_ascii_lowercase();
    t.is_empty() || t == "und" || t == "unknown"
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classes() {
        for c in ['あ', 'ん', 'ゝ', 'ア', 'ン', 'ー', 'ｱ'] {
            assert!(is_kana(c), "{c} is kana");
        }
        for c in ['ヶ', 'ヵ', '々', '〆', '漢', '字'] {
            assert!(!is_kana(c), "{c} is not kana");
            assert!(is_kanji(c), "{c} counts as kanji");
        }
        for c in ['a', '1', '１', '。', '「', ' '] {
            assert!(!is_kana(c) && !is_kanji(c), "{c} is neither");
        }
    }

    #[test]
    fn katakana_to_hiragana() {
        assert_eq!(to_hiragana("カタカナ"), "かたかな");
        assert_eq!(to_hiragana("ラーメン"), "らーめん");
        assert_eq!(to_hiragana("ヴ"), "ゔ");
        assert_eq!(to_hiragana("abc漢字"), "abc漢字");
        // ヶ maps by the offset too (ゖ), but it never appears in a reading.
        assert_eq!(kata_to_hira('ー'), 'ー');
    }

    #[test]
    fn japanese_detection_needs_kana() {
        assert!(looks_japanese(["今日はいい天気ですね。"]));
        assert!(looks_japanese(["Hello", "そうだね"]));
        // Chinese: kanji only.
        assert!(!looks_japanese(["今天天气很好。", "我们走吧"]));
        // English with one stray kana is far under 30 %.
        assert!(!looks_japanese(["This is a long English sentence with one あ in it"]));
        assert!(!looks_japanese(Vec::<&str>::new()));
    }

    #[test]
    fn language_tags() {
        for t in ["jpn", "ja", "jp", "JA", "ja-JP"] {
            assert!(is_japanese_language(t), "{t}");
        }
        for t in ["eng", "zho", "jav", ""] {
            assert!(!is_japanese_language(t), "{t}");
        }
        assert!(is_unknown_language("und"));
        assert!(is_unknown_language(""));
        assert!(!is_unknown_language("eng"));
    }

    #[test]
    fn small_kana() {
        assert!(is_small_kana('っ') && is_small_kana('ョ') && is_small_kana('ｯ'));
        assert!(!is_small_kana('つ') && !is_small_kana('ア'));
    }
}
