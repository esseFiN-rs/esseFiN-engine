//! "Tidy up": what lies in a folder that is not the best one, and seasons that are torn apart.

use super::room::Move;
use super::space::Books;

#[derive(Clone, Debug, PartialEq)]
pub struct TidyUnit {
    pub id: String,
    pub bytes: u64,
    pub from: usize,
    /// The season or album; empty: none.
    pub group: String,
    /// For each folder how well it fits. None: it may not go there.
    pub ranks: Vec<Option<u8>>,
}

/// The moves, as far as there is room now. What they free is not counted on.
pub fn tidy(units: &[TidyUnit], books: &Books) -> Vec<Move> {
    let mut books = books.clone();
    let mut goal: Vec<usize> = units.iter().map(|u| u.from).collect();
    let mut out = Vec::new();
    // Whole groups first, so that sorting does not tear them.
    let mut keys: Vec<String> = Vec::new();
    for (i, u) in units.iter().enumerate() {
        let k = if u.group.is_empty() { format!("\u{1}{i}") } else { u.group.clone() };
        if !keys.contains(&k) {
            keys.push(k);
        }
    }
    for k in keys {
        let of: Vec<usize> = units.iter().enumerate().filter(|(i, u)| if u.group.is_empty() { k == format!("\u{1}{i}") } else { u.group == k }).map(|(i, _)| i).collect();
        let own = |f: usize| of.iter().filter(|i| units[**i].from == f).map(|i| units[*i].bytes).sum::<u64>();
        let rank = |f: usize| of.iter().map(|i| if units[*i].from == f { Some(units[*i].ranks[f].unwrap_or(0)) } else { units[*i].ranks[f] }).min().flatten();
        let mut to: Vec<(u8, u64, usize)> = (0..books.folders.len()).filter_map(|f| Some((rank(f)?, own(f), f))).collect();
        // Best match, then where most of it is, then the order of the list.
        to.sort_by_key(|(r, b, f)| (std::cmp::Reverse(*r), std::cmp::Reverse(*b), *f));
        let now = of.iter().map(|i| units[*i].ranks[units[*i].from].unwrap_or(0)).min().unwrap_or(0);
        let torn = of.iter().any(|i| units[*i].from != units[of[0]].from);
        for (r, _, f) in to {
            if r < now || r == now && !torn {
                break;
            }
            let mut after = books.clone();
            let fits = of.iter().filter(|i| units[**i].from != f).all(|i| {
                let ok = after.takes(units[*i].from, f, units[*i].bytes);
                after.moving(units[*i].from, f, units[*i].bytes);
                ok
            });
            if fits {
                books = after;
                of.iter().for_each(|i| goal[*i] = f);
                break;
            }
        }
    }
    for (u, to) in units.iter().zip(goal) {
        if to != u.from {
            out.push(Move { id: u.id.clone(), from: u.from, to, bytes: u.bytes });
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
    fn unit(id: &str, bytes: u64, from: usize, group: &str, ranks: &[Option<u8>]) -> TidyUnit {
        TidyUnit { id: id.into(), bytes, from, group: group.into(), ranks: ranks.to_vec() }
    }
    fn short(v: &[Move]) -> Vec<(&str, usize)> {
        v.iter().map(|m| (m.id.as_str(), m.to)).collect()
    }

    #[test]
    fn to_the_best_rank_and_seasons_together() {
        let any = [Some(0), Some(0)];
        let films = [Some(0), Some(1)];
        let u = [unit("film", 10, 0, "", &films), unit("e1", 10, 0, "s1", &any), unit("e2", 10, 1, "s1", &any), unit("e3", 10, 1, "s1", &any), unit("song", 1, 0, "", &any)];
        assert_eq!(short(&tidy(&u, &books(&[100, 100]))), [("film", 1), ("e1", 1)]);
        // Room for one of them only: nothing is torn, the season joins in the other folder or stays.
        assert_eq!(short(&tidy(&u, &books(&[100, 15]))), [("film", 1), ("e2", 0), ("e3", 0)]);
        assert_eq!(short(&tidy(&u, &books(&[0, 0]))), []);
        // Everything is where it belongs.
        assert_eq!(short(&tidy(&u[4..], &books(&[100, 100]))), []);
    }

    #[test]
    fn one_drive_needs_no_room_and_none_goes_where_it_is_not_taken() {
        let mut b = books(&[0]);
        b.folders.push(FolderRoom { drive: 0, ..Default::default() });
        let u = [unit("film", 10, 0, "", &[Some(0), Some(1)]), unit("ep", 10, 0, "", &[Some(0), None])];
        assert_eq!(short(&tidy(&u, &b)), [("film", 1)]);
    }
}
