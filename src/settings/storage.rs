//! `storage.json` key/value store — the native replacement for browser localStorage
//! (server list, credentials, device-global and per-user local settings).
//!
//! The file keeps jellyfin-desktop's storage envelope `{"sections":{…},"version":7}` (compact,
//! DESK-031/DESK-042). Keys of this store live in the `webclient` section, which is where
//! jellyfin-desktop stored root web-client keys (`setValues` with a string value, DESK-045).
//! Other sections (e.g. `state`, owned by [`super::desktop::DesktopSettings`]) are preserved
//! on every write. Writes are atomic and happen at once, like `localStorage.setItem`.
//!
//! `Storage` can be cloned and sent; clones share state. `Storage::default()` is
//! an in-memory store that never touches disk.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde_json::{Map, Value};

use super::{
    STORAGE_FILE, Shared, VersionedFile, envelope_bytes, read_sections_quiet, read_versioned, storage_file,
    write_atomic,
};

/// The section of `storage.json` holding this store's keys.
pub const WEBCLIENT_SECTION: &str = "webclient";
/// Settings schema version shared with `jellyfin-desktop.conf`.
const VERSION: i64 = 7;

#[derive(Debug, Default)]
struct Inner {
    path: Option<PathBuf>,
    values: Map<String, Value>,
}

/// Persistent key/value store backed by `storage.json`.
#[derive(Debug, Clone, Default)]
pub struct Storage {
    inner: Arc<Shared<Inner>>,
}

impl Storage {
    /// Load `<data_dir>/storage.json`. A file with another version is moved to
    /// `storage.json.broken` (DESK-043) and the store starts empty.
    pub fn load_from_dir(data_dir: &Path) -> Self {
        Self::load_file(&data_dir.join(STORAGE_FILE))
    }

    /// Load from an explicit file path.
    pub fn load_file(path: &Path) -> Self {
        let values = match read_versioned(path, VERSION) {
            VersionedFile::Sections(mut s) => match s.remove(WEBCLIENT_SECTION) {
                Some(Value::Object(m)) => m,
                _ => Map::new(),
            },
            VersionedFile::Missing | VersionedFile::MovedToBroken => Map::new(),
        };
        Storage {
            inner: Arc::new(Shared::new(Inner {
                path: Some(path.to_owned()),
                values,
            })),
        }
    }

    /// An empty store that is never written to disk.
    pub fn in_memory() -> Self {
        Self::default()
    }

    /// Value of `key`, if set.
    pub fn get_json(&self, key: &str) -> Option<Value> {
        self.inner.lock().values.get(key).cloned()
    }

    /// Set `key` and save at once.
    pub fn set_json(&self, key: &str, value: Value) {
        self.inner.lock().values.insert(key.to_owned(), value);
        self.save();
    }

    /// Remove `key` and save at once.
    pub fn remove(&self, key: &str) {
        let removed = self.inner.lock().values.remove(key).is_some();
        if removed {
            self.save();
        }
    }

    /// `localStorage.getItem` semantics: the value as a string (non-strings are rendered as
    /// JSON), `None` when absent.
    pub fn get_string(&self, key: &str) -> Option<String> {
        self.get_json(key).map(|v| match v {
            Value::String(s) => s,
            other => other.to_string(),
        })
    }

    /// `localStorage.setItem` semantics: store a string.
    pub fn set_string(&self, key: &str, value: &str) {
        self.set_json(key, Value::String(value.to_owned()));
    }

    /// Deserialize a JSON value stored under `key` (`None` when absent or of another shape).
    pub fn get_typed<T: serde::de::DeserializeOwned>(&self, key: &str) -> Option<T> {
        typed(key, self.get_json(key)?)
    }

    /// Change what is stored under `key` in one step: nobody else changes it between the reading
    /// and the writing. What is missing or of another shape is as `T::default()`. (`change` must not
    /// use the store itself: it would wait for its own end.)
    pub fn change_typed<T, R>(&self, key: &str, change: impl FnOnce(&mut T) -> R) -> R
    where
        T: serde::de::DeserializeOwned + serde::Serialize + Default,
    {
        let result = {
            let mut inner = self.inner.lock();
            let mut value = inner.values.get(key).and_then(|v| typed(key, v.clone())).unwrap_or_default();
            let result = change(&mut value);
            match serde_json::to_value(&value) {
                Ok(v) => drop(inner.values.insert(key.to_owned(), v)),
                Err(e) => log::error!("could not serialize storage key {key}: {e}"),
            }
            result
        };
        self.save();
        result
    }

