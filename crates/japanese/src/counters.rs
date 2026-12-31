//! Readings of numbers with counters (一本 いっぽん, 三本 さんぼん, 六匹 ろっぴき, 一人 ひとり, …).
//!
//! The tokenizer reads a numeral and a counter separately (一 イチ + 本 ホン), which misses the
//! sound changes. This table is written from standard counter grammar: the gemination of いち,
//! ろく, はち, じゅう and ひゃく before counters of the か/さ/た/は rows, the は-row's p-sound after
//! that gemination, its voiced form after ん (三, 何, 千, 万), and the irregular day and people
//! counts. A pair with two common readings (一日: いちにち or ついたち) gets the more common one.

/// The row a counter's first sound belongs to, which decides its sound changes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Row {
    /// は-row (本 ほん): gemination before it, p-sound after gemination, voicing after ん.
    H,
    /// か-row (個 こ, 回 かい): gemination before it.
    K,
    /// さ-row (冊 さつ): gemination after いち, はち, じゅう.
    S,
    /// た-row (頭 とう): gemination after いち, はち, じゅう.
    T,
    /// No sound change (枚, 台, 年 …).
    Plain,
}

struct CounterDef {
    surface: &'static str,
    base: &'static str,
    row: Row,
    /// Form after a geminated number (いっ, ろっ, はっ, じゅっ, ひゃっ).
    after_tsu: &'static str,
    /// Form after a number ending in ん (三, 何, 千, 万).
    after_n: &'static str,
}

const fn c(surface: &'static str, base: &'static str, row: Row, after_tsu: &'static str, after_n: &'static str) -> CounterDef {
    CounterDef { surface, base, row, after_tsu, after_n }
}

const COUNTERS: &[CounterDef] = &[
    c("本", "ほん", Row::H, "ぽん", "ぼん"),
    c("匹", "ひき", Row::H, "ぴき", "びき"),
    c("杯", "はい", Row::H, "ぱい", "ばい"),
    c("分", "ふん", Row::H, "ぷん", "ぷん"),
    c("発", "はつ", Row::H, "ぱつ", "ぱつ"),
    c("歩", "ほ", Row::H, "ぽ", "ぽ"),
    c("泊", "はく", Row::H, "ぱく", "ぱく"),
    c("編", "へん", Row::H, "ぺん", "ぺん"),
    c("品", "ひん", Row::H, "ぴん", "ぴん"),
    c("票", "ひょう", Row::H, "ぴょう", "びょう"),
    c("個", "こ", Row::K, "こ", "こ"),
    c("回", "かい", Row::K, "かい", "かい"),
    c("階", "かい", Row::K, "かい", "がい"),
    c("件", "けん", Row::K, "けん", "けん"),
    c("軒", "けん", Row::K, "けん", "げん"),
    c("曲", "きょく", Row::K, "きょく", "きょく"),
    c("課", "か", Row::K, "か", "か"),
    // Months as a duration (一ヶ月 いっかげつ); IPADIC keeps ヶ月 as one morpheme.
    c("ヶ月", "かげつ", Row::K, "かげつ", "かげつ"),
    c("ヵ月", "かげつ", Row::K, "かげつ", "かげつ"),
    c("ケ月", "かげつ", Row::K, "かげつ", "かげつ"),
    c("カ月", "かげつ", Row::K, "かげつ", "かげつ"),
    c("冊", "さつ", Row::S, "さつ", "さつ"),
    c("歳", "さい", Row::S, "さい", "さい"),
    c("才", "さい", Row::S, "さい", "さい"),
    c("足", "そく", Row::S, "そく", "ぞく"),
    c("週", "しゅう", Row::S, "しゅう", "しゅう"),
    c("周", "しゅう", Row::S, "しゅう", "しゅう"),
    c("隻", "せき", Row::S, "せき", "せき"),
    c("頭", "とう", Row::T, "とう", "とう"),
    c("通", "つう", Row::T, "つう", "つう"),
    c("点", "てん", Row::T, "てん", "てん"),
    c("着", "ちゃく", Row::T, "ちゃく", "ちゃく"),
    c("丁", "ちょう", Row::T, "ちょう", "ちょう"),
    c("枚", "まい", Row::Plain, "まい", "まい"),
    c("台", "だい", Row::Plain, "だい", "だい"),
    c("年", "ねん", Row::Plain, "ねん", "ねん"),
    c("円", "えん", Row::Plain, "えん", "えん"),
    c("度", "ど", Row::Plain, "ど", "ど"),
    c("秒", "びょう", Row::Plain, "びょう", "びょう"),
    c("番", "ばん", Row::Plain, "ばん", "ばん"),
    c("話", "わ", Row::Plain, "わ", "わ"),
    c("人", "にん", Row::Plain, "にん", "にん"),
    c("日", "にち", Row::Plain, "にち", "にち"),
    c("時", "じ", Row::Plain, "じ", "じ"),
    c("時間", "じかん", Row::Plain, "じかん", "じかん"),
    c("月", "がつ", Row::Plain, "がつ", "がつ"),
    c("倍", "ばい", Row::Plain, "ばい", "ばい"),
    c("位", "い", Row::Plain, "い", "い"),
    c("名", "めい", Row::Plain, "めい", "めい"),
    c("両", "りょう", Row::Plain, "りょう", "りょう"),
    c("羽", "わ", Row::Plain, "わ", "わ"),
];

