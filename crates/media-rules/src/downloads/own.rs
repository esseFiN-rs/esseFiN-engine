//! Whose file it is. The one rule for everything that is deleted or written over in a download folder:
//!
//! **Kurara deletes or replaces a file only if it noted that very file (path, length and time) at the
//! moment when it had written it itself, and the file on the disk still fits that note directly before.**
//!
//! It holds for the media file, every subtitle, all pictures and the infos. No note, or one that does not
//! fit: the file stays. A note is never made from what happens to lie on the disk later. One small file
//! that is left over is better than one that is lost.
//!
//! - [`write`] writes a file and returns its note, [`remove`] deletes one. Nothing else in the downloads
//!   does either to a file with a name that a person may use.
//! - A move ([`super::moving`]) deletes the old copy after it compared it with the new one, whoever wrote
//!   it, so nothing is lost; the note goes along with the file.
//! - Files that are only half there have names that nobody else gives (`.part`, `.moving`, `.tmp`). They
//!   are taken with "only if there is none" and belong to Kurara.
//! - Lists from before the notes, and downloads that were found again without a list: [`Old`] decides
//!   once, at the first look.

use std::io;
use std::path::Path;
use std::time::{Duration, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::disk;
use super::found::KEY;
use super::moving::{Files, Stat, changed};
use crate::store;

/// Length and time (seconds since 1970) of a file when Kurara had written it.
pub type Note = (u64, i64);

/// For what is surely not from Kurara: no file has that length.
pub const NOT_OURS: Note = (u64::MAX, 0);

/// The note of one file, by its path in the download folder.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Noted {
    pub path: String,
    pub len: u64,
    pub time: i64,
}

pub fn find(notes: &[Noted], path: &str) -> Option<Note> {
    notes.iter().find(|n| n.path == path).map(|n| (n.len, n.time))
}

pub fn put(notes: &mut Vec<Noted>, path: &str, note: Note) {
    notes.retain(|n| n.path != path);
    notes.push(Noted { path: path.to_owned(), len: note.0, time: note.1 });
}

/// Whether the file at `path`, which is `now` like this, is still the noted one. Drives with FAT keep the
/// local time, so only there it may be off by quarter hours.
pub fn fits(path: &Path, note: Note, now: Stat) -> bool {
    let near = now.time.checked_sub(note.1).is_some_and(|d| d.abs() <= 3);
    note.0 == now.len && (near || !changed(note, now) && disk::drive_of(path).is_some_and(|d| d.max_file.is_some()))
}

/// Deletes the file if it is the noted one. False: there is none, or it stays.
pub fn remove(files: &dyn Files, path: &Path, note: Option<Note>) -> io::Result<bool> {
    let Some(note) = note else { return Ok(false) };
    match files.stat(path)? {
        Some(now) if fits(path, note, now) => files.remove(path).map(|()| true),
        _ => Ok(false),
    }
}

/// Writes a file, whole or not at all, and returns its note. None: a file is there that is not the noted
/// one, and it stays. The folder must exist.
pub fn write(path: &Path, bytes: &[u8], note: Option<Note>) -> io::Result<Option<Note>> {
    write_at(path, bytes, note, None)
}

/// The same with a time for the file (seconds since 1970).
pub fn write_at(path: &Path, bytes: &[u8], note: Option<Note>, time: Option<i64>) -> io::Result<Option<Note>> {
    let temp = store::temp_beside(path, bytes)?;
    if let Some(t) = time.and_then(|t| UNIX_EPOCH.checked_add(Duration::from_secs(t.try_into().ok()?))) {
        // (Without it the info only counts as somebody's own later, and stays.)
        let _ = std::fs::File::options().write(true).open(&temp).and_then(|f| f.set_modified(t));
    }
    // (Its length and time stay the same when it gets its name. Taken now, they cannot be somebody else's.)
    let done = || -> io::Result<Option<Note>> {
        let s = disk::stat(&temp)?.ok_or(io::ErrorKind::NotFound)?;
        match disk::stat(path)? {
            None => match disk::rename_free(&temp, path, 0) {
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => return Ok(None),
                r => r?,
            },
            Some(now) if note.is_some_and(|n| fits(path, n, now)) => store::patient(store::WAITS, || std::fs::rename(&temp, path))?,
            Some(_) => return Ok(None),
        }
        Ok(Some((s.len, s.time)))
    };
    let r = done();
    if !matches!(r, Ok(Some(_))) {
        let _ = std::fs::remove_file(&temp);
    }
    r
}

