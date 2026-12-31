//! What the home page had, on this computer: the next start shows it until the server has
//! answered. Only what the server said is kept; the rows are made of it anew.

use std::io::Write;
use std::path::{Path, PathBuf};

use jellyfin_api::models::BaseItemDto;
use serde::{Deserialize, Serialize};

use super::sections::{self, From, HomeSettings, Row, SectionKind};

#[derive(Serialize, Deserialize)]
pub(super) struct Copy {
    pub libraries: Vec<BaseItemDto>,
    /// The spotlight.
    pub top: Option<(BaseItemDto, From)>,
    /// The items of the rows, by the rows' ids.
    rows: Vec<(String, Vec<BaseItemDto>)>,
}

impl Copy {
    pub fn new(libraries: &[BaseItemDto], top: Option<(BaseItemDto, From)>, rows: &[Row]) -> Self {
        Self { libraries: libraries.to_vec(), top, rows: rows.iter().map(|r| (r.id.clone(), r.items.clone())).collect() }
    }

    /// The rows that the user has chosen by now, in that order. What was on air then is not now.
    pub fn rows(&self, kinds: &[SectionKind], settings: &HomeSettings) -> Vec<Row> {
        let mut rows = Vec::new();
        for part in sections::parts(kinds, &self.libraries, settings) {
            if matches!(part.kind, SectionKind::LiveTv | SectionKind::ActiveRecordings) {
                continue;
            }
            if let Some((_, items)) = self.rows.iter().find(|(id, _)| part.owns(id)) {
                rows.extend(sections::rows_of(&part.kind, &part.views, settings, items.clone()));
            }
        }
        rows
    }
}

/// The file for one user of one server.
pub(super) fn file(folder: &Path, server: &str, user: &str) -> PathBuf {
    folder.join(format!("{}-{}.json", plain(server), plain(user)))
}

pub(super) fn read(file: &Path) -> Option<Copy> {
    let text = std::fs::read(file).ok()?;
    serde_json::from_slice(&text).inspect_err(|e| log::info!("the copy of the home page: {e}")).ok()
}

pub(super) fn write(file: &Path, copy: &Copy) {
    // (Whole or not at all: the program may end while it is written.)
    let new = file.with_extension("new");
    let written = || -> std::io::Result<()> {
        if let Some(folder) = file.parent() {
            std::fs::create_dir_all(folder)?;
        }
        // Left by a run that was cut short, with whatever rights it had.
        let _ = std::fs::remove_file(&new);
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        options.open(&new)?.write_all(&serde_json::to_vec(copy)?)?;
        std::fs::rename(&new, file)
    };
    if let Err(e) = written() {
        log::warn!("the copy of the home page: {e}");
    }
}

pub(super) fn forget(file: &Path) {
    let _ = std::fs::remove_file(file);
}

/// Nobody is signed in to this server any more.
pub(in crate::jellyfin) fn forget_server(folder: &Path, server: &str) {
    let of_it = format!("{}-", plain(server));
    for file in std::fs::read_dir(folder).into_iter().flatten().flatten() {
        if file.file_name().to_string_lossy().starts_with(&of_it) {
            forget(&file.path());
        }
    }
}

/// An id as part of a file name.
fn plain(id: &str) -> String {
    id.chars().filter(char::is_ascii_alphanumeric).collect()
}
