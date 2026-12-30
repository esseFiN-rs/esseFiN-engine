//! Moving a download to another folder. The old copy goes only when the new one is complete,
//! compared, flushed and named in the saved list; every step can be cut off and is continued from
//! the journal at the next start. Whose file it is: [`own`].

use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU8, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use super::names;
use super::own::{self, Note, Noted, Old};
use crate::store::JsonFile;

pub const FILE: &str = "download-work.json";
pub const VERSION: u32 = 1;

// ---------------------------------------------------------------- the journal

/// The end of a copy that is not finished yet.
pub const UNFINISHED: &str = ".moving";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Phase {
    /// The new files are being written (as `.moving`) and compared.
    #[default]
    Copy,
    /// They get their names, then the list is changed.
    Place,
    /// The list names the new files; the old ones go.
    Clean,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Spot {
    /// Id of the folder.
    pub folder: String,
    /// Its path when the job was made; only to show it.
    #[serde(default)]
    pub root: String,
}

/// One file of a job. Paths are relative to the folders, with `/`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct FileMove {
    pub from: String,
    pub to: String,
    /// The name while it is copied.
    pub temp: String,
    pub bytes: u64,
    /// Seconds since 1970.
    pub time: i64,
    /// So much of the copy is flushed.
    #[serde(default)]
    pub sure: u64,
    /// Belongs to other downloads too (series picture and info).
    #[serde(default)]
    pub shared: bool,
    /// The list names it, but there is no such file.
    #[serde(default)]
    pub absent: bool,
    /// It has its new name already, though the job went back to copying. A shared one: this job brought it.
    #[serde(default)]
    pub named: bool,
    /// A shared one that Kurara noted: the old one may go.
    #[serde(default)]
    pub ours: bool,
}

/// One download on its way. The media file is the last of the files.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Job {
    pub item: String,
    /// When it came into the list: the same item asked for again is another download. 0: not known.
    #[serde(default)]
    pub added: i64,
    pub from: Spot,
    pub to: Spot,
    pub files: Vec<FileMove>,
    #[serde(default)]
    pub phase: Phase,
    /// The same drive: the files get another name, nothing is copied.
    #[serde(default)]
    pub rename: bool,
    /// The `.moving` files exist and are ours.
    #[serde(default)]
    pub made: bool,
    /// Given up: what was copied goes, the old place stays.
    #[serde(default)]
    pub back: bool,
    /// Old and new files were compared since Kurara started: only the old ones still have to go. Not
    /// saved: after a restart nothing is trusted.
    #[serde(skip)]
    pub equal: bool,
    /// The old file could not be deleted at the last try.
    #[serde(skip)]
    pub held: bool,
}

impl Job {
    /// How much of it is done, 0..1: copying and comparing count half each.
    pub fn part(&self) -> f32 {
        let own = || self.files.iter().filter(|f| !f.absent && !f.shared);
        match self.phase {
            _ if self.back => 0.0,
            Phase::Copy => own().map(|f| if f.named { f.bytes } else { f.sure }).sum::<u64>() as f32 / own().map(|f| f.bytes).sum::<u64>().max(1) as f32 / 2.0,
            Phase::Place if self.rename => 0.0,
            Phase::Place | Phase::Clean => 1.0,
        }
    }
    pub fn bytes(&self) -> u64 {
        self.files.iter().filter(|f| !f.absent).map(|f| f.bytes).sum()
    }
    /// What the job still writes at its new place.
    pub fn left(&self) -> u64 {
        if self.rename || self.back || self.phase != Phase::Copy {
            return 0;
        }
        self.files.iter().filter(|f| !f.absent && !f.named).map(|f| f.bytes.saturating_sub(f.sure)).sum()
    }
    /// Whether an entry of the list is the download of this job.
    pub fn is_of(&self, item: &str, added: i64) -> bool {
        self.item == item && (self.added == 0 || self.added == added)
    }
    /// The new path of a file of the list. Unfinished media has `.part` behind its listed path.
    pub fn new_name(&self, old: &str) -> Option<String> {
        if let Some(f) = self.files.iter().find(|f| f.from == old) {
            return Some(f.to.clone());
        }
        let part = format!("{old}.part");
        let f = self.files.iter().find(|f| f.from == part)?;
        Some(f.to.strip_suffix(".part").unwrap_or(&f.to).to_owned())
    }
    /// The same the other way round.
    pub fn old_name(&self, new: &str) -> Option<String> {
        let turned = Job { files: self.files.iter().map(|f| FileMove { from: f.to.clone(), to: f.from.clone(), ..f.clone() }).collect(), ..Default::default() };
        turned.new_name(new)
    }
}

/// A download of a plan that still has to move.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Agreed {
    pub item: String,
    pub from: String,
    pub to: String,
    pub bytes: u64,
}

/// What the person said yes to.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct PlanWork {
    pub id: String,
    /// `room`, `hand`, `tidy`, `folder` (its folder is given up).
    #[serde(default)]
    pub why: String,
    /// Downloads that wait for the room, and the folder it is made in.
    #[serde(default)]
    pub waiting: Vec<String>,
    /// When it was agreed (unix ms).
    #[serde(default)]
    pub time: i64,
    #[serde(default)]
    pub into: String,
    /// All that was agreed; a new plan may use a part of it.
    #[serde(default)]
    pub agreed: Vec<Agreed>,
    #[serde(default)]
    pub todo: Vec<Agreed>,
    #[serde(default)]
    pub job: Option<Job>,
    #[serde(default)]
    pub done: Vec<String>,
    #[serde(default)]
    pub paused: bool,
    /// Folder to take out of the list when all is moved.
    #[serde(default)]
    pub then_forget: String,
}

/// Files of a deleted download that still have to go.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Gone {
    pub item: String,
    #[serde(default)]
    pub name: String,
    pub folder: String,
    pub media: String,
    /// The note of the media file (none for a `.part`).
    #[serde(default)]
    pub stamp: Option<Note>,
    /// The other files, each with its note.
    #[serde(default)]
    pub files: Vec<(String, Option<Note>)>,
    /// From an old list that nobody looked at yet: this decides about what has no note.
    #[serde(default)]
    pub old: Option<Old>,
}

