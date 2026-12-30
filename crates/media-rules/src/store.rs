//! Small JSON files: read once, kept in memory, written by a thread of their own.

use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use serde::Serialize;
use serde::de::DeserializeOwned;

/// How long changes are collected before they are written.
const COLLECT: Duration = Duration::from_millis(200);
/// After a write that failed (full disk).
const TRY_AGAIN: Duration = Duration::from_secs(5);
/// Milliseconds between the tries at a file that another program holds.
pub(crate) const WAITS: &[u64] = &[20, 60];
/// The same at the start, where giving up means going on without the user's data.
const OPEN_WAITS: &[u64] = &[20, 60, 120, 300, 500];
/// From this age on, a temporary file belongs to no write that is still going on.
const LEFT_OVER: Duration = Duration::from_secs(60);

/// Writes `data` to a temporary file beside `path`, flushes it and renames it over `path`, so
/// that the old file stays whole until the new one is. Creates the folder.
pub fn write_atomic(path: &Path, data: &[u8]) -> io::Result<()> {
    let temp = write_beside(path, data)?;
    patient(WAITS, || std::fs::rename(&temp, path)).inspect_err(|_| {
        let _ = std::fs::remove_file(&temp);
    })
}

/// The first half of [`write_atomic`].
fn write_beside(path: &Path, data: &[u8]) -> io::Result<PathBuf> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    temp_beside(path, data)
}

/// The same in a folder that must be there.
pub(crate) fn temp_beside(path: &Path, data: &[u8]) -> io::Result<PathBuf> {
    static COUNT: AtomicU32 = AtomicU32::new(0);
    let mut name = path.as_os_str().to_owned();
    name.push(format!(".{}-{}.tmp", std::process::id(), COUNT.fetch_add(1, Ordering::Relaxed)));
    let temp = PathBuf::from(name);
    let written = std::fs::File::create(&temp).and_then(|mut f| {
        f.write_all(data)?;
        f.sync_all()
    });
    match written {
        Ok(()) => Ok(temp),
        Err(e) => {
            let _ = std::fs::remove_file(&temp);
            Err(e)
        }
    }
}

/// Virus scanners and backups hold a file for a moment on Windows: some more tries.
pub(crate) fn patient<R>(waits: &[u64], mut f: impl FnMut() -> io::Result<R>) -> io::Result<R> {
    for &wait in waits {
        match f() {
            // 32: ERROR_SHARING_VIOLATION
            Err(e) if cfg!(windows) && (e.kind() == io::ErrorKind::PermissionDenied || e.raw_os_error() == Some(32)) => {
                std::thread::sleep(Duration::from_millis(wait));
            }
            done => return done,
        }
    }
    f()
}

