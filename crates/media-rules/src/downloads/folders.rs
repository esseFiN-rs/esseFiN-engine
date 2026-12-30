//! The list of download folders (`download-folders.json`), and which items belong where.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use super::names;

pub const FILE: &str = "download-folders.json";
pub const VERSION: u32 = 1;

fn yes() -> bool {
    true
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Folder {
    pub id: String,
    /// Given by the person. Empty: made from the path, see [`names_shown`].
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub name: String,
    pub path: String,
    /// It has had its `.kurara` file. From then on it is never created anew.
    #[serde(default)]
    pub signed: bool,
    /// New downloads may go here. Off: only what is moved here.
    #[serde(default = "yes")]
    pub new_here: bool,
    /// Bytes. None: automatic.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub keep_free: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at_most: Option<u64>,
    /// Empty: anything.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub takes: Vec<Takes>,
    /// The drive it was last seen on.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub drive: String,
}

/// One rule. A kind this version does not know is kept and matches nothing.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Takes {
    /// movies, shows, music, books, other, library, series
    pub kind: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub id: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub server: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub name: String,
}

/// Measured speed of a drive, bytes per second.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Speed {
    pub read: f64,
    pub write: f64,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct FolderFile {
    #[serde(default)]
    pub version: u32,
    #[serde(default)]
    pub folders: Vec<Folder>,
    /// `downloads.folder` as this version wrote it last. Another value: an older version chose it.
    #[serde(default)]
    pub setting: String,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub speeds: BTreeMap<String, Speed>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Drive {
    pub id: String,
    pub free: Option<u64>,
    pub total: Option<u64>,
    pub cluster: u64,
    /// The largest file it can hold (FAT32).
    pub max_file: Option<u64>,
    pub remote: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub enum Presence {
    /// Not looked at yet, or no answer so far.
    #[default]
    Unknown,
    Here(Drive),
    ReadOnly(Drive),
    Away,
}

impl Presence {
    pub fn drive(&self) -> Option<&Drive> {
        match self {
            Presence::Here(d) | Presence::ReadOnly(d) => Some(d),
            _ => None,
        }
    }
    pub fn here(&self) -> bool {
        matches!(self, Presence::Here(_))
    }
}

/// The item that looks for a folder.
#[derive(Clone, Copy, Debug, Default)]
pub struct What<'a> {
    /// `Movie`, `Episode`, `Audio` …
    pub kind: &'a str,
    pub server: &'a str,
    pub library: Option<&'a str>,
    pub series: Option<&'a str>,
}

/// A rule that takes everything, without being first for it.
pub const ANY: &str = "any";

pub fn group_of(kind: &str) -> &'static str {
    match kind {
        "Movie" => "movies",
        "Episode" | "Season" | "Series" => "shows",
        "Audio" | "MusicAlbum" | "MusicArtist" => "music",
        "Book" | "AudioBook" => "books",
        _ => "other",
    }
}

/// How well the folder fits: series 3, library 2, kind 1, no rules 0. None: it does not take it.
pub fn rank(f: &Folder, w: &What) -> Option<u8> {
    if f.takes.is_empty() {
        return Some(0);
    }
    let same = |t: &Takes, id: Option<&str>| id == Some(t.id.as_str()) && (t.server.is_empty() || t.server == w.server);
    f.takes
        .iter()
        .filter_map(|t| match t.kind.as_str() {
            "series" => same(t, w.series).then_some(3),
            "library" => same(t, w.library).then_some(2),
            // Beside a series or library that has this folder first: everything else too.
            ANY => Some(0),
            k => (k == group_of(w.kind)).then_some(1),
        })
        .max()
}

#[derive(Clone, Debug, PartialEq)]
pub enum Refusal {
    /// The id of the folder it is, is inside of, or is around.
    Same(String),
    Inside(String),
    Around(String),
    TooLong(usize),
}

/// A path to compare: one kind of slash, none at the end, and one case where the system has one.
pub fn plain(path: &str, windows: bool) -> String {
    if !windows {
        return path.trim_end_matches('/').to_owned();
    }
    let p = path.replace('\\', "/");
    let p = p.strip_prefix("//?/UNC/").map(|r| format!("//{r}")).unwrap_or(p);
    p.strip_prefix("//?/").unwrap_or(&p).trim_end_matches('/').to_lowercase()
}

