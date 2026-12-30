//! Names for saved frames (docs/superpowers/specs/2026-12-26-playback.md, part E).

use std::path::{Path, PathBuf};

use jellyfin_api::models::{BaseItemDto, BaseItemKind};

/// The longest title part, in characters.
const TITLE_MAX: usize = 100;

/// `{series} S01E05 00-12-34.567.png`, or `{title} (2024) 00-12-34.567.png`.
pub fn file_name(item: &BaseItemDto, secs: f64) -> String {
    format!("{} {}.png", title(item), time(secs))
}

/// `name` in `dir`, or `name (2)`, `name (3)`… when it is there already.
pub fn free_path(dir: &Path, name: &str) -> PathBuf {
    free_path_by(dir, name, &|p| p.exists())
}

fn free_path_by(dir: &Path, name: &str, taken: &dyn Fn(&Path) -> bool) -> PathBuf {
    let first = dir.join(name);
    if !taken(&first) {
        return first;
    }
    let (stem, ext) = name.rsplit_once('.').unwrap_or((name, "png"));
    (2..).map(|n| dir.join(format!("{stem} ({n}).{ext}"))).find(|p| !taken(p)).expect("endless")
}

fn title(item: &BaseItemDto) -> String {
    let name = item.name.as_deref().unwrap_or_default();
    if item.r#type == Some(BaseItemKind::Episode)
        && let Some(series) = item.series_name.as_deref().filter(|s| !s.trim().is_empty())
    {
        let number = match (item.parent_index_number, item.index_number) {
            (Some(s), Some(e)) => format!("S{s:02}E{e:02}{}", last(item, e)),
            (None, Some(e)) => format!("E{e:02}{}", last(item, e)),
            // Without a number only the episode's name tells it apart.
            _ => return shorten(&clean(&format!("{series} {name}")), TITLE_MAX),
        };
        return format!("{} {number}", shorten(&clean(series), TITLE_MAX));
    }
    let title = shorten(&clean(name), TITLE_MAX);
    match item.production_year {
        // (A film without metadata is called like its folder, with the year.)
        Some(y) if !title.ends_with(&format!("({y})")) => format!("{title} ({y})"),
        _ => title,
    }
}

/// Two episodes in one file: `-E06`.
fn last(item: &BaseItemDto, first: i32) -> String {
    item.index_number_end.filter(|l| *l > first).map(|l| format!("-E{l:02}")).unwrap_or_default()
}

/// `00-12-34.567`
fn time(secs: f64) -> String {
    let ms = if secs.is_finite() { (secs.max(0.0) * 1000.0).round() as u64 } else { 0 };
    let (s, ms) = (ms / 1000, ms % 1000);
    format!("{:02}-{:02}-{:02}.{ms:03}", s / 3600, s / 60 % 60, s % 60)
}

