//! Subtitle files the user added: real tracks of an item, kept in `<folder>/subtitles`.
//!
//! `index.json` says which file belongs to which item, what each item remembers and how far the
//! subtitles were moved; the files lie beside it as `17.srt`. The files are shared by the users of
//! this computer, choices and offsets belong to a user. The server never hears of these tracks:
//! their indexes start at [`BASE`].

use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use jellyfin_api::models::{BaseItemDto, MediaSourceInfo, MediaStream, MediaStreamType, SubtitleDeliveryMethod};
use media_rules::ids::{Key, item_key, season_key};
use media_rules::store::{JsonFile, write_atomic};
use media_rules::tracks::OwnChoice;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::world::World;

pub const BASE: i32 = media_rules::tracks::OWN_BASE;

pub fn is_own(index: i32) -> bool {
    media_rules::tracks::is_own(index)
}

/// What kind of file it is.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Srt,
    /// Also `.ssa`.
    Ass,
    Vtt,
    Pgs,
    Archive,
    #[default]
    Other,
}

impl Kind {
    /// By the extension alone.
    pub fn of(name: &str) -> Self {
        let ext = name.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase()).unwrap_or_default();
        match ext.as_str() {
            "srt" => Self::Srt,
            "ass" | "ssa" => Self::Ass,
            "vtt" => Self::Vtt,
            "sup" => Self::Pgs,
            "zip" | "7z" => Self::Archive,
            _ => Self::Other,
        }
    }

    pub fn is_text(self) -> bool {
        matches!(self, Self::Srt | Self::Ass | Self::Vtt)
    }

    /// The extension of a stored file; empty for what is not stored.
    pub fn ext(self) -> &'static str {
        match self {
            Self::Srt => "srt",
            Self::Ass => "ass",
            Self::Vtt => "vtt",
            Self::Pgs => "sup",
            Self::Archive | Self::Other => "",
        }
    }

    /// The `codec` of a stream made from it; empty for what is no track.
    pub fn codec(self) -> &'static str {
        match self {
            Self::Srt => "subrip",
            Self::Ass => "ass",
            Self::Vtt => "webvtt",
            Self::Pgs => "pgssub",
            Self::Archive | Self::Other => "",
        }
    }
}

/// Where a file came from.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum From {
    /// From this computer.
    #[default]
    File,
    /// `inner`: the file it is of an archive; empty for a file that came by itself.
    Jimaku {
        entry: i64,
        name: String,
        #[serde(default)]
        inner: String,
    },
    /// The server's subtitle provider, and its id of the file.
    Provider {
        name: String,
        id: String,
        #[serde(default)]
        inner: String,
    },
    /// A track of the video, with its times corrected by the match.
    Fitted,
}

/// A file that becomes a track. (mpv finds out how its text is written down.)
#[derive(Clone, Debug)]
pub struct Added {
    pub name: String,
    pub lang: Option<String>,
    pub kind: Kind,
    pub data: Vec<u8>,
    pub from: From,
}

#[derive(Debug)]
pub enum AddError {
    /// Nobody is signed in, or the video is not one of the server's.
    NoItem,
    /// Not a kind of file that can be a track.
    Kind,
    Disk(io::Error),
}

impl std::fmt::Display for AddError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NoItem => f.write_str("no item of a server"),
            Self::Kind => f.write_str("not a subtitle file"),
            Self::Disk(e) => e.fmt(f),
        }
    }
}

/// Where the subtitles of a season come from, or those of a film.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Season {
    /// Of Jimaku.
    pub entry: i64,
    pub title: String,
    /// The name of the file picked last there; empty when none was.
    pub like: String,
    /// The number of an episode less that of its file.
    pub shift: i32,
    /// "Use for the next episodes too".
    pub follow: bool,
    /// The user turned the subtitles off or took another track.
    pub paused: bool,
    /// When it was written.
    pub at: i64,
}

impl Season {
    /// The next episode gets its file by itself.
    pub fn follows(&self) -> bool {
        self.follow && !self.paused && !self.like.is_empty()
    }
}

/// An added file as the finder shows it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Kept {
    pub index: i32,
    pub name: String,
    pub kind: Kind,
    pub from: From,
}

/// Choices without a file, seasons and offsets, that are kept at most.
const KEPT: usize = 2_000;

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
struct Entry {
    id: u32,
    server: String,
    item: String,
    source: String,
    name: String,
    lang: Option<String>,
    kind: Kind,
    from: From,
    sha256: String,
    /// Whose copies with corrected times lie beside the file ([`fit_mark`]).
    fits: BTreeSet<String>,
    /// Seconds since 1970.
    added: i64,
}

impl Entry {
    fn file_name(&self) -> String {
        format!("{}.{}", self.id, self.kind.ext())
    }

    fn fit_name(&self, mark: &str) -> String {
        format!("{}.fit-{mark}.{}", self.id, self.kind.ext())
    }

    /// The copy for a user and a version (none: the version the file was added to).
    fn fit_for(&self, key: &Key, source: Option<&str>) -> Option<String> {
        let mark = fit_mark(key, &source.map(plain).unwrap_or_else(|| self.source.clone()));
        self.fits.contains(&mark).then(|| self.fit_name(&mark))
    }

    fn index(&self) -> i32 {
        BASE + self.id as i32
    }
}