/// A download that has no notes: what tells its files from those of a person.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Old {
    pub item: String,
    #[serde(default)]
    pub series: String,
    /// Length of the media file.
    #[serde(default)]
    pub len: Option<u64>,
    /// When it came into the list and when it was done (seconds since 1970). None: it is not done yet.
    pub added: i64,
    #[serde(default)]
    pub done: Option<i64>,
}

impl Old {
    /// Seconds between the last byte of the media file and the note that it is done.
    const NEAR: i64 = 120;
    /// Seconds between the files that a start of a download writes.
    const START: i64 = 60;

    /// The same for one that is not done: what was written beside it came before the last byte of its `.part`.
    pub fn until(self, part: &Path) -> io::Result<Old> {
        let last = || Ok::<_, io::Error>(disk::stat(part)?.filter(|s| s.len > 0).map_or(self.added, |s| s.time));
        Ok(Old { done: Some(self.done.map_or_else(last, Ok)?), ..self })
    }

    /// The media file: its length and its time. (An info beside it says what it is, not that nobody wrote
    /// to it since.)
    pub fn media(&self, path: &Path) -> io::Result<Option<Note>> {
        let Some(s) = disk::stat(path)?.filter(|s| self.len.is_some_and(|n| n == s.len)) else { return Ok(None) };
        let ours = self.done.is_some_and(|t| (t - Self::NEAR..=t + 3).contains(&s.time));
        Ok(ours.then_some((s.len, s.time)))
    }

    /// A file beside it: written before the media file was done, and in one go. An info also says of which
    /// item it is. `shared`: it is of the whole series, and these are the times of the files that were written
    /// for the episode. (2.1.0 wrote the info of the series anew with every episode, and the one of the item at
    /// every start of the download.)
    pub fn beside(&self, path: &Path, shared: Option<&[i64]>) -> io::Result<Option<Note>> {
        let (Some(s), Some(done)) = (disk::stat(path)?, self.done) else { return Ok(None) };
        let mut again = false;
        if path.extension().is_some_and(|e| e.eq_ignore_ascii_case("json")) {
            let Some(info) = info(path, if shared.is_some() { &self.series } else { &self.item }) else { return Ok(None) };
            // One that says the time of the media file got the same time as that.
            if let Some(t) = said(&info).and_then(|n| n.1) {
                return Ok(fits(path, (s.len, t), s).then_some((s.len, s.time)));
            }
            again = match shared {
                Some(times) => times.iter().any(|t| t.abs_diff(s.time) <= Self::START as u64),
                None => info.get(KEY).is_none(),
            };
        }
        let ours = (self.added..=done).contains(&s.time) && (again || in_one_go(path));
        Ok(ours.then_some((s.len, s.time)))
    }
}

/// The info that Kurara saved for this item or series, if the file is that.
fn info(path: &Path, id: &str) -> Option<Value> {
    let v: Value = serde_json::from_slice(&std::fs::read(path).ok()?).ok()?;
    (!id.is_empty() && v.get("Id").and_then(Value::as_str) == Some(id)).then_some(v)
}

/// Length and time of the media file when it was finished, as the info beside it says. An older one says
/// nothing, or only the length.
pub fn said(info: &Value) -> Option<(u64, Option<i64>)> {
    let of = info.get(KEY)?;
    Some((of.get("bytes")?.as_u64().filter(|b| *b > 0)?, of.get("time").and_then(Value::as_i64)))
}

/// Not written to again long after it was made (where the system knows when that was).
fn in_one_go(path: &Path) -> bool {
    let Ok(m) = std::fs::symlink_metadata(path) else { return false };
    let late = m.modified().ok().zip(m.created().ok()).and_then(|(m, c)| m.duration_since(c).ok());
    m.is_file() && late.is_none_or(|d| d <= Duration::from_secs(3))
}

#[cfg(test)]
mod tests {


    use super::super::disk::tests::Dir;
    use super::super::disk::{Real, stat};
    use super::*;

    fn set_time(path: &Path, time: i64) {
        std::fs::File::options().write(true).open(path).unwrap().set_modified(UNIX_EPOCH + Duration::from_secs(time as u64)).unwrap();
    }

