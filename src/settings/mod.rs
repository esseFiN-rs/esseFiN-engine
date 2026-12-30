//! Settings: the `storage.json` key/value store, the settings of this device (web `appSettings`)
//! those of a user (web `userSettings`, X §14), and `jellyfin-desktop.conf` with what the player
//! needs.
//!
//! `storage.json` is `{"sections":{sec:{key:val}},"version":7}`, compact. The keys are in its
//! section `webclient`; other sections are kept as they are.

pub mod app;
pub mod desktop;
pub mod storage;
pub mod user;

/// How the colours are made, as in sympHH.
pub use symphh_engine::config::{ColorStyle, ThemeChoice};

use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};

use serde_json::{Map, Value};

/// A lock that a panic elsewhere does not close: what is inside is changed in one step each time.
#[derive(Debug, Default)]
pub(crate) struct Shared<T>(Mutex<T>);

impl<T> Shared<T> {
    pub(crate) fn new(value: T) -> Self {
        Shared(Mutex::new(value))
    }
    pub(crate) fn lock(&self) -> MutexGuard<'_, T> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// File name of the storage file inside the profile data dir (DESK-031).
pub const STORAGE_FILE: &str = "storage.json";
/// File name of the desktop settings beside it.
pub const CONF_FILE: &str = "jellyfin-desktop.conf";

/// Held while `storage.json` is read and written back: [`storage::Storage`] and
/// [`desktop::DesktopSettings`] each keep the other's sections.
pub(crate) fn storage_file() -> MutexGuard<'static, ()> {
    static FILE: Shared<()> = Shared(Mutex::new(()));
    FILE.lock()
}

/// Strip full-line `//` comments (lines whose first non-blank characters are `//`) and parse
/// the rest as JSON, like jellyfin-desktop `Utils::OpenJsonDocument` (DESK-043).
/// Raw control characters inside strings (e.g. a literal tab in the upstream description) are
/// accepted like Qt's `QJsonDocument` does.
pub fn parse_json_with_comments(text: &str) -> serde_json::Result<Value> {
    let filtered: String = text
        .split_inclusive('\n')
        .filter(|line| !line.trim_start().starts_with("//"))
        .collect();
    serde_json::from_str(&escape_control_chars_in_strings(&filtered))
}

/// Escape raw control characters that appear inside JSON string literals.
fn escape_control_chars_in_strings(text: &str) -> std::borrow::Cow<'_, str> {
    let mut in_string = false;
    let mut escaped = false;
    let mut out: Option<String> = None;
    for (i, c) in text.char_indices() {
        if in_string && !escaped && (c as u32) < 0x20 {
            let buf = out.get_or_insert_with(|| text[..i].to_owned());
            buf.push_str(&format!("\\u{:04x}", c as u32));
            continue;
        }
        if in_string {
            if escaped {
                escaped = false;
            } else if c == '\\' {
                escaped = true;
            } else if c == '"' {
                in_string = false;
            }
        } else if c == '"' {
            in_string = true;
        }
        if let Some(buf) = out.as_mut() {
            buf.push(c);
        }
    }
    match out {
        Some(s) => std::borrow::Cow::Owned(s),
        None => std::borrow::Cow::Borrowed(text),
    }
}

/// Result of reading a versioned settings file.
#[derive(Debug)]
pub(crate) enum VersionedFile {
    /// The file is missing or empty (version 0): start from defaults.
    Missing,
    /// The file had the expected version; these are its `sections`.
    Sections(Map<String, Value>),
    /// The file had another version (or could not be parsed) and was moved to `<file>.broken`.
    MovedToBroken,
}

/// Read a `{"sections":…,"version":N}` file. A version other than `expected` (and not 0 =
/// missing) moves the file to `<file>.broken` (DESK-043). A file that exists but cannot be
/// parsed is also moved aside (jellyfin-desktop would silently overwrite it; keeping a
/// backup is strictly safer).
pub(crate) fn read_versioned(path: &Path, expected: i64) -> VersionedFile {
    let text = match fs::read_to_string(path) {
        Ok(t) => t,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return VersionedFile::Missing,
        Err(e) => {
            log::error!("Could not open {} due to {e}", path.display());
            return VersionedFile::Missing;
        }
    };
    if text.trim().is_empty() {
        return VersionedFile::Missing;
    }
    let json = match parse_json_with_comments(&text) {
        Ok(v) => v,
        Err(e) => {
            log::error!("Could not open {} due to {e}", path.display());
            move_to_broken(path);
            return VersionedFile::MovedToBroken;
        }
    };
    let version = json.get("version").and_then(Value::as_i64).unwrap_or(0);
    if version != expected {
        if version == 0 {
            return VersionedFile::Missing;
        }
        let backup = move_to_broken(path);
        log::error!(
            "Config version is {version} but {expected} expected. Moving old config to {}",
            backup.display()
        );
        return VersionedFile::MovedToBroken;
    }
    match json.get("sections") {
        Some(Value::Object(m)) => VersionedFile::Sections(m.clone()),
        _ => VersionedFile::Sections(Map::new()),
    }
}