/// What an item remembers.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
struct Remembered {
    on: Option<u32>,
    /// The file of the second line.
    second: Option<u32>,
    /// The versions it was chosen for, besides the one it was added to.
    versions: BTreeSet<String>,
    /// The user turned the subtitles off or took another track.
    left: bool,
    at: i64,
}

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
struct Offset {
    secs: f64,
    at: i64,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
struct Index {
    version: u32,
    next: u32,
    files: Vec<Entry>,
    items: BTreeMap<Key, Remembered>,
    offsets: BTreeMap<String, Offset>,
    seasons: BTreeMap<Key, Season>,
    /// Files that were in use when they were removed.
    gone: Vec<String>,
}

fn now() -> i64 {
    chrono::Utc::now().timestamp()
}

/// An id of the server as the index holds it.
fn plain(id: &str) -> String {
    id.trim().replace('-', "").to_lowercase()
}

/// The server and the item of a key ("server/user/item").
fn server_item(key: &Key) -> (&str, &str) {
    let mut parts = key.as_str().splitn(3, '/');
    let server = parts.next().unwrap_or_default();
    (server, parts.nth(1).unwrap_or_default())
}

/// Removes the oldest until `max` are left.
fn keep_newest<K: Ord + Clone, V>(map: &mut BTreeMap<K, V>, max: usize, at: impl Fn(&V) -> Option<i64>) {
    let mut ages: Vec<(i64, K)> = map.iter().filter_map(|(k, v)| Some((at(v)?, k.clone()))).collect();
    if ages.len() <= max {
        return;
    }
    ages.sort();
    for (_, k) in &ages[..ages.len() - max] {
        map.remove(k);
    }
}

/// Times are corrected for a user and a version, like offsets: another version has other times.
fn fit_mark(key: &Key, source: &str) -> String {
    let user = key.as_str().split('/').nth(1).unwrap_or_default();
    sha256_hex(format!("{user}/{}", plain(source)).as_bytes())[..12].to_owned()
}

fn sha256_hex(data: &[u8]) -> String {
    Sha256::digest(data).iter().map(|b| format!("{b:02x}")).collect()
}

/// Whether a file name is one of the files kept here ("17.srt", "17.fit-0a1b2c3d4e5f.srt"), its number,
/// and whether it is a copy with corrected times.
fn numbered(name: &str) -> Option<(u32, bool)> {
    let (stem, ext) = name.rsplit_once('.')?;
    if !matches!(ext, "srt" | "ass" | "vtt" | "sup") {
        return None;
    }
    let (id, fit) = match stem.split_once('.') {
        None => (stem, false),
        Some((id, rest)) if rest.starts_with("fit") => (id, true),
        Some(_) => return None,
    };
    id.bytes().all(|b| b.is_ascii_digit()).then(|| id.parse().ok()).flatten().map(|id| (id, fit))
}

pub struct Store {
    dir: PathBuf,
    file: JsonFile<Index>,
}

impl Store {
    pub fn open(dir: PathBuf) -> Self {
        let file = JsonFile::<Index>::open(dir.join("index.json"));
        // After a damaged index its files are still there: their numbers are not used again.
        let highest = Self::files_in(&dir).iter().filter_map(|(n, _)| numbered(n)).map(|n| n.0).max().unwrap_or(0);
        let (next, gone) = file.read(|i| (i.next, i.gone.clone()));
        if next <= highest {
            file.change(|i| i.next = highest + 1);
        }
        if !gone.is_empty() {
            let left: Vec<String> = gone.into_iter().filter(|n| !delete(&dir.join(n))).collect();
            file.change(|i| i.gone = left);
        }
        Self { dir, file }
    }

    /// What is not on the disk yet.
    pub fn flush(&self) {
        self.file.flush();
    }

    /// The files kept here with their sizes, whether the index knows them or not.
    fn files_in(dir: &Path) -> Vec<(String, u64)> {
        let entries = std::fs::read_dir(dir).into_iter().flatten().flatten();
        entries
            .filter_map(|e| {
                let name = e.file_name().into_string().ok()?;
                numbered(&name)?;
                Some((name, e.metadata().ok()?.len()))
            })
            .collect()
    }

    /// The files of an item, first those of this version. One that was deleted by hand is
    /// forgotten.
    fn tracks(&self, key: &Key, source: Option<&str>) -> Vec<Entry> {
        let (server, item) = server_item(key);
        let mut all: Vec<Entry> = self.file.read(|i| i.files.iter().filter(|f| f.server == server && f.item == item).cloned().collect());
        let mut lost = Vec::new();
        all.retain(|f| match std::fs::metadata(self.dir.join(f.file_name())) {
            Ok(m) => m.is_file(),
            Err(e) => {
                if e.kind() == io::ErrorKind::NotFound && self.dir.is_dir() {
                    lost.push(f.id);
                }
                false
            }
        });
        if !lost.is_empty() {
            log::info!("added subtitles are gone from the disk: {lost:?}");
            self.file.change(|i| forget(i, &lost));
        }
        if let Some(source) = source.map(plain) {
            all.sort_by_key(|f| (f.source != source, f.id));
        }
        all
    }

    fn choice(&self, key: &Key, source: Option<&str>) -> OwnChoice {
        let Some(r) = self.file.read(|i| i.items.get(key).cloned()) else { return OwnChoice::None };
        let Some(id) = r.on else { return if r.left { OwnChoice::Left } else { OwnChoice::None } };
        // Another version of the film has other times: its files are offered there, and turned on
        // when they were chosen there once.
        let fits = |f: &Entry| source.map(plain).is_none_or(|s| f.source.is_empty() || f.source == s || r.versions.contains(&s));
        match self.tracks(key, None).iter().find(|f| f.id == id) {
            Some(f) if fits(f) => OwnChoice::On(f.index()),
            _ => OwnChoice::None,
        }
    }

