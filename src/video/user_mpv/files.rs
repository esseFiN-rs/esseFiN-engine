//! The user's mpv folder on disk: scripts (list, add, remove to `.trash`) and the runtime mirror mpv
//! loads.

use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};

use super::conf::ConfDoc;
use super::protected;

/// `<profile data dir>/mpv`.
#[derive(Debug, Clone, PartialEq)]
pub struct MpvDir {
    pub root: PathBuf,
}

impl MpvDir {
    pub fn new(data_dir: &Path) -> MpvDir {
        MpvDir { root: data_dir.join("mpv") }
    }
    pub fn conf(&self) -> PathBuf {
        self.root.join("mpv.conf")
    }
    pub fn input(&self) -> PathBuf {
        self.root.join("input.conf")
    }
    pub fn scripts(&self) -> PathBuf {
        self.root.join("scripts")
    }
    pub fn trash(&self) -> PathBuf {
        self.scripts().join(".trash")
    }
    pub fn script_opts(&self) -> PathBuf {
        self.root.join("script-opts")
    }
    pub fn script_opts_file(&self, script: &str) -> PathBuf {
        self.script_opts().join(format!("{script}.conf"))
    }
    pub fn fonts(&self) -> PathBuf {
        self.root.join("fonts")
    }

    /// Create the folder layout (empty sub-folders) so "Open mpv folder" shows where things go.
    pub fn ensure(&self) -> io::Result<()> {
        for d in [self.root.clone(), self.scripts(), self.script_opts(), self.fonts()] {
            std::fs::create_dir_all(d)?;
        }
        Ok(())
    }
}

/// How a file's bytes map to text. mpv reads its files as bytes; a file that is not valid UTF-8
/// (a Latin-1 comment, say) is shown byte for byte as Latin-1 and written back the same way, so
/// lines the user did not touch stay byte-identical.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Encoding {
    #[default]
    Utf8,
    Latin1,
}

const BOM: &[u8] = b"\xEF\xBB\xBF";

/// Bytes to text, losslessly. A byte order mark stays a BOM character in either encoding.
pub fn decode(bytes: Vec<u8>) -> (String, Encoding) {
    match String::from_utf8(bytes) {
        Ok(s) => (s, Encoding::Utf8),
        Err(e) => {
            let b = e.into_bytes();
            let (bom, rest) = if b.starts_with(BOM) { ("\u{feff}", &b[3..]) } else { ("", &b[..]) };
            (bom.chars().chain(rest.iter().map(|&b| b as char)).collect(), Encoding::Latin1)
        }
    }
}

/// Text to bytes. A Latin-1 file that gained characters Latin-1 cannot hold is written as UTF-8.
pub fn encode(text: &str, enc: Encoding) -> Vec<u8> {
    let (bom, rest) = match text.strip_prefix('\u{feff}') {
        Some(r) => (BOM, r),
        None => (&[][..], text),
    };
    match enc {
        Encoding::Latin1 if rest.chars().all(|c| (c as u32) < 0x100) => bom.iter().copied().chain(rest.chars().map(|c| c as u8)).collect(),
        _ => text.as_bytes().to_vec(),
    }
}

/// A file's text and encoding (`""` when missing or unreadable).
pub fn read_with(path: &Path) -> (String, Encoding) {
    std::fs::read(path).map(decode).unwrap_or_default()
}

/// A file's text (`""` when missing or unreadable).
pub fn read(path: &Path) -> String {
    read_with(path).0
}

/// Write a file in its encoding, through a temporary file so a crash never leaves half a
/// config. A link stays one: what it leads to is written.
pub fn write_with(path: &Path, text: &str, enc: Encoding) -> io::Result<()> {
    let real = std::fs::canonicalize(path);
    let path = real.as_deref().unwrap_or(path);
    if let Some(p) = path.parent() {
        std::fs::create_dir_all(p)?;
    }
    let tmp = path.with_extension("tmp-essefin");
    std::fs::write(&tmp, encode(text, enc))?;
    std::fs::rename(&tmp, path).or_else(|_| {
        std::fs::copy(&tmp, path)?;
        std::fs::remove_file(&tmp)
    })
}

