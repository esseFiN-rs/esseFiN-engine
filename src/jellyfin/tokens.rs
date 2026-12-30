//! Where the sign-ins are kept: one access token for each server.
//!
//! The list of servers is in the settings, which people copy and send to each other. The tokens are
//! not in it.

use std::collections::BTreeMap;
use std::io::Write;
use std::path::PathBuf;
use std::sync::{Mutex, MutexGuard, PoisonError};

/// Keeps tokens. Reading and writing may take long: a keychain can ask for its password first.
pub trait TokenStore: Send + Sync {
    fn get(&self, server_id: &str) -> Option<String>;
    fn set(&self, server_id: &str, token: &str) -> anyhow::Result<()>;
    fn remove(&self, server_id: &str);
}

/// The system's keychain, or a file for the owner only where there is none (`symphh_engine::secrets`).
/// The program names its part of the keychain first, with `symphh_engine::secrets::set_service`.
pub struct Keychain;

/// The keychain holds the sign-ins of other kinds of server too.
fn key(server_id: &str) -> String {
    format!("jellyfin:{server_id}")
}

impl TokenStore for Keychain {
    fn get(&self, server_id: &str) -> Option<String> {
        symphh_engine::secrets::get(&key(server_id)).unwrap_or_else(|e| {
            log::warn!("no sign-in could be read: {e:#}");
            None
        })
    }
    fn set(&self, server_id: &str, token: &str) -> anyhow::Result<()> {
        symphh_engine::secrets::set(&key(server_id), token).map(drop)
    }
    fn remove(&self, server_id: &str) {
        if let Err(e) = symphh_engine::secrets::delete(&key(server_id)) {
            log::warn!("a sign-in could not be removed: {e:#}");
        }
    }
}

/// `tokens.json` in this folder, for its owner only. For trying the app without the real keychain.
pub struct FileTokens(pub PathBuf);

impl FileTokens {
    fn path(&self) -> PathBuf {
        self.0.join("tokens.json")
    }
    /// A missing or damaged file holds nothing.
    fn read(&self) -> BTreeMap<String, String> {
        std::fs::read(self.path()).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
    }
    fn change(&self, f: impl FnOnce(&mut BTreeMap<String, String>)) -> anyhow::Result<()> {
        // One at a time: each reads what the one before wrote.
        static ALONE: Mutex<()> = Mutex::new(());
        let _alone = ALONE.lock().unwrap_or_else(PoisonError::into_inner);
        let mut all = self.read();
        f(&mut all);
        std::fs::create_dir_all(&self.0)?;
        let temp = self.path().with_extension("json.tmp");
        // Left by a run that was cut short, with whatever rights it had.
        let _ = std::fs::remove_file(&temp);
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        options.open(&temp)?.write_all(&serde_json::to_vec(&all)?)?;
        std::fs::rename(&temp, self.path())?;
        Ok(())
    }
}

impl TokenStore for FileTokens {
    fn get(&self, server_id: &str) -> Option<String> {
        self.read().remove(server_id)
    }
    fn set(&self, server_id: &str, token: &str) -> anyhow::Result<()> {
        self.change(|all| drop(all.insert(server_id.to_owned(), token.to_owned())))
    }
    fn remove(&self, server_id: &str) {
        if let Err(e) = self.change(|all| drop(all.remove(server_id))) {
            log::warn!("a sign-in could not be removed: {e:#}");
        }
    }
}

/// Gone with the program. For tests.
#[derive(Default)]
pub struct MemoryTokens(Mutex<BTreeMap<String, String>>);

impl MemoryTokens {
    fn all(&self) -> MutexGuard<'_, BTreeMap<String, String>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl TokenStore for MemoryTokens {
    fn get(&self, server_id: &str) -> Option<String> {
        self.all().get(server_id).cloned()
    }
    fn set(&self, server_id: &str, token: &str) -> anyhow::Result<()> {
        self.all().insert(server_id.to_owned(), token.to_owned());
        Ok(())
    }
    fn remove(&self, server_id: &str) {
        self.all().remove(server_id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Folder(PathBuf);
    impl Folder {
        fn new(name: &str) -> Folder {
            let d = std::env::temp_dir().join(format!("essefin-tokens-{}-{name}", std::process::id()));
            let _ = std::fs::remove_dir_all(&d);
            Folder(d)
        }
        fn tokens(&self) -> FileTokens {
            FileTokens(self.0.clone())
        }
        fn file(&self) -> PathBuf {
            self.0.join("tokens.json")
        }
    }
    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn a_token_is_there_after_a_restart() {
        let d = Folder::new("restart");
        d.tokens().set("a", "one").unwrap();
        assert_eq!(d.tokens().get("a").as_deref(), Some("one"));
        assert_eq!(d.tokens().get("b"), None);
    }

    #[test]
    fn removing_one_leaves_the_others() {
        let d = Folder::new("others");
        d.tokens().set("a", "one").unwrap();
        d.tokens().set("b", "two").unwrap();
        d.tokens().remove("a");
        assert_eq!((d.tokens().get("a"), d.tokens().get("b").as_deref()), (None, Some("two")));
    }

    #[cfg(unix)]
    #[test]
    fn only_the_owner_can_read_the_file() {
        use std::os::unix::fs::PermissionsExt;
        let d = Folder::new("mode");
        std::fs::create_dir_all(&d.0).unwrap();
        std::fs::write(d.file(), "{}").unwrap();
        std::fs::set_permissions(d.file(), std::fs::Permissions::from_mode(0o644)).unwrap();
        d.tokens().set("a", "one").unwrap();
        assert_eq!(std::fs::metadata(d.file()).unwrap().permissions().mode() & 0o777, 0o600);
    }

    #[test]
    fn a_damaged_file_is_as_good_as_none() {
        let d = Folder::new("damaged");
        std::fs::create_dir_all(&d.0).unwrap();
        std::fs::write(d.file(), "{ not json").unwrap();
        assert_eq!(d.tokens().get("a"), None);
        d.tokens().set("a", "one").unwrap();
        assert_eq!(d.tokens().get("a").as_deref(), Some("one"));
    }

    #[test]
    fn servers_do_not_share_a_name_with_other_secrets() {
        assert_eq!(key("abc"), "jellyfin:abc");
    }
}