    /// `season`: whose next episodes follow the choice; `source`: the version it was made for.
    fn chosen(&self, key: &Key, season: Option<&Key>, source: Option<&str>, index: i32) {
        let on = if is_own(index) {
            let Some(f) = self.tracks(key, None).into_iter().find(|f| f.index() == index) else { return };
            Some(f.id)
        } else {
            None
        };
        self.file.change(|i| {
            let before = i.items.remove(key).unwrap_or_default();
            let second = before.second;
            let mut versions = if on.is_some() && before.on == on { before.versions } else { Default::default() };
            versions.extend(source.map(plain).filter(|_| on.is_some()));
            i.items.insert(key.clone(), Remembered { on, second, versions, left: on.is_none(), at: now() });
            keep_newest(&mut i.items, KEPT, |r| (r.on.is_none() && r.second.is_none()).then_some(r.at));
            if let Some(s) = season.and_then(|k| i.seasons.get_mut(k)) {
                s.paused = on.is_none();
            }
        });
    }

    /// The second line: an added file, or anything else.
    fn second_chosen(&self, key: &Key, index: i32) {
        let second = if is_own(index) { self.tracks(key, None).iter().find(|f| f.index() == index).map(|f| f.id) } else { None };
        if second == self.file.read(|i| i.items.get(key).and_then(|r| r.second)) {
            return;
        }
        self.file.change(|i| {
            let r = i.items.entry(key.clone()).or_default();
            (r.second, r.at) = (second, now());
        });
    }

    fn second(&self, key: &Key) -> Option<i32> {
        let id = self.file.read(|i| i.items.get(key).and_then(|r| r.second))?;
        self.tracks(key, None).iter().find(|f| f.id == id).map(Entry::index)
    }

    #[allow(dead_code)] // the subtitle finder (stage 3) asks for it
    fn season(&self, key: &Key) -> Option<Season> {
        self.file.read(|i| i.seasons.get(key).cloned())
    }

    #[allow(dead_code)] // the subtitle finder (stage 3) asks for it
    fn set_season(&self, key: Key, s: Season) {
        self.file.change(|i| {
            i.seasons.insert(key, Season { at: now(), ..s });
            keep_newest(&mut i.seasons, KEPT, |s| Some(s.at));
        });
    }

    /// The same file was added to this version before.
    fn same(&self, key: &Key, source: &str, sha256: &str) -> Option<i32> {
        self.tracks(key, None).iter().find(|f| f.source == source && f.sha256 == sha256).map(Entry::index)
    }

    #[cfg(test)]
    fn write(&self, id: u32, kind: Kind, data: &[u8]) -> io::Result<()> {
        write_atomic(&self.dir.join(format!("{id}.{}", kind.ext())), data)
    }

    fn take_id(&self) -> u32 {
        self.file.change(|i| {
            let id = i.next.max(1);
            i.next = id + 1;
            id
        })
    }

    fn put(&self, e: Entry) -> i32 {
        let index = e.index();
        self.file.change(|i| {
            i.version = 1;
            i.files.push(e);
        });
        index
    }

    /// Takes `ids` out of the index. The names of their files, with every corrected copy.
    fn remove(&self, ids: &[u32]) -> Vec<String> {
        self.file.change(|i| forget(i, ids));
        Self::files_in(&self.dir).into_iter().map(|f| f.0).filter(|n| numbered(n).is_some_and(|(id, _)| ids.contains(&id))).collect()
    }

    /// Deletes files; those in use go at the next start.
    fn delete(&self, names: Vec<String>) {
        let left: Vec<String> = names.into_iter().filter(|n| !delete(&self.dir.join(n))).collect();
        if !left.is_empty() {
            log::info!("added subtitles in use, removed at the next start: {left:?}");
            self.file.change(|i| {
                i.gone.extend(left);
                i.gone.sort();
                i.gone.dedup();
            });
        }
    }

    /// Every file goes, and what items and seasons remember of them (or the next episode would
    /// bring a new one). The offsets stay.
    fn clear(&self) {
        self.file.change(|i| {
            i.files.clear();
            i.items.clear();
            i.seasons.clear();
        });
        self.delete(Self::files_in(&self.dir).into_iter().map(|f| f.0).collect());
    }

    /// How many files there are, and their bytes. A corrected copy is no file of its own.
    fn usage(&self) -> (usize, u64) {
        let gone = self.file.read(|i| i.gone.clone());
        let files: Vec<_> = Self::files_in(&self.dir).into_iter().filter(|(n, _)| !gone.contains(n)).collect();
        let count = files.iter().filter(|(n, _)| numbered(n).is_some_and(|(_, fit)| !fit)).count();
        (count, files.iter().map(|f| f.1).sum())
    }

    #[allow(dead_code)] // the subtitle finder (stage 3) asks for it
    /// The file with corrected times for a track, or none any more. False: not written.
    fn set_fit(&self, key: &Key, source: &str, id: u32, text: Option<&str>) -> bool {
        let mark = fit_mark(key, source);
        let Some(name) = self.file.read(|i| i.files.iter().find(|f| f.id == id).map(|f| f.fit_name(&mark))) else { return false };
        let written = match text {
            Some(t) => write_atomic(&self.dir.join(&name), t.as_bytes()).inspect_err(|e| log::warn!("corrected subtitles: {e}")).is_ok(),
            None => true,
        };
        if written {
            self.file.change(|i| {
                i.gone.retain(|n| text.is_none() || *n != name);
                if let Some(f) = i.files.iter_mut().find(|f| f.id == id) {
                    match text {
                        Some(_) => f.fits.insert(mark),
                        None => f.fits.remove(&mark),
                    };
                }
            });
            if text.is_none() {
                self.delete(vec![name]);
            }
        }
        written
    }

