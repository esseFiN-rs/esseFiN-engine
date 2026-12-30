//! A second copy of a download. Before one is offered for deletion, and again right before it is
//! deleted, the disk is asked: the file of the list must be there, whole, and must be another file.

use std::fs::File;
use std::io;
use std::path::{Path, PathBuf};

use super::disk::{Real, look};
use super::folders::Presence;
use super::moving::{Files, Stat, absolute, changed};
use super::names;
use super::own::{self, Note};

/// A finished media file as somebody knows it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Known {
    /// The folder of Kurara that it is in, and its id.
    pub root: PathBuf,
    pub folder: String,
    /// Relative to it.
    pub path: String,
    pub len: u64,
    /// Seconds since 1970.
    pub time: Option<i64>,
}

impl Known {
    pub fn file(&self) -> PathBuf {
        absolute(&self.root, &self.path)
    }
    /// None: there is no such file. Some(false): there is something else.
    fn whole(&self) -> io::Result<Option<bool>> {
        let m = match std::fs::symlink_metadata(self.file()) {
            Ok(m) => m,
            Err(e) if matches!(e.kind(), io::ErrorKind::NotFound | io::ErrorKind::NotADirectory) => return Ok(None),
            Err(e) => return Err(e),
        };
        let time = m.modified().map(super::disk::seconds).ok();
        let same = self.time.is_none_or(|t| time.is_some_and(|now| !changed((self.len, t), Stat { len: m.len(), time: now })));
        Ok(Some(m.is_file() && self.len > 0 && m.len() == self.len && same))
    }
    /// Its folder is really there: with its sign, read now.
    fn folder_there(&self) -> bool {
        look(&self.root, &self.folder).drive().is_some()
    }
}

/// What the disk says about the file of the list and a found one of the same download.
#[derive(Debug)]
pub enum Beside {
    /// Both are whole, and they are two files. The first one cannot go while this lives (Windows).
    Two(File),
    /// The list has it where nothing is any more; the found one is whole.
    Moved,
    /// The found one is whole; the folder that the list has it in is not there.
    Away,
    /// Anything else, also if it cannot be told.
    Unclear,
}

/// Blocking.
pub fn beside(listed: &Known, found: &Known) -> Beside {
    if !matches!(found.whole(), Ok(Some(true))) || !found.folder_there() {
        return Beside::Unclear;
    }
    match listed.whole() {
        Ok(Some(true)) => {}
        // (After the look at the file: a drive that was just pulled has no file either.)
        Ok(None) => match look(&listed.root, &listed.folder) {
            Presence::Here(_) | Presence::ReadOnly(_) => return Beside::Moved,
            Presence::Away => return Beside::Away,
            Presence::Unknown => return Beside::Unclear,
        },
        _ => return Beside::Unclear,
    }
    let (a, b) = (listed.file(), found.file());
    let Ok(held) = hold(&a) else { return Beside::Unclear };
    // Held it is still the one that was looked at. The folder may have gone meanwhile.
    let still = matches!(listed.whole(), Ok(Some(true))) && listed.folder_there();
    if still && could_go(&b) && one_file(&a, &b) == Some(false) { Beside::Two(held) } else { Beside::Unclear }
}

/// Deletes the found one of two files and what is Kurara's beside it ([`own`]): `files` in this order, except
/// those that `keep` names. False: nothing was deleted. Blocking.
pub fn delete(listed: &Known, found: &Known, files: &[(String, Note)], keep: &dyn Fn(&str) -> bool) -> io::Result<bool> {
    let Beside::Two(held) = beside(listed, found) else { return Ok(false) };
    if keep(&found.path) || !look(&found.root, &found.folder).here() {
        return Ok(false);
    }
    let real = Real::default();
    if !own::remove(&real, &found.file(), found.time.map(|t| (found.len, t)))? {
        return Ok(false);
    }
    drop(held);
    for (f, note) in files.iter().filter(|f| f.0 != found.path && !keep(&f.0)) {
        if let Err(e) = own::remove(&real, &absolute(&found.root, f), Some(*note)) {
            log::warn!("{f}: {e}");
        }
    }
    let mut d = names::split(&found.path).0;
    while !d.is_empty() && real.remove_empty_dir(&absolute(&found.root, d)).is_ok() {
        d = names::split(d).0;
    }
    Ok(true)
}

