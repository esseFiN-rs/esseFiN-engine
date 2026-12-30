//! Names that stay under the 260 characters of Windows, and names that are free.

/// The longest path of a download folder that Windows leaves enough room behind.
pub const LONGEST_FOLDER: usize = 140;
/// Bytes of one name (file systems of Linux allow 255, the endings of the side files need some).
const LONGEST_NAME: usize = 100;

/// Characters as Windows counts them.
pub fn length(s: &str) -> usize {
    s.encode_utf16().count()
}

/// The longest one of `parts` names below a folder of `root` characters. 205 is what `\Shows\`,
/// `\Season 01\` and `.zh-hans.forced.12.srt.moving` leave of 260.
pub fn longest(root: usize, parts: usize, windows: bool) -> usize {
    if !windows {
        return LONGEST_NAME;
    }
    (205usize.saturating_sub(root) / parts.max(1)).clamp(16, LONGEST_NAME)
}

/// `s` with at most `max` characters and 100 bytes, without a dot or space at the end.
pub fn cut(s: &str, max: usize) -> &str {
    cut_to(s, max, LONGEST_NAME)
}

fn cut_to(s: &str, max: usize, bytes: usize) -> &str {
    let (mut units, mut end) = (0, 0);
    for c in s.chars() {
        units += c.len_utf16();
        if units > max || end + c.len_utf8() > bytes {
            break;
        }
        end += c.len_utf8();
    }
    if end == s.len() { s } else { s[..end].trim_end_matches(['.', ' ']) }
}

/// `Movies`, `Shows` … and `Season 01` are never cut.
fn fixed(place: usize, name: &str) -> bool {
    place == 0 || name.strip_prefix("Season ").is_some_and(|n| n.len() <= 4 && n.bytes().all(|b| b.is_ascii_digit()))
}

/// The folder (relative, with `/`) and the stem of a download, short enough for `root`; and how
/// long the stem may be.
pub fn fit(folder: &str, stem: &str, root: usize, windows: bool) -> (String, String, usize) {
    let parts: Vec<&str> = folder.split('/').filter(|p| !p.is_empty()).collect();
    let free = parts.iter().enumerate().filter(|(i, p)| !fixed(*i, p)).count();
    let max = longest(root, free + 1, windows);
    let folder: Vec<&str> = parts.iter().enumerate().map(|(i, p)| if fixed(i, p) { p } else { cut(p, max) }).collect();
    (folder.join("/"), cut(stem, max).to_owned(), max)
}

/// Try `n` of a name: the stem, then with the id, then with the id and a number.
pub fn free_stem(stem: &str, id: &str, n: usize, max: usize) -> String {
    if n == 0 {
        return stem.to_owned();
    }
    let short: String = id.chars().filter(char::is_ascii_alphanumeric).take(8).collect();
    let end = if n == 1 { format!(" [{short}]") } else { format!(" [{short}] {n}") };
    format!("{}{end}", cut_to(stem, max.saturating_sub(end.len()).max(1), LONGEST_NAME - end.len()))
}

/// Folder and file name of a relative path.
pub fn split(rel: &str) -> (&str, &str) {
    rel.rsplit_once('/').unwrap_or(("", rel))
}

/// The file name without its extension (`.part` is not one).
pub fn stem_of(rel: &str) -> &str {
    let name = split(rel).1;
    let name = name.strip_suffix(".part").unwrap_or(name);
    name.rsplit_once('.').map_or(name, |(s, _)| s)
}

fn join(folder: &str, name: &str) -> String {
    if folder.is_empty() { name.to_owned() } else { format!("{folder}/{name}") }
}

/// `rel`, a file of the download with the media file `media`, below another folder and stem. Files
/// without the stem of the media keep their name; files elsewhere stay where they are.
fn renamed(rel: &str, media: &str, folder: &str, stem: &str) -> String {
    let (dir, name) = split(rel);
    if dir != split(media).0 {
        return rel.to_owned();
    }
    let end = name.strip_prefix(stem_of(media)).filter(|e| e.starts_with(['.', '-']));
    join(folder, &end.map_or(name.to_owned(), |e| format!("{stem}{e}")))
}