impl Gone {
    /// What the notes of an old list would be. One that it had must fit as well.
    fn decided(&self, root: &Path) -> io::Result<Gone> {
        let Some(old) = self.old.clone() else { return Ok(self.clone()) };
        let old = old.until(&absolute(root, &self.media))?;
        let dir = names::split(&self.media).0;
        let shared = |rel: &str| names::split(rel).0 != dir;
        let mut g = Gone { old: None, ..self.clone() };
        let p = absolute(root, &g.media);
        g.stamp = old.media(&p)?.filter(|n| g.stamp.is_none_or(|had| own::fits(&p, had, Stat { len: n.0, time: n.1 })));
        let decide = |f: &mut (String, Option<Note>), times: Option<&[i64]>| {
            let p = absolute(root, &f.0);
            f.1 = old.beside(&p, times)?.filter(|n| f.1.is_none_or(|had| own::fits(&p, had, Stat { len: n.0, time: n.1 })));
            Ok::<_, io::Error>(f.1.map(|n| n.1))
        };
        let (own, series): (Vec<_>, Vec<_>) = g.files.iter_mut().partition(|f| !shared(&f.0));
        let mut times = Vec::new();
        for f in own {
            times.extend(decide(f, None)?);
        }
        for f in series {
            decide(f, Some(&times))?;
        }
        Ok(g)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Work {
    #[serde(default)]
    pub version: u32,
    #[serde(default)]
    pub plans: Vec<PlanWork>,
    #[serde(default)]
    pub gone: Vec<Gone>,
}

impl Work {
    pub fn job(&self, item: &str) -> Option<&Job> {
        self.plans.iter().filter_map(|p| p.job.as_ref()).find(|j| j.item == item)
    }
    /// An item that is moving or about to.
    pub fn holds(&self, item: &str) -> bool {
        self.job(item).is_some() || self.plans.iter().any(|p| p.todo.iter().any(|t| t.item == item))
    }
}

/// Where the job is written down before each step.
pub trait Journal {
    fn job(&self, item: &str) -> Option<Job>;
    /// On the disk when this returns.
    fn write(&self, job: &Job) -> io::Result<()>;
    /// The job is over; `moved`: the download is at its new place.
    fn end(&self, item: &str, moved: bool) -> io::Result<()>;
}

impl Journal for JsonFile<Work> {
    fn job(&self, item: &str) -> Option<Job> {
        self.read(|w| w.job(item).cloned())
    }
    fn write(&self, job: &Job) -> io::Result<()> {
        self.change_now(|w| {
            let j = w.plans.iter_mut().filter_map(|p| p.job.as_mut()).find(|j| j.item == job.item).ok_or_else(gone)?;
            // (Given up from outside: that stays noted until it is too late for it.)
            let back = j.back && job.phase != Phase::Clean;
            *j = job.clone();
            j.back |= back;
            Ok(())
        })?
    }
    fn end(&self, item: &str, moved: bool) -> io::Result<()> {
        self.change_now(|w| {
            for p in &mut w.plans {
                if p.job.as_ref().is_some_and(|j| j.item == item) {
                    p.job = None;
                    if moved {
                        p.done.push(item.to_owned());
                    }
                }
            }
        })
    }
}

// ---------------------------------------------------------------- files

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Stat {
    pub len: u64,
    /// Seconds since 1970.
    pub time: i64,
}

/// Whether a file is no longer the one that was noted: another length, or a time that is off by more
/// than 3 s and not by quarter hours (FAT keeps local time: summer time, travelling).
pub fn changed(noted: (u64, i64), now: Stat) -> bool {
    const QUARTER: i64 = 15 * 60;
    let off = noted.1.saturating_sub(now.time).saturating_abs();
    let near = (off % QUARTER).min(QUARTER - off % QUARTER) <= 3 && off <= 27 * 3600;
    noted.0 != now.len || !near
}

/// A copy in progress.
pub trait Copying {
    /// Writes the next piece. 0: the source is at its end.
    fn piece(&mut self) -> io::Result<u64>;
    fn flush(&mut self) -> io::Result<()>;
    /// Flushes and gives the copy its time.
    fn finish(&mut self, time: i64) -> io::Result<()>;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Compared {
    More(u64),
    Equal,
    Different,
}

pub trait Comparing {
    fn piece(&mut self) -> io::Result<Compared>;
}

/// The file system. Real: [`super::disk::Real`]; the tests cut it off after any call.
pub trait Files: Sync {
    /// None: there is no such file. An error: not known.
    fn stat(&self, path: &Path) -> io::Result<Option<Stat>>;
    /// Creates the folders of `rel` below `root`, never `root` itself.
    fn make_dirs(&self, root: &Path, rel_dir: &str) -> io::Result<()>;
    /// An empty file; `AlreadyExists` if the name is taken.
    fn create_new(&self, path: &Path) -> io::Result<()>;
    /// Copies `from` to the existing file `to` from byte `at` on; what is behind that goes.
    fn copy(&self, from: &Path, to: &Path, at: u64, piece: usize) -> io::Result<Box<dyn Copying>>;
    /// Reads both back from the drives, not from the memory of the system.
    fn compare(&self, a: &Path, b: &Path, piece: usize) -> io::Result<Box<dyn Comparing>>;
    /// `AlreadyExists` if the name is taken.
    fn rename_free(&self, from: &Path, to: &Path) -> io::Result<()>;
    /// Over the empty file that [`Files::rename_free`] left behind when it was cut off.
    fn rename_over_empty(&self, from: &Path, to: &Path) -> io::Result<()>;
    /// Two names of one file (hard links).
    fn same_file(&self, a: &Path, b: &Path) -> io::Result<bool>;
    /// Two paths lead to one file, or that cannot be ruled out: then neither may be deleted.
    fn one_file(&self, a: &Path, b: &Path) -> bool;
    fn remove(&self, path: &Path) -> io::Result<()>;
    /// Removes the folder if it is empty.
    fn remove_empty_dir(&self, path: &Path) -> io::Result<()>;
    fn flush_dir(&self, path: &Path) -> io::Result<()>;
}

/// The list of downloads, seen from a move.
pub trait List: Sync {
    /// The folder that the list names for the download of the job. None: it is not in the list any more.
    fn at(&self, job: &Job) -> io::Result<Option<String>>;
    /// Names the new files (`back`: the old ones again) and saves the list. False: the item is not
    /// in the list. After an error the list is as before.
    fn switch(&self, job: &Job, back: bool) -> io::Result<bool>;
    /// It is playing or open.
    fn busy(&self, item: &str) -> bool;
    /// The path of a folder that is here and can be written, looked at now.
    fn root(&self, folder: &str) -> Option<PathBuf>;
    /// Another download in this folder uses this shared file.
    fn shared(&self, folder: &str, rel: &str, item: &str) -> io::Result<bool>;
    /// Another profile has this file of a folder in its list.
    fn others(&self, folder: &str, rel: &str) -> io::Result<bool>;
}

// ---------------------------------------------------------------- control

const RUN: u8 = 0;
const PAUSE: u8 = 1;
const CANCEL: u8 = 2;

/// Asked from other threads; looked at after each piece.
pub struct Control {
    flag: AtomicU8,
    /// Bytes per second, 0: as fast as it goes.
    pub limit: AtomicU64,
    /// Bytes of a piece, and after how many the copy is flushed and noted.
    pub piece: usize,
    pub flush_every: u64,
}

impl Default for Control {
    fn default() -> Self {
        Control { flag: AtomicU8::new(RUN), limit: AtomicU64::new(0), piece: 1 << 20, flush_every: 256 << 20 }
    }
}

impl Control {
    pub fn pause(&self) {
        let _ = self.flag.compare_exchange(RUN, PAUSE, Ordering::SeqCst, Ordering::SeqCst);
    }
    pub fn cancel(&self) {
        self.flag.store(CANCEL, Ordering::SeqCst);
    }
    fn asked(&self) -> u8 {
        self.flag.load(Ordering::SeqCst)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Progress {
    Copying { done: u64, total: u64 },
    Checking { done: u64, total: u64 },
    /// It is playing.
    Waiting,
}

#[derive(Clone, Debug, PartialEq)]
pub enum End {
    Done,
    /// Goes on later from where it is.
    Paused,
    /// Taken back; the download is where it was.
    Cancelled,
    /// The folder with this id is not here. Goes on when it is.
    Away(String),
    /// Taken back: the drive is full.
    NoRoom,
    /// Taken back: the file is not what Kurara wrote, or not there.
    Changed,
    /// Goes on later; what went wrong.
    Failed(String),
}

fn failed(e: io::Error) -> End {
    End::Failed(e.to_string())
}

pub fn disk_full(e: &io::Error) -> bool {
    // 112: ERROR_DISK_FULL, 39: ERROR_HANDLE_DISK_FULL, 28: ENOSPC, 122 / 69: EDQUOT
    e.kind() == io::ErrorKind::StorageFull
        || e.kind() == io::ErrorKind::QuotaExceeded
        || if cfg!(windows) { matches!(e.raw_os_error(), Some(112 | 39)) } else { e.raw_os_error() == Some(28) }
}

pub fn absolute(root: &Path, rel: &str) -> PathBuf {
    let mut p = root.to_path_buf();
    p.extend(rel.split('/').filter(|s| !s.is_empty() && *s != "." && *s != ".."));
    p
}

// ---------------------------------------------------------------- making a job

/// A download as the list knows it.
#[derive(Clone, Debug, Default)]
pub struct Listed {
    pub item: String,
    /// See [`Job::added`].
    pub added: i64,
    /// The media file, or its `.part`.
    pub media: String,
    /// Length and time of the media file when it was finished.
    pub stamp: Option<(u64, i64)>,
    /// Without a stamp: its length. None: any (a `.part`).
    pub bytes: Option<u64>,
    /// All other files of its own.
    pub files: Vec<String>,
    /// Series picture and info.
    pub shared: Vec<String>,
    /// What is noted of those.
    pub notes: Vec<Noted>,
}

/// The job for one download. `taken`: names that the list has in the new folder. `windows`: its
/// limit for the length of paths holds.
#[allow(clippy::too_many_arguments)]
pub fn make_job(d: &Listed, from: (Spot, &Path), to: (Spot, &Path), rename: bool, windows: bool, files: &dyn Files, taken: &dyn Fn(&str) -> bool) -> Result<Job, End> {
    let stat = |rel: &str| files.stat(&absolute(from.1, rel)).map_err(failed);
    let media = stat(&d.media)?.ok_or(End::Changed)?;
    if d.stamp.map_or(d.bytes.is_some_and(|b| b != media.len), |s| changed(s, media)) {
        return Err(End::Changed);
    }
    let mut own: Vec<String> = d.files.iter().filter(|f| **f != d.media && !d.shared.contains(f)).cloned().collect();
    own.sort();
    own.dedup();
    own.push(d.media.clone());
    let mut error = None;
    let root = names::length(&to.1.to_string_lossy());
    let mut exists = |rel: &str| {
        taken(rel)
            || files.stat(&absolute(to.1, rel)).map(|s| s.is_some()).unwrap_or_else(|e| {
                error = Some(e);
                false
            })
    };
    let new = names::for_folder(&own, &d.media, &d.item, root, windows, &mut |rel| {
        exists(rel) || exists(&format!("{rel}{UNFINISHED}")) || rel.strip_suffix(".part").is_some_and(&mut exists)
    });
    let mut out = Vec::new();
    // The shared files stand in the folder above the season.
    let short = |rel: &str| rel.split('/').take(2).collect::<Vec<_>>().join("/");
    let (old_series, new_series) = (short(&d.media), short(new.last().map_or("", String::as_str)));
    for f in &d.shared {
        let name = names::split(f).1;
        let end = name.strip_prefix(names::split(&old_series).1);
        let to = match end {
            Some(e) if names::split(f).0 == old_series => format!("{new_series}/{}{e}", names::split(&new_series).1),
            _ => f.clone(),
        };
        out.push((f.clone(), to, true));
    }
    out.extend(own.into_iter().zip(new).map(|(a, b)| (a, b, false)));
    let (mut moves, from_root) = (Vec::new(), from.1);
    for (from, to, shared) in out {
        let s = stat(&from)?;
        moves.push(FileMove {
            temp: (0..1000).map(|n| if n == 0 { to.clone() } else { names::beside(&to, n) }).map(|t| format!("{t}{UNFINISHED}")).find(|t| !shared || !exists(t)).unwrap_or_default(),
            bytes: s.map_or(0, |s| s.len),
            time: s.map_or(0, |s| s.time),
            absent: s.is_none(),
            sure: 0,
            named: false,
            ours: shared && s.zip(own::find(&d.notes, &from)).is_some_and(|(s, n)| own::fits(&absolute(from_root, &from), n, s)),
            shared,
            from,
            to,
        });
    }
    if let Some(e) = error {
        return Err(failed(e));
    }
    let phase = if rename { Phase::Place } else { Phase::Copy };
    Ok(Job { item: d.item.clone(), added: d.added, from: from.0, to: to.0, files: moves, phase, rename, ..Default::default() })
}

// ---------------------------------------------------------------- running a job

/// Runs the job of `item` in the journal until it is over or cannot go on.
pub fn run(item: &str, journal: &dyn Journal, files: &dyn Files, list: &dyn List, ctl: &Control, tell: &dyn Fn(Progress)) -> End {
    let Some(job) = journal.job(item) else { return End::Done };
    let mut r = Run { cut_off: job.phase == Phase::Place, job, journal, files, list, ctl, tell, compared: false, bad: 0 };
    let end = match r.go() {
        Err(e) => r.explain(e),
        Ok(end) => end,
    };
    if matches!(end, End::Away(_)) && r.job.equal {
        // Nobody knows what happens to the drive meanwhile.
        r.job.equal = false;
        let _ = r.note();
    }
    // Kept in the journal for later, or taken back and over.
    match end {
        End::Cancelled | End::NoRoom | End::Changed => match r.take_back() {
            Ok(()) => end,
            Err(e) => r.explain(e),
        },
        end => end,
    }
}

struct Run<'a> {
    job: Job,
    journal: &'a dyn Journal,
    files: &'a dyn Files,
    list: &'a dyn List,
    ctl: &'a Control,
    tell: &'a dyn Fn(Progress),
    /// All files were compared in this run, and no drive was away since.
    compared: bool,
    /// An earlier run ended while the files got their names (or the job is only that).
    cut_off: bool,
    /// Copies that were not equal.
    bad: u32,
}

/// Ok(Some): stop here.
type Step = io::Result<Option<End>>;

fn gone() -> io::Error {
    io::Error::new(io::ErrorKind::NotFound, "the folder is not here")
}

impl Run<'_> {
    /// Why it stopped: a folder that is away explains every other error.
    fn explain(&self, e: io::Error) -> End {
        for f in [&self.job.from.folder, &self.job.to.folder] {
            if self.list.root(f).is_none() {
                return End::Away(f.clone());
            }
        }
        if disk_full(&e) && self.job.phase == Phase::Copy { End::NoRoom } else { failed(e) }
    }

    fn roots(&self) -> io::Result<(PathBuf, PathBuf)> {
        let of = |s: &Spot| self.list.root(&s.folder).ok_or_else(gone);
        Ok((of(&self.job.from)?, of(&self.job.to)?))
    }

    fn note(&self) -> io::Result<()> {
        // (A full profile drive is not a full goal.)
        self.journal.write(&self.job).map_err(|e| io::Error::other(e.to_string()))
    }

    fn go(&mut self) -> io::Result<End> {
        // What the journal holds in memory may not be on the disk after an error.
        self.note()?;
        if self.job.back {
            // Given up, but the list has the new place already: then it is finished.
            self.job.back = self.job.phase != Phase::Clean && self.list.at(&self.job)?.is_none_or(|f| f != self.job.to.folder);
            if self.job.back {
                return Ok(End::Cancelled);
            }
        }
        loop {
            let stop = match self.job.phase {
                Phase::Copy => self.copy()?,
                Phase::Place if self.job.rename => self.rename()?,
                Phase::Place => self.place()?,
                Phase::Clean => {
                    if let Some(end) = self.clean()? {
                        return Ok(end);
                    }
                    None
                }
            };
            if let Some(end) = stop {
                return Ok(end);
            }
        }
    }

    /// Asked to stop? A cancel after the comparison comes too late: the job is nearly over.
    fn asked(&self, may_cancel: bool) -> Option<End> {
        match self.ctl.asked() {
            PAUSE => Some(End::Paused),
            CANCEL if may_cancel => Some(End::Cancelled),
            _ => None,
        }
    }

    /// Waits after a piece so that the speed stays under the limit.
    fn hold_back(&self, since: Instant, bytes: u64) {
        let limit = self.ctl.limit.load(Ordering::Relaxed);
        if limit == 0 {
            return;
        }
        let end = since + Duration::from_secs_f64(bytes as f64 / limit as f64);
        loop {
            let left = end.saturating_duration_since(Instant::now());
            if left.is_zero() || self.ctl.asked() != RUN {
                return;
            }
            std::thread::sleep(left.min(Duration::from_millis(50)));
        }
    }

    /// Waits while it is played. None: go on.
    fn wait_for_player(&self) -> Option<End> {
        while self.list.busy(&self.job.item) {
            if let Some(end) = self.asked(self.job.phase != Phase::Clean) {
                return Some(end);
            }
            (self.tell)(Progress::Waiting);
            std::thread::sleep(Duration::from_millis(300));
        }
        None
    }

    /// The files that are copied one by one: neither missing nor shared.
    fn own(&self) -> Vec<usize> {
        (0..self.job.files.len()).filter(|i| !self.job.files[*i].absent && !self.job.files[*i].shared).collect()
    }

    /// Compares `a` with `b`. Err(end): asked to stop.
    fn equal(&self, a: &Path, b: &Path, seen: &mut u64, total: u64, may_cancel: bool) -> io::Result<Result<bool, End>> {
        let mut c = self.files.compare(a, b, self.ctl.piece)?;
        loop {
            if let Some(end) = self.asked(may_cancel) {
                return Ok(Err(end));
            }
            let since = Instant::now();
            match c.piece()? {
                Compared::More(n) => {
                    *seen += n;
                    (self.tell)(Progress::Checking { done: *seen, total });
                    self.hold_back(since, n);
                }
                Compared::Equal => return Ok(Ok(true)),
                Compared::Different => return Ok(Ok(false)),
            }
        }
    }

    // -------------------------------------------------------- copy

    fn copy(&mut self) -> Step {
        if self.list.at(&self.job)?.is_none() {
            return Ok(Some(End::Cancelled));
        }
        let (from, to) = self.roots()?;
        if let Some(end) = self.look_at_sources(&from, &to)? {
            return Ok(Some(end));
        }
        self.make(&to)?;
        let own = self.own();
        let total: u64 = own.iter().map(|i| self.job.files[*i].bytes).sum();
        let mut done = 0;
        for &i in &own {
            let f = self.job.files[i].clone();
            if f.named {
                done += f.bytes;
                continue;
            }
            let (a, b) = (absolute(&from, &f.from), absolute(&to, &f.temp));
            let mut at = match self.files.stat(&b)? {
                Some(s) if s.len >= f.sure => f.sure,
                Some(_) => 0,
                None => {
                    self.files.create_new(&b)?;
                    0
                }
            };
            let mut c = self.files.copy(&a, &b, at, self.ctl.piece)?;
            let mut flushed = at;
            loop {
                if let Some(end) = self.asked(true) {
                    if end == End::Paused {
                        c.flush()?;
                        self.job.files[i].sure = at;
                        self.note()?;
                    }
                    return Ok(Some(end));
                }
                let since = Instant::now();
                let n = c.piece()?;
                if n == 0 {
                    break;
                }
                at += n;
                (self.tell)(Progress::Copying { done: done + at, total });
                if at - flushed >= self.ctl.flush_every {
                    c.flush()?;
                    flushed = at;
                    self.job.files[i].sure = at;
                    self.note()?;
                }
                self.hold_back(since, n);
            }
            c.finish(f.time)?;
            self.job.files[i].sure = at;
            done += f.bytes;
        }
        self.note()?;
        let mut seen = 0;
        for &i in &own {
            let f = self.job.files[i].clone();
            let copy = absolute(&to, if f.named { &f.to } else { &f.temp });
            let same = match self.equal(&absolute(&from, &f.from), &copy, &mut seen, total, true)? {
                Err(end) => return Ok(Some(end)),
                Ok(same) => same,
            };
            if !same {
                if f.named {
                    self.drop_bad(i, &to)?;
                }
                return self.copy_again(&[i]);
            }
        }
        // It may have been written to while it was copied.
        let bad = self.bad;
        if let Some(end) = self.look_at_sources(&from, &to)? {
            return Ok(Some(end));
        }
        if self.bad != bad {
            return Ok(None);
        }
        let short: Vec<usize> = own.into_iter().filter(|i| !self.job.files[*i].named && self.job.files[*i].sure != self.job.files[*i].bytes).collect();
        if !short.is_empty() {
            return self.copy_again(&short);
        }
        self.compared = true;
        self.job.phase = Phase::Place;
        self.note()?;
        Ok(None)
    }

    fn copy_again(&mut self, which: &[usize]) -> Step {
        self.bad += 1;
        if self.bad > 2 {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "the copy is not equal to the file"));
        }
        for &i in which {
            self.job.files[i].sure = 0;
            self.job.files[i].named = false;
        }
        self.job.phase = Phase::Copy;
        self.compared = false;
        (self.job.equal, self.job.held) = (false, false);
        self.note()?;
        Ok(None)
    }

    /// Before going back to copying: which files have their new name already.
    fn see_named(&mut self, to: &Path) -> io::Result<()> {
        for i in self.own() {
            let f = &self.job.files[i];
            let named = self.files.stat(&absolute(to, &f.temp))?.is_none() && self.files.stat(&absolute(to, &f.to))?.is_some();
            self.job.files[i].named = named;
        }
        Ok(())
    }

    /// The files must be what the list knows. A side file that was written anew is copied again.
    fn look_at_sources(&mut self, from: &Path, to: &Path) -> Step {
        let mut again = Vec::new();
        for i in self.own() {
            let f = self.job.files[i].clone();
            let now = self.files.stat(&absolute(from, &f.from))?;
            match now {
                Some(s) if !changed((f.bytes, f.time), s) => {}
                Some(s) if i + 1 < self.job.files.len() => {
                    if self.files.stat(&absolute(to, &f.temp))?.is_none() && self.files.stat(&absolute(to, &f.to))?.is_some() && self.job.made {
                        self.drop_bad(i, to)?;
                    }
                    (self.job.files[i].bytes, self.job.files[i].time) = (s.len, s.time);
                    again.push(i);
                }
                _ => {
                    // Only if the folder is really here: a drive that was pulled has no files either.
                    self.roots()?;
                    return Ok(Some(End::Changed));
                }
            }
        }
        if !again.is_empty() {
            if self.job.phase == Phase::Place {
                self.see_named(to)?;
            }
            return self.copy_again(&again);
        }
        Ok(None)
    }

    /// Creates the empty `.moving` files. Their names were free and are noted before.
    fn make(&mut self, to: &Path) -> io::Result<()> {
        if self.job.made {
            return Ok(());
        }
        for i in self.own() {
            self.files.make_dirs(to, names::split(&self.job.files[i].to).0)?;
            for n in 1.. {
                let path = absolute(to, &self.job.files[i].temp);
                // From before a stop: an empty one with a noted name is ours.
                if self.files.stat(&path)?.is_some_and(|s| s.len == 0) {
                    break;
                }
                match self.files.create_new(&path) {
                    Err(e) if e.kind() == io::ErrorKind::AlreadyExists && n < 1000 => {
                        self.job.files[i].temp = format!("{}{UNFINISHED}", names::beside(&self.job.files[i].to, n));
                        self.note()?;
                    }
                    done => {
                        done?;
                        break;
                    }
                }
            }
        }
        self.job.made = true;
        self.note()
    }

    // -------------------------------------------------------- place

    fn place(&mut self) -> Step {
        let (from, to) = self.roots()?;
        match self.list.at(&self.job)? {
            None => return Ok(Some(End::Cancelled)),
            // The list was saved, then it was cut off.
            Some(f) if f == self.job.to.folder => return self.change_list(),
            Some(_) => {}
        }
        if let Some(end) = self.look_at_sources(&from, &to)? {
            return Ok(Some(end));
        }
        if self.job.phase == Phase::Copy {
            return Ok(None);
        }
        if !self.compared {
            if let Some(stop) = self.compare_placed(&from, &to)? {
                return Ok(Some(stop));
            }
            if self.job.phase == Phase::Copy {
                return Ok(None);
            }
        }
        if let Some(end) = self.wait_for_player() {
            return Ok(Some(end));
        }
        for i in self.own() {
            if self.files.stat(&absolute(&to, &self.job.files[i].temp))?.is_some() {
                self.take_name(i, &to, false)?;
            }
        }
        self.bring_shared(&from, &to)?;
        self.flush_dirs(&to)?;
        self.change_list()
    }

    /// After a stop nothing is trusted: every file, named already or not, is compared again.
    fn compare_placed(&mut self, from: &Path, to: &Path) -> Step {
        let own = self.own();
        let total = own.iter().map(|i| self.job.files[*i].bytes).sum();
        let (mut seen, mut bad) = (0, Vec::new());
        for i in own {
            let f = self.job.files[i].clone();
            let (temp, name) = (absolute(to, &f.temp), absolute(to, &f.to));
            let now = if self.files.stat(&temp)?.is_some() { Some(&temp) } else { self.files.stat(&name)?.map(|_| &name) };
            let same = match now {
                Some(p) => match self.equal(&absolute(from, &f.from), p, &mut seen, total, false)? {
                    Err(end) => return Ok(Some(end)),
                    Ok(same) => same,
                },
                None => false,
            };
            if !same {
                bad.push((i, now == Some(&name)));
            }
        }
        if !bad.is_empty() {
            self.roots()?;
            self.see_named(to)?;
            for (i, _) in bad.iter().filter(|b| b.1) {
                self.drop_bad(*i, to)?;
            }
            return self.copy_again(&bad.iter().map(|b| b.0).collect::<Vec<_>>());
        }
        self.compared = true;
        Ok(None)
    }

    /// A file with the new name that is not equal: ours if it has the length and time that were
    /// given to it. Else it is somebody's, and ours gets another name.
    fn drop_bad(&mut self, i: usize, to: &Path) -> io::Result<()> {
        let f = &self.job.files[i];
        let path = absolute(to, &f.to);
        if self.files.stat(&path)?.is_some_and(|s| !changed((f.bytes, f.time), s)) {
            return self.files.remove(&path);
        }
        self.other_name(i, to)
    }

    /// The next free name for a file, noted.
    fn other_name(&mut self, i: usize, to: &Path) -> io::Result<()> {
        let first = self.job.files[i].to.clone();
        for n in 1..1000 {
            let name = names::beside(&first, n);
            if self.files.stat(&absolute(to, &name))?.is_none() {
                self.job.files[i].to = name;
                return self.note();
            }
        }
        Err(io::ErrorKind::AlreadyExists.into())
    }

    /// Gives file `i` its new name, only if that is free. `old`: from its old place (one drive).
    fn take_name(&mut self, i: usize, to: &Path, old: bool) -> io::Result<()> {
        loop {
            let f = self.job.files[i].clone();
            let a = if old { absolute(&self.roots()?.0, &f.from) } else { absolute(to, &f.temp) };
            let b = absolute(to, &f.to);
            match self.files.rename_free(&a, &b) {
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                    let there = self.files.stat(&b)?;
                    if self.files.same_file(&a, &b)? {
                        return self.files.remove(&a);
                    }
                    if self.cut_off && f.bytes > 0 && there.is_some_and(|s| s.len == 0) {
                        return self.files.rename_over_empty(&a, &b);
                    }
                    self.other_name(i, to)?;
                }
                done => return done,
            }
        }
    }

