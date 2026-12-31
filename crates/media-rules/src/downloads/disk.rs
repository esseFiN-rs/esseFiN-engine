//! The real files and drives: signs, free space, "rename only if free", copies that are read back.

use std::fs::{File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use super::folders::{Drive, Presence, Sign};
use super::moving::{Compared, Comparing, Copying, Files, Stat, absolute};

// ---------------------------------------------------------------- the sign

/// The small file that tells a folder of Kurara from another one at the same place.
pub const SIGN: &str = ".kurara";

pub fn read_sign(dir: &Path, id: &str) -> io::Result<Sign> {
    let text = match std::fs::read(dir.join(SIGN)) {
        Ok(t) => t,
        // (Its folder may be away as well; the caller looks at that.)
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Sign::None),
        Err(e) => return Err(e),
    };
    let v: serde_json::Value = serde_json::from_slice(&text).unwrap_or_default();
    Ok(match v.get("id").and_then(|i| i.as_str()) {
        Some(i) if i == id => Sign::Ours,
        Some(i) => Sign::Other(i.to_owned()),
        // Cut off while it was written.
        None => Sign::None,
    })
}

/// Writes the sign into an existing folder. The sign of another folder stays (`AlreadyExists`).
pub fn write_sign(dir: &Path, id: &str) -> io::Result<()> {
    match read_sign(dir, id)? {
        Sign::Ours => return Ok(()),
        Sign::Other(_) => return Err(io::ErrorKind::AlreadyExists.into()),
        Sign::None => {}
    }
    let mut f = File::create(dir.join(SIGN))?;
    f.write_all(serde_json::json!({ "kurara-folder": 1, "id": id }).to_string().as_bytes())?;
    f.sync_all()
}

pub fn remove_sign(dir: &Path, id: &str) -> io::Result<()> {
    if read_sign(dir, id)? == Sign::Ours { std::fs::remove_file(dir.join(SIGN)) } else { Ok(()) }
}

/// Looks at a folder with a sign. May take long on a network drive.
pub fn look(path: &Path, id: &str) -> Presence {
    if !matches!(read_sign(path, id), Ok(Sign::Ours)) {
        return Presence::Away;
    }
    let drive = drive_of(path).unwrap_or_default();
    // Opening it for writing changes nothing and tells whether that is allowed.
    match OpenOptions::new().write(true).open(path.join(SIGN)) {
        Ok(_) => Presence::Here(drive),
        // Held by a virus scanner for a moment.
        Err(e) if cfg!(windows) && e.raw_os_error() == Some(32) => Presence::Here(drive),
        Err(_) => Presence::ReadOnly(drive),
    }
}

/// A folder with this sign under another letter or mount name, and whether it is on the drive that it
/// was on. If not it may be a copy of it (a mirrored drive).
pub fn find_again(path: &Path, id: &str, drive: &str) -> Option<(PathBuf, bool)> {
    same_drive_first(neighbours(path).into_iter().filter(|p| matches!(read_sign(p, id), Ok(Sign::Ours))), drive, &|p| drive_of(p).map(|d| d.id))
}

fn same_drive_first(found: impl Iterator<Item = PathBuf>, drive: &str, of: &dyn Fn(&Path) -> Option<String>) -> Option<(PathBuf, bool)> {
    let mut other = None;
    for p in found {
        // (No drive was noted: any will do.)
        if drive.is_empty() || of(&p).as_deref() == Some(drive) {
            return Some((p, true));
        }
        other = other.or(Some(p));
    }
    other.map(|p| (p, false))
}

/// Two paths of one folder: a `subst` letter, a mapped drive, a junction, a link.
pub fn same_place(a: &Path, b: &Path) -> bool {
    match (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
        (Ok(a), Ok(b)) => super::folders::plain(&a.to_string_lossy(), cfg!(windows)) == super::folders::plain(&b.to_string_lossy(), cfg!(windows)),
        _ => false,
    }
}

#[cfg(windows)]
fn neighbours(path: &Path) -> Vec<PathBuf> {
    use std::path::{Component, Prefix};

    use windows_sys::Win32::Storage::FileSystem::{GetDriveTypeW, GetLogicalDrives};
    let mut parts = path.components();
    let Some(Component::Prefix(p)) = parts.next() else { return Vec::new() };
    let (Prefix::Disk(own) | Prefix::VerbatimDisk(own)) = p.kind() else { return Vec::new() };
    let rest: PathBuf = parts.collect();
    // SAFETY: no arguments.
    let mask = unsafe { GetLogicalDrives() };
    (b'A'..=b'Z')
        .filter(|l| mask >> (l - b'A') & 1 == 1 && !l.eq_ignore_ascii_case(&own))
        .filter(|l| {
            let root: Vec<u16> = format!("{}:\\\0", *l as char).encode_utf16().collect();
            // SAFETY: a string that ends with 0. 2 is a removable drive, 3 a fixed one.
            matches!(unsafe { GetDriveTypeW(root.as_ptr()) }, 2 | 3)
        })
        .map(|l| Path::new(&format!("{}:\\", l as char)).join(rest.strip_prefix("\\").unwrap_or(&rest)))
        .collect()
}