/// Whole number+counter words read irregularly. The first reading of an ambiguous pair is the
/// more common one in dialogue.
const WORDS: &[(&str, &str)] = &[
    ("一人", "ひとり"),
    ("二人", "ふたり"),
    ("一日", "いちにち"),
    ("二日", "ふつか"),
    ("三日", "みっか"),
    ("四日", "よっか"),
    ("五日", "いつか"),
    ("六日", "むいか"),
    ("七日", "なのか"),
    ("八日", "ようか"),
    ("九日", "ここのか"),
    ("十日", "とおか"),
    ("十四日", "じゅうよっか"),
    ("二十日", "はつか"),
    ("二十四日", "にじゅうよっか"),
    ("一つ", "ひとつ"),
    ("二つ", "ふたつ"),
];

/// Whether `s` is a counter of the table.
pub fn is_counter(s: &str) -> bool {
    COUNTERS.iter().any(|c| c.surface == s)
}

/// The longest counter of the table that `s` starts with (`時間` before `時`).
pub fn counter_prefix(s: &str) -> Option<&'static str> {
    COUNTERS.iter().filter(|c| s.starts_with(c.surface)).map(|c| c.surface).max_by_key(|c| c.len())
}

/// The kind of the last element of a number, which decides the sound change.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Last {
    Zero,
    Digit(u32),
    Ten,
    Hundred,
    Thousand,
    Man,
    Nan,
}

pub fn is_numeral_char(c: char) -> bool {
    kanji_digit(c).is_some() || matches!(c, '十' | '百' | '千' | '万')
}

fn kanji_digit(c: char) -> Option<u32> {
    Some(match c {
        '〇' | '零' => 0,
        '一' => 1,
        '二' => 2,
        '三' => 3,
        '四' => 4,
        '五' => 5,
        '六' => 6,
        '七' => 7,
        '八' => 8,
        '九' => 9,
        _ => return None,
    })
}

fn ascii_digit(c: char) -> Option<u32> {
    match c {
        '0'..='9' => c.to_digit(10),
        '０'..='９' => Some(c as u32 - '０' as u32),
        _ => None,
    }
}

/// True for a number written in digits (ASCII or full-width).
pub fn is_digit_number(s: &str) -> bool {
    !s.is_empty() && s.chars().all(|c| ascii_digit(c).is_some())
}

/// True for a number written in kanji numerals (or 何).
pub fn is_kanji_number(s: &str) -> bool {
    s == "何" || (!s.is_empty() && s.chars().all(is_numeral_char))
}

/// 〇 and 零 read れい (digit by digit, 二〇二六 is に・れい・に・ろく).
fn digit_reading(d: u32) -> &'static str {
    ["れい", "いち", "に", "さん", "よん", "ご", "ろく", "なな", "はち", "きゅう"][d as usize % 10]
}