    /// What happens to a file after Kurara wrote it, whether there is a note, and whether it may go.
    #[test]
    fn the_rule() {
        type Then = fn(&Path);
        let cases: [(&str, bool, Then, bool); 11] = [
            ("as it was written", true, |_| {}, true),
            ("no note", false, |_| {}, false),
            ("edited", true, |p| std::fs::write(p, "better text").unwrap(), false),
            ("edited, the same length, a little later", true, |p| set_time(p, 1_700_000_040), false),
            // (The clocks of FAT do that; this is no such drive.)
            ("edited, the same length, a quarter hour later", true, |p| set_time(p, 1_700_000_900), false),
            ("the same length, much older", true, |p| set_time(p, 1_600_000_000), false),
            ("another one in its place", true, |p| (std::fs::remove_file(p).unwrap(), std::fs::write(p, "text").unwrap()).1, false),
            ("another one, an old one of theirs", true, |p| (std::fs::remove_file(p).unwrap(), std::fs::write(p, "mine").unwrap(), set_time(p, 1_500_000_000)).2, false),
            ("empty now", true, |p| std::fs::write(p, "").unwrap(), false),
            ("a folder", true, |p| (std::fs::remove_file(p).unwrap(), std::fs::create_dir(p).unwrap()).1, false),
            ("read and closed", true, |p| drop(std::fs::read(p).unwrap()), true),
        ];
        for (what, noted, then, goes) in cases {
            for end in ["mkv", "jpn.2.srt", "json"] {
                let d = Dir::new("rule");
                let p = d.0.join(format!("Film.{end}"));
                let w = write(&p, b"text", None).unwrap().unwrap();
                assert_eq!(w, (4, stat(&p).unwrap().unwrap().time), "{what}");
                set_time(&p, 1_700_000_000);
                then(&p);
                let note = noted.then_some((4, 1_700_000_000));
                let before = std::fs::read(&p).ok();
                // Written over only if it may be deleted too.
                if !goes {
                    assert_eq!(write(&p, b"new", note).unwrap(), None, "{what}");
                    assert_eq!(std::fs::read(&p).ok(), before, "{what}");
                }
                assert_eq!(remove(&Real::default(), &p, note).unwrap(), goes, "{what}: {end}");
                assert_eq!(p.exists(), !goes, "{what}: {end}");
                assert!(std::fs::read_dir(&d.0).unwrap().count() <= 1, "{what}: a rest");
            }
        }
        // Nothing there, and the note of another path.
        let d = Dir::new("rule-none");
        assert!(!remove(&Real::default(), &d.0.join("x"), Some((4, 5))).unwrap());
        let mut notes = Vec::new();
        put(&mut notes, "a/Film.srt", (4, 5));
        put(&mut notes, "a/Film.srt", (6, 7));
        assert_eq!((find(&notes, "a/Film.srt"), find(&notes, "b/Film.srt"), notes.len()), (Some((6, 7)), None, 1));
    }

    #[test]
    fn what_is_written_over_gets_a_new_note() {
        let d = Dir::new("over");
        let p = d.0.join("Film.json");
        let a = write(&p, b"one", None).unwrap();
        assert_eq!(write(&p, b"two!", None).unwrap(), None);
        let b = write(&p, b"two!", a).unwrap();
        assert_eq!((b.unwrap().0, std::fs::read(&p).unwrap()), (4, b"two!".to_vec()));
        assert!(write(&d.0.join("no folder/x"), b"x", None).is_err() && !d.0.join("no folder").exists());
    }

    /// FAT keeps the local time. Drives are told from each other by the largest file that they take.
    #[test]
    fn quarter_hours_count_only_on_fat() {
        let d = Dir::new("fat");
        let p = d.0.join("x");
        std::fs::write(&p, "1234").unwrap();
        let of = |time| fits(&p, (4, 10_000), Stat { len: 4, time });
        assert!(of(10_003) && of(9_997) && !of(10_004) && !of(i64::MIN));
        assert_eq!(of(10_000 + 3600), disk::drive_of(&p).unwrap().max_file.is_some());
        assert!(!fits(&p, NOT_OURS, Stat { len: 4, time: 0 }));
    }