#[cfg(not(windows))]
fn neighbours(path: &Path) -> Vec<PathBuf> {
    // Below /media/<user>, /run/media/<user>, /media, /mnt and /Volumes stands the name of the drive.
    let parts: Vec<_> = path.components().map(|c| c.as_os_str().to_owned()).collect();
    let name = |i: usize| parts.get(i).map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
    let mut found = Vec::new();
    for at in match (name(1).as_str(), name(2).as_str()) {
        ("media", _) => vec![2, 3],
        ("mnt" | "Volumes", _) => vec![2],
        ("run", "media") => vec![4],
        _ => vec![],
    } {
        if parts.len() <= at {
            continue;
        }
        let above: PathBuf = parts[..at].iter().collect();
        let below: PathBuf = parts[at + 1..].iter().collect();
        for e in std::fs::read_dir(&above).into_iter().flatten().flatten() {
            if e.file_name() != parts[at] {
                found.push(e.path().join(&below));
            }
        }
    }
    found
}

// ---------------------------------------------------------------- drives

/// The drive of an existing path.
pub fn drive_of(path: &Path) -> Option<Drive> {
    #[cfg(debug_assertions)]
    if let Some(d) = pretended::drive_of(path) {
        return Some(d);
    }
    system::drive_of(path)
}

/// (free for this user, whole size) of the drive of `path` or of the nearest folder that exists.
pub fn space(path: &Path) -> Option<(u64, u64)> {
    let mut p = path.to_path_buf();
    while !p.exists() {
        if !p.pop() {
            return None;
        }
    }
    let d = drive_of(&p)?;
    Some((d.free?, d.total?))
}

/// For tests in debug builds: `KURARA_DRIVES="<path>|<drive>|<whole MB>|<used by others MB>|<largest
/// file MB or 0>;…"`. What Kurara writes below the paths of a drive counts as used.
#[cfg(debug_assertions)]
mod pretended {
    use super::*;

    fn bytes_below(dir: &Path) -> u64 {
        std::fs::read_dir(dir)
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| match e.metadata() {
                Ok(m) if m.is_dir() => bytes_below(&e.path()),
                Ok(m) => m.len(),
                Err(_) => 0,
            })
            .sum()
    }

    pub fn drive_of(path: &Path) -> Option<Drive> {
        let all = std::env::var("KURARA_DRIVES").ok()?;
        let plain = |p: &Path| super::super::folders::plain(&p.to_string_lossy(), cfg!(windows));
        let rows: Vec<Vec<&str>> = all.split(';').map(|r| r.trim().split('|').collect()).filter(|r: &Vec<&str>| r.len() == 5).collect();
        let here = plain(path);
        let row = rows.iter().find(|r| {
            let root = plain(Path::new(r[0]));
            here == root || here.strip_prefix(&root).is_some_and(|x| x.starts_with('/'))
        })?;
        let mb = |s: &str| s.trim().parse::<u64>().unwrap_or(0) * 1_000_000;
        let own: u64 = rows.iter().filter(|r| r[1] == row[1]).map(|r| bytes_below(Path::new(r[0]))).sum();
        Some(Drive {
            id: format!("pretended-{}", row[1]),
            free: Some(mb(row[2]).saturating_sub(mb(row[3])).saturating_sub(own)),
            total: Some(mb(row[2])),
            cluster: 4096,
            max_file: Some(mb(row[4])).filter(|m| *m > 0),
            remote: false,
        })
    }
}

/// FAT32 (and FAT) hold files of up to 4 GiB less one byte.
const FAT_LARGEST: u64 = u32::MAX as u64;

#[cfg(windows)]
mod system {
    use windows_sys::Win32::Storage::FileSystem::{GetDiskFreeSpaceExW, GetDiskFreeSpaceW, GetDriveTypeW, GetVolumeInformationW, GetVolumeNameForVolumeMountPointW, GetVolumePathNameW};

    use super::*;