/// Whether two paths lead to one file: a junction or link on the way, a `subst` letter, a mapped drive,
/// a hard link, another spelling. None: that cannot be told. Blocking.
pub fn one_file(a: &Path, b: &Path) -> Option<bool> {
    let ((drive_a, file_a), (drive_b, file_b)) = (identity(a)?, identity(b)?);
    match (drive_a == drive_b, file_a == file_b) {
        (true, same) => Some(same),
        (false, false) => Some(false),
        // The same number on two drives. A server may give each of its shares another drive number.
        (false, true) => None,
    }
}

/// Whether deleting one takes the other: both paths lead to one name of one file, or one is a link to the
/// other. A hard link is a name of its own, so it may go. True as well if that cannot be told. Blocking.
pub fn one_place(a: &Path, b: &Path) -> bool {
    match one_file(a, b) {
        Some(false) => false,
        Some(true) if super::disk::same_place(a, b) => true,
        Some(true) => match (a.parent(), b.parent()) {
            (Some(a), Some(b)) => one_file(a, b) != Some(false),
            _ => true,
        },
        None => in_one_place(a, b),
    }
}

/// For files without numbers: whether one cannot go while the other one is held, or both paths lead to
/// one place. True as well if that cannot be tried.
pub(super) fn in_one_place(a: &Path, b: &Path) -> bool {
    let Ok(_held) = hold(b) else { return true };
    !could_go(a) || super::disk::same_place(a, b)
}

/// Number of the drive and of the file on it.
#[cfg(unix)]
fn identity(path: &Path) -> Option<(u64, u64)> {
    use std::os::unix::fs::MetadataExt;
    let m = std::fs::metadata(path).ok()?;
    Some((m.dev(), m.ino())).filter(|i| i.1 != 0)
}

#[cfg(windows)]
fn identity(path: &Path) -> Option<(u64, u64)> {
    use std::os::windows::fs::OpenOptionsExt;
    use std::os::windows::io::AsRawHandle;

    use windows_sys::Win32::Storage::FileSystem::{BY_HANDLE_FILE_INFORMATION, FILE_FLAG_BACKUP_SEMANTICS, FILE_READ_ATTRIBUTES, GetFileInformationByHandle};
    // (The flag is for folders.)
    let f = std::fs::OpenOptions::new().access_mode(FILE_READ_ATTRIBUTES).custom_flags(FILE_FLAG_BACKUP_SEMANTICS).open(path).ok()?;
    // SAFETY: a structure of numbers; the handle is open.
    let mut i: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
    // SAFETY: the same.
    if unsafe { GetFileInformationByHandle(f.as_raw_handle() as _, &mut i) } == 0 {
        return None;
    }
    let file = (i.nFileIndexHigh as u64) << 32 | i.nFileIndexLow as u64;
    // (Some file systems have no numbers.)
    Some((i.dwVolumeSerialNumber as u64, file)).filter(|_| file != 0 && file != u64::MAX)
}

/// Opens a file so that nobody can delete or rename it, by whatever path.
fn hold(path: &Path) -> io::Result<File> {
    let mut o = std::fs::OpenOptions::new();
    o.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;

        use windows_sys::Win32::Storage::FileSystem::{FILE_SHARE_READ, FILE_SHARE_WRITE};
        o.share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE);
    }
    o.open(path)
}

/// Whether it could be deleted now. While the other file is held that also tells one file by two
/// paths, even where files have no numbers.
#[cfg(windows)]
fn could_go(path: &Path) -> bool {
    use std::os::windows::fs::OpenOptionsExt;

    use windows_sys::Win32::Storage::FileSystem::DELETE;
    std::fs::OpenOptions::new().access_mode(DELETE).open(path).is_ok()
}

#[cfg(not(windows))]
fn could_go(_: &Path) -> bool {
    true
}

#[cfg(test)]
mod tests {
    use super::super::disk::tests::{Dir, link};
    use super::super::disk::write_sign;
    use super::*;