/// Reading of a kanji number below 10 000 as components (one per unit and the final digit).
fn group_components(s: &str) -> Option<Vec<String>> {
    let mut out = Vec::new();
    let mut pending: Option<u32> = None;
    for ch in s.chars() {
        if let Some(d) = kanji_digit(ch) {
            if pending.is_some() {
                return None;
            }
            pending = Some(d);
            continue;
        }
        let d = pending.take().unwrap_or(1);
        out.push(match ch {
            '千' => match d {
                1 => "せん".to_owned(),
                3 => "さんぜん".to_owned(),
                8 => "はっせん".to_owned(),
                d => format!("{}せん", digit_reading(d)),
            },
            '百' => match d {
                1 => "ひゃく".to_owned(),
                3 => "さんびゃく".to_owned(),
                6 => "ろっぴゃく".to_owned(),
                8 => "はっぴゃく".to_owned(),
                d => format!("{}ひゃく", digit_reading(d)),
            },
            '十' => match d {
                1 => "じゅう".to_owned(),
                d => format!("{}じゅう", digit_reading(d)),
            },
            _ => return None,
        });
    }
    if let Some(d) = pending {
        out.push(digit_reading(d).to_owned());
    }
    Some(out)
}

/// Reading of a kanji number as components whose last one carries the last element
/// (`二十四` → `["にじゅう", "よん"]`), and that element's kind.
pub fn read_kanji_number(s: &str) -> Option<(Vec<String>, Last)> {
    if s == "何" {
        return Some((vec!["なん".to_owned()], Last::Nan));
    }
    if !is_kanji_number(s) {
        return None;
    }
    let last_char = s.chars().last()?;
    let last = match last_char {
        '十' => Last::Ten,
        '百' => Last::Hundred,
        '千' => Last::Thousand,
        '万' => Last::Man,
        c => match kanji_digit(c)? {
            0 => Last::Zero,
            d => Last::Digit(d),
        },
    };
    // Positional digits (二〇二〇): read digit by digit.
    if !s.chars().any(|c| matches!(c, '十' | '百' | '千' | '万')) {
        let comps = s.chars().filter_map(kanji_digit).map(|d| digit_reading(d).to_owned()).collect::<Vec<_>>();
        return Some((comps, last));
    }
    let mut parts = s.split('万');
    let first = parts.next().unwrap_or("");
    let comps = match parts.next() {
        None => group_components(first)?,
        Some(rest) => {
            if parts.next().is_some() {
                return None;
            }
            let lead = if first.is_empty() { "いち".to_owned() } else { group_components(first)?.concat() };
            let mut v = vec![format!("{lead}まん")];
            v.extend(group_components(rest)?);
            v
        }
    };
    Some((comps, last))
}

/// The last element of a number written in digits.
fn digits_last(s: &str) -> Option<Last> {
    let mut v: u64 = 0;
    for ch in s.chars() {
        v = v.checked_mul(10)?.checked_add(ascii_digit(ch)? as u64)?;
    }
    Some(if v == 0 {
        Last::Zero
    } else if !v.is_multiple_of(10) {
        Last::Digit((v % 10) as u32)
    } else if !v.is_multiple_of(100) {
        Last::Ten
    } else if !v.is_multiple_of(1000) {
        Last::Hundred
    } else if !v.is_multiple_of(10000) {
        Last::Thousand
    } else {
        Last::Man
    })
}

/// The reading of a number followed by a counter.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CounterReading {
    /// One reading over the whole word (一人 ひとり, 二十日 はつか).
    Group(String),
    /// Separate readings of the number and the counter. The number reading is empty for a
    /// number written in digits (digits get no ruby).
    Split { number: String, counter: String },
}