    fn text(v: &[u16]) -> String {
        String::from_utf16_lossy(&v[..v.iter().position(|c| *c == 0).unwrap_or(v.len())])
    }

    pub fn drive_of(path: &Path) -> Option<Drive> {
        // Resolved: `subst` letters, junctions and mapped drives count as what is behind them.
        let real = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
        let wide = super::wide(&real);
        let mut root = vec![0u16; wide.len().max(260) + 1];
        // SAFETY: strings that end with 0 and buffers with their lengths.
        unsafe {
            if GetVolumePathNameW(wide.as_ptr(), root.as_mut_ptr(), root.len() as u32) == 0 {
                return None;
            }
            let remote = GetDriveTypeW(root.as_ptr()) == 4;
            let mut name = [0u16; 64];
            let id = if !remote && GetVolumeNameForVolumeMountPointW(root.as_ptr(), name.as_mut_ptr(), name.len() as u32) != 0 { text(&name) } else { text(&root).to_lowercase() };
            let (mut free, mut total, mut all) = (0u64, 0u64, 0u64);
            let known = GetDiskFreeSpaceExW(root.as_ptr(), &mut free, &mut total, &mut all) != 0;
            let (mut sectors, mut bytes, mut a, mut b) = (0u32, 0u32, 0u32, 0u32);
            let cluster = if GetDiskFreeSpaceW(root.as_ptr(), &mut sectors, &mut bytes, &mut a, &mut b) != 0 { sectors as u64 * bytes as u64 } else { 4096 };
            let mut fs = [0u16; 32];
            let null = std::ptr::null_mut::<u32>;
            let fs = if GetVolumeInformationW(root.as_ptr(), std::ptr::null_mut(), 0, null(), null(), null(), fs.as_mut_ptr(), fs.len() as u32) != 0 { text(&fs) } else { String::new() };
            Some(Drive {
                id,
                free: known.then_some(free),
                total: known.then_some(total),
                cluster: cluster.max(1),
                max_file: matches!(fs.as_str(), "FAT32" | "FAT").then_some(FAT_LARGEST),
                remote,
            })
        }
    }
}

#[cfg(unix)]
mod system {
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::MetadataExt;

    use super::*;

    pub fn drive_of(path: &Path) -> Option<Drive> {
        let c = std::ffi::CString::new(path.as_os_str().as_bytes()).ok()?;
        let dev = std::fs::metadata(path).ok()?.dev();
        // SAFETY: `c` ends with 0, `s` is a struct that the call fills.
        let s = unsafe {
            let mut s: libc::statvfs = std::mem::zeroed();
            (libc::statvfs(c.as_ptr(), &mut s) == 0).then_some(s)
        };
        let block = s.map_or(4096, |s| if s.f_frsize > 0 { s.f_frsize } else { s.f_bsize });
        let (fat, remote) = kind(&c);
        Some(Drive {
            id: format!("dev-{dev}"),
            free: s.map(|s| wide(s.f_bavail) * block),
            total: s.map(|s| wide(s.f_blocks) * block),
            cluster: block.max(1),
            max_file: fat.then_some(FAT_LARGEST),
            remote,
        })
    }

    /// Apple counts blocks in 32 bits, Linux in 64.
    fn wide(blocks: impl Into<u64>) -> u64 {
        blocks.into()
    }

    /// (FAT, on the network)
    #[cfg(target_os = "linux")]
    fn kind(c: &std::ffi::CString) -> (bool, bool) {
        // SAFETY: as above.
        let t = unsafe {
            let mut s: libc::statfs = std::mem::zeroed();
            if libc::statfs(c.as_ptr(), &mut s) != 0 {
                return (false, false);
            }
            s.f_type as u32
        };
        // MSDOS_SUPER_MAGIC; NFS, SMB, CIFS, SMB2
        (t == 0x4d44, matches!(t, 0x6969 | 0x517b | 0xff53_4d42 | 0xfe53_4d42))
    }

    #[cfg(target_os = "macos")]
    fn kind(c: &std::ffi::CString) -> (bool, bool) {
        // SAFETY: as above; the name ends with 0.
        let name = unsafe {
            let mut s: libc::statfs = std::mem::zeroed();
            if libc::statfs(c.as_ptr(), &mut s) != 0 {
                return (false, false);
            }
            std::ffi::CStr::from_ptr(s.f_fstypename.as_ptr()).to_string_lossy().into_owned()
        };
        (name == "msdos", matches!(name.as_str(), "smbfs" | "nfs" | "afpfs" | "webdav"))
    }

    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    fn kind(_: &std::ffi::CString) -> (bool, bool) {
        (false, false)
    }
}

