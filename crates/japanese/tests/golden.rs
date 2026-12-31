//! Golden test: tokens and ruby for every cue of the hand-written 60-cue SRT and ASS fixtures.
//!
//! Needs the extracted lindera IPADIC (the same download the app makes): set
//! `JAPANESE_TEST_DICT` to its directory. Without it the test is skipped with a message. A
//! missing golden file, or `JAPANESE_BLESS=1`, writes the current output as the new golden file
//! (review the diff before committing it).
//!
//! The golden files record IPADIC's own choices where they are wrong in context; these are not
//! furigana bugs (the app's dictionary pass may correct them): 十分 じゅうぶん (ten minutes
//! here), 降りそう read as 降りる, 角 かく (かど here), 台詞 だいし.

use std::path::{Path, PathBuf};

use japanese::{Kind, Reader, furigana};
use serde_json::{Value, json};

fn fixtures() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests").join("fixtures")
}

fn golden_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests").join("golden")
}

/// Cue texts of an SRT file (lines joined with `\n`).
fn srt_texts(src: &str) -> Vec<String> {
    let src = src.trim_start_matches('\u{feff}').replace("\r\n", "\n");
    src.split("\n\n")
        .filter_map(|block| {
            let mut lines = block.lines().skip_while(|l| !l.contains("-->"));
            lines.next()?;
            let text = lines.collect::<Vec<_>>().join("\n");
            (!text.trim().is_empty()).then_some(text)
        })
        .collect()
}

/// Dialogue texts of the dialogue styles of an ASS file, override blocks removed, `\N` as a
/// line break.
fn ass_texts(src: &str) -> Vec<String> {
    src.lines()
        .filter_map(|l| l.strip_prefix("Dialogue:"))
        .filter_map(|rest| {
            let fields: Vec<&str> = rest.splitn(10, ',').collect();
            let style = fields.get(3)?.trim();
            if style != "Default" && style != "Top" {
                return None;
            }
            let mut out = String::new();
            let mut depth = 0;
            let text = fields.get(9)?.replace("\\N", "\n").replace("\\n", "\n").replace("\\h", "\u{a0}");
            for c in text.chars() {
                match c {
                    '{' => depth += 1,
                    '}' if depth > 0 => depth -= 1,
                    c if depth == 0 => out.push(c),
                    _ => {}
                }
            }
            Some(out)
        })
        .collect()
}

fn run(name: &str, texts: &[String], tokenizer: &Reader) {
    let cues: Vec<Value> = texts
        .iter()
        .map(|t| {
            let (a, tokens) = furigana(t, Some(tokenizer));
            json!({ "input": t, "text": a.text, "given": a.given, "tokens": tokens })
        })
        .collect();
    let actual = Value::Array(cues);
    let path = golden_dir().join(format!("{name}.json"));
    let bless = std::env::var("JAPANESE_BLESS").is_ok_and(|v| v == "1");
    if bless {
        std::fs::create_dir_all(golden_dir()).unwrap();
        std::fs::write(&path, serde_json::to_string_pretty(&actual).unwrap() + "\n").unwrap();
        eprintln!("wrote golden file {}", path.display());
        return;
    }
    if !path.exists() {
        // A missing golden file is a failure: the output is only recorded on request.
        std::fs::create_dir_all(golden_dir()).unwrap();
        let got = path.with_extension("actual.json");
        std::fs::write(&got, serde_json::to_string_pretty(&actual).unwrap() + "\n").unwrap();
        panic!(
            "{name}: no golden file {}; review {} and commit it under that name (or run with JAPANESE_BLESS=1)",
            path.display(),
            got.display()
        );
    }
    let expected: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    if expected != actual {
        let got = path.with_extension("actual.json");
        std::fs::write(&got, serde_json::to_string_pretty(&actual).unwrap() + "\n").unwrap();
        panic!("{name}: output differs from {}; the actual output is in {}", path.display(), got.display());
    }
}

#[test]
fn golden_tokens_and_ruby() {
    let Some(dict) = std::env::var_os("JAPANESE_TEST_DICT") else {
        eprintln!("skipped: set JAPANESE_TEST_DICT to an extracted lindera-ipadic-7.4.2 directory");
        return;
    };
    let tokenizer = Reader::open(Kind::Ipadic, Path::new(&dict)).expect("load IPADIC");
    let srt = srt_texts(&std::fs::read_to_string(fixtures().join("sample-60.ja.srt")).unwrap());
    assert_eq!(srt.len(), 60);
    let ass = ass_texts(&std::fs::read_to_string(fixtures().join("sample-60.ja.ass")).unwrap());
    assert_eq!(ass.len(), 62);
    run("sample-60.srt.tokens", &srt, &tokenizer);
    run("sample-60.ass.tokens", &ass, &tokenizer);
}

#[test]
fn fixtures_parse_without_a_dictionary() {
    let srt = srt_texts(&std::fs::read_to_string(fixtures().join("sample-60.ja.srt")).unwrap());
    assert_eq!(srt.len(), 60);
    assert!(srt.iter().any(|t| t.contains('\n')), "two-line cues");
    let ass = ass_texts(&std::fs::read_to_string(fixtures().join("sample-60.ja.ass")).unwrap());
    // 60 cues plus the two overlapping lines; signs and karaoke are left out.
    assert_eq!(ass.len(), 62);
    assert!(!ass.iter().any(|t| t.contains('{')));
    // Without a tokenizer only the given ruby comes back.
    let (a, tokens) = furigana(&srt[10], None);
    assert_eq!(a.text, "漢字の勉強は難しい。");
    assert_eq!(tokens.len(), 1);
}

/// SudachiDict: `JAPANESE_TEST_SUDACHI` names its folder.
#[test]
fn sudachi_reads_a_film() {
    let Some(dict) = std::env::var_os("JAPANESE_TEST_SUDACHI") else {
        eprintln!("skipped: set JAPANESE_TEST_SUDACHI to an extracted sudachidict directory");
        return;
    };
    let reader = Reader::open(Kind::Sudachi, Path::new(&dict)).expect("load SudachiDict");
    let read = |text: &str| -> Vec<(String, String)> {
        let (a, tokens) = furigana(text, Some(&reader));
        tokens.iter().flat_map(|t| &t.ruby).map(|r| (a.text[r.range.clone()].to_owned(), r.text.clone())).collect()
    };
    let of = |pairs: &[(&str, &str)]| -> Vec<(String, String)> { pairs.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect() };
    assert_eq!(read("（早川(はやかわ) 守(まもる)）\nうん うちの兄貴だよ"), of(&[("早川", "はやかわ"), ("守", "まもる"), ("兄貴", "あにき")]));
    assert_eq!(read("私は明日、何を食べる？"), of(&[("私", "わたし"), ("明日", "あした"), ("何", "なに"), ("食", "た")]));
    assert_eq!(read("三本と一人"), of(&[("三", "さん"), ("本", "ぼん"), ("一人", "ひとり")]));
}