/// Where "Reset to defaults" backs a file up: `<file>.bak`, or `<file>.2.bak`, `<file>.3.bak`, …
/// when earlier backups with other contents exist (a backup is never overwritten).
fn backup_path(path: &Path, contents: &[u8]) -> PathBuf {
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    for n in 1.. {
        let file = if n == 1 { format!("{name}.bak") } else { format!("{name}.{n}.bak") };
        let p = path.with_file_name(file);
        match std::fs::read(&p) {
            Ok(b) if b == contents => return p,
            Ok(_) => continue,
            Err(_) => return p,
        }
    }
    unreachable!()
}

/// Copies a file to a backup of its own (see [`backup_path`]), and says where that is.
pub fn keep(path: &Path) -> io::Result<PathBuf> {
    let bytes = std::fs::read(path)?;
    let kept = backup_path(path, &bytes);
    std::fs::write(&kept, bytes)?;
    Ok(kept)
}

/// "Reset to defaults": back the file up (see [`backup_path`]) and empty it. Missing or
/// already empty files are left alone (no backup is made of nothing). Returns the backup.
pub fn reset(path: &Path) -> io::Result<Option<PathBuf>> {
    let Ok(bytes) = std::fs::read(path) else { return Ok(None) };
    if bytes.iter().all(u8::is_ascii_whitespace) {
        return Ok(None);
    }
    let bak = backup_path(path, &bytes);
    std::fs::write(&bak, &bytes)?;
    std::fs::write(path, "")?;
    Ok(Some(bak))
}

/// Script kinds by file type.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScriptKind {
    Lua,
    Js,
    Folder,
    /// Other files mpv may load (C plugins `.so`/`.dll`, `.run`).
    Other,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Script {
    /// mpv's script name: the file name without extension, or the folder name.
    pub name: String,
    /// The file or folder name in `scripts/`.
    pub file: String,
    pub kind: ScriptKind,
    pub path: PathBuf,
}

/// Script name mpv uses for a file or folder name.
pub fn script_name(file: &str, is_dir: bool) -> String {
    if is_dir {
        return file.to_owned();
    }
    match file.rsplit_once('.') {
        Some((stem, _)) if !stem.is_empty() => stem.to_owned(),
        _ => file.to_owned(),
    }
}

/// The scripts in `scripts/` (hidden entries and `.trash` excluded), by name.
pub fn list_scripts(dir: &MpvDir) -> Vec<Script> {
    let Ok(rd) = std::fs::read_dir(dir.scripts()) else { return Vec::new() };
    let mut out: Vec<Script> = rd
        .filter_map(Result::ok)
        .filter_map(|e| {
            let file = e.file_name().to_string_lossy().into_owned();
            if file.starts_with('.') || file.ends_with(".tmp-essefin") {
                return None;
            }
            let path = e.path();
            let is_dir = path.is_dir();
            let ext = path.extension().map(|x| x.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
            let kind = if is_dir {
                ScriptKind::Folder
            } else {
                match ext.as_str() {
                    "lua" => ScriptKind::Lua,
                    "js" => ScriptKind::Js,
                    "so" | "dll" | "dylib" | "run" => ScriptKind::Other,
                    _ => return None,
                }
            };
            Some(Script { name: script_name(&file, is_dir), file, kind, path })
        })
        .collect();
    out.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()).then(a.file.cmp(&b.file)));
    out
}

fn copy_tree(src: &Path, dst: &Path) -> io::Result<()> {
    if src.is_dir() {
        std::fs::create_dir_all(dst)?;
        for e in std::fs::read_dir(src)? {
            let e = e?;
            copy_tree(&e.path(), &dst.join(e.file_name()))?;
        }
        Ok(())
    } else {
        std::fs::copy(src, dst).map(|_| ())
    }
}

/// The entry in `scripts/` that adding `src` would replace.
pub fn script_target(dir: &MpvDir, src: &Path) -> Option<PathBuf> {
    let dst = dir.scripts().join(src.file_name()?);
    dst.exists().then_some(dst)
}