// ---------------------------------------------------------------- long paths

/// From this length on programs that do not know long paths (mpv) get `\\?\`.
const LONG: usize = 248;

/// `\\?\` in front of a long path of Windows; any other path as it is.
pub fn long_path(path: &Path) -> PathBuf {
    if !cfg!(windows) || super::names::length(&path.to_string_lossy()) < LONG {
        return path.to_path_buf();
    }
    verbatim(path)
}

fn verbatim(path: &Path) -> PathBuf {
    let p = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
    let s = p.to_string_lossy();
    if s.starts_with(r"\\?\") {
        p.clone()
    } else if let Some(share) = s.strip_prefix(r"\\") {
        PathBuf::from(format!(r"\\?\UNC\{share}"))
    } else {
        PathBuf::from(format!(r"\\?\{s}"))
    }
}

#[cfg(windows)]
fn wide(path: &Path) -> Vec<u16> {
    use std::os::windows::ffi::OsStrExt;
    long_path(path).as_os_str().encode_wide().chain([0]).collect()
}

// ---------------------------------------------------------------- the files

/// The real file system. `plain_ways`: which of the ways to rename are tried (for the tests).
#[derive(Clone, Copy, Debug, Default)]
pub struct Real {
    /// 0: all; 1: without the system call; 2: without hard links as well.
    pub skip: u8,
}

/// Seconds since 1970, before that negative.
pub(super) fn seconds(t: SystemTime) -> i64 {
    match t.duration_since(UNIX_EPOCH) {
        Ok(d) => d.as_secs() as i64,
        Err(e) => -(e.duration().as_secs_f64().ceil() as i64),
    }
}

pub fn stat(path: &Path) -> io::Result<Option<Stat>> {
    match std::fs::symlink_metadata(path) {
        Ok(m) => Ok(Some(Stat { len: m.len(), time: m.modified().map(seconds).unwrap_or(0) })),
        Err(e) if matches!(e.kind(), io::ErrorKind::NotFound | io::ErrorKind::NotADirectory) => Ok(None),
        Err(e) => Err(e),
    }
}

impl Files for Real {
    fn stat(&self, path: &Path) -> io::Result<Option<Stat>> {
        stat(path)
    }

    fn make_dirs(&self, root: &Path, rel_dir: &str) -> io::Result<()> {
        make_dirs(root, rel_dir)
    }

    fn create_new(&self, path: &Path) -> io::Result<()> {
        OpenOptions::new().write(true).create_new(true).open(path).map(|_| ())
    }

    fn copy(&self, from: &Path, to: &Path, at: u64, piece: usize) -> io::Result<Box<dyn Copying>> {
        let mut from = File::open(from)?;
        let mut to = OpenOptions::new().write(true).open(to)?;
        to.set_len(at)?;
        from.seek(SeekFrom::Start(at))?;
        to.seek(SeekFrom::Start(at))?;
        Ok(Box::new(Copy { from, to, buffer: vec![0; piece.max(1)] }))
    }

    fn compare(&self, a: &Path, b: &Path, piece: usize) -> io::Result<Box<dyn Comparing>> {
        Ok(Box::new(Compare { a: Reader::open(a, piece)?, b: Reader::open(b, piece)? }))
    }

    fn rename_free(&self, from: &Path, to: &Path) -> io::Result<()> {
        rename_free(from, to, self.skip)
    }

    fn rename_over_empty(&self, from: &Path, to: &Path) -> io::Result<()> {
        match stat(to)? {
            Some(s) if s.len > 0 => Err(io::ErrorKind::AlreadyExists.into()),
            _ => std::fs::rename(from, to),
        }
    }

    fn same_file(&self, a: &Path, b: &Path) -> io::Result<bool> {
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            // Two names, not one place by two paths: there the only file would go.
            let two = !same_place(a, b);
            let (a, b) = (std::fs::symlink_metadata(a)?, std::fs::symlink_metadata(b)?);
            Ok(two && (a.dev(), a.ino()) == (b.dev(), b.ino()))
        }
        #[cfg(not(unix))]
        {
            // Hard links are not used here to rename.
            let _ = (a, b);
            Ok(false)
        }
    }

    fn one_file(&self, a: &Path, b: &Path) -> bool {
        super::second::one_file(a, b).unwrap_or_else(|| super::second::in_one_place(a, b))
    }

    fn remove(&self, path: &Path) -> io::Result<()> {
        match std::fs::remove_file(path) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
            r => r,
        }
    }

    fn remove_empty_dir(&self, path: &Path) -> io::Result<()> {
        // A link or junction is not a folder of ours, and removing it asks nobody whether it is empty.
        match std::fs::symlink_metadata(path) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(e),
            Ok(m) if !m.file_type().is_dir() => return Err(io::ErrorKind::NotADirectory.into()),
            Ok(_) => {}
        }
        match std::fs::remove_dir(path) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
            r => r,
        }
    }

    fn flush_dir(&self, path: &Path) -> io::Result<()> {
        // (Windows renames with MOVEFILE_WRITE_THROUGH. Not every file system can flush a folder.)
        #[cfg(unix)]
        if let Err(e) = File::open(path)?.sync_all() {
            log::debug!("{} is not flushed: {e}", path.display());
        }
        let _ = path;
        Ok(())
    }
}

