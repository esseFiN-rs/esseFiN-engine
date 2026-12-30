//! Per-source secrets.
//!
//! First choice is the OS keychain (macOS Keychain, Windows Credential Manager,
//! Secret Service on Linux). If the keychain is missing or refuses, the secret
//! goes into `secrets.json` in the config directory, readable only by the user
//! (mode 0600 on Unix). Reads check the keychain first, then the file.
//!
//! On a phone no keychain is built in and the file is the only store. The
//! config directory there is the one the app gave (see `config::set_dirs`).
//!
//! What is stored for a Subsonic source is its salt and token, never the
//! password itself (see `sources::subsonic::Credentials`).

use std::collections::BTreeMap;
use std::path::PathBuf;

use anyhow::{Context as _, Result};

use crate::given::Given;

/// What the keychain keeps the secrets under.
static SERVICE: Given<String> = Given::new();

/// Say under which name the system's keychain keeps the secrets, instead of
/// `symphh`, so that two programs built on the engine do not find each
/// other's. A phone has no keychain and needs none.
///
/// To be called once, before anything else of the engine is used: what was
/// kept under another name is not found under this one. An empty name is as if
/// none had been given.
pub fn set_service(name: &str) {
    let name = name.trim();
    SERVICE.set(if name.is_empty() { OWN_SERVICE } else { name }.to_string());
}

const OWN_SERVICE: &str = "symphh";

#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows", target_os = "freebsd"))]
fn service() -> String {
    SERVICE.get().unwrap_or_else(|| OWN_SERVICE.to_string())
}

/// Where a secret ended up.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Store {
    Keychain,
    File,
}

pub fn set(id: &str, secret: &str) -> Result<Store> {
    #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows", target_os = "freebsd"))]
    match keyring::Entry::new(&service(), id).and_then(|e| e.set_password(secret)) {
        Ok(()) => {
            // Don't leave an older copy behind in the fallback file.
            let _ = file_remove(id);
            return Ok(Store::Keychain);
        }
        Err(err) => {
            log::warn!("keychain unavailable ({err}); storing the secret for {id} in secrets.json");
        }
    }
    file_set(id, secret)?;
    Ok(Store::File)
}

pub fn get(id: &str) -> Result<Option<String>> {
    #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows", target_os = "freebsd"))]
    if let Ok(secret) = keyring::Entry::new(&service(), id).and_then(|e| e.get_password()) {
        return Ok(Some(secret));
    }
    Ok(file_load()?.remove(id))
}

pub fn delete(id: &str) -> Result<()> {
    #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows", target_os = "freebsd"))]
    if let Ok(entry) = keyring::Entry::new(&service(), id) {
        let _ = entry.delete_credential();
    }
    file_remove(id)
}

fn file_path() -> Result<PathBuf> {
    Ok(crate::config::config_dir()?.join("secrets.json"))
}

fn file_load() -> Result<BTreeMap<String, String>> {
    let path = file_path()?;
    if !path.exists() {
        return Ok(BTreeMap::new());
    }
    let text = std::fs::read_to_string(&path).with_context(|| format!("reading {}", path.display()))?;
    serde_json::from_str(&text).with_context(|| format!("parsing {}", path.display()))
}

fn file_save(map: &BTreeMap<String, String>) -> Result<()> {
    let path = file_path()?;
    if map.is_empty() {
        if path.exists() {
            std::fs::remove_file(&path)?;
        }
        return Ok(());
    }
    let tmp = path.with_extension("json.tmp");
    write_private(&tmp, serde_json::to_string_pretty(map)?.as_bytes())?;
    std::fs::rename(&tmp, &path).with_context(|| format!("replacing {}", path.display()))?;
    Ok(())
}

fn file_set(id: &str, secret: &str) -> Result<()> {
    let mut map = file_load()?;
    map.insert(id.to_string(), secret.to_string());
    file_save(&map)
}

fn file_remove(id: &str) -> Result<()> {
    let mut map = file_load()?;
    if map.remove(id).is_some() {
        file_save(&map)?;
    }
    Ok(())
}

/// Create the file readable and writable by the owner only, then write to it.
fn write_private(path: &std::path::Path, bytes: &[u8]) -> Result<()> {
    use std::io::Write as _;
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(0o600);
    }
    let mut file = options.open(path).with_context(|| format!("creating {}", path.display()))?;
    #[cfg(unix)]
    {
        // `mode` only applies when the file is created; enforce it if it existed.
        use std::os::unix::fs::PermissionsExt as _;
        file.set_permissions(std::fs::Permissions::from_mode(0o600))?;
    }
    file.write_all(bytes)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{Dirs, GIVEN, set_dirs};

    /// Only the name: with the keychain itself a test would change what the
    /// user has in it.
    #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows", target_os = "freebsd"))]
    #[test]
    fn a_program_can_name_its_own_part_of_the_keychain() {
        let _held = SERVICE.hold();
        assert_eq!(service(), "symphh");
        set_service("essefin");
        assert_eq!(service(), "essefin");
        set_service("  ");
        assert_eq!(service(), "symphh", "no name is as if none had been given");
    }

    /// The file store by its own functions: `set`, `get` and `delete` would
    /// use the keychain of whoever runs the tests.
    #[test]
    fn the_file_store_keeps_tokens_in_the_folder_given_until_the_last_is_removed() {
        let root = std::env::temp_dir().join(format!("symphh-secrets-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let _held = GIVEN.hold();
        set_dirs(Dirs { config: root.join("config"), data: root.join("data"), cache: root.join("cache") });
        // Checked before anything is written, so that it is never the user's own.
        let file = root.join("config").join("secrets.json");
        assert_eq!(file_path().unwrap(), file);
        let kept = || file_load().unwrap().into_iter().collect::<Vec<_>>();
        let pair = |id: &str, secret: &str| (id.to_string(), secret.to_string());

        assert_eq!(kept(), []);
        file_remove("a").unwrap();
        assert!(!file.exists(), "nothing to keep yet");
        file_set("a", "one").unwrap();
        assert_eq!(kept(), [pair("a", "one")]);
        assert_private(&file);
        file_set("b", "two").unwrap();
        file_set("a", "three").unwrap();
        assert_eq!(kept(), [pair("a", "three"), pair("b", "two")]);
        assert_private(&file);
        file_remove("a").unwrap();
        assert_eq!(kept(), [pair("b", "two")]);
        assert_private(&file);
        file_remove("b").unwrap();
        assert!(!file.exists(), "no empty file is left");
        assert_eq!(kept(), []);
        assert_eq!(std::fs::read_dir(root.join("config")).unwrap().count(), 0, "nor anything beside it");
        std::fs::remove_dir_all(&root).unwrap();
    }

    /// A file left readable by others, as a copy from elsewhere may be, is
    /// the user's alone once a token is in it.
    #[cfg(unix)]
    #[test]
    fn a_file_others_could_read_is_closed_to_them() {
        use std::os::unix::fs::PermissionsExt as _;
        let root = std::env::temp_dir().join(format!("symphh-secrets-open-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let file = root.join("secrets.json.tmp");
        std::fs::write(&file, "old").unwrap();
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o644)).unwrap();
        write_private(&file, b"new").unwrap();
        assert_private(&file);
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "new");
        std::fs::remove_dir_all(&root).unwrap();
    }

    /// Nobody but the user may read or write `file`. Only Unix has such a mode.
    fn assert_private(file: &std::path::Path) {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            assert_eq!(std::fs::metadata(file).unwrap().permissions().mode() & 0o777, 0o600);
        }
        #[cfg(not(unix))]
        let _ = file;
    }
}
