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
use std::time::SystemTime;

use futures_util::future::{BoxFuture, FutureExt, Shared as SharedFuture};
use image::{DynamicImage, ImageFormat, ImageReader, ImageResult, RgbaImage, codecs::jpeg::JpegEncoder, imageops::FilterType};
use jellyfin_api::Client;
use sha2::{Digest, Sha256};

use crate::runtime;
use crate::settings::Shared;

/// What the folder may hold.
const DISK_BUDGET: u64 = 1024 * 1024 * 1024;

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

struct Inner {
    dir: PathBuf,
    under_way: Shared<HashMap<Key, Load>>,
    pruned: AtomicBool,
}

impl Pictures {
    /// Kept in this folder, which is made with the first picture.
    pub fn new(dir: PathBuf) -> Self {
        Self(Arc::new(Inner { dir, under_way: Shared::new(HashMap::new()), pruned: AtomicBool::new(false) }))
    }

    /// The picture at `url`, at most `max_w` wide (0: as it is). Loads of the same picture at the
    /// same time are one. None, with a note in the log: it could not be had.
    pub async fn load(&self, client: Client, url: String, max_w: u32) -> Option<Arc<Picture>> {
        let key: Key = (cache_key(&url), max_w);
        let load = {
            let mut under_way = self.0.under_way.lock();
            if !self.0.pruned.swap(true, Ordering::Relaxed) {
                let dir = self.0.dir.clone();
                runtime::handle().spawn_blocking(move || prune(&dir, DISK_BUDGET));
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
            let picture = fetch(client, &url, key.1, &path, &key.0).await.map(Arc::new);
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

/// Deletes the files of `dir` that were used longest ago until `max_bytes` are left at most.
pub fn prune(dir: &Path, max_bytes: u64) {
    let entries = match std::fs::read_dir(dir) {
        Ok(e) => e,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return,
        Err(e) => return log::warn!("pictures in {}: {e}", dir.display()),
    };
    let mut files: Vec<(SystemTime, u64, PathBuf)> = entries
        .filter_map(Result::ok)
        .filter_map(|e| {
            let m = e.metadata().ok().filter(|m| m.is_file())?;
            Some((m.modified().unwrap_or(SystemTime::UNIX_EPOCH), m.len(), e.path()))
        })
        .collect();
    files.sort();
    let mut total: u64 = files.iter().map(|f| f.1).sum();
    for (_, len, path) in files {
        if total <= max_bytes {
            break;
        }
        match std::fs::remove_file(&path) {
            Ok(()) => total -= len,
            Err(e) => log::warn!("picture {}: {e}", path.display()),
        }
    }
}

/// From the disk, else from the server. `name` is the address without its token, for the log.
async fn fetch(client: Client, url: &str, max_w: u32, path: &Path, name: &str) -> Option<Picture> {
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
    if let Err(e) = write(path, &file).await {
        log::warn!("picture {}: {e}", path.display());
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