/// "Add script…": copy a file or folder into `scripts/`. An existing entry of that name is moved
/// to `scripts/.trash/` first (the page asks before replacing). Returns the new path.
pub fn add_script(dir: &MpvDir, src: &Path) -> io::Result<PathBuf> {
    let name = src.file_name().ok_or_else(|| io::Error::other("no file name"))?;
    std::fs::create_dir_all(dir.scripts())?;
    let dst = dir.scripts().join(name);
    if dst.exists() {
        trash_script(dir, &name.to_string_lossy())?;
    }
    copy_tree(src, &dst)?;
    Ok(dst)
}

/// Remove a script by moving it to `scripts/.trash/` (a stamp keeps names unique). Returns
/// the trash path.
pub fn trash_script(dir: &MpvDir, file: &str) -> io::Result<PathBuf> {
    let src = dir.scripts().join(file);
    std::fs::create_dir_all(dir.trash())?;
    let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0);
    // (Two in the same moment: none takes the place of the other.)
    let dst = (stamp..).map(|n| dir.trash().join(format!("{n}-{file}"))).find(|p| !p.exists()).unwrap();
    std::fs::rename(&src, &dst)?;
    Ok(dst)
}


/// What mpv loads at start: the runtime mirror folder and the scripts to load.
#[derive(Debug, Clone, PartialEq)]
pub struct Runtime {
    pub config_dir: PathBuf,
    pub scripts: Vec<PathBuf>,
    /// The subtitle/OSD fonts folder when the user has fonts (bundled fonts copied in).
    pub fonts_dir: Option<PathBuf>,
    /// Protected options dropped from mpv.conf `(line, option)`.
    pub dropped: Vec<(usize, String)>,
}

/// The mirror's record of what it copied: `relative path → (size, modified ns)` of the source.
const MANIFEST: &str = ".essefin-mirror.json";
/// Files larger than this are not mirrored (a stray video or screenshot pile in the folder).
const MAX_MIRRORED: u64 = 256 * 1024 * 1024;
/// Folders in folders of the user folder.
const MAX_DEPTH: usize = 8;

type Stamp = (u64, u128);

fn stamp(meta: &std::fs::Metadata) -> Stamp {
    let modified = meta.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map_or(0, |d| d.as_nanos());
    (meta.len(), modified)
}

/// Files of the user folder the mirror carries as they are: everything except `mpv.conf` and
/// `input.conf` (written separately), removed scripts and temporary files.
/// Links are followed, but not for ever.
fn mirrored_files(root: &Path, rel: &str, out: &mut Vec<(String, PathBuf, Stamp)>) {
    if rel.split('/').count() > MAX_DEPTH {
        return;
    }
    let Ok(rd) = std::fs::read_dir(root.join(rel)) else { return };
    for e in rd.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        let r = if rel.is_empty() { name.clone() } else { format!("{rel}/{name}") };
        if matches!(r.as_str(), "mpv.conf" | "input.conf" | "scripts/.trash") || name.ends_with(".tmp-essefin") {
            continue;
        }
        let Ok(meta) = std::fs::metadata(e.path()) else { continue };
        if meta.is_dir() {
            mirrored_files(root, &r, out);
        } else if meta.len() <= MAX_MIRRORED {
            out.push((r, e.path(), stamp(&meta)));
        } else {
            log::info!("mpv folder: {} is too large to mirror", e.path().display());
        }
    }
}

/// Bring the mirror up to date with the user folder (spec "How mpv loads it": everything is
/// copied as is, so `~~/` paths resolve). Only files that changed in the user folder since the
/// last copy are copied again, and only files the mirror copied are removed when they disappear
/// from the user folder: what mpv or a script writes under `~~/` (screenshots, script data) stays.
fn sync(user: &MpvDir, runtime_dir: &Path) -> io::Result<()> {
    let manifest_path = runtime_dir.join(MANIFEST);
    let old: BTreeMap<String, Stamp> = std::fs::read(&manifest_path).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
    let mut files = Vec::new();
    mirrored_files(&user.root, "", &mut files);
    let mut new = BTreeMap::new();
    for (rel, src, st) in files {
        let dst = runtime_dir.join(&rel);
        if old.get(&rel) != Some(&st) || !dst.exists() {
            if let Some(p) = dst.parent() {
                std::fs::create_dir_all(p)?;
            }
            if let Err(e) = std::fs::copy(&src, &dst) {
                log::warn!("mpv folder: copying {}: {e}", src.display());
                continue;
            }
        }
        new.insert(rel, st);
    }
    for rel in old.keys().filter(|r| !new.contains_key(*r)) {
        let _ = std::fs::remove_file(runtime_dir.join(rel));
    }
    std::fs::write(&manifest_path, serde_json::to_vec(&new).unwrap_or_default())
}

