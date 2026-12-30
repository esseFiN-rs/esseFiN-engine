//! What program this is, and which folders are its own.

use std::path::PathBuf;

/// A program's own folders.
#[derive(Clone, Debug)]
pub struct Folders {
    pub config: PathBuf,
    /// What was fetched for good, such as dictionaries.
    pub data: PathBuf,
    pub cache: PathBuf,
}

/// To be called once, before anything else of the engine is used.
///
/// Without it sympHH's folders are used, and its part of the keychain: this engine stands on
/// sympHH's.
pub fn set_up(name: &str, version: &str, folders: Folders) {
    let Folders { config, data, cache } = folders;
    symphh_engine::config::set_dirs(symphh_engine::config::Dirs { config, data, cache });
    symphh_engine::secrets::set_service(&name.to_lowercase());
    symphh_engine::program::set_client(name, version);
}