/// Temporary files of a process that ended while it was writing. A new one stays: a second Kurara
/// may get this far before it finds the first, and the first may be writing.
fn remove_leftovers(path: &Path) {
    let (Some(dir), Some(name)) = (path.parent(), path.file_name().and_then(|n| n.to_str())) else { return };
    let own = format!("{}-", std::process::id());
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let file = entry.file_name();
        let middle = file.to_str().and_then(|f| f.strip_prefix(name)?.strip_prefix('.')?.strip_suffix(".tmp"));
        let old = || entry.metadata().and_then(|m| m.modified()).is_ok_and(|t| t.elapsed().is_ok_and(|age| age > LEFT_OVER));
        if middle.is_some_and(|m| !m.starts_with(&own) && m.bytes().all(|b| b.is_ascii_digit() || b == b'-')) && old() {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

struct State<T> {
    value: T,
    /// Counts the changes; `saved` is the count that is on the disk.
    changes: u64,
    saved: u64,
    stop: bool,
}

#[derive(Default)]
struct Disk {
    /// The file could not be read and has not been set aside yet: it must not be written over.
    unread: bool,
    /// The last write failed. Said once in the log, not at every new try.
    failing: bool,
}

struct Shared<T> {
    path: PathBuf,
    state: Mutex<State<T>>,
    wake: Condvar,
    /// Held during a write.
    disk: Mutex<Disk>,
    writes: AtomicU32,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl<T> Shared<T> {
    fn set_aside(&self) -> io::Result<()> {
        let bad = self.path.with_extension("bad.json");
        match patient(WAITS, || std::fs::rename(&self.path, &bad)) {
            Ok(()) => log::warn!("{} could not be read and is kept as {}", self.path.display(), bad.display()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
        Ok(())
    }
}

impl<T: Serialize + DeserializeOwned + Clone> Shared<T> {
    /// Writes the newest value, unless it is on the disk already.
    fn save(&self) -> io::Result<()> {
        let mut disk = lock(&self.disk);
        let (value, n) = {
            let s = lock(&self.state);
            if s.saved == s.changes {
                return Ok(());
            }
            (s.value.clone(), s.changes)
        };
        let done = serde_json::to_vec(&value).map_err(io::Error::from).and_then(|data| {
            // What cannot be read again (NaN becomes null) would cost everything at the next start.
            serde_json::from_slice::<T>(&data)?;
            if disk.unread {
                self.set_aside()?;
                disk.unread = false;
            }
            write_atomic(&self.path, &data)
        });
        match &done {
            Ok(()) => {
                self.writes.fetch_add(1, Ordering::Relaxed);
                lock(&self.state).saved = n;
            }
            Err(e) if !disk.failing => log::warn!("{} could not be written: {e}", self.path.display()),
            Err(_) => {}
        }
        disk.failing = done.is_err();
        done
    }

    /// The writer thread: ends after `stop`, with everything written.
    fn write_changes(&self) {
        let mut s = lock(&self.state);
        loop {
            while s.saved == s.changes && !s.stop {
                s = self.wake.wait(s).unwrap_or_else(|e| e.into_inner());
            }
            s = self.pause(s, COLLECT);
            let last = s.stop;
            drop(s);
            let done = self.save();
            s = lock(&self.state);
            if last {
                return;
            }
            if done.is_err() {
                s = self.pause(s, TRY_AGAIN);
            }
        }
    }

    /// Waits for `time`, or until `stop`.
    fn pause<'a>(&self, mut s: MutexGuard<'a, State<T>>, time: Duration) -> MutexGuard<'a, State<T>> {
        let end = Instant::now() + time;
        while !s.stop {
            let left = end.saturating_duration_since(Instant::now());
            if left.is_zero() {
                break;
            }
            s = self.wake.wait_timeout(s, left).unwrap_or_else(|e| e.into_inner()).0;
        }
        s
    }
}

/// A value of type `T` and its JSON file. One instance per file. The functions given to `read`,
/// `change` and `change_now` must not use the same `JsonFile` again.
pub struct JsonFile<T> {
    shared: Arc<Shared<T>>,
    /// None: every change is written at once.
    writer: Mutex<Option<JoinHandle<()>>>,
}

impl<T: Serialize + DeserializeOwned + Default + Clone + Send + 'static> JsonFile<T> {
    /// Missing: `T::default()`. Damaged: renamed to `<name>.bad.json`, then `T::default()`. In use
    /// by another program for more than a second: `T::default()`, and the file stays until the
    /// first write, which sets it aside in the same way.
    pub fn open(path: PathBuf) -> Self {
        remove_leftovers(&path);
        let (value, damaged, unread) = match patient(OPEN_WAITS, || std::fs::read(&path)) {
            Ok(data) => match serde_json::from_slice(&data) {
                Ok(v) => (v, false, false),
                Err(e) => {
                    log::warn!("{} is damaged: {e}", path.display());
                    (T::default(), true, true)
                }
            },
            Err(e) if e.kind() == io::ErrorKind::NotFound => (T::default(), false, false),
            Err(e) => {
                log::warn!("{} could not be read: {e}", path.display());
                (T::default(), false, true)
            }
        };
        let shared = Arc::new(Shared {
            path,
            state: Mutex::new(State { value, changes: 0, saved: 0, stop: false }),
            wake: Condvar::new(),
            disk: Mutex::default(),
            writes: AtomicU32::new(0),
        });
        // If it cannot be renamed now, the first write tries again.
        lock(&shared.disk).unread = unread && !(damaged && shared.set_aside().is_ok());
        let thread = shared.clone();
        let writer = std::thread::Builder::new().name("json file".into()).spawn(move || thread.write_changes());
        Self { shared, writer: Mutex::new(writer.inspect_err(|e| log::warn!("no writer thread: {e}")).ok()) }
    }

    pub fn read<R>(&self, f: impl FnOnce(&T) -> R) -> R {
        f(&lock(&self.shared.state).value)
    }

    /// Written within 500 ms on a thread of its own; changes in between become one write. If the
    /// disk is full, the value stays in memory and the write is tried again. The same for a value
    /// that `T` could not be read from again, such as a number that is NaN.
    pub fn change<R>(&self, f: impl FnOnce(&mut T) -> R) -> R {
        let r = self.edit(f);
        if lock(&self.writer).is_some() {
            self.shared.wake.notify_one();
        } else {
            let _ = self.shared.save();
        }
        r
    }

    /// On the disk when this returns. After an error the value is changed in memory only.
    pub fn change_now<R>(&self, f: impl FnOnce(&mut T) -> R) -> io::Result<R> {
        let r = self.edit(f);
        self.shared.save()?;
        Ok(r)
    }

    /// Waits for the last write and ends the thread. Called at quit: Windows ends the threads of a
    /// process before the values of the main thread go, and waiting for one then ends in an abort.
    /// A change after this is written at once.
    pub fn flush(&self) {
        self.end_writer();
        let _ = self.shared.save();
    }

    fn edit<R>(&self, f: impl FnOnce(&mut T) -> R) -> R {
        let mut s = lock(&self.shared.state);
        s.changes += 1;
        f(&mut s.value)
    }
}

impl<T> JsonFile<T> {
    fn end_writer(&self) {
        let writer = lock(&self.writer).take();
        if let Some(w) = writer {
            lock(&self.shared.state).stop = true;
            self.shared.wake.notify_one();
            let _ = w.join();
        }
    }
}

impl<T> Drop for JsonFile<T> {
    fn drop(&mut self) {
        self.end_writer();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    type Map = BTreeMap<String, u32>;

    /// A folder of the test's own, removed at the end.
    struct Folder(PathBuf);
    impl Folder {
        fn new(name: &str) -> Self {
            let d = std::env::temp_dir().join(format!("media-rules-{}-{name}", std::process::id()));
            let _ = std::fs::remove_dir_all(&d);
            std::fs::create_dir_all(&d).unwrap();
            Self(d)
        }
        fn file(&self) -> PathBuf {
            self.0.join("shows.json")
        }
        fn names(&self) -> Vec<String> {
            let mut v: Vec<_> = std::fs::read_dir(&self.0).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
            v.sort();
            v
        }
    }
    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn on_disk(path: &Path) -> Option<Map> {
        serde_json::from_slice(&std::fs::read(path).ok()?).ok()
    }

    #[test]
    fn a_hundred_changes_become_few_writes() {
        let d = Folder::new("many");
        let f = JsonFile::<Map>::open(d.file());
        for n in 0..100 {
            f.change(|m| m.insert("n".into(), n));
        }
        f.flush();
        assert_eq!(on_disk(&d.file()), Some(Map::from([("n".into(), 99)])));
        let writes = f.shared.writes.load(Ordering::Relaxed);
        assert!((1..=5).contains(&writes), "{writes} writes");
        f.flush();
        assert_eq!(f.shared.writes.load(Ordering::Relaxed), writes, "nothing new, nothing written");
        assert_eq!(d.names(), ["shows.json"], "no temporary file is left");
    }

    #[test]
    fn a_change_reaches_the_disk_by_itself() {
        let d = Folder::new("alone");
        let f = JsonFile::<Map>::open(d.file());
        f.change(|m| m.insert("a".into(), 1));
        let end = Instant::now() + Duration::from_secs(10);
        while on_disk(&d.file()).is_none() {
            assert!(Instant::now() < end, "never written");
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(on_disk(&d.file()), Some(Map::from([("a".into(), 1)])));
    }

    #[test]
    fn change_now_and_drop_leave_everything_on_the_disk() {
        let d = Folder::new("now");
        let f = JsonFile::<Map>::open(d.file());
        assert_eq!(f.change_now(|m| m.insert("a".into(), 1)).unwrap(), None);
        assert_eq!(on_disk(&d.file()), Some(Map::from([("a".into(), 1)])));
        f.change(|m| m.insert("b".into(), 2));
        drop(f);
        let f = JsonFile::<Map>::open(d.file());
        assert_eq!(f.read(|m| m.clone()), Map::from([("a".into(), 1), ("b".into(), 2)]));
    }

    #[test]
    fn a_missing_file_is_the_default_and_is_not_made() {
        let d = Folder::new("missing");
        let f = JsonFile::<Map>::open(d.file());
        assert!(f.read(|m| m.is_empty()));
        drop(f);
        assert!(d.names().is_empty());
    }

    #[test]
    fn the_thread_ends_with_the_last_write() {
        let d = Folder::new("quit");
        let f = JsonFile::<Map>::open(d.file());
        f.change(|m| m.insert("a".into(), 1));
        f.flush();
        assert!(lock(&f.writer).is_none());
        assert_eq!(on_disk(&d.file()), Some(Map::from([("a".into(), 1)])));
        f.change(|m| m.insert("b".into(), 2));
        assert_eq!(on_disk(&d.file()).unwrap().len(), 2, "written at once from then on");
    }

    #[test]
    fn a_damaged_file_is_set_aside() {
        let d = Folder::new("damaged");
        std::fs::write(d.file(), b"{\"a\":1,").unwrap();
        let f = JsonFile::<Map>::open(d.file());
        assert!(f.read(|m| m.is_empty()));
        assert_eq!(d.names(), ["shows.bad.json"]);
        f.change_now(|m| m.insert("b".into(), 2)).unwrap();
        assert_eq!(std::fs::read(d.0.join("shows.bad.json")).unwrap(), b"{\"a\":1,");
        assert_eq!(on_disk(&d.file()), Some(Map::from([("b".into(), 2)])));
    }

    /// A file stands where the folder was: every write fails, as on a full disk.
    #[test]
    fn a_disk_that_takes_nothing_keeps_the_value_in_memory() {
        let d = Folder::new("full");
        let sub = d.0.join("sub");
        std::fs::write(&sub, b"").unwrap();
        let f = JsonFile::<Map>::open(sub.join("shows.json"));
        assert!(f.change_now(|m| m.insert("a".into(), 1)).is_err());
        f.change(|m| m.insert("b".into(), 2));
        f.flush();
        let both = Map::from([("a".into(), 1), ("b".into(), 2)]);
        assert_eq!(f.read(|m| m.clone()), both);
        std::fs::remove_file(&sub).unwrap();
        f.flush();
        assert_eq!(on_disk(&sub.join("shows.json")), Some(both), "written once there is room");
    }

    #[test]
    fn ending_between_the_two_steps_leaves_the_old_file() {
        let d = Folder::new("between");
        write_atomic(&d.file(), b"{\"old\":1}").unwrap();
        let temp = write_beside(&d.file(), b"{\"new\":2}").unwrap();
        assert_eq!(on_disk(&d.file()), Some(Map::from([("old".into(), 1)])));
        // The next start is another process.
        let other = d.0.join("shows.json.0-7.tmp");
        std::fs::rename(temp, &other).unwrap();
        std::fs::write(d.0.join("shows.json.notes.tmp"), b"not ours").unwrap();
        let f = JsonFile::<Map>::open(d.file());
        assert_eq!(f.read(|m| m.clone()), Map::from([("old".into(), 1)]));
        assert!(other.exists(), "it may belong to a process that is writing now");
        let hour_ago = std::time::SystemTime::now() - Duration::from_secs(3600);
        std::fs::OpenOptions::new().write(true).open(&other).unwrap().set_modified(hour_ago).unwrap();
        drop(f);
        drop(JsonFile::<Map>::open(d.file()));
        assert_eq!(d.names(), ["shows.json", "shows.json.notes.tmp"]);
    }

    /// Another program has the file for itself for a moment while Kurara starts.
    #[cfg(windows)]
    #[test]
    fn a_file_in_use_at_the_start_is_not_taken_for_damaged() {
        use std::os::windows::fs::OpenOptionsExt;
        let d = Folder::new("in-use");
        std::fs::write(d.file(), b"{\"a\":1}").unwrap();
        let held = std::fs::OpenOptions::new().read(true).share_mode(0).open(d.file()).unwrap();
        std::thread::scope(|s| {
            s.spawn(move || {
                std::thread::sleep(Duration::from_millis(120));
                drop(held);
            });
            let f = JsonFile::<Map>::open(d.file());
            assert_eq!(f.read(|m| m.clone()), Map::from([("a".into(), 1)]));
        });
        assert_eq!(d.names(), ["shows.json"]);
    }

    /// A folder of that name can never be read as a file.
    #[test]
    fn what_cannot_be_read_stays_until_something_is_written() {
        let d = Folder::new("unread");
        std::fs::create_dir(d.file()).unwrap();
        let f = JsonFile::<Map>::open(d.file());
        assert_eq!(d.names(), ["shows.json"], "the next start may be able to read it");
        f.change_now(|m| m.insert("b".into(), 2)).unwrap();
        assert_eq!(d.names(), ["shows.bad.json", "shows.json"]);
        assert_eq!(on_disk(&d.file()), Some(Map::from([("b".into(), 2)])));
    }

    /// JSON has no NaN: it is written as null, which is no number when it is read.
    #[test]
    fn a_value_that_could_not_be_read_again_is_not_written() {
        let d = Folder::new("nan");
        let f = JsonFile::<BTreeMap<String, f64>>::open(d.file());
        f.change_now(|m| m.insert("a".into(), 1.0)).unwrap();
        assert_eq!(f.change_now(|m| m.insert("b".into(), f64::NAN)).unwrap_err().kind(), io::ErrorKind::InvalidData);
        assert_eq!(std::fs::read(d.file()).unwrap(), b"{\"a\":1.0}");
        f.change_now(|m| m.insert("b".into(), 2.0)).unwrap();
        assert_eq!(std::fs::read(d.file()).unwrap(), b"{\"a\":1.0,\"b\":2.0}");
    }

    #[test]
    fn changes_from_many_threads_are_all_kept() {
        let d = Folder::new("threads");
        let f = JsonFile::<Map>::open(d.file());
        std::thread::scope(|s| {
            for t in 0..4 {
                let f = &f;
                s.spawn(move || {
                    for n in 0..10 {
                        if n % 5 == 0 {
                            f.change_now(|m| m.insert(format!("{t}-{n}"), n)).unwrap();
                        } else {
                            f.change(|m| m.insert(format!("{t}-{n}"), n));
                        }
                    }
                });
            }
        });
        f.flush();
        assert_eq!(on_disk(&d.file()).unwrap().len(), 40);
    }
}