    fn change_list(&mut self) -> Step {
        if self.list.switch(&self.job, false)? {
            self.job.phase = Phase::Clean;
            self.job.equal = self.compared;
            self.note()?;
            Ok(None)
        } else {
            Ok(Some(End::Cancelled))
        }
    }

    fn flush_dirs(&self, root: &Path) -> io::Result<()> {
        let mut dirs: Vec<&str> = self.job.files.iter().filter(|f| !f.absent).map(|f| names::split(&f.to).0).collect();
        dirs.sort();
        dirs.dedup();
        dirs.iter().try_for_each(|d| self.files.flush_dir(&absolute(root, d)))
    }

    /// Series picture and info: copied if the new folder has none. They can be fetched again, so an
    /// error stops nothing; the old ones go only if Kurara wrote them and there are new ones.
    fn bring_shared(&mut self, from: &Path, to: &Path) -> io::Result<()> {
        for i in 0..self.job.files.len() {
            let f = &self.job.files[i];
            if !f.shared || f.absent {
                continue;
            }
            // Ok(true): it is there now because of this job.
            let r = (|| -> io::Result<bool> {
                let (a, temp, b) = (absolute(from, &f.from), absolute(to, &f.temp), absolute(to, &f.to));
                let (there, rest) = (self.files.stat(&b)?, self.files.stat(&temp)?);
                // Cut off between taking the name and giving it to the copy.
                let half = rest.is_some() && f.bytes > 0 && there.is_some_and(|s| s.len == 0);
                if there.is_some() && !half || self.files.stat(&a)?.is_none() {
                    return if rest.is_some() { self.files.remove(&temp).map(|()| false) } else { Ok(false) };
                }
                self.files.make_dirs(to, names::split(&f.to).0)?;
                match self.files.create_new(&temp) {
                    // Its name was free and is noted: the rest of a copy that was cut off.
                    Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
                    done => done?,
                }
                let mut c = self.files.copy(&a, &temp, 0, self.ctl.piece)?;
                while c.piece()? > 0 {}
                c.finish(f.time)?;
                drop(c);
                if half {
                    return self.files.rename_over_empty(&temp, &b).map(|()| true);
                }
                match self.files.rename_free(&temp, &b) {
                    Err(e) if e.kind() == io::ErrorKind::AlreadyExists => self.files.remove(&temp).map(|()| false),
                    done => done.map(|()| true),
                }
            })();
            match r {
                Ok(brought) => self.job.files[i].named |= brought,
                Err(e) => {
                    // Unless a drive is away: then all of this comes again.
                    self.roots()?;
                    log::warn!("{}: {e}", f.to);
                }
            }
        }
        Ok(())
    }

    // -------------------------------------------------------- one drive

    fn rename(&mut self) -> Step {
        let (from, to) = self.roots()?;
        match self.list.at(&self.job)? {
            // Files that are at the new place already are listed nowhere: back with them.
            None => return Ok(Some(End::Cancelled)),
            Some(f) if f == self.job.to.folder => return self.change_list(),
            Some(_) => {}
        }
        let own = self.own();
        let mut moved = 0;
        for &i in &own {
            let f = &self.job.files[i];
            match self.files.stat(&absolute(&from, &f.from))? {
                Some(s) if i + 1 == self.job.files.len() && changed((f.bytes, f.time), s) => return Ok(Some(End::Changed)),
                Some(_) => {}
                None => match self.files.stat(&absolute(&to, &f.to))? {
                    Some(s) if s.len == f.bytes => moved += 1,
                    _ if i + 1 == self.job.files.len() => {
                        self.roots()?;
                        return Ok(Some(End::Changed));
                    }
                    _ => self.job.files[i].absent = true,
                },
            }
        }
        if let Some(end) = self.asked(true).filter(|_| moved == 0) {
            return Ok(Some(end));
        }
        if let Some(end) = self.wait_for_player() {
            return Ok(Some(end));
        }
        // Another profile has it in its list by now: its file must stay where it is.
        if moved == 0 {
            for i in self.own() {
                if self.list.others(&self.job.from.folder, &self.job.files[i].from)? {
                    return Ok(Some(End::Changed));
                }
            }
        }
        for i in self.own() {
            let f = &self.job.files[i];
            if self.files.stat(&absolute(&from, &f.from))?.is_none() {
                continue;
            }
            self.files.make_dirs(&to, names::split(&f.to).0)?;
            match self.take_name(i, &to, true) {
                Err(e) if e.kind() == io::ErrorKind::CrossesDevices && moved == 0 => {
                    // It looked like one drive and is two.
                    self.job.rename = false;
                    self.job.phase = Phase::Copy;
                    self.note()?;
                    return Ok(None);
                }
                done => done?,
            }
            moved += 1;
        }
        self.bring_shared(&from, &to)?;
        self.flush_dirs(&to)?;
        self.compared = true;
        self.change_list()
    }

    // -------------------------------------------------------- clean

    fn clean(&mut self) -> Step {
        let (from, to) = self.roots()?;
        let listed = self.list.at(&self.job)?;
        let own = self.own();
        if !self.compared && self.job.equal {
            // Compared at an earlier try, and still the same files.
            self.compared = true;
            for &i in &own {
                let f = &self.job.files[i];
                self.compared &= self.files.stat(&absolute(&to, &f.to))?.is_some_and(|s| !changed((f.bytes, f.time), s));
            }
        }
        if !self.compared {
            let old: Vec<usize> = {
                let mut v = Vec::new();
                for &i in &own {
                    let f = &self.job.files[i];
                    if self.files.stat(&absolute(&from, &f.from))?.is_some_and(|s| !changed((f.bytes, f.time), s)) {
                        v.push(i);
                    }
                }
                v
            };
            let total = old.iter().map(|i| self.job.files[*i].bytes).sum();
            let mut seen = 0;
            for i in old {
                let f = self.job.files[i].clone();
                let new = absolute(&to, &f.to);
                let same = match self.files.stat(&new)? {
                    None => false,
                    Some(_) => match self.equal(&absolute(&from, &f.from), &new, &mut seen, total, false)? {
                        Err(end) => return Ok(Some(end)),
                        Ok(same) => same,
                    },
                };
                if !same {
                    self.roots()?;
                    if listed.is_none() {
                        // Deleted from the list, and the copies differ: nothing is removed.
                        self.journal.end(&self.job.item, true)?;
                        return Ok(Some(End::Done));
                    }
                    return self.repair(i, &to);
                }
            }
            self.compared = true;
            self.job.equal = true;
            self.note()?;
        }
        if let Some(end) = self.wait_for_player() {
            return Ok(Some(end));
        }
        if listed.as_ref() == Some(&self.job.from.folder) && self.job.from.folder != self.job.to.folder {
            // An older copy of the list: it still has the old files.
            self.list.switch(&self.job, false)?;
        }
        // The media file first and its info last: whatever is left after a stop, a video that lies there
        // still has its info and is found by it.
        let mut order: Vec<usize> = (0..self.job.files.len()).collect();
        order.sort_by_key(|i| match &self.job.files[*i] {
            f if f.shared => 3,
            _ if i + 1 == self.job.files.len() => 0,
            f if f.from.ends_with(".json") => 2,
            _ => 1,
        });
        for i in order {
            let f = &self.job.files[i];
            if f.absent || f.shared && self.list.shared(&self.job.from.folder, &f.from, &self.job.item)? {
                continue;
            }
            // Looked at again before every single one: the new copy must be here now.
            let (from, to) = self.roots()?;
            let (old, new) = (absolute(&from, &f.from), absolute(&to, &f.to));
            let Some(s) = self.files.stat(&old)? else { continue };
            let there = self.files.stat(&new)?;
            // (Nobody compared the shared ones: another one may be at the new place.)
            let kept = f.shared && (!f.ours || there.is_none_or(|n| n.len == 0 && f.bytes > 0)) || !own::fits(&old, (f.bytes, f.time), s) || self.list.others(&self.job.from.folder, &f.from)?;
            if kept {
                // (Unless the new place was pulled just now.)
                self.roots()?;
                continue;
            }
            if !f.shared && there.is_none_or(|n| n.len != f.bytes) {
                self.roots()?;
                if listed.is_none() {
                    // Not in the list any more and no whole copy: nobody knows why, so it stays.
                    continue;
                }
                return self.repair(i, &to);
            }
            // (The old place may lead to the new one by now.)
            if self.files.one_file(&old, &new) {
                self.roots()?;
                continue;
            }
            if let Err(e) = self.files.remove(&old) {
                if !self.job.held {
                    self.job.held = true;
                    self.note()?;
                }
                return Err(e);
            }
        }
        self.remove_dirs(&from, |f| &f.from);
        self.journal.end(&self.job.item, true)?;
        Ok(Some(End::Done))
    }