/// Creates the folders of `rel_dir` below `root`, never `root` itself.
pub fn make_dirs(root: &Path, rel_dir: &str) -> io::Result<()> {
    if !root.is_dir() {
        return Err(io::ErrorKind::NotFound.into());
    }
    let mut rel = String::new();
    for part in rel_dir.split('/').filter(|p| !p.is_empty()) {
        rel = if rel.is_empty() { part.to_owned() } else { format!("{rel}/{part}") };
        match std::fs::create_dir(absolute(root, &rel)) {
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
            r => r?,
        }
    }
    Ok(())
}

/// Gives a file another name on the same drive, only if no file has that name (`AlreadyExists`).
pub fn rename_free(from: &Path, to: &Path, skip: u8) -> io::Result<()> {
    if skip == 0 {
        match system_rename(from, to) {
            Err(e) if not_supported(&e) => {}
            r => return r,
        }
    }
    if skip < 2 && cfg!(unix) {
        match std::fs::hard_link(from, to) {
            Ok(()) => return std::fs::remove_file(from),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => return Err(e),
            Err(e) if e.kind() == io::ErrorKind::CrossesDevices => return Err(e),
            Err(_) => {}
        }
    }
    // The empty file takes the name; then it is replaced by the full one.
    OpenOptions::new().write(true).create_new(true).open(to)?;
    std::fs::rename(from, to).inspect_err(|_| {
        if stat(to).is_ok_and(|s| s.is_some_and(|s| s.len == 0)) {
            let _ = std::fs::remove_file(to);
        }
    })
}

fn not_supported(e: &io::Error) -> bool {
    #[cfg(unix)]
    return matches!(e.raw_os_error(), Some(libc::EINVAL | libc::ENOSYS | libc::ENOTSUP | libc::EPERM)) || e.kind() == io::ErrorKind::Unsupported;
    #[cfg(not(unix))]
    return e.kind() == io::ErrorKind::Unsupported;
}

#[cfg(windows)]
fn system_rename(from: &Path, to: &Path) -> io::Result<()> {
    use windows_sys::Win32::Storage::FileSystem::{MOVEFILE_WRITE_THROUGH, MoveFileExW};
    let (a, b) = (wide(from), wide(to));
    // SAFETY: two strings that end with 0. Without REPLACE_EXISTING and COPY_ALLOWED.
    if unsafe { MoveFileExW(a.as_ptr(), b.as_ptr(), MOVEFILE_WRITE_THROUGH) } != 0 {
        return Ok(());
    }
    Err(io::Error::last_os_error())
}

#[cfg(all(unix, any(target_os = "linux", target_os = "macos")))]
fn system_rename(from: &Path, to: &Path) -> io::Result<()> {
    use std::os::unix::ffi::OsStrExt;
    let c = |p: &Path| std::ffi::CString::new(p.as_os_str().as_bytes()).map_err(io::Error::from);
    let (a, b) = (c(from)?, c(to)?);
    // SAFETY: two strings that end with 0.
    #[cfg(target_os = "linux")]
    let r = unsafe { libc::syscall(libc::SYS_renameat2, libc::AT_FDCWD, a.as_ptr(), libc::AT_FDCWD, b.as_ptr(), 1u32 /* RENAME_NOREPLACE */) };
    // SAFETY: the same.
    #[cfg(target_os = "macos")]
    let r = unsafe { libc::renamex_np(a.as_ptr(), b.as_ptr(), libc::RENAME_EXCL) };
    if r == 0 { Ok(()) } else { Err(io::Error::last_os_error()) }
}

#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
fn system_rename(_: &Path, _: &Path) -> io::Result<()> {
    Err(io::ErrorKind::Unsupported.into())
}

struct Copy {
    from: File,
    to: File,
    buffer: Vec<u8>,
}