fn below(inner: &str, outer: &str) -> bool {
    inner.strip_prefix(outer).is_some_and(|r| r.starts_with('/'))
}

/// `path` and the known ones are resolved (links, `subst`, junctions).
pub fn check_new(path: &str, known: &[(&Folder, String)], windows: bool) -> Result<(), Refusal> {
    let new = plain(path, windows);
    for (f, p) in known {
        let p = plain(p, windows);
        if p == new {
            return Err(Refusal::Same(f.id.clone()));
        }
        if below(&new, &p) {
            return Err(Refusal::Inside(f.id.clone()));
        }
        if below(&p, &new) {
            return Err(Refusal::Around(f.id.clone()));
        }
    }
    let shown = path.strip_prefix(r"\\?\UNC").or(path.strip_prefix(r"\\?\")).unwrap_or(path);
    if windows && names::length(shown) > names::LONGEST_FOLDER {
        return Err(Refusal::TooLong(names::LONGEST_FOLDER));
    }
    Ok(())
}

/// What the `.kurara` file of a folder says.
#[derive(Clone, Debug, PartialEq)]
pub enum Sign {
    Ours,
    None,
    Other(String),
}

/// What to do with a folder that has no sign.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Unsigned {
    /// It is the one: write the sign.
    Ours,
    /// New and empty: the sign comes with the first download.
    New,
    Away,
}

/// `known`: finished downloads that the list has there, `found`: how many of them are there with
/// their sizes. `lost`: downloads there that count as missing. `there`: the folder exists.
/// `same_drive`: it is on the drive it was last seen on (true if that is not known).
pub fn unsigned(signed: bool, there: bool, same_drive: bool, known: usize, found: usize, lost: usize) -> Unsigned {
    if known == 0 {
        return match (signed, there) {
            (false, true) => Unsigned::New,
            // An older version calls downloads missing if the drive was away.
            (false, false) if lost == 0 => Unsigned::New,
            // Its sign was deleted, and there is no file that says whose folder this is.
            (true, true) if same_drive && lost == 0 => Unsigned::Ours,
            _ => Unsigned::Away,
        };
    }
    // A file or two may have been deleted by hand.
    if there && same_drive && found > 0 && found * 2 >= known { Unsigned::Ours } else { Unsigned::Away }
}

fn folder(path: &str, new_here: bool, id: &mut dyn FnMut() -> String) -> Folder {
    Folder { id: id(), name: String::new(), path: path.to_owned(), signed: false, new_here, keep_free: None, at_most: None, takes: Vec::new(), drive: String::new() }
}

/// The first start with several folders: the folder of the setting, then every other root.
pub fn from_old(setting: &str, roots: &[String], windows: bool, id: &mut dyn FnMut() -> String) -> FolderFile {
    let mut file = FolderFile { version: VERSION, setting: setting.to_owned(), ..Default::default() };
    file.folders.push(folder(setting, true, id));
    for r in roots {
        if !file.folders.iter().any(|f| plain(&f.path, windows) == plain(r, windows)) {
            file.folders.push(folder(r, false, id));
        }
    }
    file
}

/// For each entry (its folder id and its root) the id of its folder; adds folders for unknown roots.
/// An older version drops the ids and may have changed the setting, which is where it puts new ones.
pub fn relink(file: &mut FolderFile, setting: &str, entries: &[(Option<&str>, Option<&str>)], windows: bool, id: &mut dyn FnMut() -> String) -> Vec<String> {
    let same = |a: &str, b: &str| plain(a, windows) == plain(b, windows);
    if file.folders.is_empty() {
        *file = from_old(setting, &[], windows, id);
    } else if !same(&file.setting, setting) {
        let at = match file.folders.iter().position(|f| same(&f.path, setting)) {
            Some(i) => i,
            None => {
                file.folders.push(folder(setting, true, id));
                file.folders.len() - 1
            }
        };
        let mut f = file.folders.remove(at);
        f.new_here = true;
        file.folders.insert(0, f);
        file.setting = setting.to_owned();
    }
    file.version = VERSION;
    let first = file.folders.iter().find(|f| same(&f.path, setting)).map_or(file.folders[0].id.clone(), |f| f.id.clone());
    entries
        .iter()
        .map(|(known, root)| {
            if let Some(k) = known.filter(|k| file.folders.iter().any(|f| f.id == *k)) {
                return k.to_owned();
            }
            let Some(root) = root else { return first.clone() };
            if let Some(f) = file.folders.iter().find(|f| same(&f.path, root)) {
                return f.id.clone();
            }
            file.folders.push(folder(root, false, id));
            file.folders[file.folders.len() - 1].id.clone()
        })
        .collect()
}

/// The names as shown: the given one, else the last part of the path; with the drive when two are
/// alike.
pub fn names_shown(folders: &[Folder]) -> Vec<String> {
    let parts = |f: &Folder| -> (String, String) {
        let p = f.path.replace('\\', "/");
        let p = p.trim_end_matches('/');
        let drive = p.split('/').find(|s| !s.is_empty()).unwrap_or("").to_owned();
        (p.rsplit('/').next().unwrap_or(p).to_owned(), drive)
    };
    let short: Vec<String> = folders.iter().map(|f| if f.name.is_empty() { parts(f).0 } else { f.name.clone() }).collect();
    let drive: Vec<String> = folders.iter().zip(&short).map(|(f, s)| if parts(f).1 == *s { s.clone() } else { format!("{s} ({})", parts(f).1) }).collect();
    (0..folders.len())
        .map(|i| {
            let twice = |v: &[String]| v.iter().filter(|n| n.eq_ignore_ascii_case(&v[i])).count() > 1;
            if !twice(&short) {
                short[i].clone()
            } else if !twice(&drive) {
                drive[i].clone()
            } else {
                folders[i].path.clone()
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ids() -> impl FnMut() -> String {
        let mut n = 0;
        move || {
            n += 1;
            format!("f{n}")
        }
    }
    fn at(path: &str) -> Folder {
        folder(path, true, &mut || path.to_owned())
    }

    #[test]
    fn ranks() {
        let t = |kind: &str, id: &str| Takes { kind: kind.into(), id: id.into(), ..Default::default() };
        let mut f = at("a");
        let ep = What { kind: "Episode", server: "s", library: Some("anime"), series: Some("dark") };
        assert_eq!(rank(&f, &ep), Some(0));
        f.takes = vec![t("movies", "")];
        assert_eq!((rank(&f, &ep), rank(&f, &What { kind: "Movie", ..ep })), (None, Some(1)));
        f.takes = vec![t("shows", ""), t("library", "anime")];
        assert_eq!(rank(&f, &ep), Some(2));
        assert_eq!(rank(&f, &What { library: None, ..ep }), Some(1));
        f.takes = vec![t("series", "dark")];
        assert_eq!(rank(&f, &ep), Some(3));
        f.takes.push(t(ANY, ""));
        assert_eq!((rank(&f, &ep), rank(&f, &What { kind: "Movie", series: None, ..ep })), (Some(3), Some(0)));
        f.takes.pop();
        f.takes[0].server = "other".into();
        assert_eq!(rank(&f, &ep), None);
        f.takes = vec![t("from a later version", "x")];
        assert_eq!(rank(&f, &ep), None);
    }

    #[test]
    fn new_folders_are_checked() {
        let (a, b) = (at("a"), at("b"));
        let known = [(&a, r"\\?\D:\Kurara".to_owned()), (&b, r"\\?\UNC\nas\films".to_owned())];
        let no = |p: &str| check_new(p, &known, true).unwrap_err();
        assert_eq!(no(r"d:\kurara\"), Refusal::Same("a".into()));
        assert_eq!(no(r"\\?\D:\Kurara\Sub"), Refusal::Inside("a".into()));
        assert_eq!(no(r"D:\"), Refusal::Around("a".into()));
        assert_eq!(no(r"\\NAS\Films\x"), Refusal::Inside("b".into()));
        assert_eq!(no(&format!(r"E:\{}", "x".repeat(138))), Refusal::TooLong(140));
        assert!(check_new(&format!(r"\\?\E:\{}", "x".repeat(137)), &known, true).is_ok());
        assert!(check_new(r"D:\Kurara2", &known, true).is_ok());
        let known = [(&a, "/mnt/a".to_owned())];
        assert!(check_new("/mnt/A", &known, false).is_ok());
        assert_eq!(check_new("/mnt/a/b", &known, false), Err(Refusal::Inside("a".into())));
    }

    #[test]
    fn a_folder_without_a_sign() {
        use Unsigned::*;
        // Before the first download.
        assert_eq!(unsigned(false, false, true, 0, 0, 0), New);
        assert_eq!(unsigned(false, true, true, 0, 0, 0), New);
        // An old list and its drive: here, away, and called missing by an older version.
        assert_eq!(unsigned(false, true, true, 5, 5, 0), Ours);
        assert_eq!(unsigned(false, true, true, 5, 3, 0), Ours);
        assert_eq!(unsigned(false, true, true, 5, 2, 0), Away);
        assert_eq!(unsigned(false, false, true, 5, 0, 0), Away);
        assert_eq!(unsigned(false, false, true, 0, 0, 7), Away);
        // The sign was deleted; another stick; an empty mount folder.
        assert_eq!(unsigned(true, true, true, 3, 3, 0), Ours);
        assert_eq!(unsigned(true, true, false, 3, 3, 0), Away);
        assert_eq!(unsigned(true, true, true, 3, 0, 0), Away);
        assert_eq!(unsigned(true, false, true, 0, 0, 0), Away);
        assert_eq!(unsigned(true, true, true, 0, 0, 2), Away);
    }

    #[test]
    fn old_lists_get_their_folders() {
        let f = from_old(r"D:\Kurara", &[r"E:\Old".into(), r"d:\kurara\".into(), r"e:\old".into()], true, &mut ids());
        assert_eq!(f.folders.iter().map(|f| (f.path.as_str(), f.new_here)).collect::<Vec<_>>(), [(r"D:\Kurara", true), (r"E:\Old", false)]);
        // Entries of version 1: without a root they are in the folder of the setting.
        let mut f = FolderFile::default();
        let got = relink(&mut f, r"D:\Kurara", &[(None, None), (None, Some(r"E:\Old")), (None, Some(r"E:\Old"))], true, &mut ids());
        assert_eq!((got, f.folders.len(), f.folders[1].new_here), (vec!["f1".to_owned(), "f2".into(), "f2".into()], 2, false));
        // Saved by an older version, which dropped the ids and got another folder.
        let back = f.clone();
        let got = relink(&mut f, r"F:\New", &[(None, Some(r"D:\Kurara")), (None, None), (Some("f2"), None), (Some("gone"), Some(r"E:\Old"))], true, &mut || "n".into());
        assert_eq!(got, ["f1", "n", "f2", "f2"]);
        assert_eq!((f.folders[0].path.as_str(), f.folders[0].new_here, f.folders.len()), (r"F:\New", true, 3));
        // Nothing changed: the file stays as it is.
        let mut same = back.clone();
        relink(&mut same, r"D:\Kurara", &[(None, None)], true, &mut || panic!("no new folder"));
        assert_eq!(same, back);
    }

    #[test]
    fn names_are_told_apart() {
        let mut v = vec![at(r"D:\Jellyfin"), at(r"E:\Media\Jellyfin"), at(r"E:\Films"), at(r"E:\Other\Jellyfin")];
        assert_eq!(names_shown(&v), ["Jellyfin (D:)", r"E:\Media\Jellyfin", "Films", r"E:\Other\Jellyfin"]);
        v.pop();
        assert_eq!(names_shown(&v), ["Jellyfin (D:)", "Jellyfin (E:)", "Films"]);
        v[1].name = "Shows".into();
        assert_eq!(names_shown(&v), ["Jellyfin", "Shows", "Films"]);
        assert_eq!(names_shown(&[at("D:\\")]), ["D:"]);
    }

    #[test]
    fn unknown_fields_and_missing_ones() {
        let f: Folder = serde_json::from_str(r#"{"id":"a","path":"x","later":1}"#).unwrap();
        assert!(f.new_here && !f.signed && f.takes.is_empty());
    }
}
