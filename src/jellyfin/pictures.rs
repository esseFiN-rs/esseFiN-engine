//! Pictures of the server: fetched, made small and kept on disk (X-010…X-016).
//!
//! What a window draws lives in the graphics card, so nothing is kept in memory here; a program
//! keeps its drawn pictures in a [`MemCache`].

use std::collections::HashMap;
use std::hash::Hash;
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Weak};
use std::time::{Duration, SystemTime};

use futures_util::future::{BoxFuture, FutureExt, Shared as SharedFuture};
use image::{DynamicImage, ImageFormat, ImageReader, ImageResult, RgbaImage, codecs::jpeg::JpegEncoder, imageops::FilterType};
use jellyfin_api::Client;
use sha2::{Digest, Sha256};
use tokio::sync::watch;

use crate::runtime;
use crate::settings::Shared;

const MB: u64 = 1024 * 1024;
/// What the folder may hold unless somebody chose otherwise.
const DISK_BUDGET: u64 = 1024 * MB;
/// After so much that is new the folder is looked at again.
const LOOK_AFTER: u64 = 50 * MB;
/// A file beside a picture that is older than this is of a program that was killed.
const LEFT_OVER: Duration = Duration::from_secs(60 * 60);

/// Four bytes for each pixel (red, green, blue, opacity), row by row.
#[derive(Clone, PartialEq, Eq)]
pub struct Picture {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

impl From<RgbaImage> for Picture {
    fn from(i: RgbaImage) -> Self {
        Self { width: i.width(), height: i.height(), rgba: i.into_raw() }
    }
}

/// The address without its token, and the widest it may be.
type Key = (String, u32);
type Load = SharedFuture<BoxFuture<'static, Option<Arc<Picture>>>>;

#[derive(Clone)]
pub struct Pictures(Arc<Inner>);

/// What the folder holds.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Stored {
    /// In bytes, as counted last. None: nobody asked yet.
    pub used: Option<u64>,
    /// So much [`Pictures::clear`] made free.
    pub freed: Option<u64>,
}

struct Inner {
    dir: PathBuf,
    under_way: Shared<HashMap<Key, Load>>,
    pruned: AtomicBool,
    /// In bytes; 0: nothing is kept.
    limit: AtomicU64,
    /// Written since the folder was looked at last.
    written: AtomicU64,
    /// Held while files are counted and deleted.
    tidying: Shared<()>,
    stored: watch::Sender<Stored>,
}

impl Inner {
    fn tidy(&self) {
        let _turn = self.tidying.lock();
        self.written.store(0, Ordering::Relaxed);
        prune(&self.dir, self.limit.load(Ordering::Relaxed));
    }

    /// Somebody looks at the numbers: they are of now.
    fn count(&self, freed: Option<u64>) {
        let used = files(&self.dir).iter().map(|f| f.1).sum();
        self.stored.send_replace(Stored { used: Some(used), freed });
    }

    /// Keeps a picture, if any is to be kept.
    async fn keep(self: &Arc<Self>, path: &Path, file: &[u8], name: &str) {
        let none = || self.limit.load(Ordering::Relaxed) == 0;
        if none() {
            return;
        }
        if let Err(e) = write(path, file).await {
            return log::warn!("picture {name}: {e}");
        }
        if none() {
            // (Chosen while it was written.)
            let _ = tokio::fs::remove_file(path).await;
        }
        let len = file.len() as u64;
        if self.written.fetch_add(len, Ordering::Relaxed) + len >= LOOK_AFTER {
            self.later(|me| me.tidy());
        }
    }

    /// On a thread that may wait for the disk.
    fn later(self: &Arc<Self>, f: impl FnOnce(&Self) + Send + 'static) {
        let me = self.clone();
        runtime::handle().spawn_blocking(move || f(&me));
    }
}