    /// Lists of 2.1.0 know no more than when a download was asked for and when it was done.
    #[test]
    fn files_of_an_old_list() {
        let d = Dir::new("old");
        let now = 1_700_001_000;
        let old = Old { item: "film".into(), series: "show".into(), len: Some(4), added: now - 600, done: Some(now) };
        let put = |name: &str, text: &str, time: i64| {
            let p = d.0.join(name);
            std::fs::write(&p, text).unwrap();
            set_time(&p, time);
            p
        };
        // Subtitles and pictures: written while the download was made.
        for (what, time, ours) in [("made with it", now - 500, true), ("as it was asked for", now - 600, true), ("before", now - 601, false), ("worked on later", now + 1, false), ("within the two minutes of the media file", now + 100, false), ("years before", 1_500_000_000, false)] {
            for name in ["Film.jpn.2.srt", "Film-poster.jpg", "Film-chapter01.jpg"] {
                let p = put(name, "text", time);
                assert_eq!(old.beside(&p, None).unwrap(), ours.then_some((4, time)), "{what}: {name}");
            }
        }
        // Infos say of what they are, too.
        for (text, own, series) in [(r#"{"Id":"film"}"#, true, false), (r#"{"Id":"show"}"#, false, true), (r#"{"Id":"other"}"#, false, false), ("{", false, false), (r#"{"title":"mine"}"#, false, false)] {
            let p = put("Film.json", text, now - 500);
            assert_eq!((old.beside(&p, None).unwrap().is_some(), old.beside(&p, Some(&[])).unwrap().is_some()), (own, series), "{text}");
            // Worked on after the download, or not of this one: it is a person's now, whatever is in it.
            for time in [now + 1, now + 6000, 1_500_000_000] {
                let p = put("Film.json", text, time);
                assert_eq!((old.beside(&p, None).unwrap(), old.beside(&p, Some(&[now - 500])).unwrap()), (None, None), "{text} {time}");
            }
        }
        assert!(info(&put("Film.json", r#"{"Id":""}"#, now), "").is_none());
        // Noted in it after the last byte.
        for (time, ours) in [(now, true), (now + 4, false), (now - 4, false)] {
            let p = put("Film.json", &format!(r#"{{"Id":"film","{KEY}":{{"bytes":4,"time":{now}}}}}"#), time);
            assert_eq!(old.beside(&p, None).unwrap().is_some(), ours);
        }
        // The media file: its length and its time. An info beside it with the right id does not make up for that.
        put("Film.json", r#"{"Id":"film"}"#, now - 500);
        for (what, text, time, ours) in [("in time", "film", now - 100, true), ("too old", "film", now - 121, false), ("another one, an old one of theirs", "film", 1_500_000_000, false), ("new tags, the same length", "film", now + 4, false), ("the same, a day later", "film", now + 86_400, false), ("another length", "a film", now, false)] {
            let p = put("Film.mkv", text, time);
            assert_eq!(old.media(&p).unwrap().is_some(), ours, "{what}");
        }
        assert_eq!(Old { len: None, ..old.clone() }.media(&put("Film.mkv", "film", now)).unwrap(), None);
        // Not done yet: until the last byte that was loaded.
        let half = Old { done: None, ..old.clone() };
        let p = put("Film.srt", "text", now - 500);
        assert_eq!(half.beside(&p, None).unwrap(), None);
        for (part, time, ours) in [("half", now - 400, true), ("half", now - 550, false), ("", now - 400, false)] {
            let part = put("Film.mkv.part", part, time);
            assert_eq!(half.clone().until(&part).unwrap().beside(&p, None).unwrap().is_some(), ours);
        }
        assert_eq!((old.media(&d.0.join("no")).unwrap(), old.beside(&d.0.join("no"), None).unwrap()), (None, None));
    }

    /// Edited while the download was still going on: the system knows when the file was made.
    #[cfg(windows)]
    #[test]
    fn an_old_file_that_was_written_to_again() {
        let d = Dir::new("again");
        let p = d.0.join("Film.srt");
        std::fs::write(&p, "text").unwrap();
        let made = stat(&p).unwrap().unwrap().time;
        let old = Old { item: "film".into(), series: "show".into(), added: made - 1000, done: Some(made + 1000), ..Default::default() };
        assert!(old.beside(&p, None).unwrap().is_some());
        set_time(&p, made + 40);
        assert_eq!(old.beside(&p, None).unwrap(), None);
        // 2.1.0 wrote the info anew when a download went on after a pause. Later versions note what they write.
        let p = d.0.join("Film.json");
        for (text, late, ours) in [(r#"{"Id":"film"}"#.to_owned(), 400, true), (r#"{"Id":"film"}"#.to_owned(), 1001, false), (r#"{"Id":"other"}"#.to_owned(), 400, false), (format!(r#"{{"Id":"film","{KEY}":{{}}}}"#), 400, false)] {
            std::fs::write(&p, &text).unwrap();
            set_time(&p, made + late);
            assert_eq!(old.beside(&p, None).unwrap().is_some(), ours, "{text} {late}");
        }
        // The info of a series keeps the time at which the first episode made it; it was written with this one.
        let p = d.0.join("Show.json");
        std::fs::write(&p, r#"{"Id":"show"}"#).unwrap();
        set_time(&p, made + 400);
        let of = |times: &[i64]| old.beside(&p, Some(times)).unwrap().is_some();
        assert!(of(&[made + 390]) && of(&[made, made + 460]) && !of(&[made + 339, made + 461]) && !of(&[]));
    }
}