    #[allow(dead_code)] // the subtitle finder (stage 3) asks for it
    fn fit(&self, key: &Key, source: &str, id: u32) -> Option<String> {
        let name = self.file.read(|i| i.files.iter().find(|f| f.id == id)?.fit_for(key, Some(source)))?;
        std::fs::read_to_string(self.dir.join(name)).ok()
    }

    #[allow(dead_code)] // the subtitle finder (stage 3) asks for it
    /// What the item and its season remember, to be put back by `restore`.
    fn memory(&self, key: &Key, season: Option<&Key>) -> Memory {
        self.file.read(|i| Memory { item: i.items.get(key).cloned(), paused: season.and_then(|k| i.seasons.get(k)).map(|s| s.paused) })
    }

    #[allow(dead_code)] // the subtitle finder (stage 3) asks for it
    fn restore(&self, key: &Key, season: Option<&Key>, m: Memory) {
        self.file.change(|i| {
            match m.item {
                Some(r) => i.items.insert(key.clone(), r),
                None => i.items.remove(key),
            };
            if let Some((s, paused)) = season.and_then(|k| i.seasons.get_mut(k)).zip(m.paused) {
                s.paused = paused;
            }
        });
    }

    fn offset(&self, key: &str) -> Option<f64> {
        self.file.read(|i| i.offsets.get(key).map(|o| o.secs))
    }

