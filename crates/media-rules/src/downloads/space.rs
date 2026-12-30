//! What a download needs and what a folder has left. Sums are kept per drive, as two folders on one
//! drive share its space.

/// Pictures, subtitles and the info file of a download.
const SIDE_FILES: u64 = 8_000_000;

pub fn round_up(bytes: u64, cluster: u64) -> u64 {
    bytes.div_ceil(cluster.max(1)).saturating_mul(cluster.max(1))
}

/// An estimate with its margin: 10 %, at least 50 MB.
pub fn with_margin(bytes: u64) -> u64 {
    bytes.saturating_add((bytes / 10).max(50_000_000))
}

/// The size the finished file is expected to have at most.
pub fn expected(total: Option<u64>, estimated: bool, video: bool) -> u64 {
    match total.filter(|t| *t > 0) {
        Some(t) if estimated => with_margin(t),
        Some(t) => t,
        None if video => 4_000_000_000,
        None => 20_000_000,
    }
}

/// What a download still writes.
pub fn need(total: Option<u64>, done: u64, estimated: bool, video: bool, cluster: u64) -> u64 {
    round_up(expected(total, estimated, video).saturating_sub(done), cluster) + SIDE_FILES
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct DriveRoom {
    /// None: unknown, and then everything is allowed.
    pub free: Option<u64>,
    /// Never touched.
    pub keep: u64,
    /// What downloads, moves and requests on their way still take.
    pub promised: u64,
    pub cluster: u64,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct FolderRoom {
    /// Index into [`Books::drives`].
    pub drive: usize,
    pub at_most: Option<u64>,
    pub used: u64,
    pub promised: u64,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Books {
    pub drives: Vec<DriveRoom>,
    pub folders: Vec<FolderRoom>,
}

impl Books {
    fn drive_room(&self, drive: usize) -> Option<u64> {
        let d = &self.drives[drive];
        Some(d.free?.saturating_sub(d.keep).saturating_sub(d.promised))
    }

    fn folder_room(&self, folder: usize) -> Option<u64> {
        let f = &self.folders[folder];
        Some(f.at_most?.saturating_sub(f.used).saturating_sub(f.promised))
    }

    /// What still fits. None: unknown and without a limit.
    pub fn room(&self, folder: usize) -> Option<u64> {
        match (self.drive_room(self.folders[folder].drive), self.folder_room(folder)) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        }
    }

    pub fn fits(&self, folder: usize, bytes: u64) -> bool {
        self.room(folder).is_none_or(|r| r >= bytes)
    }

    pub fn promise(&mut self, folder: usize, bytes: u64) {
        let f = &mut self.folders[folder];
        f.promised = f.promised.saturating_add(bytes);
        let d = &mut self.drives[f.drive];
        d.promised = d.promised.saturating_add(bytes);
    }

    /// Whether a file of `folder` can go to `to`. On the same drive it needs no space of the drive.
    pub fn takes(&self, from: usize, to: usize, bytes: u64) -> bool {
        if self.folders[from].drive == self.folders[to].drive { self.folder_room(to).is_none_or(|r| r >= bytes) } else { self.fits(to, bytes) }
    }

    /// A move that is agreed: the goal is taken, the source is not free before it is done.
    pub fn moving(&mut self, from: usize, to: usize, bytes: u64) {
        if self.folders[from].drive == self.folders[to].drive {
            let f = &mut self.folders[to];
            f.promised = f.promised.saturating_add(bytes);
        } else {
            self.promise(to, bytes);
        }
    }

    /// A move that is running: `left` of it were not written when the drive was looked at; `bytes` come
    /// to the folder in the list (0: they are there).
    pub fn running(&mut self, from: usize, to: usize, left: u64, bytes: u64) {
        let f = &mut self.folders[to];
        f.promised = f.promised.saturating_add(bytes);
        if self.folders[from].drive != self.folders[to].drive {
            let d = &mut self.drives[self.folders[to].drive];
            d.promised = d.promised.saturating_add(left);
        }
    }

    /// A move that is over.
    pub fn moved(&mut self, from: usize, to: usize, bytes: u64) {
        self.moving(from, to, bytes);
        let same = self.folders[from].drive == self.folders[to].drive;
        self.folders[from].used = self.folders[from].used.saturating_sub(bytes);
        let d = &mut self.drives[self.folders[from].drive];
        if !same {
            d.free = d.free.map(|f| f.saturating_add(bytes));
        }
    }

    /// What is missing for `bytes` more: on the drive, and in the folder with its own limit.
    pub fn missing(&self, folder: usize, bytes: u64) -> (u64, u64) {
        let d = &self.drives[self.folders[folder].drive];
        let drive = d.free.map_or(0, |free| bytes.saturating_add(d.keep).saturating_add(d.promised).saturating_sub(free));
        let f = &self.folders[folder];
        let own = f.at_most.map_or(0, |most| bytes.saturating_add(f.used).saturating_add(f.promised).saturating_sub(most));
        (drive, own)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const GB: u64 = 1_000_000_000;

    fn books() -> Books {
        Books {
            drives: vec![DriveRoom { free: Some(100 * GB), keep: GB, promised: 0, cluster: 4096 }, DriveRoom { free: None, ..Default::default() }],
            folders: vec![
                FolderRoom { drive: 0, ..Default::default() },
                FolderRoom { drive: 0, at_most: Some(50 * GB), used: 20 * GB, promised: 0 },
                FolderRoom { drive: 1, ..Default::default() },
            ],
        }
    }

    #[test]
    fn needs() {
        assert_eq!(need(Some(1000), 0, false, true, 4096), 4096 + SIDE_FILES);
        assert_eq!(need(Some(10_000), 9000, false, true, 1), 1000 + SIDE_FILES);
        assert_eq!(need(Some(100_000_000), 0, true, true, 1), 150_000_000 + SIDE_FILES);
        assert_eq!(need(Some(2 * GB), 0, true, true, 1), 2_200_000_000 + SIDE_FILES);
        assert_eq!(need(None, 0, true, true, 1), 4 * GB + SIDE_FILES);
        assert_eq!(need(Some(0), 0, false, false, 1), 20_000_000 + SIDE_FILES);
        assert_eq!(need(Some(5), 9, false, false, 1), SIDE_FILES);
    }

    #[test]
    fn two_folders_on_one_drive_share_its_space() {
        let mut b = books();
        assert_eq!((b.room(0), b.room(1), b.room(2)), (Some(99 * GB), Some(30 * GB), None));
        b.promise(0, 80 * GB);
        assert_eq!((b.room(0), b.room(1)), (Some(19 * GB), Some(19 * GB)));
        b.promise(1, 5 * GB);
        assert_eq!((b.room(0), b.room(1)), (Some(14 * GB), Some(14 * GB)));
        assert_eq!(b.missing(0, 20 * GB), (6 * GB, 0));
        assert_eq!(b.missing(1, 30 * GB), (16 * GB, 5 * GB));
        assert_eq!(b.missing(2, 30 * GB), (0, 0));
        // Within the drive only the limit of the folder counts.
        assert!(b.takes(0, 1, 25 * GB) && !b.takes(0, 1, 26 * GB) && !b.takes(2, 1, 25 * GB));
        b.moving(0, 1, 25 * GB);
        assert_eq!((b.room(0), b.room(1)), (Some(14 * GB), Some(0)));
        // Half of a copy to the first drive is on it: only the rest is promised.
        let mut b = books();
        b.drives[0].free = Some(80 * GB);
        b.running(2, 0, 20 * GB, 40 * GB);
        assert_eq!((b.room(0), b.drives[0].promised, b.folders[0].promised), (Some(59 * GB), 20 * GB, 40 * GB));
    }
}