    const FILM: &str = "Movies/Dune/Dune.mkv";

    /// Folder `name` with its sign and the film.
    fn folder(d: &Dir, name: &str, film: Option<&[u8]>) -> Known {
        let root = d.0.join(name);
        std::fs::create_dir_all(root.join("Movies/Dune")).unwrap();
        write_sign(&root, name).unwrap();
        let mut k = Known { root, folder: name.into(), path: FILM.into(), len: 500, time: None };
        if let Some(f) = film {
            std::fs::write(k.file(), f).unwrap();
            k.time = super::super::disk::stat(&k.file()).unwrap().map(|s| s.time);
        }
        k
    }

    fn two(b: &Beside) -> bool {
        matches!(b, Beside::Two(_))
    }

    /// Whatever was asked, it deletes nothing.
    fn nothing_goes(listed: &Known, found: &Known, why: &str) {
        assert!(!two(&beside(listed, found)), "{why}");
        let before = found.file().exists();
        assert!(!delete(listed, found, &[], &|_| false).unwrap(), "{why}");
        assert_eq!(found.file().exists(), before, "{why}");
    }

    #[test]
    fn a_real_second_copy_goes_with_what_is_beside_it() {
        let d = Dir::new("second");
        let (a, b) = (folder(&d, "a", Some(&[7; 500])), folder(&d, "b", Some(&[7; 500])));
        for f in ["Dune.json", "Dune-poster.jpg", "Dune.de.srt", "mine.txt"] {
            std::fs::write(b.root.join("Movies/Dune").join(f), f).unwrap();
        }
        let note = |f: &str| super::super::disk::stat(&b.root.join("Movies/Dune").join(f)).unwrap().map(|s| (s.len, s.time)).unwrap();
        let mut files: Vec<(String, Note)> = ["Dune-poster.jpg", "Dune.de.srt", "Dune.json"].map(|f| (format!("Movies/Dune/{f}"), note(f))).to_vec();
        // Not as it was noted: it stays.
        std::fs::write(b.root.join("Movies/Dune/Dune-logo.png"), "theirs").unwrap();
        files.push(("Movies/Dune/Dune-logo.png".into(), (5, 0)));
        assert!(two(&beside(&a, &b)));
        // Another profile has it.
        assert!(!delete(&a, &b, &files, &|f| f == FILM).unwrap() && b.file().exists());
        assert!(delete(&a, &b, &files, &|f| f.ends_with(".srt")).unwrap());
        assert!(a.file().exists() && !b.file().exists());
        let mut left: Vec<_> = std::fs::read_dir(b.root.join("Movies/Dune")).unwrap().flatten().map(|e| e.file_name().into_string().unwrap()).collect();
        left.sort();
        assert_eq!(left, ["Dune-logo.png", "Dune.de.srt", "mine.txt"]);
        nothing_goes(&a, &b, "it is gone already");
    }

    #[test]
    fn the_only_copy_never_goes() {
        let d = Dir::new("only");
        // Moved by hand.
        let (a, b) = (folder(&d, "a", None), folder(&d, "b", Some(&[7; 500])));
        assert!(matches!(beside(&a, &b), Beside::Moved));
        nothing_goes(&a, &b, "moved by hand");
        // Its folder is away: nothing is said about it.
        std::fs::remove_file(a.root.join(super::super::disk::SIGN)).unwrap();
        assert!(matches!(beside(&a, &b), Beside::Away));
        nothing_goes(&a, &b, "the folder is away");
        write_sign(&a.root, "a").unwrap();
        // Something else with that name: a folder, a short file, one that somebody wrote.
        std::fs::create_dir_all(a.file()).unwrap();
        nothing_goes(&a, &b, "a folder");
        std::fs::remove_dir(a.file()).unwrap();
        std::fs::write(a.file(), [7; 499]).unwrap();
        nothing_goes(&a, &b, "a short one");
        std::fs::write(a.file(), [7; 500]).unwrap();
        let old = Known { time: Some(1_000_000), ..a.clone() };
        nothing_goes(&old, &b, "of another time");
        assert!(two(&beside(&a, &b)));
        // The found one is not what was found.
        nothing_goes(&a, &Known { len: 400, ..b.clone() }, "the found one changed");
        // Empty files are no downloads.
        std::fs::write(a.file(), []).unwrap();
        nothing_goes(&Known { len: 0, ..a.clone() }, &b, "empty");
    }