    /// The new file is not what was written there, and the old one still is: back to the copy.
    fn repair(&mut self, i: usize, to: &Path) -> Step {
        if self.job.rename {
            // Both cannot be there after a rename; nothing is deleted then.
            self.journal.end(&self.job.item, true)?;
            return Ok(Some(End::Done));
        }
        // The ones that are not here any more are only at the new place.
        let all_old = {
            let (from, _) = self.roots()?;
            let mut all = true;
            for i in self.own() {
                let f = &self.job.files[i];
                all &= self.files.stat(&absolute(&from, &f.from))?.is_some_and(|s| !changed((f.bytes, f.time), s));
            }
            all
        };
        if all_old {
            if !self.list.switch(&self.job, true)? {
                // Deleted from the list just now: the old files go, the new ones with the entry.
                return Ok(None);
            }
            self.see_named(to)?;
            if self.files.stat(&absolute(to, &self.job.files[i].to))?.is_some() {
                self.drop_bad(i, to)?;
            }
            return self.copy_again(&[i]);
        }
        // Some are only at the new place: this one is brought there from the old one.
        let f = self.job.files[i].clone();
        let (from, _) = self.roots()?;
        let temp = absolute(to, &f.temp);
        self.bad += 1;
        if self.bad > 2 {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "the copy is not equal to the file"));
        }
        if self.files.stat(&temp)?.is_none() {
            self.files.create_new(&temp)?;
        }
        let mut c = self.files.copy(&absolute(&from, &f.from), &temp, 0, self.ctl.piece)?;
        while c.piece()? > 0 {
            if self.ctl.asked() == PAUSE {
                return Ok(Some(End::Paused));
            }
        }
        c.finish(f.time)?;
        drop(c);
        let before = f.to.clone();
        if self.files.stat(&absolute(to, &f.to))?.is_some() {
            self.drop_bad(i, to)?;
        }
        self.files.rename_free(&temp, &absolute(to, &self.job.files[i].to))?;
        if before != self.job.files[i].to {
            // The list still has the first name.
            let mut named = self.job.clone();
            named.files.iter_mut().for_each(|x| x.from = x.to.clone());
            named.files[i].from = before;
            self.list.switch(&named, false)?;
        }
        self.compared = false;
        self.job.equal = false;
        Ok(None)
    }

    /// Empty folders of the files, from the inside out, never the folder itself. What cannot go stays.
    fn remove_dirs(&self, root: &Path, rel: impl Fn(&FileMove) -> &String) {
        let mut dirs: Vec<&str> = self.job.files.iter().map(|f| names::split(rel(f)).0).collect();
        dirs.sort_by_key(|d| std::cmp::Reverse(d.len()));
        dirs.dedup();
        for mut d in dirs {
            while !d.is_empty() && self.files.remove_empty_dir(&absolute(root, d)).is_ok() {
                d = names::split(d).0;
            }
        }
    }

    // -------------------------------------------------------- taking it back

    /// Removes what the job made. Only files with a noted name that are as the job left them.
    fn take_back(&mut self) -> io::Result<()> {
        self.job.back = true;
        self.note()?;
        if self.job.rename {
            return self.rename_back();
        }
        let to = self.list.root(&self.job.to.folder).ok_or_else(gone)?;
        let from = self.list.root(&self.job.from.folder);
        if self.last_one(from.as_deref(), &to)? {
            log::warn!("{}: gone from its old place, the copy stays", self.job.files.last().map_or("", |f| &f.from));
            return self.keep_copy(&to);
        }
        for i in 0..self.job.files.len() {
            let f = &self.job.files[i];
            if f.absent {
                continue;
            }
            let temp = absolute(&to, &f.temp);
            let copied = self.files.stat(&temp)?;
            if copied.is_some_and(|s| self.job.made || s.len == 0 || f.shared) {
                self.files.remove(&temp)?;
            }
            if copied.is_none() && self.job.made && !f.shared && self.job.phase != Phase::Clean {
                let name = absolute(&to, &f.to);
                let old = from.as_ref().map(|r| absolute(r, &f.from));
                let same = match &old {
                    Some(p) => self.files.stat(p)?.is_some() && self.files.one_file(p, &name),
                    None => false,
                };
                if !same && self.files.stat(&name)?.is_some_and(|s| !changed((f.bytes, f.time), s)) {
                    self.files.remove(&name)?;
                }
            }
        }
        self.remove_dirs(&to, |f| &f.to);
        self.journal.end(&self.job.item, false)
    }

    /// All of file `i` was written to its `.moving` file, or it has its new name already.
    fn copied(&self, i: usize, to: &Path) -> io::Result<bool> {
        let f = &self.job.files[i];
        Ok(match self.files.stat(&absolute(to, &f.temp))? {
            Some(s) => f.sure == f.bytes && s.len == f.bytes,
            None => self.files.stat(&absolute(to, &f.to))?.is_some_and(|s| !changed((f.bytes, f.time), s)),
        })
    }

    /// The media file is not at its old place any more (moved or deleted by hand, or the drive is away),
    /// and the copy is whole: it may be the last one.
    fn last_one(&self, from: Option<&Path>, to: &Path) -> io::Result<bool> {
        let last = self.job.files.len().wrapping_sub(1);
        let Some(f) = self.job.files.last().filter(|f| self.job.made && self.job.phase != Phase::Clean && !f.absent && !f.shared && f.bytes > 0 && !f.from.ends_with(".part")) else { return Ok(false) };
        if let Some(from) = from {
            if self.files.stat(&absolute(from, &f.from))?.is_some() {
                return Ok(false);
            }
        }
        self.copied(last, to)
    }

    /// The copy gets its names, with what is whole beside it; the list stays as it is. Check files and
    /// "Look for downloads" find it there.
    fn keep_copy(&mut self, to: &Path) -> io::Result<()> {
        for i in 0..self.job.files.len() {
            let f = &self.job.files[i];
            let temp = absolute(to, &f.temp);
            if f.absent || self.files.stat(&temp)?.is_none() {
                continue;
            }
            if !f.shared && self.copied(i, to)? { self.take_name(i, to, false)? } else { self.files.remove(&temp)? }
        }
        self.flush_dirs(to)?;
        self.journal.end(&self.job.item, false)
    }

    /// One drive: what was renamed goes back to its old name, if that is free.
    fn rename_back(&mut self) -> io::Result<()> {
        let (from, to) = self.roots()?;
        for i in self.own() {
            let f = &self.job.files[i];
            let (old, new) = (absolute(&from, &f.from), absolute(&to, &f.to));
            if self.files.stat(&old)?.is_none() && self.files.stat(&new)?.is_some_and(|s| !changed((f.bytes, f.time), s)) {
                self.files.make_dirs(&from, names::split(&f.from).0)?;
                self.files.rename_free(&new, &old)?;
            }
        }
        // (The files of the series were copied.)
        for f in self.job.files.iter().filter(|f| f.shared && !f.absent) {
            let temp = absolute(&to, &f.temp);
            if self.files.stat(&temp)?.is_some() {
                self.files.remove(&temp)?;
            }
        }
        self.remove_dirs(&to, |f| &f.to);
        self.journal.end(&self.job.item, false)
    }
}

// ---------------------------------------------------------------- deleting

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kept {
    No,
    /// It is not the one that Kurara wrote.
    Changed,
    /// Another profile lists it.
    Shared,
}

/// Info and pictures, which Kurara can fetch again. Everything else beside a video may be somebody's work.
fn side_file(rel: &str) -> bool {
    rel.rsplit_once('.').is_some_and(|(_, e)| ["json", "jpg", "png", "webp"].iter().any(|x| e.eq_ignore_ascii_case(x)))
}

/// Whether a folder on the way to `rel` is a link to a place that is not there now (a drive that is away):
/// then nobody can say that the file is gone.
pub fn way_is_away(root: &Path, rel: &str) -> bool {
    let mut dir = names::split(rel).0;
    while !dir.is_empty() {
        let p = absolute(root, dir);
        if std::fs::symlink_metadata(&p).is_ok_and(|m| m.file_type().is_symlink()) && std::fs::metadata(&p).is_err() {
            return true;
        }
        dir = names::split(dir).0;
    }
    false
}