    fn set_offset(&self, key: &str, secs: Option<f64>) {
        if self.offset(key) == secs {
            return;
        }
        self.file.change(|i| match secs.filter(|s| s.is_finite()) {
            Some(secs) => {
                i.offsets.insert(key.to_owned(), Offset { secs, at: now() });
                keep_newest(&mut i.offsets, KEPT, |o| Some(o.at));
            }
            None => {
                i.offsets.remove(key);
            }
        });
    }
}

/// What an item remembers of its subtitles, at one moment.
#[derive(Clone, Debug, Default)]
#[allow(dead_code)] // (stage 3 as well)
pub struct Memory {
    item: Option<Remembered>,
    paused: Option<bool>,
}

/// True when the file is not there any more.
fn delete(path: &Path) -> bool {
    match std::fs::remove_file(path) {
        Ok(()) => true,
        Err(e) => e.kind() == io::ErrorKind::NotFound,
    }
}

fn forget(i: &mut Index, ids: &[u32]) {
    i.files.retain(|f| !ids.contains(&f.id));
    i.items.retain(|_, r| r.on.is_none_or(|on| !ids.contains(&on)));
    for r in i.items.values_mut() {
        r.second.take_if(|id| ids.contains(id));
    }
}

/// "Japanese (file)": the language and where the file came from.
fn label(e: &Entry, tr: &dyn Fn(&str) -> String) -> String {
    let lang = e.lang.as_deref().filter(|l| !l.is_empty()).map(super::language::name);
    let from = match &e.from {
        From::File => tr("SubFromFile"),
        From::Jimaku { .. } => "Jimaku".to_owned(),
        From::Provider { name, .. } => name.clone(),
        From::Fitted => tr("SubFittedTrack"),
    };
    format!("{} ({from})", lang.unwrap_or_else(|| tr("SubUnnamed")))
}

/// For the user of `key` and this version: with the times that were corrected for them.
fn stream(e: &Entry, key: &Key, source: Option<&str>, dir: &Path, tr: &dyn Fn(&str) -> String) -> MediaStream {
    let path = dir.join(e.file_name()).to_string_lossy().into_owned();
    let fit = e.fit_for(key, source).map(|n| dir.join(n)).filter(|f| f.is_file()).map(|f| f.to_string_lossy().into_owned());
    MediaStream {
        index: Some(e.index()),
        r#type: Some(MediaStreamType::Subtitle),
        codec: Some(e.kind.codec().to_owned()),
        language: e.lang.clone(),
        title: Some(e.name.clone()),
        display_title: Some(label(e, tr)),
        is_external: Some(true),
        is_text_subtitle_stream: Some(e.kind.is_text()),
        supports_external_stream: Some(true),
        delivery_method: Some(SubtitleDeliveryMethod::External),
        delivery_url: Some(fit.unwrap_or_else(|| path.clone())),
        path: Some(path),
        ..Default::default()
    }
}

/// The copy with corrected times is in use.
pub fn is_fitted(s: &MediaStream) -> bool {
    s.index.is_some_and(is_own) && s.delivery_url != s.path
}

// ------------------------------------------------------------------------- For what plays

fn key(ctx: &World, item: &BaseItemDto) -> Option<Key> {
    item_key(&ctx.who()?, item)
}

/// Of the season, or of a film itself.
fn season_or_film(ctx: &World, item: &BaseItemDto) -> Option<Key> {
    let who = ctx.who()?;
    season_key(&who, item).or_else(|| item_key(&who, item))
}

/// Stores a file for this version of the item and gives its stream index. A file that is there
/// already keeps its index.
pub async fn add(ctx: &Rc<World>, item: &BaseItemDto, source: Option<&str>, a: Added) -> Result<i32, AddError> {
    let key = key(ctx, item).ok_or(AddError::NoItem)?;
    if a.kind.ext().is_empty() {
        return Err(AddError::Kind);
    }
    let store = &ctx.own;
    let source = source.map(plain).unwrap_or_default();
    // (A picture file can be a hundred megabytes: hashed and written beside the player's thread.)
    let blocking = |e: tokio::task::JoinError| AddError::Disk(io::Error::other(e));
    let Added { name, lang, kind, data, from } = a;
    let hashed = tokio::task::spawn_blocking(move || (sha256_hex(&data), data));
    let (sha256, data) = hashed.await.map_err(blocking)?;
    if let Some(index) = store.same(&key, &source, &sha256) {
        return Ok(index);
    }
    let id = store.take_id();
    let path = store.dir.clone();
    let written = tokio::task::spawn_blocking(move || write_atomic(&path.join(format!("{id}.{}", kind.ext())), &data));
    written.await.map_err(blocking)?.map_err(AddError::Disk)?;
    let (server, item) = server_item(&key);
    let (server, item) = (server.to_owned(), item.to_owned());
    let lang = lang.map(|l| media_rules::ids::lang(&l)).filter(|l| !l.is_empty());
    Ok(store.put(Entry { id, server, item, source, name, lang, kind, from, sha256, fits: BTreeSet::new(), added: now() }))
}

/// Takes the tracks out of what plays now.
fn release(ctx: &Rc<World>, is: impl Fn(i32) -> bool) {
    let Some(n) = ctx.playback.now_playing() else { return };
    if ctx.second_line().is_some_and(&is) {
        ctx.set_second_line(-1);
    }
    if n.subtitle_index.is_some_and(&is) {
        ctx.playback.set_subtitle_stream_index(-1);
    }
    for s in n.source.media_streams.into_iter().flatten() {
        if s.index.is_some_and(|i| is_own(i) && is(i)) {
            if let Some(path) = &s.delivery_url {
                ctx.core.remove_external_sub(path);
            }
            ctx.playback.remove_stream(s.index.unwrap_or_default());
        }
    }
}

/// One file goes, with its track.
pub fn remove(ctx: &Rc<World>, index: i32) {
    if !is_own(index) {
        return;
    }
    release(ctx, |i| i == index);
    let store = &ctx.own;
    store.delete(store.remove(&[(index - BASE) as u32]));
}

/// The file was added to another version than this one: its times were never compared with it.
pub(super) fn of_another_version(ctx: &World, item: &BaseItemDto, source: Option<&str>, index: i32) -> bool {
    let (Some(key), Some(source)) = (key(ctx, item).filter(|_| is_own(index)), source.map(plain)) else { return false };
    ctx.own.tracks(&key, None).iter().any(|f| f.index() == index && !f.source.is_empty() && f.source != source)
}

/// Every added file goes.
pub fn remove_all(ctx: &Rc<World>) {
    release(ctx, is_own);
    ctx.own.clear();
}

/// How many files were added, and their bytes.
pub fn usage(ctx: &World) -> (usize, u64) {
    ctx.own.usage()
}

/// The item's own tracks, as streams. Those of this version come first.
pub fn streams(ctx: &World, item: &BaseItemDto, source_id: Option<&str>) -> Vec<MediaStream> {
    let Some(key) = key(ctx, item) else { return Vec::new() };
    let store = &ctx.own;
    store.tracks(&key, source_id).iter().map(|e| stream(e, &key, source_id, &store.dir, &|k| ctx.texts.tr(k))).collect()
}

/// Adds them to a source that was just negotiated.
pub fn inject(ctx: &World, item: &BaseItemDto, source: &mut MediaSourceInfo) {
    let own = streams(ctx, item, source.id.as_deref());
    put_into(source, own);
}

fn put_into(source: &mut MediaSourceInfo, own: Vec<MediaStream>) {
    if let Some(all) = source.media_streams.as_mut() {
        all.retain(|s| !s.index.is_some_and(is_own));
    }
    if !own.is_empty() {
        source.media_streams.get_or_insert_default().extend(own);
    }
}

/// What this item remembers, for `tracks::choose_subtitle`. Without a version: of any.
pub fn choice(ctx: &World, item: &BaseItemDto, source_id: Option<&str>) -> OwnChoice {
    key(ctx, item).map_or(OwnChoice::None, |k| ctx.own.choice(&k, source_id))
}

/// The user's own choice in the player, any track or Off. Never for a switch the app makes.
/// `source`: the version it is for.
pub fn chosen(ctx: &World, item: &BaseItemDto, source: Option<&str>, index: i32) {
    if let Some(k) = key(ctx, item) {
        ctx.own.chosen(&k, season_or_film(ctx, item).as_ref(), source, index);
    }
}

/// The same for the second line.
pub fn second_chosen(ctx: &World, item: &BaseItemDto, index: i32) {
    if let Some(k) = key(ctx, item) {
        ctx.own.second_chosen(&k, index);
    }
}

/// The added file that is the item's second line.
pub fn second(ctx: &World, item: &BaseItemDto) -> Option<i32> {
    ctx.own.second(&key(ctx, item)?)
}

/// The item's added files, those of this version first.
pub fn kept(ctx: &World, item: &BaseItemDto, source_id: Option<&str>) -> Vec<Kept> {
    let Some(key) = key(ctx, item) else { return Vec::new() };
    ctx.own.tracks(&key, source_id).into_iter().map(|e| Kept { index: e.index(), name: e.name, kind: e.kind, from: e.from }).collect()
}

/// The offset stored for a track (`ids::offset_key`).
pub fn offset(ctx: &World, key: &str) -> Option<f64> {
    ctx.own.offset(key)
}

pub fn set_offset(ctx: &World, key: &str, secs: Option<f64>) {
    ctx.own.set_offset(key, secs);
}

#[cfg(test)]
mod tests {
    use super::*;
    use jellyfin_api::models::BaseItemKind;
    use media_rules::ids::Who;
    use media_rules::tracks::{Source, choose_subtitle};

    struct Folder(PathBuf);

