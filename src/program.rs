//! What program this is, and which folders are its own.

use std::path::PathBuf;

use crate::settings::desktop::{DesktopSettings, detect_cert_bundle_path};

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
    jellyfin_api::set_user_agent(user_agent(name, version));
}

/// "esseFiN/1.2.3 (Linux; x86_64) Chrome/122.0.0.0", for servers and for mpv (DESK-219). Jellyfin and
/// the proxies before it know a browser by the last part.
fn user_agent(name: &str, version: &str) -> String {
    let system = match std::env::consts::OS {
        "windows" => "Winnt",
        "macos" => "Darwin",
        "freebsd" => "Freebsd",
        _ => "Linux",
    };
    let machine = match std::env::consts::ARCH {
        "x86" => "i386",
        "x86_64" => "x86_64",
        _ => "unknown",
    };
    format!("{name}/{version} ({system}; {machine}) Chrome/122.0.0.0")
}

/// How servers are reached from now on, by the settings. To be called before the first of them is.
///
/// Faulty certificates are taken only when asked for (AUTH-023), and else those that the system
/// trusts count, where it has them in one file (DESK-064).
pub fn reach_servers(settings: &DesktopSettings) {
    let any = settings.ignore_ssl_errors();
    jellyfin_api::set_accept_invalid_certs(any);
    let trusted = (!any && settings.autodetect_cert_bundle()).then(detect_cert_bundle_path);
    jellyfin_api::set_ca_bundle(trusted.flatten());
}