impl Copying for Copy {
    fn piece(&mut self) -> io::Result<u64> {
        let n = loop {
            match self.from.read(&mut self.buffer) {
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                r => break r?,
            }
        };
        self.to.write_all(&self.buffer[..n])?;
        Ok(n as u64)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.to.sync_all()
    }
    fn finish(&mut self, time: i64) -> io::Result<()> {
        let time = if time >= 0 { UNIX_EPOCH + Duration::from_secs(time as u64) } else { UNIX_EPOCH - Duration::from_secs(time.unsigned_abs()) };
        self.to.set_modified(time)?;
        self.to.sync_all()
    }
}

/// Blocks as large as this can be read past the memory of the system (sectors are 512 to 4096 bytes).
const BLOCK: usize = 4096;

/// Reads a file from the drive itself, as far as the system allows.
struct Reader {
    file: File,
    memory: Vec<u8>,
    start: usize,
    size: usize,
}

impl Reader {
    fn open(path: &Path, piece: usize) -> io::Result<Reader> {
        let size = piece.max(1).next_multiple_of(BLOCK);
        let memory = vec![0u8; size + BLOCK];
        let start = memory.as_ptr().align_offset(BLOCK).min(BLOCK);
        Ok(Reader { file: open_past_memory(path)?, memory, start, size })
    }
    /// Fills the block as far as the file goes.
    fn next(&mut self) -> io::Result<&[u8]> {
        let mut n = 0;
        while n < self.size {
            match self.file.read(&mut self.memory[self.start + n..self.start + self.size]) {
                Ok(0) => break,
                Ok(m) => n += m,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(e) => return Err(e),
            }
            // Past the last whole block there is only the end of the file.
            if n % BLOCK != 0 {
                break;
            }
        }
        Ok(&self.memory[self.start..self.start + n])
    }
}

#[cfg(windows)]
fn open_past_memory(path: &Path) -> io::Result<File> {
    use std::os::windows::fs::OpenOptionsExt;

    use windows_sys::Win32::Storage::FileSystem::{FILE_FLAG_NO_BUFFERING, FILE_FLAG_SEQUENTIAL_SCAN};
    match OpenOptions::new().read(true).custom_flags(FILE_FLAG_NO_BUFFERING | FILE_FLAG_SEQUENTIAL_SCAN).open(path) {
        // Some network drives do not know it.
        Err(e) if e.raw_os_error() == Some(87) => File::open(path),
        r => r,
    }
}

#[cfg(unix)]
fn open_past_memory(path: &Path) -> io::Result<File> {
    let f = File::open(path)?;
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    {
        use std::os::fd::AsRawFd;
        // SAFETY: an open file. Whether it helps does not matter.
        #[cfg(target_os = "linux")]
        unsafe {
            libc::posix_fadvise(f.as_raw_fd(), 0, 0, libc::POSIX_FADV_DONTNEED);
        }
        // SAFETY: the same.
        #[cfg(target_os = "macos")]
        unsafe {
            libc::fcntl(f.as_raw_fd(), libc::F_NOCACHE, 1);
        }
    }
    Ok(f)
}

struct Compare {
    a: Reader,
    b: Reader,
}

impl Comparing for Compare {
    fn piece(&mut self) -> io::Result<Compared> {
        let (a, b) = (self.a.next()?, self.b.next()?);
        if a != b {
            return Ok(Compared::Different);
        }
        Ok(if a.is_empty() { Compared::Equal } else { Compared::More(a.len() as u64) })
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;

    pub struct Dir(pub PathBuf);
    impl Dir {
        pub fn new(name: &str) -> Dir {
            let d = std::env::temp_dir().join(format!("kurara-disk-{}-{name}", std::process::id()));
            clear(&d);
            std::fs::create_dir_all(&d).unwrap();
            Dir(d)
        }
    }
    /// With names that only the long form of a Windows path can reach. Elsewhere that form names nothing.
    fn clear(d: &Path) {
        let _ = std::fs::remove_dir_all(if cfg!(windows) { verbatim(d) } else { d.to_path_buf() });
    }
    impl Drop for Dir {
        fn drop(&mut self) {
            clear(&self.0);
        }
    }

    #[test]
    fn a_taken_name_is_never_replaced() {
        for skip in [0, 1, 2] {
            let d = Dir::new(&format!("rename{skip}"));
            let p = |n: &str| d.0.join(n);
            std::fs::write(p("a"), "ours").unwrap();
            std::fs::write(p("b"), "theirs").unwrap();
            assert_eq!(rename_free(&p("a"), &p("b"), skip).unwrap_err().kind(), io::ErrorKind::AlreadyExists, "{skip}");
            assert_eq!((std::fs::read(p("a")).unwrap(), std::fs::read(p("b")).unwrap()), (b"ours".to_vec(), b"theirs".to_vec()));
            rename_free(&p("a"), &p("c"), skip).unwrap();
            assert!(!p("a").exists() && std::fs::read(p("c")).unwrap() == b"ours");
            // An empty foreign file is a file too.
            std::fs::write(p("e"), "").unwrap();
            assert!(rename_free(&p("c"), &p("e"), skip).is_err());
            assert!(rename_free(&p("nothing"), &p("f"), skip).is_err());
            assert!(!p("f").exists(), "{skip}");
            assert!(Real::default().rename_over_empty(&p("c"), &p("b")).is_err());
            Real::default().rename_over_empty(&p("c"), &p("e")).unwrap();
            assert_eq!(std::fs::read(p("e")).unwrap(), b"ours");
        }
    }

    /// Makes `link` lead to `target`. Windows: a junction, which needs no rights.
    pub fn link(link: &Path, target: &Path) {
        #[cfg(unix)]
        std::os::unix::fs::symlink(target, link).unwrap();
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            let ok = std::process::Command::new("cmd").args(["/C", "mklink", "/J"]).arg(link).arg(target).creation_flags(0x0800_0000).output().unwrap();
            assert!(ok.status.success(), "{ok:?}");
        }
    }