/// Deletes the files of a deleted download that are Kurara's ([`own`]). `others`: whether somebody else uses
/// a file of the folder. Err: some are left, try again later.
pub fn remove_gone(g: &Gone, root: &Path, files: &dyn Files, others: &dyn Fn(&str) -> io::Result<bool>) -> io::Result<Kept> {
    let p = absolute(root, &g.media);
    let media = files.stat(&p)?;
    if media.is_none() && way_is_away(root, &g.media) {
        return Err(io::Error::new(io::ErrorKind::NotFound, "a linked folder on the way is not there"));
    }
    let g = &g.decided(root)?;
    // (Its name is one that only Kurara gives.)
    let part = g.media.ends_with(".part");
    let kept = match media {
        None => Kept::No,
        Some(s) if !part && !g.stamp.is_some_and(|n| own::fits(&p, n, s)) => Kept::Changed,
        // What lies beside it is of use to the other one too.
        Some(_) if others(&g.media)? => return Ok(Kept::Shared),
        Some(_) => Kept::No,
    };
    // The media file first: if it cannot go now, its info stays beside it.
    if part && media.is_some() {
        files.remove(&p)?;
    } else if kept == Kept::No {
        own::remove(files, &p, g.stamp)?;
    }
    let (infos, rest): (Vec<_>, Vec<_>) = g.files.iter().partition(|f| f.0.ends_with(".json"));
    for (rel, note) in rest.into_iter().chain(infos) {
        // The subtitles of a video that stays are still of use.
        if kept == Kept::Changed && !side_file(rel) {
            continue;
        }
        let p = absolute(root, rel);
        if note.is_some() && files.stat(&p)?.is_some() && !others(rel)? {
            own::remove(files, &p, *note)?;
        }
    }
    let mut dirs: Vec<&str> = g.files.iter().map(|f| f.0.as_str()).chain([g.media.as_str()]).map(|f| names::split(f).0).collect();
    dirs.sort_by_key(|d| std::cmp::Reverse(d.len()));
    dirs.dedup();
    for mut d in dirs {
        while !d.is_empty() && files.remove_empty_dir(&absolute(root, d)).is_ok() {
            d = names::split(d).0;
        }
    }
    Ok(kept)
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, HashMap};
    use std::sync::Mutex;
    use std::sync::atomic::AtomicUsize;

    use super::super::disk::Real;
    use super::*;

    // ------------------------------------------------ a world that can be cut off

    /// The entry of the list, as it is saved.
    #[derive(Clone, Debug, PartialEq)]
    struct Entry {
        folder: String,
        media: String,
        files: Vec<String>,
        shared: Vec<String>,
        stamp: (u64, i64),
        /// What is noted of all but the media file.
        notes: Vec<Noted>,
    }

    /// What happens at call `at` of all calls of files, journal and list.
    #[derive(Clone, Copy, Debug, PartialEq)]
    enum Trick {
        None,
        /// Power off: this call and all after it fail.
        Cut,
        /// Only this call fails.
        Once,
        Cancel,
        Pause,
        /// The goal is unplugged for good (until the test plugs it in again).
        Unplug,
        /// The media file is written to.
        Write,
        /// Someone puts his own files at the new names.
        Foreign,
    }

    struct World {
        dir: PathBuf,
        real: Real,
        /// Paths of the two folders by id.
        roots: Mutex<BTreeMap<String, PathBuf>>,
        /// On the disk: the journal and the list.
        journal: Mutex<Option<String>>,
        list: Mutex<Option<Entry>>,
        moved: Mutex<Option<bool>>,
        calls: AtomicUsize,
        at: usize,
        trick: Trick,
        ctl: Control,
        /// Copies: how much of each file is flushed.
        unflushed: Mutex<HashMap<PathBuf, (u64, u64)>>,
        busy: AtomicUsize,
        full_after: Option<u64>,
        written: AtomicU64,
        others: Vec<String>,
        shared_used: bool,
        /// Of the entry that the list has now.
        added: i64,
    }

    const MEDIA: &str = "Shows/Dark (2017)/Season 01/S01E01 - Secrets.mkv";
    const OWN: [&str; 3] = ["Shows/Dark (2017)/Season 01/S01E01 - Secrets.eng.srt", "Shows/Dark (2017)/Season 01/S01E01 - Secrets-poster.jpg", "Shows/Dark (2017)/Season 01/S01E01 - Secrets.json"];
    const NEVER_THERE: &str = "Shows/Dark (2017)/Season 01/S01E01 - Secrets-logo.png";
    const SHARED: [&str; 2] = ["Shows/Dark (2017)/Dark (2017)-poster.jpg", "Shows/Dark (2017)/Dark (2017).json"];
    /// A foreign file in each folder, one of them beside ours.
    const FOREIGN: [(&str, &str); 3] = [("a", "Shows/Dark (2017)/Season 01/mine.txt"), ("b", "Shows/Dark (2017)/notes.txt"), ("b", "Shows/Dark (2017)/Season 01/S01E01 - Secrets.nfo")];

    fn content(rel: &str) -> Vec<u8> {
        let n = if rel == MEDIA { 50_000 } else { 300 + rel.len() };
        let seed = rel.bytes().fold(7u32, |a, b| a.wrapping_mul(31).wrapping_add(b as u32));
        (0..n as u32).map(|i| (i.wrapping_mul(seed) >> 7) as u8).collect()
    }

    static WORLDS: AtomicUsize = AtomicUsize::new(0);

    impl World {
        fn new(trick: Trick, at: usize) -> World {
            let dir = std::env::temp_dir().join(format!("kurara-move-{}-{}", std::process::id(), WORLDS.fetch_add(1, Ordering::SeqCst)));
            let _ = std::fs::remove_dir_all(&dir);
            let roots: BTreeMap<String, PathBuf> = ["a", "b"].map(|f| (f.to_owned(), dir.join(f))).into();
            let put = |f: &str, rel: &str, data: &[u8]| {
                let p = absolute(&dir.join(f), rel);
                std::fs::create_dir_all(p.parent().unwrap()).unwrap();
                std::fs::write(p, data).unwrap();
            };
            for rel in OWN.iter().chain(&SHARED).chain([&MEDIA]) {
                put("a", rel, &content(rel));
            }
            for (f, rel) in FOREIGN {
                put(f, rel, b"foreign");
            }
            let s = super::super::disk::stat(&absolute(&dir.join("a"), MEDIA)).unwrap().unwrap();
            let entry = Entry {
                folder: "a".into(),
                media: MEDIA.into(),
                files: OWN.iter().chain([&NEVER_THERE]).map(|s| s.to_string()).collect(),
                shared: SHARED.map(String::from).to_vec(),
                stamp: (s.len, s.time),
                notes: OWN.iter().chain(&SHARED).map(|f| super::super::disk::stat(&absolute(&dir.join("a"), f)).unwrap().map(|s| Noted { path: f.to_string(), len: s.len, time: s.time }).unwrap()).collect(),
            };
            World {
                dir,
                real: Real::default(),
                roots: Mutex::new(roots),
                journal: Mutex::new(None),
                list: Mutex::new(Some(entry)),
                moved: Mutex::new(None),
                calls: AtomicUsize::new(0),
                at,
                trick,
                ctl: Control { piece: 9000, flush_every: 18_000, ..Default::default() },
                unflushed: Mutex::default(),
                busy: AtomicUsize::new(0),
                full_after: None,
                written: AtomicU64::new(0),
                others: vec![],
                shared_used: false,
                added: 1,
            }
        }

        /// The same disk after a new start.
        fn restarted(mut self) -> World {
            self.trick = Trick::None;
            self.ctl = Control { piece: 9000, flush_every: 18_000, ..Default::default() };
            self.calls = AtomicUsize::new(0);
            self.unflushed = Mutex::default();
            self.busy = AtomicUsize::new(0);
            self.full_after = None;
            self
        }

        fn folder(&self) -> Option<String> {
            self.list.lock().unwrap().as_ref().map(|e| e.folder.clone())
        }

        fn path(&self, folder: &str) -> PathBuf {
            self.roots.lock().unwrap()[folder].clone()
        }

        fn call(&self) -> io::Result<()> {
            let n = self.calls.fetch_add(1, Ordering::SeqCst);
            let hit = n == self.at;
            match self.trick {
                Trick::Cut if n >= self.at => return Err(io::Error::other("power off")),
                Trick::Once if hit => return Err(io::Error::other("an error")),
                Trick::Cancel if hit => self.ctl.cancel(),
                Trick::Pause if hit => self.ctl.pause(),
                // (Windows renames no folder with an open file: then at one of the next calls.)
                Trick::Unplug if n >= self.at && self.path("b").exists() => {
                    let _ = std::fs::rename(self.path("b"), self.dir.join("unplugged"));
                }
                Trick::Write if hit => {
                    let p = absolute(&self.path("a"), MEDIA);
                    if p.exists() {
                        std::fs::write(&p, b"written by somebody").unwrap();
                    }
                }
                Trick::Foreign if hit => {
                    for rel in OWN.iter().chain([&MEDIA]) {
                        let p = absolute(&self.path("b"), rel);
                        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
                        if !p.exists() && self.list.lock().unwrap().as_ref().unwrap().folder == "a" {
                            std::fs::write(p, b"foreign").unwrap();
                        }
                    }
                }
                _ => {}
            }
            Ok(())
        }

        fn start(&self, rename: bool) -> Result<(), End> {
            let e = self.list.lock().unwrap().clone().unwrap();
            let d = Listed { item: "item".into(), added: 1, media: e.media, stamp: Some(e.stamp), bytes: None, files: e.files, shared: e.shared, notes: e.notes };
            let spot = |f: &str| Spot { folder: f.into(), root: String::new() };
            let (a, b) = (self.path("a"), self.path("b"));
            let job = make_job(&d, (spot("a"), &a), (spot("b"), &b), rename, cfg!(windows), &self.real, &|_| false)?;
            *self.journal.lock().unwrap() = Some(serde_json::to_string(&job).unwrap());
            Ok(())
        }

        fn run(&self) -> End {
            run("item", self, self, self, &self.ctl, &|_| {})
        }

        /// What a power cut does to a file that was not flushed: its end is missing, or it is zeros.
        fn lose_unflushed(&self, zeros: bool) {
            for (p, (flushed, len)) in self.unflushed.lock().unwrap().iter() {
                if flushed < len && p.exists() {
                    let mut data = std::fs::read(p).unwrap();
                    if zeros {
                        data[*flushed as usize..].fill(0);
                    } else {
                        data.truncate(*flushed as usize);
                    }
                    std::fs::write(p, data).unwrap();
                }
            }
        }

        fn all_files(&self) -> BTreeMap<String, Vec<u8>> {
            fn walk(dir: &Path, rel: String, out: &mut BTreeMap<String, Vec<u8>>) {
                for e in std::fs::read_dir(dir).unwrap().flatten() {
                    let rel = format!("{rel}/{}", e.file_name().to_string_lossy());
                    if e.file_type().unwrap().is_dir() { walk(&e.path(), rel, out) } else { drop(out.insert(rel, std::fs::read(e.path()).unwrap())) }
                }
            }
            let mut out = BTreeMap::new();
            for f in ["a", "b"] {
                walk(&self.path(f), f.to_owned(), &mut out);
            }
            out
        }

        fn foreign_is_whole(&self, why: &str) {
            for (f, rel) in FOREIGN {
                assert_eq!(std::fs::read(absolute(&self.path(f), rel)).ok().as_deref(), Some(&b"foreign"[..]), "{why}: {f}/{rel}");
            }
        }

        /// The list names a media file that is there and complete.
        fn listed_is_whole(&self, why: &str) {
            let e = self.list.lock().unwrap().clone().unwrap();
            let data = std::fs::read(absolute(&self.path(&e.folder), &e.media)).unwrap_or_default();
            assert!(data == content(MEDIA), "{why}: the listed file is not whole ({} bytes in {})", data.len(), e.folder);
        }

        /// Everything is in `folder` and nothing else is left over.
        fn only_in(&self, folder: &str, why: &str) {
            self.foreign_is_whole(why);
            self.listed_is_whole(why);
            let e = self.list.lock().unwrap().clone().unwrap();
            assert_eq!(e.folder, folder, "{why}");
            let mut want: BTreeMap<String, Vec<u8>> = FOREIGN.iter().map(|(f, r)| (format!("{f}/{r}"), b"foreign".to_vec())).collect();
            want.insert(format!("{folder}/{}", e.media), content(MEDIA));
            for (listed, first) in e.files.iter().zip(OWN) {
                want.insert(format!("{folder}/{listed}"), content(first));
            }
            for (listed, first) in e.shared.iter().zip(SHARED) {
                want.insert(format!("{folder}/{listed}"), content(first));
            }
            let have = self.all_files();
            assert_eq!(have.keys().collect::<Vec<_>>(), want.keys().collect::<Vec<_>>(), "{why}");
            assert!(have == want, "{why}: other content");
            assert_eq!(*self.journal.lock().unwrap(), None, "{why}");
        }
    }

    impl Drop for World {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    impl Files for World {
        fn stat(&self, p: &Path) -> io::Result<Option<Stat>> {
            self.call()?;
            self.real.stat(p)
        }
        fn make_dirs(&self, root: &Path, rel: &str) -> io::Result<()> {
            self.call()?;
            self.real.make_dirs(root, rel)
        }
        fn create_new(&self, p: &Path) -> io::Result<()> {
            self.call()?;
            self.real.create_new(p)
        }
        fn copy(&self, a: &Path, b: &Path, at: u64, piece: usize) -> io::Result<Box<dyn Copying>> {
            self.call()?;
            // The world outlives the copy; the trait wants no lifetime.
            let world: &'static World = unsafe { &*(self as *const World) };
            Ok(Box::new(WorldCopy { world, inner: self.real.copy(a, b, at, piece)?, path: b.to_path_buf(), len: at }))
        }
        fn compare(&self, a: &Path, b: &Path, piece: usize) -> io::Result<Box<dyn Comparing>> {
            self.call()?;
            self.real.compare(a, b, piece)
        }
        fn rename_free(&self, a: &Path, b: &Path) -> io::Result<()> {
            if self.real.skip == 2 {
                // The slowest way has a step in between.
                self.call()?;
                self.real.create_new(b)?;
                return self.call().and_then(|_| self.real.rename_over_empty(a, b)).inspect_err(|_| {
                    // As the real one does it; not if the power is off.
                    if self.trick == Trick::Once {
                        std::fs::remove_file(b).unwrap();
                    }
                });
            }
            self.call()?;
            self.real.rename_free(a, b)
        }
        fn rename_over_empty(&self, a: &Path, b: &Path) -> io::Result<()> {
            self.call()?;
            self.real.rename_over_empty(a, b)
        }
        fn same_file(&self, a: &Path, b: &Path) -> io::Result<bool> {
            self.call()?;
            self.real.same_file(a, b)
        }
        fn one_file(&self, a: &Path, b: &Path) -> bool {
            self.real.one_file(a, b)
        }
        fn remove(&self, p: &Path) -> io::Result<()> {
            self.call()?;
            self.real.remove(p)
        }
        fn remove_empty_dir(&self, p: &Path) -> io::Result<()> {
            self.call()?;
            self.real.remove_empty_dir(p)
        }
        fn flush_dir(&self, p: &Path) -> io::Result<()> {
            self.call()?;
            self.real.flush_dir(p)
        }
    }

    struct WorldCopy {
        world: &'static World,
        inner: Box<dyn Copying>,
        path: PathBuf,
        len: u64,
    }
    impl Copying for WorldCopy {
        fn piece(&mut self) -> io::Result<u64> {
            self.world.call()?;
            if self.world.full_after.is_some_and(|n| self.world.written.load(Ordering::SeqCst) >= n) {
                return Err(io::ErrorKind::StorageFull.into());
            }
            let n = self.inner.piece()?;
            self.len += n;
            self.world.written.fetch_add(n, Ordering::SeqCst);
            self.world.unflushed.lock().unwrap().entry(self.path.clone()).or_insert((self.len - n, 0)).1 = self.len;
            Ok(n)
        }
        fn flush(&mut self) -> io::Result<()> {
            self.world.call()?;
            self.inner.flush()?;
            self.world.unflushed.lock().unwrap().insert(self.path.clone(), (self.len, self.len));
            Ok(())
        }
        fn finish(&mut self, time: i64) -> io::Result<()> {
            self.world.call()?;
            self.inner.finish(time)?;
            self.world.unflushed.lock().unwrap().insert(self.path.clone(), (self.len, self.len));
            Ok(())
        }
    }

    impl Journal for World {
        fn job(&self, _: &str) -> Option<Job> {
            serde_json::from_str(self.journal.lock().unwrap().as_ref()?).unwrap()
        }
        fn write(&self, job: &Job) -> io::Result<()> {
            self.call()?;
            *self.journal.lock().unwrap() = Some(serde_json::to_string(job).unwrap());
            Ok(())
        }
        fn end(&self, _: &str, moved: bool) -> io::Result<()> {
            self.call()?;
            *self.journal.lock().unwrap() = None;
            *self.moved.lock().unwrap() = Some(moved);
            Ok(())
        }
    }

    impl List for World {
        fn at(&self, job: &Job) -> io::Result<Option<String>> {
            Ok(self.folder().filter(|_| job.is_of("item", self.added)))
        }
        fn switch(&self, job: &Job, back: bool) -> io::Result<bool> {
            self.call()?;
            let mut l = self.list.lock().unwrap();
            let Some(e) = l.as_mut().filter(|_| job.is_of("item", self.added)) else { return Ok(false) };
            let name = |s: &mut String| {
                if let Some(n) = if back { job.old_name(s) } else { job.new_name(s) } {
                    *s = n;
                }
            };
            name(&mut e.media);
            e.files.iter_mut().chain(&mut e.shared).for_each(name);
            e.folder = if back { job.from.folder.clone() } else { job.to.folder.clone() };
            drop(l);
            // Saved, and cut off before anybody hears of it.
            self.call()?;
            Ok(true)
        }
        fn busy(&self, _: &str) -> bool {
            self.busy.fetch_update(Ordering::SeqCst, Ordering::SeqCst, |n| n.checked_sub(1)).is_ok()
        }
        fn root(&self, folder: &str) -> Option<PathBuf> {
            Some(self.path(folder)).filter(|p| p.is_dir())
        }
        fn shared(&self, _: &str, _: &str, _: &str) -> io::Result<bool> {
            Ok(self.shared_used)
        }
        fn others(&self, folder: &str, rel: &str) -> io::Result<bool> {
            Ok(folder == "a" && self.others.iter().any(|o| o == rel))
        }
    }

    /// All calls of a run without any trick.
    fn calls(rename: bool, skip: u8) -> usize {
        let mut w = World::new(Trick::None, 0);
        w.real.skip = skip;
        w.start(rename).unwrap();
        assert_eq!(w.run(), End::Done);
        w.only_in("b", "no trick");
        assert_eq!(*w.moved.lock().unwrap(), Some(true));
        // The names of the file that was never there are new too.
        assert_eq!(w.list.lock().unwrap().as_ref().unwrap().files[3], NEVER_THERE);
        w.calls.load(Ordering::SeqCst)
    }

    /// Every step from 0 to `n`, a few at a time.
    fn each(n: usize, f: impl Fn(usize) + Sync) {
        let next = AtomicUsize::new(0);
        std::thread::scope(|s| {
            for _ in 0..4 {
                s.spawn(|| {
                    loop {
                        let at = next.fetch_add(1, Ordering::SeqCst);
                        if at >= n {
                            break;
                        }
                        f(at);
                    }
                });
            }
        });
    }

    /// (one drive, way to rename)
    const WAYS: [(bool, u8); 6] = [(false, 0), (true, 0), (false, 1), (true, 1), (false, 2), (true, 2)];

    fn ways() -> impl Iterator<Item = (bool, u8)> {
        // Hard links as the way are only for Linux and macOS.
        WAYS.into_iter().filter(|w| w.1 != 1 || cfg!(unix))
    }

    #[test]
    fn cut_off_at_every_step() {
        for (rename, skip) in ways() {
            let n = calls(rename, skip);
            assert!(n > if rename { 25 } else { 80 }, "{n}");
            each(n, |at| {
                for loss in 0..3 {
                    let why = format!("one drive: {rename}, way {skip}, cut at {at} of {n}, loss {loss}");
                    let mut w = World::new(Trick::Cut, at);
                    w.real.skip = skip;
                    w.start(rename).unwrap();
                    let end = w.run();
                    assert!(matches!(end, End::Failed(_) | End::Done), "{why}: {end:?}");
                    if loss > 0 {
                        w.lose_unflushed(loss == 2);
                    }
                    let w = w.restarted();
                    w.foreign_is_whole(&why);
                    if !rename {
                        w.listed_is_whole(&why);
                    }
                    if w.journal.lock().unwrap().is_some() {
                        // One more cut in the second run, somewhere.
                        let mut w = w;
                        (w.trick, w.at) = (Trick::Cut, at % 17 + loss * 5);
                        w.run();
                        w.lose_unflushed(true);
                        let w = w.restarted();
                        w.foreign_is_whole(&why);
                        if w.journal.lock().unwrap().is_some() {
                            assert_eq!(w.run(), End::Done, "{why}");
                        }
                        w.only_in("b", &why);
                    } else {
                        w.only_in("b", &why);
                    }
                }
            });
        }
    }

    #[test]
    fn a_drive_that_lied_about_flushing() {
        let n = calls(false, 0);
        let mut repaired = 0;
        for at in 0..n {
            let why = format!("cut at {at}");
            let w = World::new(Trick::Cut, at);
            w.start(false).unwrap();
            w.run();
            // The media in the new folder is damaged although it was flushed and compared.
            let mut hit = false;
            for (rel, data) in w.all_files() {
                let old = absolute(&w.path("a"), MEDIA).exists();
                if rel.starts_with("b/") && rel.contains(".mkv") && old && data.len() > 20_000 {
                    let p = absolute(&w.dir, &rel);
                    let time = std::fs::metadata(&p).unwrap().modified().unwrap();
                    let mut bad = data;
                    bad[20_000] ^= 1;
                    std::fs::write(&p, bad).unwrap();
                    std::fs::File::options().write(true).open(&p).unwrap().set_modified(time).unwrap();
                    hit = true;
                }
            }
            let w = w.restarted();
            if w.journal.lock().unwrap().is_some() {
                assert_eq!(w.run(), End::Done, "{why}");
            }
            w.only_in("b", &why);
            repaired += hit as u32;
        }
        assert!(repaired > 10, "{repaired}");
    }

    /// The second or third copy of the media is bad every time.
    struct Bad<'a>(&'a World);
    impl Files for Bad<'_> {
        fn stat(&self, p: &Path) -> io::Result<Option<Stat>> {
            self.0.stat(p)
        }
        fn make_dirs(&self, root: &Path, rel: &str) -> io::Result<()> {
            self.0.make_dirs(root, rel)
        }
        fn create_new(&self, p: &Path) -> io::Result<()> {
            self.0.create_new(p)
        }
        fn copy(&self, a: &Path, b: &Path, at: u64, piece: usize) -> io::Result<Box<dyn Copying>> {
            struct Short(Box<dyn Copying>, PathBuf, bool);
            impl Copying for Short {
                fn piece(&mut self) -> io::Result<u64> {
                    self.0.piece()
                }
                fn flush(&mut self) -> io::Result<()> {
                    self.0.flush()
                }
                fn finish(&mut self, time: i64) -> io::Result<()> {
                    self.0.finish(time)?;
                    let mut d = std::fs::read(&self.1)?;
                    if self.2 { d.truncate(40_000) } else { d[49_999] ^= 1 }
                    std::fs::write(&self.1, d)
                }
            }
            let c = self.0.copy(a, b, at, piece)?;
            Ok(if a.extension().is_some_and(|e| e == "mkv") { Box::new(Short(c, b.to_path_buf(), self.0.at == 1)) } else { c })
        }
        fn compare(&self, a: &Path, b: &Path, piece: usize) -> io::Result<Box<dyn Comparing>> {
            self.0.compare(a, b, piece)
        }
        fn rename_free(&self, a: &Path, b: &Path) -> io::Result<()> {
            self.0.rename_free(a, b)
        }
        fn rename_over_empty(&self, a: &Path, b: &Path) -> io::Result<()> {
            self.0.rename_over_empty(a, b)
        }
        fn same_file(&self, a: &Path, b: &Path) -> io::Result<bool> {
            self.0.same_file(a, b)
        }
        fn one_file(&self, a: &Path, b: &Path) -> bool {
            self.0.one_file(a, b)
        }
        fn remove(&self, p: &Path) -> io::Result<()> {
            self.0.remove(p)
        }
        fn remove_empty_dir(&self, p: &Path) -> io::Result<()> {
            self.0.remove_empty_dir(p)
        }
        fn flush_dir(&self, p: &Path) -> io::Result<()> {
            self.0.flush_dir(p)
        }
    }

    #[test]
    fn a_wrong_or_short_copy_is_never_taken() {
        for short in [0, 1] {
            let w = World::new(Trick::None, short);
            w.start(false).unwrap();
            let end = run("item", &w, &Bad(&w), &w, &w.ctl, &|_| {});
            assert!(matches!(&end, End::Failed(t) if t.contains("not equal")), "{end:?}");
            assert_eq!(w.folder().as_deref(), Some("a"));
            w.listed_is_whole("bad copy");
            // The drive is fine again.
            assert_eq!(w.run(), End::Done);
            w.only_in("b", "good copy");
        }
    }

    #[test]
    fn one_error_at_every_step() {
        for (rename, skip) in ways() {
            for at in 0..calls(rename, skip) {
                let why = format!("one drive: {rename}, way {skip}, error at {at}");
                let mut w = World::new(Trick::Once, at);
                w.real.skip = skip;
                w.start(rename).unwrap();
                let first = w.run();
                if !rename {
                    w.listed_is_whole(&why);
                }
                if first != End::Done {
                    assert!(matches!(first, End::Failed(_)), "{why}: {first:?}");
                    // Again in the same process: the drives and the list are fine.
                    assert_eq!(w.run(), End::Done, "{why}");
                }
                // (A series picture that could not be copied stays where it was.)
                if w.all_files().keys().filter(|k| k.starts_with("a/")).count() == 1 {
                    w.only_in("b", &why);
                } else {
                    w.foreign_is_whole(&why);
                    w.listed_is_whole(&why);
                }
            }
        }
    }

    #[test]
    fn cancelled_or_paused_at_every_step() {
        for (rename, skip) in ways() {
            let (mut back, mut done) = (0, 0);
            for at in 0..calls(rename, skip) {
                let why = format!("one drive: {rename}, way {skip}, at {at}");
                let mut w = World::new(Trick::Cancel, at);
                w.real.skip = skip;
                w.start(rename).unwrap();
                match w.run() {
                    End::Cancelled => {
                        w.only_in("a", &why);
                        assert_eq!(*w.moved.lock().unwrap(), Some(false));
                        back += 1;
                    }
                    End::Done => {
                        w.only_in("b", &why);
                        done += 1;
                    }
                    e => panic!("{why}: {e:?}"),
                }
                let mut w = World::new(Trick::Pause, at);
                w.real.skip = skip;
                w.start(rename).unwrap();
                let end = w.run();
                assert!(matches!(end, End::Paused | End::Done), "{why}: {end:?}");
                w.listed_is_whole(&why);
                let w = w.restarted();
                assert_eq!(w.run(), End::Done, "{why}");
                w.only_in("b", &why);
            }
            assert!(done > 0 && (back > 30 || rename), "{back} {done}");
        }
    }

    #[test]
    fn a_cancel_that_is_cut_off() {
        for (rename, skip) in ways() {
            each(calls(rename, skip), |at| {
                for more in [at % 3, 3 + at % 4, 7 + at % 5] {
                    let why = format!("one drive: {rename}, way {skip}, cancel at {at}, cut {more} later");
                    let mut w = World::new(Trick::Cut, at + more);
                    w.real.skip = skip;
                    w.start(rename).unwrap();
                    if at > 0 {
                        // Up to `at` it runs as usual.
                        (w.trick, w.at) = (Trick::Pause, at);
                        w.run();
                    }
                    let mut w = w.restarted();
                    if w.journal.lock().unwrap().is_none() {
                        continue;
                    }
                    (w.trick, w.at) = (Trick::Cut, more);
                    w.ctl.cancel();
                    w.run();
                    let w = w.restarted();
                    let folder = match w.journal.lock().unwrap().is_some() {
                        true => None,
                        false => Some(w.folder().unwrap()),
                    };
                    let folder = folder.unwrap_or_else(|| match w.run() {
                        End::Cancelled => "a".into(),
                        End::Done => "b".into(),
                        e => panic!("{why}: {e:?}"),
                    });
                    w.only_in(&folder, &why);
                }
            });
        }
    }

    #[test]
    fn the_goal_is_unplugged_and_comes_back_under_another_letter() {
        for rename in [false, true] {
            let mut away = 0;
            for at in 0..calls(rename, 0) {
                let why = format!("one drive: {rename}, unplugged at {at}");
                let w = World::new(Trick::Unplug, at);
                w.start(rename).unwrap();
                let end = w.run();
                let there = w.dir.join("unplugged");
                if end == End::Done {
                    if there.exists() {
                        w.roots.lock().unwrap().insert("b".into(), there);
                    }
                    w.only_in("b", &why);
                    continue;
                }
                assert_eq!(end, End::Away("b".into()), "{why}");
                away += 1;
                // Still away: nothing is created at its old place.
                assert_eq!(w.run(), End::Away("b".into()), "{why}");
                assert!(!w.path("b").exists(), "{why}");
                w.roots.lock().unwrap().insert("b".into(), there);
                assert_eq!(w.run(), End::Done, "{why}");
                w.only_in("b", &why);
            }
            assert!(away > 20, "{away}");
        }
    }

    #[test]
    fn a_full_drive_takes_everything_back() {
        for full in [0, 1, 300, 5_000, 30_000, 50_000] {
            let mut w = World::new(Trick::None, 0);
            w.full_after = Some(full);
            w.start(false).unwrap();
            assert_eq!(w.run(), End::NoRoom);
            w.only_in("a", &format!("full after {full}"));
        }
    }

    #[test]
    fn a_file_that_is_written_to_meanwhile_stays() {
        for (rename, _) in [(false, 0), (true, 0)] {
            let (mut kept, mut late) = (0, 0);
            for at in 0..calls(rename, 0) {
                let why = format!("one drive: {rename}, written at {at}");
                let w = World::new(Trick::Write, at);
                w.start(rename).unwrap();
                let end = w.run();
                let old = std::fs::read(absolute(&w.path("a"), MEDIA)).ok();
                w.foreign_is_whole(&why);
                match end {
                    End::Changed => {
                        assert_eq!(old.as_deref(), Some(&b"written by somebody"[..]), "{why}");
                        assert_eq!(w.folder().as_deref(), Some("a"));
                        assert!(!w.all_files().keys().any(|k| k.contains(UNFINISHED) || k.starts_with("b/") && k.contains(".mkv")), "{why}");
                        kept += 1;
                    }
                    End::Done => {
                        // The list names the new one; what somebody wrote is not deleted. In a
                        // rename that is the file itself.
                        assert_eq!(w.folder().as_deref(), Some("b"));
                        late += old.is_some() as u32;
                    }
                    e => panic!("{why}: {e:?}"),
                }
            }
            assert!(kept >= 5 && (late > 0 || rename), "{kept} {late}");
        }
    }

    #[test]
    fn foreign_files_at_the_new_names_stay() {
        for (rename, skip) in ways() {
            let mut met = 0;
            for at in 0..calls(rename, skip) {
                for cut in [false, true] {
                    let why = format!("one drive: {rename}, way {skip}, foreign files at {at}, cut {cut}");
                    let mut w = World::new(Trick::Foreign, at);
                    w.real.skip = skip;
                    w.start(rename).unwrap();
                    if cut {
                        // Stopped shortly after they came.
                        (w.trick, w.at) = (Trick::Pause, at);
                        w.run();
                        w = w.restarted();
                        (w.trick, w.at) = (Trick::Foreign, 0);
                        w.real.skip = skip;
                    }
                    let end = w.run();
                    assert_eq!(end, End::Done, "{why}");
                    w.foreign_is_whole(&why);
                    w.listed_is_whole(&why);
                    let e = w.list.lock().unwrap().clone().unwrap();
                    assert_eq!(e.folder, "b", "{why}");
                    let files = w.all_files();
                    for (rel, first) in e.files.iter().zip(OWN).chain([(&e.media, MEDIA)]) {
                        assert!(files[&format!("b/{rel}")] == content(first), "{why}: {rel}");
                        if rel != first {
                            assert_eq!(files[&format!("b/{first}")], b"foreign", "{why}");
                            met += 1;
                        }
                    }
                    assert!(!files.keys().any(|k| k.ends_with(UNFINISHED)), "{why}");
                    assert_eq!(files.keys().filter(|k| k.starts_with("a/")).count(), 1, "{why}");
                }
            }
            assert!(met > 20, "{met}");
        }
    }

    #[test]
    fn a_taken_name_is_seen_before() {
        let w = World::new(Trick::None, 0);
        std::fs::write(absolute(&w.path("b"), MEDIA), b"foreign").unwrap();
        w.start(false).unwrap();
        assert_eq!(w.run(), End::Done);
        let e = w.list.lock().unwrap().clone().unwrap();
        assert_eq!(e.media, MEDIA.replace(".mkv", " [item].mkv"));
        assert_eq!(e.files[2], OWN[2].replace(".json", " [item].json"));
        assert_eq!(std::fs::read(absolute(&w.path("b"), MEDIA)).unwrap(), b"foreign");
        w.listed_is_whole("");
    }

    #[test]
    fn it_waits_while_it_is_played() {
        for rename in [false, true] {
            let w = World::new(Trick::None, 0);
            w.busy.store(2, Ordering::SeqCst);
            w.start(rename).unwrap();
            let waited = AtomicUsize::new(0);
            let end = run("item", &w, &w, &w, &w.ctl, &|p| {
                if p == Progress::Waiting {
                    waited.fetch_add(1, Ordering::SeqCst);
                    assert_eq!(w.folder().as_deref(), Some("a"));
                    assert!(!absolute(&w.path("b"), MEDIA).exists());
                }
            });
            assert_eq!((end, waited.load(Ordering::SeqCst)), (End::Done, 2));
            w.only_in("b", "played");
            // Cancelled while it waits.
            let w = World::new(Trick::None, 0);
            w.busy.store(1_000_000, Ordering::SeqCst);
            w.start(rename).unwrap();
            let end = run("item", &w, &w, &w, &w.ctl, &|p| {
                if p == Progress::Waiting {
                    w.ctl.cancel();
                }
            });
            assert_eq!(end, End::Cancelled);
            w.only_in("a", "cancelled");
        }
    }

    #[test]
    fn what_others_use_stays() {
        let mut w = World::new(Trick::None, 0);
        w.others = vec![MEDIA.into()];
        w.shared_used = true;
        w.start(false).unwrap();
        assert_eq!(w.run(), End::Done);
        w.listed_is_whole("");
        let files = w.all_files();
        for k in [format!("a/{MEDIA}"), format!("a/{}", SHARED[0]), format!("b/{}", SHARED[0])] {
            assert!(files.contains_key(&k), "{k}");
        }
        assert!(!files.contains_key(&format!("a/{}", OWN[0])));
    }

    #[test]
    fn a_file_that_another_profile_lists_is_not_renamed_away() {
        let mut w = World::new(Trick::None, 0);
        w.others = vec![MEDIA.into()];
        w.start(true).unwrap();
        assert_eq!(w.run(), End::Changed);
        w.only_in("a", "listed by another profile");
    }

    /// Whatever is left at the old place after a stop has its info, and the info goes last.
    #[test]
    fn a_video_that_stayed_behind_has_its_info() {
        for skip in [0, 2] {
            let mut alone = 0;
            for at in 0..calls(false, skip) {
                for trick in [Trick::Cut, Trick::Pause] {
                    let mut w = World::new(trick, at);
                    w.real.skip = skip;
                    w.start(false).unwrap();
                    w.run();
                    let there = |rel: &str| absolute(&w.path("a"), rel).exists();
                    assert!(!there(MEDIA) || there(OWN[2]), "{at}");
                    alone += (!there(MEDIA) && there(OWN[2])) as u32;
                }
            }
            assert!(alone > 0);
        }
    }

    /// Moved or deleted by hand while it was copied: the whole copy may be the last one.
    #[test]
    fn the_last_copy_stays() {
        let (mut kept, mut gone) = (0, 0);
        for at in 0..calls(false, 0) {
            for (give_up, away) in [(false, false), (true, false), (true, true)] {
                let why = format!("at {at}, given up: {give_up}, away: {away}");
                let w = World::new(Trick::Pause, at);
                w.start(false).unwrap();
                w.run();
                let w = w.restarted();
                let Some(mut job) = Journal::job(&w, "item").filter(|j| j.phase != Phase::Clean) else { continue };
                if w.folder().as_deref() == Some("b") {
                    continue;
                }
                let whole = job.files.last().is_some_and(|f| f.sure == f.bytes);
                if away {
                    std::fs::rename(w.path("a"), w.dir.join("away")).unwrap();
                } else {
                    std::fs::remove_file(absolute(&w.path("a"), MEDIA)).unwrap();
                }
                job.back = give_up;
                *w.journal.lock().unwrap() = Some(serde_json::to_string(&job).unwrap());
                let end = w.run();
                assert_eq!(end, if give_up { End::Cancelled } else { End::Changed }, "{why}");
                assert_eq!(*w.journal.lock().unwrap(), None, "{why}");
                let to = absolute(&w.path("b"), MEDIA);
                assert_eq!(to.exists(), whole, "{why}");
                if whole {
                    assert!(std::fs::read(&to).unwrap() == content(MEDIA) && absolute(&w.path("b"), OWN[2]).exists(), "{why}");
                    kept += 1;
                } else {
                    gone += 1;
                }
                assert!(!std::fs::read_dir(to.parent().unwrap()).into_iter().flatten().flatten().any(|f| f.file_name().to_string_lossy().ends_with(UNFINISHED)), "{why}");
                if away {
                    std::fs::rename(w.dir.join("away"), w.path("a")).unwrap();
                }
            }
        }
        assert!(kept > 10 && gone > 10, "{kept} {gone}");
    }

    /// The old place was moved into the new one by hand and leads there now.
    #[test]
    fn a_link_to_the_new_place_is_no_old_file() {
        for up_to in [Phase::Place, Phase::Clean] {
            let at = (0..calls(false, 0)).find(|at| {
                let w = World::new(Trick::Cut, *at);
                w.start(false).unwrap();
                w.run();
                Journal::job(&w, "item").is_some_and(|j| j.phase == up_to) && absolute(&w.path("b"), MEDIA).exists()
            });
            let Some(at) = at else { panic!("{up_to:?}") };
            let w = World::new(Trick::Cut, at);
            w.start(false).unwrap();
            w.run();
            let w = w.restarted();
            let (a, b) = (w.path("a").join("Shows"), w.path("b").join("Shows"));
            std::fs::remove_dir_all(&a).unwrap();
            super::super::disk::tests::link(&a, &b);
            if up_to == Phase::Place {
                // Given up: what was made at the new place would go.
                let mut job = Journal::job(&w, "item").unwrap();
                job.back = true;
                *w.journal.lock().unwrap() = Some(serde_json::to_string(&job).unwrap());
            }
            w.run();
            assert!(std::fs::read(b.join(MEDIA.strip_prefix("Shows/").unwrap())).unwrap() == content(MEDIA), "{up_to:?}");
            std::fs::remove_dir(&a).or_else(|_| std::fs::remove_file(&a)).unwrap();
        }
    }

    /// An older copy of the list came back while the old files were going.
    #[test]
    fn the_list_is_told_again() {
        let mut met = 0;
        for at in 0..calls(false, 0) {
            let w = World::new(Trick::Cut, at);
            w.start(false).unwrap();
            let old = w.list.lock().unwrap().clone();
            w.run();
            let w = w.restarted();
            if Journal::job(&w, "item").is_some_and(|j| j.phase == Phase::Clean) {
                *w.list.lock().unwrap() = old;
                assert_eq!(w.run(), End::Done);
                w.only_in("b", &format!("{at}"));
                met += 1;
            }
        }
        assert!(met > 0);
    }

    /// Paused or cut off, then given up: nothing goes on, whatever is left of the copy goes.
    #[test]
    fn given_up_while_it_was_paused() {
        let mut copied = 0;
        for at in 0..calls(false, 0) {
            let w = World::new(Trick::Pause, at);
            w.start(false).unwrap();
            w.run();
            let w = w.restarted();
            let Some(mut job) = Journal::job(&w, "item").filter(|j| j.phase == Phase::Copy) else { continue };
            assert!(job.left() <= job.bytes());
            copied += (job.left() < job.bytes()) as u32;
            job.back = true;
            assert_eq!(job.left(), 0);
            *w.journal.lock().unwrap() = Some(serde_json::to_string(&job).unwrap());
            assert_eq!(w.run(), End::Cancelled, "{at}");
            w.only_in("a", &format!("given up at {at}"));
        }
        assert!(copied > 3, "{copied}");
    }

    /// Given up at any moment from outside: the download ends whole in one of the folders.
    #[test]
    fn given_up_wherever_it_is() {
        for rename in [false, true] {
            for trick in [Trick::Pause, Trick::Cut] {
                for at in 0..calls(rename, 0) {
                    let why = format!("one drive: {rename}, {trick:?} at {at}");
                    let w = World::new(trick, at);
                    if w.start(rename).is_err() {
                        continue;
                    }
                    w.run();
                    let w = w.restarted();
                    let Some(mut job) = Journal::job(&w, "item") else { continue };
                    job.back = true;
                    *w.journal.lock().unwrap() = Some(serde_json::to_string(&job).unwrap());
                    let listed = w.list.lock().unwrap().clone().unwrap().folder;
                    let end = w.run();
                    if listed == "a" {
                        assert_eq!(end, End::Cancelled, "{why}");
                        // (The picture and the info of the series may stay: they may be somebody's by now.)
                        for f in &w.list.lock().unwrap().clone().unwrap().shared {
                            let _ = std::fs::remove_file(absolute(&w.path("b"), f));
                        }
                        w.only_in("a", &why);
                    } else {
                        assert_eq!(end, End::Done, "{why}");
                        w.only_in("b", &why);
                    }
                }
            }
        }
    }

    #[test]
    fn a_stop_from_outside_stays_noted() {
        let d = super::super::disk::tests::Dir::new("journal-back");
        let j = JsonFile::<Work>::open(d.0.join("work.json"));
        let mut job = Job { item: "x".into(), ..Default::default() };
        j.change_now(|w| w.plans = vec![PlanWork { job: Some(Job { back: true, ..job.clone() }), ..Default::default() }]).unwrap();
        j.write(&job).unwrap();
        assert!(j.job("x").unwrap().back);
        job.phase = Phase::Clean;
        j.write(&job).unwrap();
        assert!(!j.job("x").unwrap().back);
    }

    /// Deleted and asked for again while it moved: the job does not touch the new download.
    #[test]
    fn the_same_item_asked_for_again() {
        for rename in [false, true] {
            for at in 0..calls(rename, 0) {
                let why = format!("one drive: {rename}, at {at}");
                let w = World::new(Trick::Pause, at);
                w.start(rename).unwrap();
                w.run();
                let mut w = w.restarted();
                let Some(job) = Journal::job(&w, "item") else { continue };
                w.added = 2;
                let new = Entry { folder: "a".into(), media: "Shows/New/new.mkv".into(), files: vec![], shared: vec![], stamp: (0, 0), notes: vec![] };
                *w.list.lock().unwrap() = Some(new.clone());
                let end = w.run();
                assert_eq!(*w.list.lock().unwrap(), Some(new), "{why}");
                // All of the old download is in one of the two folders, where its deletion looks for it.
                let place = if job.phase == Phase::Clean { "b" } else { "a" };
                let left: Vec<String> = w.all_files().into_keys().filter(|k| k.contains("S01E01") && !k.ends_with(".nfo")).collect();
                assert!(left.iter().all(|k| k.starts_with(place)) && left.len() == 4, "{why}: {end:?} {left:?}");
            }
        }
    }

    /// The old file is held by a player: it is tried again, and the copies are not read again each time.
    #[cfg(windows)]
    #[test]
    fn the_old_file_is_held() {
        use std::os::windows::fs::OpenOptionsExt;
        let w = World::new(Trick::None, 0);
        w.start(false).unwrap();
        let journal = JsonFile::<Work>::open(w.dir.join(FILE));
        journal.change_now(|x| x.plans.push(PlanWork { job: Journal::job(&w, "item"), ..Default::default() })).unwrap();
        let go = |journal: &JsonFile<Work>| {
            let read = AtomicUsize::new(0);
            let end = run("item", journal, &w, &w, &w.ctl, &|p| drop(matches!(p, Progress::Checking { .. }).then(|| read.fetch_add(1, Ordering::SeqCst))));
            (end, read.into_inner() > 0)
        };
        let player = std::fs::OpenOptions::new().read(true).share_mode(1).open(absolute(&w.path("a"), MEDIA)).unwrap();
        assert!(matches!(go(&journal), (End::Failed(_), true)));
        let job = Journal::job(&journal, "item").unwrap();
        assert!(job.phase == Phase::Clean && job.held && job.part() == 1.0);
        assert!(matches!(go(&journal), (End::Failed(_), false)));
        // After a restart nothing is trusted, once.
        drop(journal);
        let journal = JsonFile::<Work>::open(w.dir.join(FILE));
        assert!(matches!(go(&journal), (End::Failed(_), true)) && matches!(go(&journal), (End::Failed(_), false)));
        drop(player);
        assert_eq!(go(&journal), (End::Done, false));
        assert_eq!(journal.read(|w| w.plans[0].done.clone()), ["item"]);
        drop(journal);
        std::fs::remove_file(w.dir.join(FILE)).unwrap();
        *w.journal.lock().unwrap() = None;
        w.only_in("b", "held");
    }

    /// A pause and a folder that is away do not throw away what was copied.
    #[test]
    fn how_much_of_a_job_is_done() {
        let file = |bytes, sure| FileMove { bytes, sure, ..Default::default() };
        let mut j = Job { files: vec![FileMove { shared: true, ..file(50, 0) }, file(100, 100), file(300, 100)], ..Default::default() };
        assert_eq!(j.part(), 0.25);
        j.phase = Phase::Place;
        assert_eq!(j.part(), 1.0);
        assert_eq!(Job { back: true, ..j.clone() }.part(), 0.0);
        assert_eq!(Job { rename: true, ..j }.part(), 0.0);
        assert_eq!(Job::default().part(), 0.0);
    }

    #[test]
    fn a_job_is_only_made_for_a_file_of_ours() {
        let w = World::new(Trick::None, 0);
        w.list.lock().unwrap().as_mut().unwrap().stamp.0 -= 1;
        assert_eq!(w.start(false), Err(End::Changed));
        let w = World::new(Trick::None, 0);
        w.list.lock().unwrap().as_mut().unwrap().stamp.1 -= 100;
        assert_eq!(w.start(false), Err(End::Changed));
        let w = World::new(Trick::None, 0);
        std::fs::remove_file(absolute(&w.path("a"), MEDIA)).unwrap();
        assert_eq!(w.start(false), Err(End::Changed));
    }

    #[test]
    fn deleted_from_the_list_while_it_moves() {
        // Before it was named in the new folder: all of ours goes there, the old place is left to
        // the deletion.
        for at in 0..calls(false, 0) {
            let w = World::new(Trick::Pause, at);
            w.start(false).unwrap();
            w.run();
            let w = w.restarted();
            if w.journal.lock().unwrap().is_none() {
                continue;
            }
            let listed = w.list.lock().unwrap().take().unwrap().folder;
            let end = w.run();
            let left: Vec<String> = w.all_files().into_keys().filter(|k| k.contains("S01E01") && !k.ends_with(".nfo")).collect();
            w.foreign_is_whole("deleted");
            assert!(left.iter().all(|k| k.starts_with(&listed)) && left.len() == 4, "{at}: {end:?} {left:?}");
        }
    }

    #[test]
    fn times() {
        let c = |a: i64, b: i64| changed((5, a), Stat { len: 5, time: b });
        assert!(!c(1000, 1000) && !c(1000, 1003) && !c(1003, 1000) && c(1000, 1004));
        assert!(!c(0, 3600) && !c(7202, 0) && !c(0, 19_800) && !c(0, 899) && c(0, 1800 + 10));
        assert!(c(0, 40 * 3600) && changed((5, 0), Stat { len: 6, time: 0 }));
    }

    #[test]
    fn deleting() {
        let w = World::new(Trick::None, 0);
        let e = w.list.lock().unwrap().clone().unwrap();
        let mut g = Gone { item: "item".into(), folder: "a".into(), media: e.media, stamp: Some(e.stamp), files: e.files.iter().chain(&e.shared).map(|f| (f.clone(), own::find(&e.notes, f))).collect(), ..Default::default() };
        let all = g.files.clone();
        // One side file is not ours any more.
        g.files[0].1 = Some((1, 1));
        let a = w.path("a");
        assert_eq!(remove_gone(&Gone { stamp: Some((1, 1)), files: vec![], ..g.clone() }, &a, &w.real, &|_| Ok(false)).unwrap(), Kept::Changed);
        assert_eq!(remove_gone(&g, &a, &w.real, &|f| Ok(f == g.media)).unwrap(), Kept::Shared);
        w.listed_is_whole("kept");
        // The media was changed by somebody: its subtitles stay with it, the rest can be fetched again.
        {
            let w = World::new(Trick::None, 0);
            let g = Gone { stamp: Some((1, 1)), files: all.clone(), ..g.clone() };
            assert_eq!(remove_gone(&g, &w.path("a"), &w.real, &|_| Ok(false)).unwrap(), Kept::Changed);
            let left: Vec<String> = w.all_files().into_keys().filter(|k| k.contains("a/") && k.contains("S01E01")).collect();
            assert_eq!(left, [format!("a/{}", OWN[0]), format!("a/{MEDIA}")]);
        }
        // Without notes nothing goes at all; a half file has a name that only Kurara gives.
        {
            let w = World::new(Trick::None, 0);
            let g = Gone { stamp: None, files: all.iter().map(|f| (f.0.clone(), None)).collect(), ..g.clone() };
            let before = w.all_files();
            assert_eq!(remove_gone(&g, &w.path("a"), &w.real, &|_| Ok(false)).unwrap(), Kept::Changed);
            assert!(w.all_files() == before);
            let part = Gone { media: format!("{MEDIA}.part"), files: vec![], ..g };
            std::fs::write(absolute(&w.path("a"), &part.media), b"half").unwrap();
            assert_eq!(remove_gone(&part, &w.path("a"), &w.real, &|_| Ok(false)).unwrap(), Kept::No);
            assert!(w.all_files() == before);
        }
        assert_eq!(remove_gone(&g, &a, &w.real, &|_| Ok(false)).unwrap(), Kept::No);
        w.foreign_is_whole("deleted");
        assert_eq!(w.all_files().keys().filter(|k| k.starts_with("a/")).collect::<Vec<_>>(), [&format!("a/{}", OWN[0]), &format!("a/{}", FOREIGN[0].1)]);
        // Again: nothing is there any more. Cut off in between: the rest goes later.
        assert_eq!(remove_gone(&g, &a, &w.real, &|_| Ok(false)).unwrap(), Kept::No);
        for at in 0..12 {
            let w = World::new(Trick::Cut, at);
            // (The files are new ones in every world.)
            let e = w.list.lock().unwrap().clone().unwrap();
            let g = Gone { stamp: Some(e.stamp), files: g.files.iter().enumerate().map(|(i, f)| (f.0.clone(), own::find(&e.notes, &f.0).filter(|_| i > 0))).collect(), ..g.clone() };
            let done = remove_gone(&g, &w.path("a"), &w, &|_| Ok(false)).is_ok();
            let w = w.restarted();
            assert!(done || remove_gone(&g, &w.path("a"), &w, &|_| Ok(false)).is_ok());
            assert_eq!(w.all_files().keys().filter(|k| k.starts_with("a/")).count(), 2, "{at}");
            w.foreign_is_whole("cut");
        }
    }

    /// "Movies" is a link to a drive that is not there: the note stays until it is back.
    #[test]
    fn a_linked_folder_that_is_away() {
        let d = super::super::disk::tests::Dir::new("gone-link");
        let (root, disk) = (d.0.join("dl"), d.0.join("disk"));
        std::fs::create_dir_all(&root).unwrap();
        std::fs::create_dir_all(disk.join("A")).unwrap();
        std::fs::write(disk.join("A/A.mkv"), b"film").unwrap();
        super::super::disk::tests::link(&root.join("Movies"), &disk);
        let s = super::super::disk::stat(&disk.join("A/A.mkv")).unwrap().unwrap();
        let g = Gone { media: "Movies/A/A.mkv".into(), stamp: Some((s.len, s.time)), ..Default::default() };
        std::fs::rename(&disk, d.0.join("away")).unwrap();
        assert!(remove_gone(&g, &root, &Real::default(), &|_| Ok(false)).is_err());
        std::fs::rename(d.0.join("away"), &disk).unwrap();
        assert_eq!(remove_gone(&g, &root, &Real::default(), &|_| Ok(false)).unwrap(), Kept::No);
        assert!(!disk.join("A").exists() && disk.exists());
        // Without a link it is just gone.
        assert_eq!(remove_gone(&Gone { media: "Shows/B/B.mkv".into(), ..g }, &root, &Real::default(), &|_| Ok(false)).unwrap(), Kept::No);
        std::fs::remove_dir(root.join("Movies")).or_else(|_| std::fs::remove_file(root.join("Movies"))).unwrap();
    }

    #[test]
    fn a_part_of_a_file_moves_too() {
        let w = World::new(Trick::None, 0);
        let part = format!("{MEDIA}.part");
        std::fs::rename(absolute(&w.path("a"), MEDIA), absolute(&w.path("a"), &part)).unwrap();
        let d = Listed { item: "item".into(), media: part, files: OWN.map(String::from).to_vec(), ..Default::default() };
        let (a, b) = (w.path("a"), w.path("b"));
        let spot = |f: &str| Spot { folder: f.into(), root: String::new() };
        std::fs::write(absolute(&b, MEDIA), b"foreign").unwrap();
        let job = make_job(&d, (spot("a"), &a), (spot("b"), &b), false, true, &w.real, &|_| false).unwrap();
        assert_eq!(job.new_name(MEDIA), Some(MEDIA.replace(".mkv", " [item].mkv")));
        assert_eq!(job.old_name(&MEDIA.replace(".mkv", " [item].mkv")).as_deref(), Some(MEDIA));
        *w.journal.lock().unwrap() = Some(serde_json::to_string(&job).unwrap());
        assert_eq!(w.run(), End::Done);
        let e = w.list.lock().unwrap().clone().unwrap();
        assert_eq!(std::fs::read(absolute(&b, &format!("{}.part", e.media))).unwrap(), content(MEDIA));
        assert_eq!(std::fs::read(absolute(&b, MEDIA)).unwrap(), b"foreign");
    }

    #[test]
    fn the_journal_on_the_disk() {
        let dir = std::env::temp_dir().join(format!("kurara-journal-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let job = Job { item: "x".into(), files: vec![FileMove { from: "a".into(), to: "b".into(), ..Default::default() }], ..Default::default() };
        {
            let f = JsonFile::<Work>::open(dir.join(FILE));
            assert!(f.write(&job).is_err(), "a job that no plan has is not written");
            f.change_now(|w| w.plans.push(PlanWork { id: "p".into(), job: Some(job.clone()), ..Default::default() })).unwrap();
            f.write(&Job { phase: Phase::Clean, ..job.clone() }).unwrap();
            let again = JsonFile::<Work>::open(dir.join(FILE));
            assert_eq!(Journal::job(&again, "x").unwrap().phase, Phase::Clean);
            assert!(again.read(|w| w.holds("x") && !w.holds("y")));
            drop(again);
            f.end("x", true).unwrap();
            assert_eq!(f.read(|w| (w.plans[0].job.clone(), w.plans[0].done.clone())), (None, vec!["x".to_owned()]));
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// `KURARA_MOVE_FROM` and `KURARA_MOVE_TO`: folders on two real drives, for a real move with
    /// a cut in each phase. Without them there is nothing to do.
    #[test]
    fn between_two_real_drives() {
        let (Ok(a), Ok(b)) = (std::env::var("KURARA_MOVE_FROM"), std::env::var("KURARA_MOVE_TO")) else { return };
        let mb: usize = std::env::var("KURARA_MOVE_MB").ok().and_then(|m| m.parse().ok()).unwrap_or(300);
        for (from, to) in [(&a, &b), (&b, &a)] {
            for cut in [usize::MAX, 40, 70] {
                let mut w = World::new(if cut == usize::MAX { Trick::None } else { Trick::Pause }, cut);
                let (from, to) = (Path::new(from).join("kurara move test"), Path::new(to).join("kurara move test"));
                assert_ne!(super::super::disk::drive_of(from.parent().unwrap()).unwrap().id, super::super::disk::drive_of(to.parent().unwrap()).unwrap().id);
                for (id, p) in [("a", &from), ("b", &to)] {
                    std::fs::create_dir_all(p).unwrap();
                    for (rel, data) in w.all_files().into_iter().filter_map(|(k, v)| Some((k.strip_prefix(&format!("{id}/"))?.to_owned(), v))) {
                        let q = absolute(p, &rel);
                        std::fs::create_dir_all(q.parent().unwrap()).unwrap();
                        std::fs::write(q, data).unwrap();
                    }
                }
                *w.roots.lock().unwrap() = [("a".to_owned(), from.clone()), ("b".to_owned(), to.clone())].into();
                w.ctl = Control { piece: 1 << 20, flush_every: 64 << 20, ..Default::default() };
                let big: Vec<u8> = (0..mb << 20).map(|i| (i as u32).wrapping_mul(2_654_435_761).to_le_bytes()[3]).collect();
                std::fs::write(absolute(&from, MEDIA), &big).unwrap();
                let s = super::super::disk::stat(&absolute(&from, MEDIA)).unwrap().unwrap();
                w.list.lock().unwrap().as_mut().unwrap().stamp = (s.len, s.time);
                w.start(false).unwrap();
                let t = Instant::now();
                let mut end = w.run();
                let first = format!("{end:?} after {:.1} s", t.elapsed().as_secs_f64());
                if end != End::Done {
                    w = w.restarted();
                    w.ctl = Control::default();
                    end = w.run();
                }
                assert_eq!(end, End::Done);
                let e = w.list.lock().unwrap().clone().unwrap();
                assert!(e.folder == "b" && std::fs::read(absolute(&to, &e.media)).unwrap() == big);
                assert!(!absolute(&from, MEDIA).exists());
                w.foreign_is_whole("real drives");
                eprintln!("{} -> {}: {mb} MB, {first}, in all {:.1} s", from.display(), to.display(), t.elapsed().as_secs_f64());
                std::fs::remove_dir_all(&from).unwrap();
                std::fs::remove_dir_all(&to).unwrap();
            }
        }
    }
}