    #[test]
    fn one_file_by_two_paths_never_goes() {
        let d = Dir::new("one-file");
        let a = folder(&d, "a", Some(&[7; 500]));
        // A junction (a link on other systems) to the folder.
        let at = d.0.join("other");
        link(&at, &a.root);
        let b = Known { root: at.clone(), ..a.clone() };
        assert_eq!((one_file(&a.file(), &b.file()), one_place(&a.file(), &b.file())), (Some(true), true));
        nothing_goes(&a, &b, "a junction");
        // Another spelling.
        let b = Known { root: d.0.join("a/../a"), ..a.clone() };
        nothing_goes(&a, &b, "another spelling");
        if cfg!(windows) {
            let small = PathBuf::from(a.root.to_string_lossy().to_uppercase());
            nothing_goes(&a, &Known { root: small, ..a.clone() }, "capital letters");
            // The same folder over the network path of this PC, if it has one.
            let p = a.root.to_string_lossy().replace('/', "\\");
            let unc = PathBuf::from(format!("\\\\?\\{p}"));
            nothing_goes(&a, &Known { root: unc, ..a.clone() }, "a long path");
        }
        // A hard link in a folder of its own.
        let b = folder(&d, "b", None);
        std::fs::hard_link(a.file(), b.file()).unwrap();
        let b = Known { time: a.time, ..b };
        assert_eq!((one_file(&a.file(), &b.file()), one_place(&a.file(), &b.file())), (Some(true), false));
        // The same one through the junction, too.
        assert!(!one_place(&at.join(FILM), &b.file()));
        nothing_goes(&a, &b, "a hard link");
        assert!(a.file().exists());
        std::fs::remove_dir(&at).or_else(|_| std::fs::remove_file(&at)).unwrap();
    }

    /// Another profile lists a link to our film: without the film the link is nothing.
    #[test]
    fn a_link_to_the_film_itself() {
        let d = Dir::new("link-to-film");
        let (a, b) = (folder(&d, "a", Some(&[7; 500])), folder(&d, "b", None));
        #[cfg(unix)]
        std::os::unix::fs::symlink(a.file(), b.file()).unwrap();
        #[cfg(windows)]
        if std::os::windows::fs::symlink_file(a.file(), b.file()).is_err() {
            return eprintln!("this account may make no links");
        }
        assert_eq!((one_file(&a.file(), &b.file()), one_place(&a.file(), &b.file()), one_place(&b.file(), &a.file())), (Some(true), true, true));
    }

    /// A link that has the name of the listed file.
    #[cfg(unix)]
    #[test]
    fn a_link_is_no_copy() {
        let d = Dir::new("file-link");
        let (a, b) = (folder(&d, "a", None), folder(&d, "b", Some(&[7; 500])));
        std::os::unix::fs::symlink(b.file(), a.file()).unwrap();
        nothing_goes(&a, &b, "a link");
    }

    /// The listed one stays where it is as long as somebody relies on it.
    #[cfg(windows)]
    #[test]
    fn the_listed_file_is_held() {
        let d = Dir::new("held");
        let (a, b) = (folder(&d, "a", Some(&[7; 500])), folder(&d, "b", Some(&[7; 500])));
        let Beside::Two(held) = beside(&a, &b) else { panic!() };
        assert!(std::fs::remove_file(a.file()).is_err() && std::fs::rename(a.file(), d.0.join("x")).is_err());
        // Even where files have no numbers one file is told from two.
        assert!(!could_go(&a.file()) && could_go(&b.file()));
        drop(held);
        // Open in a player that lets nobody delete it.
        let player = hold(&b.file()).unwrap();
        nothing_goes(&a, &b, "the found one is open");
        drop(player);
        assert!(delete(&a, &b, &[], &|_| false).unwrap() && a.file().exists());
    }
}
