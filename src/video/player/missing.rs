//! What the user hears when there is no mpv to play with.

use crate::text::Texts;

/// Where it was looked for is in the log.
pub fn why(e: &anyhow::Error, texts: &Texts) -> String {
    let release = std::fs::read_to_string("/etc/os-release").unwrap_or_default();
    said(e, texts, std::env::consts::OS, &release)
}

fn said(e: &anyhow::Error, texts: &Texts, system: &str, release: &str) -> String {
    let no_library = e.chain().any(|e| matches!(e.downcast_ref(), Some(mpv::Error::Load(_))));
    match system {
        _ if !no_library => texts.tr_args("PlayerNotStarted", &[&format!("{e:#}")]),
        "windows" => texts.tr("PlayerMissingWindows"),
        // (With a library there would still be no picture.)
        "macos" => texts.tr("PlayerMissingMac"),
        _ => command(release).map_or_else(|| texts.tr("PlayerMissing"), |c| texts.tr_args("PlayerMissingCommand", &[c])),
    }
}

/// Installs the library on the Linux system that calls itself this in its `os-release`.
fn command(release: &str) -> Option<&'static str> {
    let field = |name: &str| release.lines().find_map(|l| l.strip_prefix(name)?.strip_prefix('='));
    // (What it is made from comes second, the nearest first.)
    let names = [field("ID"), field("ID_LIKE")].into_iter().flatten().flat_map(|v| v.trim().trim_matches(['"', '\'']).split_whitespace());
    names.into_iter().find_map(|name| match name {
        "arch" => Some("sudo pacman -S mpv"),
        "debian" | "ubuntu" => Some("sudo apt install libmpv2"),
        "fedora" => Some("sudo dnf install mpv-libs"),
        "suse" | "opensuse" => Some("sudo zypper install libmpv2"),
        _ => None,
    })
}

#[cfg(test)]
mod tests {
    use anyhow::Context as _;

    use super::*;

    #[test]
    fn a_linux_system_is_told_its_own_command() {
        for (release, wanted) in [
            ("NAME=\"Arch Linux\"\nID=arch\nBUILD_ID=rolling\n", Some("sudo pacman -S mpv")),
            ("ID=cachyos\nID_LIKE=arch\n", Some("sudo pacman -S mpv")),
            ("ID=linuxmint\nID_LIKE=\"ubuntu debian\"\n", Some("sudo apt install libmpv2")),
            ("VERSION_ID=\"13\"\nID=debian\n", Some("sudo apt install libmpv2")),
            ("ID=nobara\nID_LIKE='rhel centos fedora'\n", Some("sudo dnf install mpv-libs")),
            ("ID=\"opensuse-tumbleweed\"\nID_LIKE=\"opensuse suse\"\n", Some("sudo zypper install libmpv2")),
            ("ID=void\n", None),
            ("", None),
        ] {
            assert_eq!(command(release), wanted, "{release}");
        }
    }

    #[test]
    fn every_system_hears_what_helps_there() {
        let texts = &Texts::with_os_locale(Some("en-us"), Some("en-US"));
        let none = anyhow::Error::from(mpv::Error::Load("tried: /usr/lib/libmpv.so.2".into())).context("no player");
        let words = |system: &str| said(&none, texts, system, "ID=arch\n");
        assert!(words("linux").contains("\"sudo pacman -S mpv\""), "{}", words("linux"));
        assert!(said(&none, texts, "linux", "").contains("libmpv.so.2"));
        assert!(words("windows").contains("libmpv-2.dll"));
        assert!(words("macos").contains("Mac"));
        // The places it was looked for in are of no use to anyone who only wants to see a film.
        assert!(["linux", "windows", "macos"].iter().all(|s| !words(s).contains("tried")));
    }

    #[test]
    fn what_else_went_wrong_is_said_as_it_is() {
        let other = Err::<(), _>(mpv::Error::Nul).context("the options").unwrap_err();
        for system in ["linux", "windows", "macos"] {
            assert!(said(&other, &Texts::with_os_locale(Some("en-us"), Some("en-US")), system, "ID=arch\n").contains("the options"));
        }
    }
}
