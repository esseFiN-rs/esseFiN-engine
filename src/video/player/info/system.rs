//! What the program runs on.

use std::net::IpAddr;

/// "Arch Linux · x86_64".
pub fn name() -> String {
    let release = if cfg!(target_os = "linux") { std::fs::read_to_string("/etc/os-release").ok() } else { None };
    let name = release.as_deref().and_then(pretty_name).unwrap_or_else(|| match std::env::consts::OS {
        "linux" => "Linux".into(),
        "windows" => "Windows".into(),
        "macos" => "macOS".into(),
        other => other.into(),
    });
    format!("{name} · {}", std::env::consts::ARCH)
}

/// Those of this computer in its networks.
pub fn addresses() -> Vec<String> {
    match if_addrs::get_if_addrs() {
        Ok(all) => reachable(all.into_iter().map(|a| a.ip())),
        Err(e) => {
            log::warn!("the addresses of this computer: {e}");
            Vec::new()
        }
    }
}

fn reachable(all: impl IntoIterator<Item = IpAddr>) -> Vec<String> {
    // (An address that starts with fe80 is for one cable only.)
    all.into_iter().filter(|a| !a.is_loopback()).map(|a| a.to_string()).filter(|a| !a.starts_with("fe80:")).collect()
}

fn pretty_name(release: &str) -> Option<String> {
    let v = release.lines().find_map(|l| l.strip_prefix("PRETTY_NAME="))?.trim();
    let v = v.trim_matches(|c| c == '"' || c == '\'');
    (!v.is_empty()).then(|| v.to_owned())
}

/// "…/lib/libmpv.so.2": the folder says which of several it is, and no more.
pub fn short_path(path: &str) -> String {
    let path = std::path::Path::new(path);
    let name = |p: Option<&std::ffi::OsStr>| p.map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    let (file, dir) = (name(path.file_name()), name(path.parent().and_then(|d| d.file_name())));
    if dir.is_empty() { file } else { format!("…/{dir}/{file}") }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_that_others_reach() {
        let all = ["127.0.0.1", "192.168.0.7", "::1", "fe80::1", "fd00::7"].map(|a| a.parse().unwrap());
        assert_eq!(reachable(all), ["192.168.0.7", "fd00::7"]);
    }

    #[test]
    fn the_name_of_the_system() {
        assert_eq!(pretty_name("NAME=\"Arch Linux\"\nPRETTY_NAME=\"Arch Linux\"\nID=arch\n").as_deref(), Some("Arch Linux"));
        assert_eq!(pretty_name("PRETTY_NAME=Void\n").as_deref(), Some("Void"));
        assert_eq!(pretty_name("PRETTY_NAME=\"\"\n"), None);
        assert_eq!(pretty_name("ID=x\n"), None);
        assert!(name().contains(" · "));
    }

    #[test]
    fn only_the_last_folder_of_a_path() {
        assert_eq!(short_path("/usr/lib/libmpv.so.2"), "…/lib/libmpv.so.2");
        assert_eq!(short_path("libmpv.so.2"), "libmpv.so.2");
    }
}