/// Write the runtime's `mpv.conf` (protected options commented out, same encoding as the user's
/// file) and `input.conf` (quit commands rewritten, see [`super::inputconf::app_safe_command`]).
fn write_confs(user: &MpvDir, runtime_dir: &Path) -> io::Result<Vec<(usize, String)>> {
    let (text, enc) = read_with(&user.conf());
    let (conf, dropped) = protected::filter(&ConfDoc::parse(&text));
    std::fs::write(runtime_dir.join("mpv.conf"), encode(&conf, enc))?;
    let input = runtime_dir.join("input.conf");
    if user.input().is_file() {
        // `quit` would end the player core shared by every playback: it becomes `stop`.
        let (text, enc) = read_with(&user.input());
        match super::inputconf::InputDoc::parse(&text).app_safe() {
            Some(safe) => std::fs::write(&input, encode(&safe.text(), enc))?,
            None => {
                std::fs::copy(user.input(), &input)?;
            }
        }
    } else if input.exists() {
        std::fs::remove_file(&input)?;
    }
    Ok(dropped)
}

/// Mirror the user folder into `<cache>/mpv-runtime/` (spec "How mpv loads it"): `mpv.conf`
/// with protected options removed, everything else as it is (plus the bundled fonts in
/// `app_fonts` when the user has fonts). Scripts are loaded from the user folder; the enabled
/// ones are returned for mpv's `scripts` option.
pub fn mirror(user: &MpvDir, runtime_dir: &Path, disabled: &[String], app_fonts: Option<&Path>) -> io::Result<Runtime> {
    std::fs::create_dir_all(runtime_dir)?;
    sync(user, runtime_dir)?;
    let dropped = write_confs(user, runtime_dir)?;
    for (line, name) in &dropped {
        log::info!("mpv.conf line {}: {name} is managed by esseFiN and ignored", line + 1);
    }
    let has_fonts = std::fs::read_dir(user.fonts()).map(|mut r| r.next().is_some()).unwrap_or(false);
    let fonts_dir = if has_fonts {
        let dst = runtime_dir.join("fonts");
        std::fs::create_dir_all(&dst)?;
        if let Some(app) = app_fonts.filter(|p| p.is_dir()) {
            for e in std::fs::read_dir(app)?.flatten() {
                let target = dst.join(e.file_name());
                if !target.exists() {
                    copy_tree(&e.path(), &target)?;
                }
            }
        }
        Some(dst)
    } else {
        None
    };
    let scripts = list_scripts(user).into_iter().filter(|s| !disabled.contains(&s.name)).map(|s| s.path).collect();
    Ok(Runtime { config_dir: runtime_dir.to_owned(), scripts, fonts_dir, dropped })
}