impl Pictures {
    /// Kept in this folder, which is made with the first picture.
    pub fn new(dir: PathBuf) -> Self {
        Self(Arc::new(Inner {
            dir,
            under_way: Shared::new(HashMap::new()),
            pruned: AtomicBool::new(false),
            limit: AtomicU64::new(DISK_BUDGET),
            written: AtomicU64::new(0),
            tidying: Shared::default(),
            stored: watch::Sender::default(),
        }))
    }

    /// The folder may hold so many megabytes ([`AppSettings::picture_store_mb`]); 0: nothing is kept
    /// there. To be told before the first picture, and when it changes: what is too much goes.
    ///
    /// [`AppSettings::picture_store_mb`]: crate::settings::app::AppSettings::picture_store_mb
    pub fn set_limit(&self, megabytes: u64) {
        let limit = megabytes * MB;
        let before = self.0.limit.swap(limit, Ordering::Relaxed);
        // (The first picture looks for itself, with whatever holds then.)
        if limit < before && (limit == 0 || self.0.pruned.load(Ordering::Relaxed)) {
            self.0.later(|me| {
                me.tidy();
                if me.stored.borrow().used.is_some() {
                    me.count(None);
                }
            });
        }
    }

    /// What is known of the folder, for a page that shows it.
    pub fn stored(&self) -> watch::Receiver<Stored> {
        self.0.stored.subscribe()
    }

    /// Counts what the folder holds and tells [`stored`](Self::stored). It does not wait for it.
    pub fn count(&self) {
        self.0.stored.send_modify(|s| s.freed = None);
        self.0.later(|me| {
            let _turn = me.tidying.lock();
            me.count(None);
        });
    }

    /// Deletes every picture of the folder and tells [`stored`](Self::stored) how much that was. What
    /// is on the screen stays, and what is needed again comes from the server.
    pub fn clear(&self) {
        self.0.later(|me| {
            let _turn = me.tidying.lock();
            me.written.store(0, Ordering::Relaxed);
            let freed = prune(&me.dir, 0);
            me.count(Some(freed));
        });
    }

    /// The picture at `url`, at most `max_w` wide (0: as it is). Loads of the same picture at the
    /// same time are one. None, with a note in the log: it could not be had.
    pub async fn load(&self, client: Client, url: String, max_w: u32) -> Option<Arc<Picture>> {
        let key: Key = (cache_key(&url), max_w);
        let load = {
            let mut under_way = self.0.under_way.lock();
            if !self.0.pruned.swap(true, Ordering::Relaxed) {
                self.0.later(|me| me.tidy());
            }
            under_way.entry(key.clone()).or_insert_with(|| self.begin(client, url, key)).clone()
        };
        load.await
    }

    /// As [`load`](Self::load), for another program: the file it is kept in.
    pub async fn file(&self, client: Client, url: String, max_w: u32) -> Option<PathBuf> {
        let path = self.path(&(cache_key(&url), max_w));
        self.load(client, url, max_w).await?;
        tokio::fs::try_exists(&path).await.is_ok_and(|there| there).then_some(path)
    }

    fn path(&self, key: &Key) -> PathBuf {
        self.0.dir.join(file_name(key))
    }

    fn begin(&self, client: Client, url: String, key: Key) -> Load {
        let (path, inner): (_, Weak<Inner>) = (self.path(&key), Arc::downgrade(&self.0));
        let task = runtime::handle().spawn(async move {
            let picture = fetch(client, &url, key.1, &path, &key.0, &inner).await.map(Arc::new);
            if let Some(inner) = inner.upgrade() {
                // (Entered by now: whoever began this holds the lock until then.)
                inner.under_way.lock().remove(&key);
            }
            picture
        });
        async move { task.await.ok().flatten() }.boxed().shared()
    }
}