    #[test]
    fn a_link_to_a_folder_is_never_removed() {
        let d = Dir::new("link");
        let (real, at, empty) = (d.0.join("real"), d.0.join("Shows"), d.0.join("empty"));
        std::fs::create_dir_all(real.join("Dark")).unwrap();
        std::fs::create_dir_all(&empty).unwrap();
        std::fs::write(real.join("theirs.txt"), "x").unwrap();
        link(&at, &real);
        let f = Real::default();
        // The folder in it is a real one, the way there is not.
        f.remove_empty_dir(&at.join("Dark")).unwrap();
        assert!(f.remove_empty_dir(&at).is_err());
        assert!(at.join("theirs.txt").exists());
        // Also if nothing is behind it.
        std::fs::remove_file(real.join("theirs.txt")).unwrap();
        assert!(f.remove_empty_dir(&at).is_err() && std::fs::symlink_metadata(&at).is_ok());
        f.remove_empty_dir(&empty).unwrap();
        f.remove_empty_dir(&empty).unwrap();
        assert!(!empty.exists());
        assert!(same_place(&at, &real) && !same_place(&at, &d.0) && !same_place(&empty, &empty));
        std::fs::remove_dir(&at).or_else(|_| std::fs::remove_file(&at)).unwrap();
    }

    #[test]
    fn a_mirrored_drive_is_told_from_the_first_one() {
        let paths = || ["E:/dl", "F:/dl"].map(PathBuf::from).into_iter();
        let of = |p: &Path| Some(if p.starts_with("F:") { "first" } else { "mirror" }.to_owned());
        assert_eq!(same_drive_first(paths(), "first", &of), Some(("F:/dl".into(), true)));
        assert_eq!(same_drive_first(paths(), "gone", &of), Some(("E:/dl".into(), false)));
        assert_eq!(same_drive_first(paths(), "", &of), Some(("E:/dl".into(), true)));
        assert_eq!(same_drive_first(std::iter::empty(), "first", &of), None);
    }

    #[test]
    fn copies_go_on_and_are_compared() {
        let d = Dir::new("copy");
        let (a, b) = (d.0.join("a"), d.0.join("b"));
        let data: Vec<u8> = (0..100_003u32).map(|i| (i % 251) as u8).collect();
        std::fs::write(&a, &data).unwrap();
        // The first 5000 are right, what comes after them is not.
        std::fs::write(&b, [&data[..5000], &[9; 60_000]].concat()).unwrap();
        let f = Real::default();
        let equal = |piece| {
            let mut c = f.compare(&a, &b, piece).unwrap();
            loop {
                match c.piece().unwrap() {
                    Compared::More(_) => {}
                    r => break r == Compared::Equal,
                }
            }
        };
        assert!(!equal(4096));
        let mut c = f.copy(&a, &b, 5000, 7000).unwrap();
        while c.piece().unwrap() > 0 {}
        c.finish(1_600_000_000).unwrap();
        drop(c);
        assert!(equal(1) && equal(4096) && equal(1 << 20));
        assert_eq!(stat(&b).unwrap(), Some(Stat { len: 100_003, time: 1_600_000_000 }));
        // One byte, a longer one, a shorter one.
        for at in [0, 4095, 4096, 100_002] {
            let mut bad = data.clone();
            bad[at] ^= 1;
            std::fs::write(&b, &bad).unwrap();
            assert!(!equal(8192), "{at}");
        }
        std::fs::write(&b, &data[..100_002]).unwrap();
        assert!(!equal(8192));
        std::fs::write(&b, [&data[..], &[0]].concat()).unwrap();
        assert!(!equal(8192));
    }