/// Without characters a file name can't have on Windows, macOS or Linux, and without names Windows
/// keeps for itself.
fn clean(text: &str) -> String {
    let text: String = text.chars().map(|c| if c.is_control() || r#"<>:"/\|?*"#.contains(c) { '_' } else { c }).collect();
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let text = text.trim_matches(|c: char| c == '.' || c == ' ');
    if text.is_empty() {
        return "Video".into();
    }
    // `CON`, also with something after a dot: `CON.txt`.
    let device = text.split('.').next().unwrap_or_default().trim_end().to_ascii_uppercase();
    let numbered = |p: &str| device.strip_prefix(p).is_some_and(|n| matches!(n, "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"));
    if matches!(device.as_str(), "CON" | "PRN" | "AUX" | "NUL") || numbered("COM") || numbered("LPT") {
        return format!("_{text}");
    }
    text.into()
}

fn shorten(text: &str, max: usize) -> String {
    text.chars().take(max).collect::<String>().trim_end_matches([' ', '.']).into()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn film(name: &str, year: Option<i32>) -> BaseItemDto {
        BaseItemDto { name: Some(name.into()), production_year: year, r#type: Some(BaseItemKind::Movie), ..Default::default() }
    }

    fn episode(series: &str, name: &str, s: Option<i32>, e: Option<i32>) -> BaseItemDto {
        BaseItemDto {
            series_name: Some(series.into()),
            parent_index_number: s,
            index_number: e,
            r#type: Some(BaseItemKind::Episode),
            ..film(name, Some(2024))
        }
    }

    #[test]
    fn names() {
        assert_eq!(file_name(&film("Heat", Some(1995)), 754.567), "Heat (1995) 00-12-34.567.png");
        assert_eq!(file_name(&film("Heat", None), 0.0), "Heat 00-00-00.000.png");
        assert_eq!(file_name(&episode("Frieren", "The End", Some(1), Some(5)), 3754.5), "Frieren S01E05 01-02-34.500.png");
        assert_eq!(file_name(&episode("Frieren", "The End", None, Some(5)), 1.0), "Frieren E05 00-00-01.000.png");
        assert_eq!(file_name(&episode("Frieren", "The End", Some(0), None), 1.0), "Frieren The End 00-00-01.000.png");
        assert_eq!(file_name(&episode("葬送のフリーレン", "", Some(1), Some(12)), 1.0), "葬送のフリーレン S01E12 00-00-01.000.png");
    }

    #[test]
    fn two_episodes_in_one_file() {
        let e = |end| BaseItemDto { index_number_end: end, ..episode("Frieren", "", Some(1), Some(5)) };
        assert_eq!(title(&e(Some(6))), "Frieren S01E05-E06");
        assert_eq!(title(&e(Some(5))), "Frieren S01E05");
    }

    #[test]
    fn times() {
        assert_eq!(time(59.9996), "00-01-00.000");
        assert_eq!(time(-3.0), "00-00-00.000");
        assert_eq!(time(f64::NAN), "00-00-00.000");
        assert_eq!(time(36_000.001), "10-00-00.001");
    }

    #[test]
    fn characters_a_file_name_cannot_have() {
        assert_eq!(clean(r#"Re:ZERO <a/b\c|d?e*"f">"#), "Re_ZERO _a_b_c_d_e__f__");
        assert_eq!(clean("..What if...?"), "What if..._");
        assert_eq!(clean("Tick,\n\tBoom! . ."), "Tick,__Boom!");
        assert_eq!(clean("Mr. "), "Mr");
        assert_eq!(clean("  a   b "), "a b");
        assert_eq!(clean("..."), "Video");
        assert_eq!(clean(""), "Video");
    }

    #[test]
    fn names_windows_keeps_for_itself() {
        assert_eq!(clean("CON"), "_CON");
        assert_eq!(clean("nul.part"), "_nul.part");
        assert_eq!(clean("Lpt1"), "_Lpt1");
        assert_eq!(clean("COM²"), "_COM²");
        assert_eq!(clean("Con Air"), "Con Air");
        assert_eq!(clean("COM10"), "COM10");
        assert_eq!(clean("Aux Armes"), "Aux Armes");
    }

    #[test]
    fn the_year_is_there_once() {
        assert_eq!(file_name(&film("Test Pattern (2024)", Some(2024)), 1.0), "Test Pattern (2024) 00-00-01.000.png");
    }

    #[test]
    fn long_titles_are_cut() {
        let n = file_name(&film(&"あ".repeat(300), Some(2024)), 1.0);
        assert_eq!(n, format!("{} (2024) 00-00-01.000.png", "あ".repeat(100)));
        let n = file_name(&episode(&"a".repeat(300), "x", Some(1), Some(2)), 1.0);
        assert_eq!(n, format!("{} S01E02 00-00-01.000.png", "a".repeat(100)));
        assert_eq!(shorten("ab. cd", 4), "ab");
    }

    #[test]
    fn a_name_that_is_taken() {
        let dir = Path::new("x");
        let taken = [dir.join("Heat (1995) 00-12-34.567.png"), dir.join("Heat (1995) 00-12-34.567 (2).png")];
        let free = |n: usize| free_path_by(dir, "Heat (1995) 00-12-34.567.png", &|p| taken[..n].iter().any(|t| t == p));
        assert_eq!(free(0), taken[0]);
        assert_eq!(free(1), taken[1]);
        assert_eq!(free(2), dir.join("Heat (1995) 00-12-34.567 (3).png"));
    }
}