/// The address without its token, so that a kept picture outlives the sign-in. It is the same
/// picture for everybody who may see it.
pub fn cache_key(url: &str) -> String {
    // (Of a client without an address it is only a path.)
    let Ok(mut u) = url::Url::parse(url) else { return jellyfin_api::without_secrets(url) };
    if u.query().is_none() {
        return u.into();
    }
    let secret = |k: &str| k.eq_ignore_ascii_case("apikey") || k.eq_ignore_ascii_case("api_key");
    let kept: Vec<(String, String)> = u.query_pairs().filter(|(k, _)| !secret(k)).map(|(k, v)| (k.into_owned(), v.into_owned())).collect();
    if kept.is_empty() {
        u.set_query(None);
    } else {
        u.query_pairs_mut().clear().extend_pairs(kept);
    }
    u.into()
}

fn file_name((address, max_w): &Key) -> String {
    let hex: String = Sha256::digest(address.as_bytes()).iter().map(|b| format!("{b:02x}")).collect();
    format!("{hex}_{max_w}")
}

/// Whether [`file_name`] made this name, or [`write`] the one of a file beside it.
fn is_ours(name: &str) -> bool {
    let (name, beside) = name.split_once(".tmp").map_or((name, None), |(name, rest)| (name, Some(rest)));
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    let hex = |s: &str| s.len() == 64 && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'));
    name.split_once('_').is_some_and(|(address, max_w)| hex(address) && digits(max_w))
        && beside.is_none_or(|rest| rest.split_once('-').is_some_and(|(program, count)| digits(program) && digits(count)))
}

/// The pictures of a folder: when each was used last, and how large it is. Nothing else that lies
/// there counts, nor do links or a picture that is just being written.
fn files(dir: &Path) -> Vec<(SystemTime, u64, PathBuf)> {
    let entries = match std::fs::read_dir(dir) {
        Ok(e) => e,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Vec::new(),
        Err(e) => {
            log::warn!("pictures in {}: {e}", dir.display());
            return Vec::new();
        }
    };
    let now = SystemTime::now();
    let all = entries.filter_map(Result::ok).filter_map(|e| {
        let name = e.file_name();
        let name = name.to_str().filter(|n| is_ours(n))?;
        // (Of a link this is the link itself.)
        let m = e.metadata().ok().filter(|m| m.is_file())?;
        let used = m.modified().unwrap_or(SystemTime::UNIX_EPOCH);
        let written = name.contains(".tmp") && now.duration_since(used).is_ok_and(|age| age < LEFT_OVER);
        (!written).then(|| (used, m.len(), e.path()))
    });
    all.collect()
}

/// When the pictures of `dir` have more than `max_bytes`, those that were used longest ago are
/// deleted until a tenth of that is free. Returns how much was deleted.
pub fn prune(dir: &Path, max_bytes: u64) -> u64 {
    let mut files = files(dir);
    files.sort();
    let mut total: u64 = files.iter().map(|f| f.1).sum();
    let mut freed = 0;
    if total <= max_bytes && max_bytes > 0 {
        return 0;
    }
    for (_, len, path) in files {
        if max_bytes > 0 && total <= max_bytes / 10 * 9 {
            break;
        }
        match std::fs::remove_file(&path) {
            Ok(()) => {
                total -= len;
                freed += len;
            }
            Err(e) => log::warn!("picture {}: {e}", path.display()),
        }
    }
    freed
}

/// From the disk, else from the server. `name` is the address without its token, for the log.
async fn fetch(client: Client, url: &str, max_w: u32, path: &Path, name: &str, store: &Weak<Inner>) -> Option<Picture> {
    if let Some(kept) = kept(path, max_w).await {
        return Some(kept);
    }
    let bytes = client.get_bytes(url).await.inspect_err(|e| log::warn!("picture {name}: {e}")).ok()?;
    let made = tokio::task::spawn_blocking(move || -> ImageResult<_> {
        let (img, smaller) = decode(&bytes, max_w)?;
        // What is shown is kept: the file itself if it was small enough.
        let file = if smaller { encode(&img)? } else { bytes.to_vec() };
        Ok((Picture::from(img), file))
    });
    let (picture, file) = match made.await {
        Ok(Ok(made)) => made,
        Ok(Err(e)) => {
            log::warn!("picture {name}: {e}");
            return None;
        }
        Err(e) => {
            log::error!("picture {name}: {e}");
            return None;
        }
    };
    if let Some(store) = store.upgrade() {
        store.keep(path, &file, name).await;
    }
    Some(picture)
}

