//! Which folder takes a request.

use super::space::Books;

/// One item of a request. Items of the same block (a season, an album) stay together if they can.
#[derive(Clone, Debug, PartialEq)]
pub struct Want {
    pub id: String,
    pub block: String,
    /// What it needs, see [`super::space::need`].
    pub bytes: u64,
    /// The size of its largest file.
    pub largest: u64,
}

/// A folder that is here, takes new downloads and the kind of the request. In the order of the list.
#[derive(Clone, Debug, PartialEq)]
pub struct Candidate {
    pub folder: usize,
    pub rank: u8,
    /// 2: the same season or album is there, 1: the same series.
    pub near: u8,
    pub max_file: Option<u64>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Placed {
    pub at: Vec<(String, usize)>,
    pub rest: Vec<String>,
}

/// Best match first, then where the season or series is, then the order of the list.
pub fn order(cands: &[Candidate]) -> Vec<&Candidate> {
    let mut v: Vec<&Candidate> = cands.iter().collect();
    v.sort_by_key(|c| (std::cmp::Reverse(c.rank), std::cmp::Reverse(c.near)));
    v
}

fn holds(c: &Candidate, wants: &[&Want], books: &Books) -> bool {
    let bytes = wants.iter().fold(0u64, |n, w| n.saturating_add(w.bytes));
    wants.iter().all(|w| c.max_file.is_none_or(|m| w.largest <= m)) && books.fits(c.folder, bytes)
}

/// All in one folder; else block by block, each whole in the first folder with room. What is left
/// comes back as `rest`: room can be made for it, or [`one_by_one`] places what fits.
pub fn choose(wants: &[Want], cands: &[Candidate], books: &Books) -> Placed {
    let mut names: Vec<&str> = Vec::new();
    for w in wants {
        if !names.contains(&w.block.as_str()) {
            names.push(&w.block);
        }
    }
    let blocks: Vec<Vec<&Want>> = names.iter().map(|n| wants.iter().filter(|w| w.block == *n).collect()).collect();
    let all: Vec<&Want> = wants.iter().collect();
    if order(cands).iter().any(|c| holds(c, &all, books)) { place(vec![all], cands, books) } else { place(blocks, cands, books) }
}

pub fn one_by_one(wants: &[Want], cands: &[Candidate], books: &Books) -> Placed {
    place(wants.iter().map(|w| vec![w]).collect(), cands, books)
}

fn place(blocks: Vec<Vec<&Want>>, cands: &[Candidate], books: &Books) -> Placed {
    let (order, mut books, mut out) = (order(cands), books.clone(), Placed::default());
    for b in blocks {
        match order.iter().find(|c| holds(c, &b, &books)) {
            Some(c) => {
                for w in b {
                    books.promise(c.folder, w.bytes);
                    out.at.push((w.id.clone(), c.folder));
                }
            }
            None => out.rest.extend(b.iter().map(|w| w.id.clone())),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::super::space::{DriveRoom, FolderRoom};
    use super::*;

    fn books(free: &[u64]) -> Books {
        Books {
            drives: free.iter().map(|f| DriveRoom { free: Some(*f), ..Default::default() }).collect(),
            folders: (0..free.len()).map(|drive| FolderRoom { drive, ..Default::default() }).collect(),
        }
    }
    fn cands(n: usize) -> Vec<Candidate> {
        (0..n).map(|folder| Candidate { folder, rank: 0, near: 0, max_file: None }).collect()
    }
    fn season(n: u32, episodes: u32, bytes: u64) -> Vec<Want> {
        (0..episodes).map(|e| Want { id: format!("s{n}e{e}"), block: format!("s{n}"), bytes, largest: bytes }).collect()
    }
    fn folders_of(p: &Placed, block: &str) -> Vec<usize> {
        let mut v: Vec<usize> = p.at.iter().filter(|(id, _)| id.split('e').next() == Some(block)).map(|a| a.1).collect();
        v.dedup();
        v
    }

    #[test]
    fn ten_seasons() {
        // 400 GB; 120, 200 and 150 GB free: seasons stay whole, in order, and one is left.
        let sizes = [50, 60, 45, 45, 45, 45, 45, 45, 10, 10];
        let wants: Vec<Want> = sizes.iter().enumerate().flat_map(|(i, s)| season(i as u32 + 1, 5, s / 5)).collect();
        let p = choose(&wants, &cands(3), &books(&[120, 200, 150]));
        assert!(p.rest.is_empty());
        for s in 1..=10 {
            assert_eq!(folders_of(&p, &format!("s{s}")).len(), 1, "season {s}");
        }
        assert_eq!((folders_of(&p, "s1"), folders_of(&p, "s2"), folders_of(&p, "s3")), (vec![0], vec![0], vec![1]));
        // A small season later still fills the first folder.
        assert_eq!(folders_of(&p, "s9"), vec![0]);
        let all = choose(&wants, &cands(3), &books(&[120, 400, 150]));
        assert!(all.at.iter().all(|a| a.1 == 1));
    }

    #[test]
    fn a_season_that_fits_nowhere_is_the_rest_and_then_torn() {
        let wants = season(1, 4, 10);
        let p = choose(&wants, &cands(2), &books(&[25, 15]));
        assert_eq!((p.at.len(), p.rest.len()), (0, 4));
        let p = one_by_one(&wants, &cands(2), &books(&[25, 15]));
        assert_eq!(p.at.iter().map(|a| a.1).collect::<Vec<_>>(), [0, 0, 1]);
        assert_eq!(p.rest, ["s1e3"]);
    }

    #[test]
    fn rank_then_the_series_then_the_list() {
        let mut c = cands(3);
        c[1].near = 1;
        let w = season(1, 1, 10);
        assert_eq!(choose(&w, &c, &books(&[50, 50, 50])).at[0].1, 1);
        c[2].rank = 1;
        assert_eq!(choose(&w, &c, &books(&[50, 50, 50])).at[0].1, 2);
        // The better match is full: the next one.
        assert_eq!(choose(&w, &c, &books(&[50, 50, 5])).at[0].1, 1);
    }

    #[test]
    fn a_request_on_its_way_and_fat32() {
        let mut b = books(&[100, 100]);
        b.promise(0, 95);
        let w = season(1, 1, 10);
        assert_eq!(choose(&w, &cands(2), &b).at[0].1, 1);
        // Two folders of one drive do not each promise all of it.
        let mut one = Books { folders: vec![FolderRoom::default(), FolderRoom::default()], ..books(&[15]) };
        one.folders[1].drive = 0;
        let p = choose(&[season(1, 1, 10), season(2, 1, 10)].concat(), &cands(2), &one);
        assert_eq!((p.at.len(), p.rest.len()), (1, 1));
        let big = 4 * 1024 * 1024 * 1024u64;
        let mut c = cands(2);
        c[0].max_file = Some(big - 1);
        let b = books(&[big * 9, big * 9]);
        assert_eq!(choose(&season(1, 1, big), &c, &b).at[0].1, 1);
        assert_eq!(choose(&season(1, 1, big - 1), &c, &b).at[0].1, 0);
        // Many small files are no problem for it.
        assert_eq!(choose(&season(1, 5, big - 1), &c, &b).at[0].1, 0);
    }
}