    impl Folder {
        fn new(name: &str) -> Self {
            let p = std::env::temp_dir().join(format!("essefin-own-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&p);
            std::fs::create_dir_all(&p).unwrap();
            Self(p)
        }

        fn open(&self) -> Store {
            Store::open(self.0.clone())
        }
    }

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn key(user: &str, item: &str) -> Key {
        let item = BaseItemDto { id: Some(item.into()), r#type: Some(BaseItemKind::Episode), ..Default::default() };
        item_key(&Who { server: "5E".into(), user: user.into() }, &item).unwrap()
    }

    fn add(s: &Store, key: &Key, source: &str, name: &str, text: &str) -> i32 {
        let id = s.take_id();
        s.write(id, Kind::Srt, text.as_bytes()).unwrap();
        let (server, item) = server_item(key);
        s.put(Entry {
            id,
            server: server.into(),
            item: item.into(),
            source: plain(source),
            name: name.into(),
            lang: Some("jpn".into()),
            kind: Kind::Srt,
            sha256: text.into(),
            ..Default::default()
        })
    }

    #[test]
    fn a_file_is_there_again_after_a_restart() {
        let dir = Folder::new("restart");
        let k = key("aa", "E-1");
        let s = dir.open();
        assert_eq!(s.choice(&k, None), OwnChoice::None);
        let i = add(&s, &k, "S-1", "Show - 05.ja.srt", "line");
        s.chosen(&k, None, None, i);
        drop(s);
        let s = dir.open();
        assert_eq!(s.choice(&k, Some("s1")), OwnChoice::On(i));
        assert_eq!(s.choice(&k, None), OwnChoice::On(i), "the version is not known yet");
        let t = s.tracks(&k, Some("S1"));
        assert_eq!(t.len(), 1);
        let m = stream(&t[0], &k, Some("S1"), &dir.0, &|k| k.to_owned());
        assert_eq!((m.index, m.display_title.as_deref(), m.title.as_deref()), (Some(i), Some("Japanese (SubFromFile)"), Some("Show - 05.ja.srt")));
        assert_eq!(m.codec.as_deref(), Some("subrip"));
        assert_eq!(std::fs::read_to_string(m.delivery_url.unwrap()).unwrap(), "line");
        assert!(s.tracks(&key("aa", "E2"), None).is_empty(), "the next episode has none");
    }

    #[test]
    fn corrected_times_lie_beside_the_file() {
        let dir = Folder::new("fit");
        let k = key("aa", "E1");
        let s = dir.open();
        let i = add(&s, &k, "S1", "a.srt", "as it came");
        let id = (i - BASE) as u32;
        let shown = |s: &Store| stream(&s.tracks(&k, None)[0], &k, Some("S-1"), &dir.0, &|k| k.to_owned());
        assert!(!is_fitted(&shown(&s)) && s.fit(&k, "s1", id).is_none());
        assert!(s.set_fit(&k, "s1", id, Some("moved")));
        drop(s);
        let s = dir.open();
        let m = shown(&s);
        assert!(is_fitted(&m));
        assert_eq!(std::fs::read_to_string(m.delivery_url.unwrap()).unwrap(), "moved");
        assert_eq!(std::fs::read_to_string(m.path.unwrap()).unwrap(), "as it came");
        assert_eq!((s.usage().0, s.fit(&k, "S1", id).as_deref()), (1, Some("moved")), "one file for the user");
        assert!(s.set_fit(&k, "s1", id, None));
        assert!(!is_fitted(&shown(&s)));
        assert!(!s.set_fit(&k, "s1", 99, Some("x")), "no such track");
        // Both go with the track.
        s.set_fit(&k, "s1", id, Some("again"));
        s.delete(s.remove(&[id]));
        assert!(Store::files_in(&dir.0).is_empty());
    }

    #[test]
    fn corrected_times_belong_to_a_user_and_a_version() {
        let dir = Folder::new("fit-of");
        let (a, b) = (key("aa", "e1"), key("bb", "e1"));
        let s = dir.open();
        let id = (add(&s, &a, "s1", "a.srt", "as it came") - BASE) as u32;
        let seen = |s: &Store, k: &Key, source: &str| {
            let m = stream(&s.tracks(k, Some(source))[0], k, Some(source), &dir.0, &|k| k.to_owned());
            std::fs::read_to_string(m.delivery_url.unwrap()).unwrap()
        };
        assert!(s.set_fit(&a, "s1", id, Some("for the first")));
        assert_eq!([seen(&s, &a, "s1"), seen(&s, &a, "s2"), seen(&s, &b, "s1")], ["for the first", "as it came", "as it came"]);
        assert!(s.set_fit(&a, "s2", id, Some("for the second")) && s.set_fit(&b, "s1", id, Some("of the other user")));
        // One goes, the others stay; after a restart too.
        assert!(s.set_fit(&a, "s1", id, None));
        drop(s);
        let s = dir.open();
        assert_eq!([seen(&s, &a, "s1"), seen(&s, &a, "s2"), seen(&s, &b, "s1")], ["as it came", "for the second", "of the other user"]);
        assert_eq!(s.usage().0, 1);
        s.delete(s.remove(&[id]));
        assert!(Store::files_in(&dir.0).is_empty(), "every copy goes with the file");
    }

    /// An index of a build before the name in the archive was kept.
    #[test]
    fn where_a_file_came_from_reads_without_the_name_in_the_archive() {
        let f: From = serde_json::from_str(r#"{"jimaku":{"entry":7,"name":"a.zip"}}"#).unwrap();
        assert_eq!(f, From::Jimaku { entry: 7, name: "a.zip".into(), inner: String::new() });
    }

    #[test]
    fn what_an_item_remembers_can_be_put_back() {
        let dir = Folder::new("memory");
        let (k, season) = (key("aa", "E1"), key("aa", "S1"));
        let s = dir.open();
        s.set_season(season.clone(), Season { entry: 1, like: "x".into(), follow: true, ..Default::default() });
        let before = s.memory(&k, Some(&season));
        s.chosen(&k, Some(&season), None, 3);
        assert_eq!((s.choice(&k, None), s.season(&season).unwrap().paused), (OwnChoice::Left, true));
        s.restore(&k, Some(&season), before);
        assert_eq!((s.choice(&k, None), s.season(&season).unwrap().paused), (OwnChoice::None, false));
    }

    #[test]
    fn the_files_are_shared_and_the_choices_are_not() {
        let dir = Folder::new("users");
        let s = dir.open();
        let (a, b) = (key("aa", "e1"), key("bb", "e1"));
        let i = add(&s, &a, "s1", "x.srt", "line");
        s.chosen(&a, None, None, i);
        assert_eq!(s.tracks(&b, None).len(), 1);
        assert_eq!(s.choice(&b, Some("s1")), OwnChoice::None);
        s.chosen(&b, None, None, 3);
        assert_eq!((s.choice(&a, None), s.choice(&b, None)), (OwnChoice::On(i), OwnChoice::Left));
    }

    #[test]
    fn a_track_that_was_left_does_not_come_back() {
        let dir = Folder::new("left");
        let s = dir.open();
        let k = key("aa", "e1");
        let i = add(&s, &k, "s1", "x.srt", "line");
        s.chosen(&k, None, None, i);
        s.chosen(&k, None, None, -1);
        assert_eq!(s.choice(&k, Some("s1")), OwnChoice::Left);
        s.chosen(&k, None, None, i);
        s.chosen(&k, None, None, i + 7);
        assert_eq!(s.choice(&k, Some("s1")), OwnChoice::On(i), "not a track of this item");
    }

    #[test]
    fn the_file_of_the_second_line_is_kept_beside_the_main_one() {
        let d = Folder::new("second");
        let (s, k) = (Store::open(d.0.clone()), key("aa", "e1"));
        let (jpn, eng) = (add(&s, &k, "v1", "jpn", "1"), add(&s, &k, "v1", "eng", "2"));
        s.second_chosen(&k, eng);
        assert_eq!((s.second(&k), s.choice(&k, None)), (Some(eng), OwnChoice::None), "it says nothing of the main line");
        s.chosen(&k, None, Some("v1"), jpn);
        assert_eq!((s.second(&k), s.choice(&k, None)), (Some(eng), OwnChoice::On(jpn)));
        s.remove(&[(eng - BASE) as u32]);
        assert_eq!((s.second(&k), s.choice(&k, None)), (None, OwnChoice::On(jpn)));
        s.second_chosen(&k, jpn);
        s.second_chosen(&k, 3);
        assert_eq!(s.second(&k), None);
    }

    #[test]
    fn another_version_offers_it_and_does_not_start_with_it() {
        let dir = Folder::new("version");
        let s = dir.open();
        let k = key("aa", "e1");
        let i = add(&s, &k, "s1", "x.srt", "one");
        let j = add(&s, &k, "s2", "y.srt", "two");
        s.chosen(&k, None, None, i);
        assert_eq!(s.choice(&k, Some("S-2")), OwnChoice::None);
        assert_eq!(s.tracks(&k, Some("S-2")).iter().map(Entry::index).collect::<Vec<_>>(), [j, i], "its own come first");
        let list: Vec<_> = s.tracks(&k, Some("s2")).iter().map(|e| stream(e, &k, Some("s2"), &dir.0, &|k| k.to_owned())).collect();
        assert_eq!(choose_subtitle(None, s.choice(&k, Some("s2")), None, None, &list).from, Source::Default);
    }

    #[test]
    fn chosen_for_another_version_it_stays_on_there() {
        let dir = Folder::new("version-chosen");
        let k = key("aa", "e1");
        let i = {
            let s = dir.open();
            let i = add(&s, &k, "s1", "x.srt", "one");
            s.chosen(&k, None, Some("s1"), i);
            s.chosen(&k, None, Some("S-2"), i);
            s.file.flush();
            i
        };
        let s = dir.open();
        assert_eq!(["s1", "s2", "s3"].map(|v| s.choice(&k, Some(v))), [OwnChoice::On(i), OwnChoice::On(i), OwnChoice::None]);
        // Another choice begins anew.
        s.chosen(&k, None, Some("s2"), -1);
        s.chosen(&k, None, Some("s1"), i);
        assert_eq!(s.choice(&k, Some("s2")), OwnChoice::None);
    }

    #[test]
    fn a_file_deleted_by_hand_is_forgotten() {
        let dir = Folder::new("lost");
        let s = dir.open();
        let k = key("aa", "e1");
        let i = add(&s, &k, "s1", "x.srt", "line");
        s.chosen(&k, None, None, i);
        std::fs::remove_file(dir.0.join("1.srt")).unwrap();
        assert_eq!(s.choice(&k, Some("s1")), OwnChoice::None);
        assert!(s.file.read(|i| i.files.is_empty() && i.items.is_empty()));
    }

    #[test]
    fn a_damaged_index_costs_no_file() {
        let dir = Folder::new("damaged");
        let k = key("aa", "e1");
        {
            let s = dir.open();
            add(&s, &k, "s1", "x.srt", "one");
            add(&s, &k, "s1", "y.srt", "two");
        }
        std::fs::write(dir.0.join("index.json"), b"{\"files\": [").unwrap();
        let s = dir.open();
        assert!(dir.0.join("index.bad.json").exists());
        assert!(s.tracks(&k, None).is_empty());
        assert_eq!(s.usage(), (2, 6), "still counted, for Remove all");
        let i = add(&s, &k, "s1", "z.srt", "three");
        assert_eq!(i, BASE + 3, "the old files are not written over");
        assert_eq!(std::fs::read_to_string(dir.0.join("1.srt")).unwrap(), "one");
        s.clear();
        assert_eq!(s.usage(), (0, 0));
    }

    #[test]
    fn the_same_file_is_not_added_twice() {
        let dir = Folder::new("twice");
        let s = dir.open();
        let k = key("aa", "e1");
        let i = add(&s, &k, "S-1", "x.srt", "line");
        assert_eq!(s.same(&k, "s1", "line"), Some(i));
        assert_eq!(s.same(&k, "s2", "line"), None, "another version keeps its own");
        assert_eq!(s.same(&key("aa", "e2"), "s1", "line"), None);
    }

    #[test]
    fn remove_all_leaves_the_offsets() {
        let dir = Folder::new("clear");
        let s = dir.open();
        let k = key("aa", "e1");
        let i = add(&s, &k, "s1", "x.srt", "line");
        s.chosen(&k, None, None, i);
        s.set_offset("a|b|own:1", Some(2.4));
        std::fs::write(dir.0.join("notes.txt"), b"mine").unwrap();
        s.clear();
        drop(s);
        let s = dir.open();
        assert_eq!(s.choice(&k, None), OwnChoice::None);
        assert_eq!(s.offset("a|b|own:1"), Some(2.4));
        assert!(dir.0.join("notes.txt").exists(), "nothing but the added files goes");
        assert_eq!(add(&s, &k, "s1", "x.srt", "line"), i + 1, "a number is not used again: offsets go by it");
    }

    #[test]
    fn only_the_newest_offsets_and_choices_are_kept() {
        let dir = Folder::new("many");
        let s = dir.open();
        s.file.change(|i| {
            for n in 0..KEPT as i64 {
                i.offsets.insert(format!("k{n}"), Offset { secs: 1.0, at: n });
                i.items.insert(key("aa", &format!("f{n}")), Remembered { left: true, at: n, ..Default::default() });
            }
            i.items.insert(key("aa", "e1"), Remembered { on: Some(9), at: -5, ..Default::default() });
        });
        s.set_offset("new", Some(0.5));
        s.chosen(&key("aa", "e2"), None, None, -1);
        s.file.read(|i| {
            assert_eq!(i.offsets.len(), KEPT);
            assert!(!i.offsets.contains_key("k0") && i.offsets.contains_key("k1") && i.offsets.contains_key("new"));
            assert_eq!(i.items.len(), KEPT + 1);
            assert!(i.items.contains_key(&key("aa", "e1")), "an added file that is on stays");
        });
    }

    #[test]
    fn a_season_follows_until_its_subtitles_are_left() {
        let dir = Folder::new("season");
        let s = dir.open();
        let (e1, e2, season) = (key("aa", "e1"), key("aa", "e2"), key("aa", "s1"));
        assert_eq!(s.season(&season), None);
        s.chosen(&e1, Some(&season), None, -1);
        assert_eq!(s.season(&season), None, "nothing to pause");
        s.set_season(season.clone(), Season { entry: 7, title: "Show".into(), follow: true, ..Default::default() });
        assert!(!s.season(&season).unwrap().follows(), "no file was picked yet");
        s.set_season(season.clone(), Season { entry: 7, title: "Show".into(), like: "Show - 01.srt".into(), shift: 12, follow: true, ..Default::default() });
        let i = add(&s, &e1, "s1", "x.srt", "one");
        s.chosen(&e1, Some(&season), None, i);
        assert!(s.season(&season).unwrap().follows());
        // Off in the second episode: the third one gets nothing, after a restart too.
        s.chosen(&e2, Some(&season), None, -1);
        drop(s);
        let s = dir.open();
        let kept = s.season(&season).unwrap();
        assert!(kept.paused && !kept.follows());
        assert_eq!((kept.entry, kept.shift, kept.like.as_str()), (7, 12, "Show - 01.srt"));
        let j = add(&s, &e2, "s1", "y.srt", "two");
        s.chosen(&e2, Some(&season), None, j);
        assert!(s.season(&season).unwrap().follows(), "an added file again");
        s.clear();
        assert_eq!(s.season(&season), None, "nothing comes by itself after Remove all");
    }

    #[test]
    fn putting_them_in_twice_changes_nothing() {
        let sub = |i| MediaStream { index: Some(i), r#type: Some(MediaStreamType::Subtitle), ..Default::default() };
        let mut m = MediaSourceInfo { media_streams: Some(vec![sub(2)]), ..Default::default() };
        put_into(&mut m, vec![sub(BASE + 1)]);
        put_into(&mut m, vec![sub(BASE + 1)]);
        assert_eq!(m.media_streams.as_ref().unwrap().iter().filter_map(|s| s.index).collect::<Vec<_>>(), [2, BASE + 1]);
        put_into(&mut m, vec![]);
        assert_eq!(m.media_streams.unwrap().len(), 1);
    }

    #[test]
    fn names_of_the_files_kept_here() {
        assert_eq!(numbered("17.srt"), Some((17, false)));
        assert_eq!(numbered("17.fit-0a1b2c3d4e5f.ass"), Some((17, true)));
        for other in ["index.json", ".srt", "a7.srt", "17.txt", "17.fit", "17.x.srt", "17.srt.12-0.tmp"] {
            assert_eq!(numbered(other), None, "{other}");
        }
    }
}