/// New names for all `files` of the download `id` below a root of `root` characters. All of them
/// get the same first name of which none is `taken`.
pub fn for_folder(files: &[String], media: &str, id: &str, root: usize, windows: bool, taken: &mut dyn FnMut(&str) -> bool) -> Vec<String> {
    let (folder, stem, max) = fit(split(media).0, stem_of(media), root, windows);
    let mut new = Vec::new();
    for n in 0..1000 {
        let stem = free_stem(&stem, id, n, max);
        new = files.iter().map(|f| renamed(f, media, &folder, &stem)).collect();
        if !new.iter().any(|f| taken(f)) {
            break;
        }
    }
    new
}

/// Another name for one file, for when its own was taken at the last moment.
pub fn beside(rel: &str, n: usize) -> String {
    let (dir, name) = split(rel);
    let (stem, end) = name.split_once('.').map_or((name, ""), |(s, _)| (s, &name[s.len()..]));
    join(dir, &format!("{stem} ({n}){end}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    const ENDS: [&str; 6] = [".zh-hans.forced.12.srt", ".abcdefghijkl.forced.12.srt", "-chapter40.jpg", "-backdrop.jpg", ".mkv.part", ".json"];

    #[test]
    fn the_longest_names_stay_under_260() {
        let long = "x".repeat(300);
        let wide = "漢".repeat(300);
        for n in [3, 40, 100, LONGEST_FOLDER] {
            for name in [&long, &wide] {
                for folder in [format!("Movies/{name}"), format!("Shows/{name}/Season 01"), format!("Shows/{name}/Season 100"), format!("Music/{name}/{name}")] {
                    let (f, s, max) = fit(&folder, name, n, true);
                    for k in [0, 1, 2, 57] {
                        let stem = free_stem(&s, "0123456789", k, max);
                        assert!(length(&stem) <= max && stem.len() <= LONGEST_NAME, "{stem}");
                        for end in ENDS {
                            let whole = n + 1 + length(&f) + 1 + length(&stem) + end.len() + ".moving".len();
                            assert!(whole < 260, "{whole}: {n} {folder:.12} {end}");
                        }
                    }
                    let series: Vec<&str> = f.split('/').take(2).collect();
                    assert!(n + 1 + length(&series.join("/")) + 1 + length(series[1]) + "-poster.jpg.moving".len() < 260);
                }
            }
        }
        // Elsewhere the names are as they were.
        assert_eq!(fit("Movies/Heat (1995)", "Heat (1995)", 200, false).1, "Heat (1995)");
        assert_eq!(cut(&"é".repeat(80), 100).len(), 100);
        assert_eq!(cut("Ends. here", 6), "Ends");
    }

    #[test]
    fn all_files_get_the_same_free_name() {
        let files: Vec<String> = ["Movies/A (1)/A (1).mkv", "Movies/A (1)/A (1).eng.srt", "Movies/A (1)/A (1)-poster.jpg", "Movies/A (1)/other.jpg", "Else/x.jpg"].map(String::from).to_vec();
        let new = for_folder(&files, &files[0], "0123456789ab", 10, true, &mut |_| false);
        assert_eq!(new, files);
        let new = for_folder(&files, &files[0], "0123456789ab", 10, true, &mut |f| f == "Movies/A (1)/A (1)-poster.jpg");
        assert_eq!(new, ["Movies/A (1)/A (1) [01234567].mkv", "Movies/A (1)/A (1) [01234567].eng.srt", "Movies/A (1)/A (1) [01234567]-poster.jpg", "Movies/A (1)/other.jpg", "Else/x.jpg"]);
        let new = for_folder(&files[..2], &files[0], "0123456789ab", 10, true, &mut |f| !f.contains("] 3"));
        assert_eq!(new[0], "Movies/A (1)/A (1) [01234567] 3.mkv");
        assert_eq!(stem_of("a/b.mkv.part"), "b");
        assert_eq!(beside("a/b.eng.srt", 2), "a/b (2).eng.srt");
    }

    #[test]
    fn a_long_name_is_cut_the_same_for_every_episode() {
        let show = "S".repeat(100);
        let f = |e: &str| vec![format!("Shows/{show}/Season 01/{e} - {}.mkv", "t".repeat(80))];
        let a = for_folder(&f("S01E01"), &f("S01E01")[0], "a", 140, true, &mut |_| false);
        let b = for_folder(&f("S01E02"), &f("S01E02")[0], "b", 140, true, &mut |_| false);
        assert_eq!(split(&a[0]).0, split(&b[0]).0);
        assert_eq!(split(&a[0]).0, format!("Shows/{}/Season 01", "S".repeat(32)));
        assert!(a[0].ends_with(".mkv") && a != b);
    }
}