async fn kept(path: &Path, max_w: u32) -> Option<Picture> {
    let bytes = tokio::fs::read(path).await.ok()?;
    let decoded = tokio::task::spawn_blocking(move || decode(&bytes, max_w)).await;
    match decoded {
        Ok(Ok((img, _))) => {
            // Used just now: see `prune`.
            let _ = std::fs::File::options().write(true).open(path).and_then(|f| f.set_modified(SystemTime::now()));
            Some(img.into())
        }
        damaged => {
            log::warn!("picture {} is damaged: {:?}", path.display(), damaged.map(|d| d.map(drop)));
            let _ = tokio::fs::remove_file(path).await;
            None
        }
    }
}

/// The picture, at most `max_w` wide, and whether it was made smaller.
fn decode(bytes: &[u8], max_w: u32) -> ImageResult<(RgbaImage, bool)> {
    let img = ImageReader::new(Cursor::new(bytes)).with_guessed_format()?.decode()?;
    let (w, h) = (img.width(), img.height());
    if max_w == 0 || w <= max_w {
        return Ok((img.into_rgba8(), false));
    }
    let h = ((u64::from(h) * u64::from(max_w) + u64::from(w) / 2) / u64::from(w)).max(1) as u32;
    Ok((img.resize_exact(max_w, h, FilterType::Triangle).into_rgba8(), true))
}

/// PNG if something shows through, else JPEG.
fn encode(img: &RgbaImage) -> ImageResult<Vec<u8>> {
    let mut out = Cursor::new(Vec::new());
    if img.pixels().any(|p| p[3] != 255) {
        img.write_to(&mut out, ImageFormat::Png)?;
    } else {
        JpegEncoder::new_with_quality(&mut out, 90).encode_image(&DynamicImage::from(img.clone()).into_rgb8())?;
    }
    Ok(out.into_inner())
}

/// By way of a file beside it, so that nobody reads half a picture.
async fn write(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    static COUNT: AtomicU64 = AtomicU64::new(0);
    if let Some(dir) = path.parent() {
        tokio::fs::create_dir_all(dir).await?;
    }
    let temp = path.with_extension(format!("tmp{}-{}", std::process::id(), COUNT.fetch_add(1, Ordering::Relaxed)));
    let written = async {
        tokio::fs::write(&temp, bytes).await?;
        tokio::fs::rename(&temp, path).await
    }
    .await;
    if written.is_err() {
        let _ = tokio::fs::remove_file(&temp).await;
    }
    written
}

/// Keeps what was used last, up to a number of bytes.
pub struct MemCache<K: Hash + Eq, V> {
    entries: lru::LruCache<K, (V, usize)>,
    bytes: usize,
    budget: usize,
}

impl<K: Hash + Eq, V: Clone> MemCache<K, V> {
    pub fn new(budget: usize) -> Self {
        Self { entries: lru::LruCache::unbounded(), bytes: 0, budget }
    }

    pub fn get(&mut self, key: &K) -> Option<V> {
        self.entries.get(key).map(|(v, _)| v.clone())
    }

    /// What is larger than the whole budget is not kept.
    pub fn put(&mut self, key: K, value: V, bytes: usize) {
        if bytes > self.budget {
            return;
        }
        if let Some((_, old)) = self.entries.put(key, (value, bytes)) {
            self.bytes -= old;
        }
        self.bytes += bytes;
        while self.bytes > self.budget {
            let Some((_, (_, old))) = self.entries.pop_lru() else { break };
            self.bytes -= old;
        }
    }

    pub fn bytes(&self) -> usize {
        self.bytes
    }
}