    #[test]
    fn signs() {
        let d = Dir::new("sign");
        assert_eq!((read_sign(&d.0, "x").unwrap(), look(&d.0, "x")), (Sign::None, Presence::Away));
        write_sign(&d.0, "x").unwrap();
        write_sign(&d.0, "x").unwrap();
        assert_eq!((read_sign(&d.0, "x").unwrap(), read_sign(&d.0, "y").unwrap()), (Sign::Ours, Sign::Other("x".into())));
        assert_eq!(write_sign(&d.0, "y").unwrap_err().kind(), io::ErrorKind::AlreadyExists);
        assert!(look(&d.0, "x").here() && look(&d.0, "y") == Presence::Away);
        assert!(write_sign(&d.0.join("not there"), "x").is_err() && !d.0.join("not there").exists());
        // Cut off while it was written.
        std::fs::write(d.0.join(SIGN), "{\"kur").unwrap();
        assert_eq!(read_sign(&d.0, "x").unwrap(), Sign::None);
        write_sign(&d.0, "x").unwrap();
        remove_sign(&d.0, "y").unwrap();
        assert!(d.0.join(SIGN).exists());
        remove_sign(&d.0, "x").unwrap();
        assert!(!d.0.join(SIGN).exists());
        assert!(make_dirs(&d.0.join("not there"), "a/b").is_err() && !d.0.join("not there").exists());
        make_dirs(&d.0, "a/b").unwrap();
        make_dirs(&d.0, "a/b/c").unwrap();
        assert!(d.0.join("a/b/c").is_dir());
    }

    #[test]
    fn drives() {
        let d = Dir::new("drive");
        let a = drive_of(&d.0).unwrap();
        assert!(!a.id.is_empty() && a.free <= a.total && a.free > Some(0) && a.cluster >= 512 && !a.remote);
        std::fs::create_dir(d.0.join("x")).unwrap();
        assert_eq!(drive_of(&d.0.join("x")).unwrap().id, a.id);
        assert!(space(&d.0.join("no/such/folder")).is_some());
        assert_eq!(drive_of(Path::new("no such folder at all/x")).filter(|_| cfg!(unix)), None);
    }

    #[test]
    fn paths_over_260() {
        let d = Dir::new("long");
        let rel = format!("Shows/{}/{}/Season 01", "s".repeat(90), "t".repeat(90));
        make_dirs(&d.0, &rel).unwrap();
        let dir = absolute(&d.0, &rel);
        let (a, b) = (dir.join(format!("{}.mkv", "e".repeat(60))), dir.join("b.mkv"));
        assert!(super::super::names::length(&a.to_string_lossy()) > 260);
        let f = Real::default();
        std::fs::write(&a, vec![7; 10_000]).unwrap();
        f.create_new(&b).unwrap();
        let mut c = f.copy(&a, &b, 0, 4096).unwrap();
        while c.piece().unwrap() > 0 {}
        c.finish(5).unwrap();
        drop(c);
        let mut c = f.compare(&a, &b, 1 << 20).unwrap();
        assert_eq!((c.piece().unwrap(), c.piece().unwrap()), (Compared::More(10_000), Compared::Equal));
        drop(c);
        f.remove(&a).unwrap();
        f.rename_free(&b, &a).unwrap();
        assert_eq!(stat(&a).unwrap().map(|s| s.len), Some(10_000));
        assert!(long_path(&a).exists());
        if cfg!(windows) {
            assert!(long_path(&a).to_string_lossy().starts_with(r"\\?\"));
            assert_eq!(long_path(Path::new(r"C:\a")), Path::new(r"C:\a"));
            assert_eq!(verbatim(Path::new(r"\\nas\films\a")), Path::new(r"\\?\UNC\nas\films\a"));
        }
    }

    #[cfg(windows)]
    #[test]
    fn the_other_letters() {
        let v = neighbours(Path::new(r"Z:\Media\Kurara"));
        assert!(!v.is_empty() && v.iter().all(|p| p.ends_with(r"Media\Kurara") && p.is_absolute()), "{v:?}");
        assert!(neighbours(Path::new(r"\\nas\films")).is_empty());
    }
}