    /// Serialize `value` and store it under `key`.
    pub fn set_typed<T: serde::Serialize>(&self, key: &str, value: &T) {
        match serde_json::to_value(value) {
            Ok(v) => self.set_json(key, v),
            Err(e) => log::error!("could not serialize storage key {key}: {e}"),
        }
    }

    /// All keys, sorted.
    pub fn keys(&self) -> Vec<String> {
        // Sorted: serde_json's map order depends on the `preserve_order` feature, which cargo
        // turns on for the whole build when xtask is built alongside.
        let mut keys: Vec<String> = self.inner.lock().values.keys().cloned().collect();
        keys.sort();
        keys
    }

    /// Write the `webclient` section, keeping the other sections of the file.
    fn save(&self) {
        let inner = self.inner.lock();
        let Some(path) = &inner.path else { return };
        let _one = storage_file();
        let mut sections = read_sections_quiet(path, VERSION);
        sections.insert(
            WEBCLIENT_SECTION.to_owned(),
            Value::Object(inner.values.clone()),
        );
        if let Err(e) = write_atomic(path, &envelope_bytes(sections, VERSION, false)) {
            log::error!("Could not write {}: {e}", path.display());
        }
    }
}

fn typed<T: serde::de::DeserializeOwned>(key: &str, value: Value) -> Option<T> {
    serde_json::from_value(value).inspect_err(|e| log::warn!("storage key {key} has an unexpected shape: {e}")).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::test_dir;
    use std::fs;

    #[test]
    fn atomic_roundtrip() {
        let dir = test_dir("storage");
        // Another owner's section must survive our writes.
        fs::write(
            dir.join(STORAGE_FILE),
            r#"{"sections":{"state":{"geometry":"x"}},"version":7}"#,
        )
        .unwrap();
        let s = Storage::load_from_dir(&dir);
        assert_eq!(s.get_json("servers"), None);
        s.set_json(
            "servers",
            serde_json::json!([{"Id": "abc", "Name": "Home"}]),
        );
        s.set_string("enableAutoLogin", "false");
        s.set_string("gone", "1");
        s.remove("gone");

        let names: Vec<String> = fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, [STORAGE_FILE], "no temp files left behind");

        let text = fs::read_to_string(dir.join(STORAGE_FILE)).unwrap();
        assert!(!text.contains('\n'));
        let json: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(json["version"], 7);
        assert_eq!(json["sections"]["state"]["geometry"], "x");

        let again = Storage::load_from_dir(&dir);
        assert_eq!(again.get_json("servers").unwrap()[0]["Name"], "Home");
        assert_eq!(
            again.get_string("enableAutoLogin").as_deref(),
            Some("false")
        );
        assert_eq!(again.get_json("gone"), None);
        assert_eq!(again.keys(), ["enableAutoLogin", "servers"]);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn wrong_version_moves_to_broken() {
        let dir = test_dir("storage-broken");
        fs::write(
            dir.join(STORAGE_FILE),
            r#"{"sections":{"webclient":{"a":"1"}},"version":3}"#,
        )
        .unwrap();
        let s = Storage::load_from_dir(&dir);
        assert_eq!(s.get_json("a"), None);
        assert!(dir.join(format!("{STORAGE_FILE}.broken")).exists());
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn two_threads_can_save_at_once() {
        let dir = test_dir("storage-threads");
        let s = Storage::load_from_dir(&dir);
        std::thread::scope(|t| {
            for n in 0..4 {
                let s = s.clone();
                t.spawn(move || (0..10).for_each(|i| s.set_string(&format!("{n}-{i}"), "x")));
            }
        });
        assert_eq!(Storage::load_from_dir(&dir).keys().len(), 40);
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 1, "no temp files left behind");
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn in_memory_never_writes() {
        let s = Storage::in_memory();
        s.set_string("k", "v");
        assert_eq!(s.get_string("k").as_deref(), Some("v"));
    }
}
