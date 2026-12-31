//! Fonts for subtitles. They are part of the program and written to `<cache>/fonts`; mpv's
//! `sub-fonts-dir` points there, so they are found whether or not the system has them.

use std::path::{Path, PathBuf};

/// The font subtitles have unless the user chose another one.
pub const DEFAULT_SUB_FONT: &str = "Noto Sans SemiBold";

pub(crate) static NOTO_SANS_SEMIBOLD: &[u8] = include_bytes!("../../../resources/fonts/NotoSans-SemiBold.ttf");

/// The same for Japanese: the default one has no kana and no kanji.
pub const JAPANESE_SUB_FONT: &str = "Noto Sans JP SemiBold";

/// "Noto Sans JP", regular and semi-bold.
pub(crate) static NOTO_SANS_JP: [&[u8]; 2] =
    [include_bytes!("../../../resources/fonts/NotoSansJP-Regular.ttf"), include_bytes!("../../../resources/fonts/NotoSansJP-SemiBold.ttf")];

fn bundled() -> [(&'static str, &'static [u8]); 3] {
    [("NotoSans-SemiBold.ttf", NOTO_SANS_SEMIBOLD), ("NotoSansJP-Regular.ttf", NOTO_SANS_JP[0]), ("NotoSansJP-SemiBold.ttf", NOTO_SANS_JP[1])]
}

/// Write the bundled fonts to `<cache_dir>/fonts` (skipping files already up to date) and return
/// the directory, or `None` when it could not be written.
pub fn install(cache_dir: &Path) -> Option<PathBuf> {
    let dir = cache_dir.join("fonts");
    if let Err(e) = std::fs::create_dir_all(&dir) {
        log::warn!("bundled fonts: {}: {e}", dir.display());
        return None;
    }
    for (name, data) in bundled() {
        let path = dir.join(name);
        if std::fs::metadata(&path).is_ok_and(|m| m.len() == data.len() as u64) {
            continue;
        }
        if let Err(e) = std::fs::write(&path, data) {
            log::warn!("bundled fonts: {}: {e}", path.display());
            return None;
        }
    }
    Some(dir)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn installs_once() {
        let dir = std::env::temp_dir().join(format!("essefin-fonts-{}", std::process::id()));
        let out = install(&dir).unwrap();
        for (name, data) in bundled() {
            assert_eq!(std::fs::metadata(out.join(name)).unwrap().len(), data.len() as u64);
        }
        assert_eq!(install(&dir), Some(out));
        let _ = std::fs::remove_dir_all(dir);
    }
}