/// Read the `sections` object of a versioned file without any migration side effects.
/// Missing, unparsable or wrong-version files yield an empty map.
pub(crate) fn read_sections_quiet(path: &Path, expected: i64) -> Map<String, Value> {
    let Ok(text) = fs::read_to_string(path) else {
        return Map::new();
    };
    match parse_json_with_comments(&text) {
        Ok(json) if json.get("version").and_then(Value::as_i64) == Some(expected) => {
            match json.get("sections") {
                Some(Value::Object(m)) => m.clone(),
                _ => Map::new(),
            }
        }
        _ => Map::new(),
    }
}

fn move_to_broken(path: &Path) -> PathBuf {
    let mut backup = path.as_os_str().to_owned();
    backup.push(".broken");
    let backup = PathBuf::from(backup);
    let _ = fs::remove_file(&backup);
    if let Err(e) = fs::rename(path, &backup) {
        log::error!(
            "Could not move {} to {}: {e}",
            path.display(),
            backup.display()
        );
    }
    backup
}

/// Serialize a `{"sections":…,"version":N}` envelope. `pretty` uses Qt's 4-space indented
/// layout (with trailing newline), otherwise compact.
pub(crate) fn envelope_bytes(sections: Map<String, Value>, version: i64, pretty: bool) -> Vec<u8> {
    let mut root = Map::new();
    root.insert("sections".into(), Value::Object(sections));
    root.insert("version".into(), Value::from(version));
    let root = Value::Object(root);
    if pretty {
        let mut out = Vec::new();
        let fmt = serde_json::ser::PrettyFormatter::with_indent(b"    ");
        let mut ser = serde_json::Serializer::with_formatter(&mut out, fmt);
        if let Err(e) = serde::Serialize::serialize(&root, &mut ser) {
            log::error!("Could not serialize settings: {e}");
        }
        out.push(b'\n');
        out
    } else {
        serde_json::to_vec(&root).unwrap_or_else(|e| {
            log::error!("Could not serialize settings: {e}");
            Vec::new()
        })
    }
}

/// Write `data` to `path` atomically (temp file in the same directory, flushed, then renamed
/// over the target), like `QSaveFile` (DESK-042). Creates the parent directory if needed.
pub fn write_atomic(path: &Path, data: &[u8]) -> io::Result<()> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(format!(".{}.tmp", std::process::id()));
    let tmp = PathBuf::from(tmp);
    let result = (|| {
        let mut f = fs::File::create(&tmp)?;
        f.write_all(data)?;
        f.sync_all()?;
        drop(f);
        fs::rename(&tmp, path)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result
}

/// JSON equality that treats numbers by value (`75 == 75.0`), like `QVariant` comparison of
/// JSON-loaded numbers.
pub fn json_eq(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Number(x), Value::Number(y)) => match (x.as_f64(), y.as_f64()) {
            (Some(x), Some(y)) => x == y,
            _ => x == y,
        },
        (Value::Array(x), Value::Array(y)) => {
            x.len() == y.len() && x.iter().zip(y).all(|(a, b)| json_eq(a, b))
        }
        (Value::Object(x), Value::Object(y)) => {
            x.len() == y.len()
                && x.iter()
                    .all(|(k, v)| y.get(k).is_some_and(|w| json_eq(v, w)))
        }
        _ => a == b,
    }
}

/// Render a JSON value the way `QVariant::toString()` / JS `String(value)` would for scalars.
pub fn value_to_display_string(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Null => String::new(),
        Value::Number(n) => match (n.as_i64(), n.as_f64()) {
            (Some(i), _) => i.to_string(),
            (None, Some(f)) if f.fract() == 0.0 && f.abs() < 1e15 => format!("{}", f as i64),
            _ => n.to_string(),
        },
        other => other.to_string(),
    }
}

/// Unique, per-test temporary directory (never the real profile).
#[cfg(test)]
pub(crate) fn test_dir(tag: &str) -> PathBuf {
    use std::sync::atomic::{AtomicUsize, Ordering};
    static N: AtomicUsize = AtomicUsize::new(0);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let dir = std::env::temp_dir().join(format!(
        "jf-settings-test-{tag}-{}-{}-{nanos}",
        std::process::id(),
        N.fetch_add(1, Ordering::SeqCst)
    ));
    fs::create_dir_all(&dir).expect("create test dir");
    dir
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn json_eq_compares_numbers_by_value() {
        assert!(json_eq(&Value::from(75), &Value::from(75.0)));
        assert!(!json_eq(&Value::from(75), &Value::from("75")));
    }

    #[test]
    fn tolerates_raw_tabs_in_strings() {
        let v = parse_json_with_comments("{\"a\": \"x\ty\", \"b\": \"q\\\"\t\"}").unwrap();
        assert_eq!(v["a"], "x\ty");
        assert_eq!(v["b"], "q\"\t");
    }

    #[test]
    fn write_atomic_replaces_existing_file() {
        let dir = test_dir("atomic");
        let p = dir.join("x.json");
        write_atomic(&p, b"one").unwrap();
        write_atomic(&p, b"two").unwrap();
        assert_eq!(fs::read_to_string(&p).unwrap(), "two");
        let leftovers: Vec<_> = fs::read_dir(&dir).unwrap().collect();
        assert_eq!(leftovers.len(), 1);
        let _ = fs::remove_dir_all(dir);
    }
}