/// Bring the mirror up to date after a save (mpv keeps running).
pub fn refresh_mirror(user: &MpvDir, runtime_dir: &Path) -> io::Result<()> {
    std::fs::create_dir_all(runtime_dir)?;
    sync(user, runtime_dir)?;
    write_confs(user, runtime_dir).map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("essefin-mpv-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn scripts_list_add_trash_restore_and_mirror() {
        let d = tmp("scripts");
        let dir = MpvDir::new(&d);
        dir.ensure().unwrap();
        std::fs::write(dir.scripts().join("hello.lua"), "-- hi").unwrap();
        std::fs::write(dir.scripts().join("readme.txt"), "x").unwrap();
        std::fs::create_dir_all(dir.scripts().join("uosc")).unwrap();
        std::fs::write(dir.scripts().join("uosc").join("main.lua"), "").unwrap();
        let src = d.join("ext.js");
        std::fs::write(&src, "//").unwrap();
        add_script(&dir, &src).unwrap();
        let names: Vec<(String, ScriptKind)> = list_scripts(&dir).into_iter().map(|s| (s.name, s.kind)).collect();
        assert_eq!(names, vec![("ext".into(), ScriptKind::Js), ("hello".into(), ScriptKind::Lua), ("uosc".into(), ScriptKind::Folder)]);
        let t = trash_script(&dir, "hello.lua").unwrap();
        assert_eq!(list_scripts(&dir).len(), 2);
        std::fs::rename(&t, dir.scripts().join("hello.lua")).unwrap();
        assert_eq!(list_scripts(&dir).len(), 3);

        std::fs::write(dir.conf(), "vo=gpu\nvolume=70\n").unwrap();
        std::fs::write(dir.input(), "a show-text hi\n").unwrap();
        std::fs::write(dir.script_opts_file("hello"), "greeting=hey\n").unwrap();
        let rt = d.join("rt");
        let r = mirror(&dir, &rt, &["ext".into()], None).unwrap();
        assert_eq!(read(&rt.join("mpv.conf")), "# [managed by esseFiN] vo=gpu\nvolume=70\n");
        assert_eq!(read(&rt.join("input.conf")), "a show-text hi\n");
        assert_eq!(read(&rt.join("script-opts").join("hello.conf")), "greeting=hey\n");
        assert_eq!(r.scripts.len(), 2);
        assert!(r.scripts.iter().all(|p| !p.ends_with("ext.js")));
        assert!(r.fonts_dir.is_none());
        assert_eq!(r.dropped, vec![(0, "vo".to_string())]);

        assert_eq!(reset(&dir.input()).unwrap(), Some(dir.root.join("input.conf.bak")));
        assert_eq!(read(&dir.input()), "");
        assert_eq!(read(&dir.root.join("input.conf.bak")), "a show-text hi\n");
        // A second reset of the emptied file keeps the backup.
        assert_eq!(reset(&dir.input()).unwrap(), None);
        assert_eq!(read(&dir.root.join("input.conf.bak")), "a show-text hi\n");
        // A new configuration reset later gets its own backup.
        std::fs::write(dir.input(), "b show-text b\n").unwrap();
        assert_eq!(reset(&dir.input()).unwrap(), Some(dir.root.join("input.conf.2.bak")));
        assert_eq!(read(&dir.root.join("input.conf.bak")), "a show-text hi\n");
        assert_eq!(read(&dir.root.join("input.conf.2.bak")), "b show-text b\n");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn adding_a_script_of_the_same_name_keeps_the_old_one_in_the_trash() {
        let d = tmp("replace");
        let dir = MpvDir::new(&d);
        dir.ensure().unwrap();
        std::fs::write(dir.scripts().join("x.lua"), "old").unwrap();
        let src = d.join("x.lua");
        std::fs::write(&src, "new").unwrap();
        assert_eq!(script_target(&dir, &src), Some(dir.scripts().join("x.lua")));
        add_script(&dir, &src).unwrap();
        assert_eq!(read(&dir.scripts().join("x.lua")), "new");
        let trashed: Vec<_> = std::fs::read_dir(dir.trash()).unwrap().flatten().collect();
        assert_eq!(trashed.len(), 1);
        assert_eq!(read(&trashed[0].path()), "old");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn the_mirror_carries_every_file_and_keeps_what_mpv_wrote() {
        let d = tmp("mirror");
        let dir = MpvDir::new(&d);
        dir.ensure().unwrap();
        std::fs::create_dir_all(dir.root.join("shaders")).unwrap();
        std::fs::write(dir.root.join("shaders").join("a.glsl"), "//a").unwrap();
        std::fs::write(dir.conf(), "glsl-shaders=\"~~/shaders/a.glsl\"\n").unwrap();
        let rt = d.join("rt");
        mirror(&dir, &rt, &[], None).unwrap();
        assert_eq!(read(&rt.join("shaders").join("a.glsl")), "//a");
        // mpv wrote a screenshot and a script changed its data file in the mirror.
        std::fs::create_dir_all(rt.join("screenshots")).unwrap();
        std::fs::write(rt.join("screenshots").join("s.png"), "png").unwrap();
        std::fs::write(rt.join("shaders").join("a.glsl"), "//changed by mpv").unwrap();
        // Next start: untouched user files are not copied again, mpv's files stay.
        mirror(&dir, &rt, &[], None).unwrap();
        assert_eq!(read(&rt.join("screenshots").join("s.png")), "png");
        assert_eq!(read(&rt.join("shaders").join("a.glsl")), "//changed by mpv");
        // A file removed from the user folder leaves the mirror; a changed one is copied.
        std::fs::remove_file(dir.root.join("shaders").join("a.glsl")).unwrap();
        std::fs::write(dir.root.join("shaders").join("b.glsl"), "//b").unwrap();
        refresh_mirror(&dir, &rt).unwrap();
        assert!(!rt.join("shaders").join("a.glsl").exists());
        assert_eq!(read(&rt.join("shaders").join("b.glsl")), "//b");
        assert_eq!(read(&rt.join("screenshots").join("s.png")), "png");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn files_that_are_not_utf8_round_trip_byte_for_byte() {
        let d = tmp("latin1");
        let p = d.join("mpv.conf");
        let bytes = b"# caf\xe9\nvolume=50\n".to_vec();
        std::fs::write(&p, &bytes).unwrap();
        let (text, enc) = read_with(&p);
        assert_eq!(enc, Encoding::Latin1);
        assert_eq!(text, "# caf\u{e9}\nvolume=50\n");
        write_with(&p, &text.replace("50", "60"), enc).unwrap();
        assert_eq!(std::fs::read(&p).unwrap(), b"# caf\xe9\nvolume=60\n".to_vec());
        // A byte order mark in front of Latin-1 bytes stays a BOM.
        std::fs::write(&p, b"\xEF\xBB\xBFvolume=1 # \xe9\n").unwrap();
        let (text, enc) = read_with(&p);
        assert_eq!((text.as_str(), enc), ("\u{feff}volume=1 # \u{e9}\n", Encoding::Latin1));
        assert_eq!(encode(&text, enc), b"\xEF\xBB\xBFvolume=1 # \xe9\n".to_vec());
        // A character Latin-1 cannot hold turns the file into UTF-8.
        write_with(&p, "# \u{2713}\n", enc).unwrap();
        assert_eq!(std::fs::read(&p).unwrap(), "# \u{2713}\n".as_bytes().to_vec());
        let _ = std::fs::remove_dir_all(&d);
    }

    /// Somebody keeps the settings of all programs in one folder and links to them.
    #[cfg(unix)]
    #[test]
    fn links_stay_links_and_are_followed() {
        let root = std::env::temp_dir().join(format!("essefin-mpv-links-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let (dots, dir) = (root.join("dots"), MpvDir::new(&root.join("mpv")));
        dir.ensure().unwrap();
        std::fs::create_dir_all(dots.join("shaders")).unwrap();
        std::fs::write(dots.join("mpv.conf"), "a=1\n").unwrap();
        std::fs::write(dots.join("shaders/sharp.glsl"), "x").unwrap();
        let _ = std::fs::remove_file(dir.conf());
        let _ = std::fs::remove_dir(dir.root.join("shaders"));
        std::os::unix::fs::symlink(dots.join("mpv.conf"), dir.conf()).unwrap();
        std::os::unix::fs::symlink(dots.join("shaders"), dir.root.join("shaders")).unwrap();
        std::os::unix::fs::symlink(&dir.root, dir.root.join("round")).unwrap();
        write_with(&dir.conf(), "a=2\n", Encoding::Utf8).unwrap();
        assert!(std::fs::symlink_metadata(dir.conf()).unwrap().is_symlink());
        assert_eq!(read(&dots.join("mpv.conf")), "a=2\n");
        let mut all = Vec::new();
        mirrored_files(&dir.root, "", &mut all);
        assert!(all.iter().any(|(name, ..)| name == "shaders/sharp.glsl"), "{all:?}");
        let _ = std::fs::remove_dir_all(&root);
    }
}