/// Reading of `number` (kanji numerals, 何 or digits) followed by `counter`, with the sound
/// changes; `None` when the counter is not in the table or the number is not one.
pub fn counter_reading(number: &str, counter: &str) -> Option<CounterReading> {
    let word = format!("{number}{counter}");
    if let Some((_, r)) = WORDS.iter().find(|(w, _)| *w == word) {
        return Some(CounterReading::Group((*r).to_owned()));
    }
    let def = COUNTERS.iter().find(|c| c.surface == counter)?;
    let (mut comps, last) = if is_digit_number(number) {
        (Vec::new(), digits_last(number)?)
    } else {
        read_kanji_number(number)?
    };
    let geminating = match last {
        Last::Digit(1) | Last::Digit(8) | Last::Ten => matches!(def.row, Row::H | Row::K | Row::S | Row::T),
        Last::Digit(6) | Last::Hundred => matches!(def.row, Row::H | Row::K),
        _ => false,
    };
    let ends_in_n = matches!(last, Last::Digit(3) | Last::Nan | Last::Thousand | Last::Man);
    let mut counter_text = if geminating {
        def.after_tsu
    } else if ends_in_n {
        def.after_n
    } else {
        def.base
    }
    .to_owned();
    // Irregular number forms before some counters.
    let mut last_number: Option<&str> = None;
    match (last, counter) {
        (Last::Digit(4), "人" | "時" | "年" | "円" | "時間") => last_number = Some("よ"),
        (Last::Digit(4), "月") => last_number = Some("し"),
        (Last::Digit(4), "分" | "泊" | "発" | "編" | "品") => counter_text = def.after_n.to_owned(),
        (Last::Digit(7), "時" | "月") => last_number = Some("しち"),
        (Last::Digit(9), "時" | "時間" | "月") => last_number = Some("く"),
        _ => {}
    }
    if let Some(last_comp) = comps.last_mut() {
        if let Some(n) = last_number {
            // Replace the final digit's reading (二十四 → にじゅう + よ).
            let d = match last {
                Last::Digit(d) => digit_reading(d),
                _ => "",
            };
            if let Some(stem) = last_comp.strip_suffix(d) {
                *last_comp = format!("{stem}{n}");
            }
        } else if geminating {
            let pairs = [
                ("いち", "いっ"),
                ("ろく", "ろっ"),
                ("はち", "はっ"),
                ("じゅう", "じゅっ"),
                ("ひゃく", "ひゃっ"),
                ("びゃく", "びゃっ"),
                ("ぴゃく", "ぴゃっ"),
            ];
            for (from, to) in pairs {
                if let Some(stem) = last_comp.strip_suffix(from) {
                    *last_comp = format!("{stem}{to}");
                    break;
                }
            }
        }
    }
    Some(CounterReading::Split { number: comps.concat(), counter: counter_text })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn split(n: &str, c: &str) -> (String, String) {
        match counter_reading(n, c).unwrap() {
            CounterReading::Split { number, counter } => (number, counter),
            CounterReading::Group(g) => panic!("{n}{c}: group {g}"),
        }
    }

    fn joined(n: &str, c: &str) -> String {
        match counter_reading(n, c).unwrap() {
            CounterReading::Split { number, counter } => number + &counter,
            CounterReading::Group(g) => g,
        }
    }

    #[test]
    fn numbers() {
        let r = |s: &str| read_kanji_number(s).map(|(c, _)| c.concat());
        assert_eq!(r("三").as_deref(), Some("さん"));
        assert_eq!(r("十").as_deref(), Some("じゅう"));
        assert_eq!(r("二十四").as_deref(), Some("にじゅうよん"));
        assert_eq!(r("八百").as_deref(), Some("はっぴゃく"));
        assert_eq!(r("三百").as_deref(), Some("さんびゃく"));
        assert_eq!(r("六百").as_deref(), Some("ろっぴゃく"));
        assert_eq!(r("三千").as_deref(), Some("さんぜん"));
        assert_eq!(r("千九百九十九").as_deref(), Some("せんきゅうひゃくきゅうじゅうきゅう"));
        assert_eq!(r("一万").as_deref(), Some("いちまん"));
        assert_eq!(r("三万五千").as_deref(), Some("さんまんごせん"));
        assert_eq!(r("二〇二六").as_deref(), Some("にれいにろく"));
        assert_eq!(r("〇").as_deref(), Some("れい"));
        assert_eq!(r("何").as_deref(), Some("なん"));
        assert_eq!(r("本"), None);
        assert_eq!(r("三三十"), None);
    }

    #[test]
    fn hon_and_friends() {
        assert_eq!(joined("一", "本"), "いっぽん");
        assert_eq!(joined("二", "本"), "にほん");
        assert_eq!(joined("三", "本"), "さんぼん");
        assert_eq!(joined("四", "本"), "よんほん");
        assert_eq!(joined("六", "本"), "ろっぽん");
        assert_eq!(joined("八", "本"), "はっぽん");
        assert_eq!(joined("十", "本"), "じゅっぽん");
        assert_eq!(joined("百", "本"), "ひゃっぽん");
        assert_eq!(joined("何", "本"), "なんぼん");
        assert_eq!(joined("三百", "本"), "さんびゃっぽん");
        assert_eq!(joined("六", "匹"), "ろっぴき");
        assert_eq!(joined("三", "匹"), "さんびき");
        assert_eq!(joined("一", "杯"), "いっぱい");
        assert_eq!(joined("三", "杯"), "さんばい");
        assert_eq!(joined("三", "分"), "さんぷん");
        assert_eq!(joined("四", "分"), "よんぷん");
        assert_eq!(joined("五", "分"), "ごふん");
        assert_eq!(joined("十", "分"), "じゅっぷん");
        assert_eq!(joined("一", "ヶ月"), "いっかげつ");
        assert_eq!(joined("六", "ヶ月"), "ろっかげつ");
        assert_eq!(joined("三", "ヵ月"), "さんかげつ");
        assert_eq!(joined("何", "ヶ月"), "なんかげつ");
        assert_eq!(joined("一", "発"), "いっぱつ");
        assert_eq!(joined("一", "歩"), "いっぽ");
        assert_eq!(joined("二", "泊"), "にはく");
        assert_eq!(joined("一", "泊"), "いっぱく");
        // 票: voiced after ん, p-sound after gemination, plain after 四.
        assert_eq!(joined("三", "票"), "さんびょう");
        assert_eq!(joined("何", "票"), "なんびょう");
        assert_eq!(joined("一", "票"), "いっぴょう");
        assert_eq!(joined("四", "票"), "よんひょう");
        assert_eq!(joined("四", "泊"), "よんぱく");
    }

    #[test]
    fn other_rows() {
        assert_eq!(joined("一", "個"), "いっこ");
        assert_eq!(joined("六", "個"), "ろっこ");
        assert_eq!(joined("三", "階"), "さんがい");
        assert_eq!(joined("一", "冊"), "いっさつ");
        assert_eq!(joined("六", "冊"), "ろくさつ");
        assert_eq!(joined("八", "歳"), "はっさい");
        assert_eq!(joined("三", "足"), "さんぞく");
        assert_eq!(joined("一", "頭"), "いっとう");
        assert_eq!(joined("二", "枚"), "にまい");
        assert_eq!(joined("四", "人"), "よにん");
        assert_eq!(joined("四", "時"), "よじ");
        assert_eq!(joined("七", "時"), "しちじ");
        assert_eq!(joined("九", "時"), "くじ");
        assert_eq!(joined("四", "月"), "しがつ");
        assert_eq!(joined("二十四", "時間"), "にじゅうよじかん");
    }

    #[test]
    fn irregular_words() {
        assert_eq!(counter_reading("一", "人"), Some(CounterReading::Group("ひとり".into())));
        assert_eq!(counter_reading("二", "人"), Some(CounterReading::Group("ふたり".into())));
        assert_eq!(joined("三", "人"), "さんにん");
        assert_eq!(joined("二十", "日"), "はつか");
        assert_eq!(joined("三", "日"), "みっか");
        // Ambiguous: the more common reading.
        assert_eq!(joined("一", "日"), "いちにち");
        assert_eq!(joined("十五", "日"), "じゅうごにち");
    }

    #[test]
    fn digits_only_read_the_counter() {
        assert_eq!(split("3", "本"), (String::new(), "ぼん".to_owned()));
        assert_eq!(split("1", "本"), (String::new(), "ぽん".to_owned()));
        assert_eq!(split("１０", "分"), (String::new(), "ぷん".to_owned()));
        assert_eq!(split("2", "本"), (String::new(), "ほん".to_owned()));
        assert_eq!(split("8", "個"), (String::new(), "こ".to_owned()));
    }

    #[test]
    fn unknown_counters() {
        assert_eq!(counter_reading("三", "猫"), None);
        assert_eq!(counter_reading("猫", "本"), None);
        assert!(is_counter("本") && !is_counter("猫"));
        assert_eq!(counter_prefix("時間です"), Some("時間"));
    }
}
