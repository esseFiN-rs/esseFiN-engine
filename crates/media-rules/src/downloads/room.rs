//! Making room: the fewest downloads that have to move so that something else fits, with hardly
//! more bytes than necessary.

use std::cmp::Reverse;
use std::collections::BTreeMap;

use super::choose::{self, Candidate};
use super::folders::Speed;
use super::space::Books;

const MIB: u64 = 1 << 20;
/// What fewer files may cost over the smallest possible move: this much, or 5 %.
const SLACK: u64 = 2_000_000_000 / MIB;
/// Steps for each of the two searches.
pub const STEPS: u32 = 300_000;

/// A download that may move (an album moves as one).
#[derive(Clone, Debug, PartialEq)]
pub struct Unit {
    pub id: String,
    /// What is free when it is gone.
    pub bytes: u64,
    /// What it may take beyond that where it goes: pictures, infos, subtitles.
    pub extra: u64,
    pub files: u32,
    pub from: usize,
    /// Folders that take it at least as well as its own one.
    pub to: Vec<usize>,
    /// Among equal ones the lower goes first.
    pub weight: u32,
}

impl Unit {
    fn takes(&self, cluster: u64) -> u64 {
        self.bytes.saturating_add(self.extra).saturating_add(self.files as u64 * cluster)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Move {
    pub id: String,
    pub from: usize,
    pub to: usize,
    pub bytes: u64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Plan {
    pub into: usize,
    /// In the order in which they run.
    pub moves: Vec<Move>,
    pub bytes: u64,
    /// The search came to its end: there is no better one by the rule.
    pub smallest: bool,
}

/// A unit in the search, sizes in MiB.
struct Piece<'a> {
    unit: &'a Unit,
    /// Rounded down: what goes away.
    size: u64,
    /// From the folder that is short itself, not only from its drive.
    own: bool,
    /// (receiver, MiB it takes there rounded up, leaves the drive)
    to: Vec<(usize, u64, bool)>,
}

impl Piece<'_> {
    fn same_as(&self, o: &Piece) -> bool {
        self.size == o.size && self.own == o.own && self.to == o.to
    }
}

/// What the receivers have left, MiB.
#[derive(Clone)]
struct Left {
    drive: Vec<u64>,
    folder: Vec<u64>,
    drive_of: Vec<usize>,
}

impl Left {
    fn new(b: &Books) -> Self {
        let mib = |v: Option<u64>| v.map_or(u64::MAX / 4, |v| v / MIB);
        Left {
            drive: b.drives.iter().map(|d| mib(d.free.map(|f| f.saturating_sub(d.keep).saturating_sub(d.promised)))).collect(),
            folder: b.folders.iter().map(|f| mib(f.at_most.map(|m| m.saturating_sub(f.used).saturating_sub(f.promised)))).collect(),
            drive_of: b.folders.iter().map(|f| f.drive).collect(),
        }
    }
    fn takes(&self, (f, fill, leaves): (usize, u64, bool)) -> bool {
        self.folder[f] >= fill && (!leaves || self.drive[self.drive_of[f]] >= fill)
    }
    fn put(&mut self, (f, fill, leaves): (usize, u64, bool)) {
        self.folder[f] -= fill;
        if leaves {
            self.drive[self.drive_of[f]] -= fill;
        }
    }
    fn back(&mut self, (f, fill, leaves): (usize, u64, bool)) {
        self.folder[f] += fill;
        if leaves {
            self.drive[self.drive_of[f]] += fill;
        }
    }
}

/// (drive, folder): what is missing, and what a choice gives.
type Two = (u64, u64);

struct Search<'a> {
    pieces: &'a [Piece<'a>],
    /// What the pieces from here on give together.
    after: Vec<Two>,
    left: Left,
    need: Two,
    /// All pieces may go to the same folders: receivers with the same room are the same.
    uniform: bool,
    steps: u64,
    limit: u64,
    now: Vec<(usize, usize)>,
    /// (bytes, files, choice)
    #[allow(clippy::type_complexity)]
    best: Option<(u64, usize, Vec<(usize, usize)>)>,
}

impl<'a> Search<'a> {
    fn new(pieces: &'a [Piece<'a>], left: Left, need: Two, limit: u64) -> Self {
        let mut after = vec![(0, 0); pieces.len() + 1];
        for (i, p) in pieces.iter().enumerate().rev() {
            let gain = p.to.iter().any(|t| t.2);
            after[i] = (after[i + 1].0 + if gain { p.size } else { 0 }, after[i + 1].1 + if p.own { p.size } else { 0 });
        }
        let uniform = pieces.iter().all(|p| p.to.iter().map(|t| (t.0, t.2)).eq(pieces[0].to.iter().map(|t| (t.0, t.2))));
        Search { pieces, after, left, need, uniform, steps: 0, limit, now: Vec::new(), best: None }
    }

    /// The receivers of piece `i` that have room, each kind once.
    fn receivers(&self, i: usize) -> Vec<(usize, u64, bool)> {
        let p = &self.pieces[i];
        let mut seen: Vec<(usize, u64, u64, bool)> = Vec::new();
        p.to.iter()
            .copied()
            .filter(|t| self.left.takes(*t))
            .filter(|&(f, _, leaves)| {
                if !self.uniform {
                    return true;
                }
                let d = self.left.drive_of[f];
                let shared = p.to.iter().filter(|t| self.left.drive_of[t.0] == d).count() > 1;
                let kind = (if shared { d } else { usize::MAX }, self.left.drive[d], self.left.folder[f], leaves);
                !seen.contains(&kind) && {
                    seen.push(kind);
                    true
                }
            })
            .collect()
    }

    fn gain(&self, i: usize, leaves: bool) -> Two {
        let p = &self.pieces[i];
        (if leaves { p.size } else { 0 }, if p.own { p.size } else { 0 })
    }

    fn done(&self, got: Two) -> bool {
        got.0 >= self.need.0 && got.1 >= self.need.1
    }

    fn missing(&self, got: Two) -> u64 {
        self.need.0.saturating_sub(got.0).max(self.need.1.saturating_sub(got.1))
    }

    /// Sets of at most `files` more pieces, sizes falling, with at most `cap` bytes; ends at `low`.
    fn few(&mut self, i: usize, sum: u64, got: Two, files: usize, cap: u64, low: u64) {
        self.steps += 1;
        if self.steps > self.limit || self.best.as_ref().is_some_and(|b| b.0 <= low) {
            return;
        }
        if self.done(got) {
            if self.best.as_ref().is_none_or(|b| sum < b.0) {
                self.best = Some((sum, self.now.len(), self.now.clone()));
            }
            return;
        }
        if files == 0 {
            return;
        }
        let top = self.best.as_ref().map_or(cap, |b| b.0 - 1);
        let mut j = i + self.pieces[i..].partition_point(|p| sum + p.size > top);
        let mut last = None;
        while j < self.pieces.len() {
            let size = self.pieces[j].size;
            if size * (files as u64) < self.missing(got) {
                return;
            }
            if last.is_none_or(|l: usize| !self.pieces[l].same_as(&self.pieces[j])) {
                last = Some(j);
                for t in self.receivers(j) {
                    let g = self.gain(j, t.2);
                    if g == (0, 0) {
                        continue;
                    }
                    self.left.put(t);
                    self.now.push((j, t.0));
                    self.few(j + 1, sum + size, (got.0 + g.0, got.1 + g.1), files - 1, cap, low);
                    self.now.pop();
                    self.left.back(t);
                }
            }
            j += 1;
        }
    }

    /// The fewest bytes that can be placed at all, then the fewest files.
    fn least(&mut self, i: usize, sum: u64, got: Two, low: u64) {
        self.steps += 1;
        if self.steps > self.limit {
            return;
        }
        let n = self.now.len();
        if self.done(got) {
            if self.best.as_ref().is_none_or(|b| (sum, n) < (b.0, b.1)) {
                self.best = Some((sum, n, self.now.clone()));
            }
            return;
        }
        let rest = self.after[i];
        if i == self.pieces.len() || got.0 + rest.0 < self.need.0 || got.1 + rest.1 < self.need.1 {
            return;
        }
        let size = self.pieces[i].size;
        if let Some(b) = &self.best {
            let missing = self.missing(got);
            // At least this many more, as the next is the largest one left.
            if ((sum + missing).max(low), n + missing.div_ceil(size) as usize) >= (b.0, b.1) {
                return;
            }
        }
        if self.best.as_ref().is_none_or(|b| sum + size <= b.0) {
            let mut to = self.receivers(i);
            to.sort_by_key(|t| self.left.drive[self.left.drive_of[t.0]].min(self.left.folder[t.0]));
            for t in to {
                let g = self.gain(i, t.2);
                if g == (0, 0) {
                    continue;
                }
                self.left.put(t);
                self.now.push((i, t.0));
                self.least(i + 1, sum + size, (got.0 + g.0, got.1 + g.1), low);
                self.now.pop();
                self.left.back(t);
            }
        }
        let mut j = i + 1;
        while j < self.pieces.len() && self.pieces[j].same_as(&self.pieces[i]) {
            j += 1;
        }
        self.least(j, sum, got, low);
    }
}

/// The smallest sum of some of `sizes` that is at least `need`, as if there were room for all.
fn smallest_sum(sizes: &[u64], need: u64) -> Option<u64> {
    if need == 0 {
        return Some(0);
    }
    if sizes.iter().sum::<u64>() < need {
        return None;
    }
    let top = (need + sizes.iter().max()?) as usize;
    let mut bits = vec![0u64; top / 64 + 1];
    bits[0] = 1;
    for &s in sizes {
        let (w, r) = ((s / 64) as usize, (s % 64) as u32);
        for i in (w..bits.len()).rev() {
            let mut v = bits[i - w] << r;
            if r > 0 && i > w {
                v |= bits[i - w - 1] >> (64 - r);
            }
            bits[i] |= v;
        }
    }
    (need as usize..=top).find(|&i| bits[i / 64] >> (i % 64) & 1 == 1).map(|i| i as u64)
}

/// The pieces that help the folder `into`, largest first.
fn pieces<'a>(need: Two, into: usize, units: &'a [Unit], books: &Books, left: &Left) -> Vec<Piece<'a>> {
    let drive = books.folders[into].drive;
    let mut v: Vec<Piece> = units
        .iter()
        .filter(|u| books.folders[u.from].drive == drive)
        .map(|u| {
            let own = u.from == into;
            let to = u.to.iter().filter(|t| **t != into && **t != u.from).map(|&t| {
                let d = books.folders[t].drive;
                (t, u.takes(books.drives[d].cluster).div_ceil(MIB), d != drive)
            });
            let to = to.filter(|t| left.takes(*t) && (need.0 > 0 && t.2 || need.1 > 0 && own)).collect();
            Piece { unit: u, size: u.bytes / MIB, own, to }
        })
        .filter(|p| p.size > 0 && !p.to.is_empty())
        .collect();
    v.sort_by(|a, b| b.size.cmp(&a.size).then(a.own.cmp(&b.own)).then_with(|| a.to.cmp(&b.to)).then(a.unit.weight.cmp(&b.unit.weight)));
    v
}

/// Moves for one folder, without the detour over a third drive.
fn into_one(need: Two, into: usize, units: &[Unit], books: &Books, slack: u64, steps: u32) -> Option<Plan> {
    let left = Left::new(books);
    let v = pieces(need, into, units, books, &left);
    let off: Vec<u64> = v.iter().filter(|p| p.to.iter().any(|t| t.2)).map(|p| p.size).collect();
    let own: Vec<u64> = v.iter().filter(|p| p.own).map(|p| p.size).collect();
    let low = smallest_sum(&off, need.0)?.max(smallest_sum(&own, need.1)?);
    let cap = low + slack.max(low / 20);
    let mut s = Search::new(&v, left.clone(), need, steps as u64);
    for files in 1..=v.len() {
        s.few(0, 0, (0, 0), files, cap, low);
        if s.best.is_some() || s.steps > s.limit {
            break;
        }
    }
    let mut proven = s.steps <= s.limit;
    if s.best.is_none() {
        s = Search::new(&v, left, need, steps as u64);
        s.least(0, 0, (0, 0), low);
        proven &= s.steps <= s.limit;
    }
    let (_, _, choice) = s.best?;
    let mut moves: Vec<Move> = choice.iter().map(|&(i, to)| Move { id: v[i].unit.id.clone(), from: v[i].unit.from, to, bytes: v[i].unit.bytes }).collect();
    moves.sort_by_key(|m| Reverse(m.bytes));
    Some(Plan { into, bytes: moves.iter().map(|m| m.bytes).sum(), moves, smallest: proven })
}

/// What `need` bytes more lack in `folder`, MiB rounded up.
fn lack(need: u64, folder: usize, books: &Books) -> Two {
    let (d, f) = books.missing(folder, need);
    (d.div_ceil(MIB), f.div_ceil(MIB))
}

/// Something in a receiver first goes on to a third drive.
fn over_a_third(need: Two, into: usize, units: &[Unit], books: &Books, slack: u64, steps: u32) -> Option<Plan> {
    const TRIES: usize = 64;
    let drive = |f: usize| books.folders[f].drive;
    let mut first: Vec<(&Unit, usize)> = units
        .iter()
        .filter(|u| drive(u.from) != drive(into) && u.bytes > 0)
        .flat_map(|u| u.to.iter().map(move |t| (u, *t)))
        .filter(|(u, t)| drive(*t) != drive(into) && drive(*t) != drive(u.from) && books.fits(*t, u.takes(books.drives[drive(*t)].cluster)))
        .collect();
    first.sort_by_key(|(u, _)| (u.bytes, u.weight));
    let n = first.len();
    let picked = (0..n.min(TRIES)).map(|i| if n <= TRIES { i } else { i * (n - 1) / (TRIES - 1) });
    let mut best: Option<Plan> = None;
    for (u, t) in picked.map(|i| first[i]) {
        if best.as_ref().is_some_and(|b| u.bytes >= b.bytes) {
            break;
        }
        let mut after = books.clone();
        after.moved(u.from, t, u.bytes);
        after.promise(t, u.extra);
        let others: Vec<Unit> = units.iter().filter(|o| o.id != u.id).cloned().collect();
        let Some(mut p) = into_one(need, into, &others, &after, slack, steps / TRIES as u32) else { continue };
        p.bytes += u.bytes;
        if best.as_ref().is_none_or(|b| (p.bytes, p.moves.len() + 1) < (b.bytes, b.moves.len())) {
            p.moves.insert(0, Move { id: u.id.clone(), from: u.from, to: t, bytes: u.bytes });
            p.smallest = false;
            best = Some(p);
        }
    }
    best
}

fn search(need: u64, into: &[Candidate], units: &[Unit], books: &Books, slack: u64, steps: u32) -> Option<Plan> {
    let mut best: Option<Plan> = None;
    for detour in [false, true] {
        for c in choose::order(into) {
            let lack = lack(need, c.folder, books);
            if lack == (0, 0) {
                return Some(Plan { into: c.folder, moves: Vec::new(), bytes: 0, smallest: true });
            }
            let p = if detour { over_a_third(lack, c.folder, units, books, slack, steps) } else { into_one(lack, c.folder, units, books, slack, steps) };
            if let Some(p) = p.filter(|p| best.as_ref().is_none_or(|b| p.bytes < b.bytes)) {
                best = Some(p);
            }
        }
        if best.is_some() {
            break;
        }
    }
    best
}

/// The plan that makes room for `need` bytes in one of `into` (all of which may hold the file).
/// `steps`: see [`STEPS`]; a plan found by then is used even if it is not proven the smallest.
pub fn make_room(need: u64, into: &[Candidate], units: &[Unit], books: &Books, steps: u32) -> Option<Plan> {
    search(need, into, units, books, SLACK, steps)
}

/// The folder in which the most room can be made, and how much that is with what is free there.
/// Counted by filling the receivers with the largest first: at least this much is possible.
pub fn most_room(into: &[Candidate], units: &[Unit], books: &Books) -> Option<(usize, u64)> {
    let mut best: Option<(usize, u64)> = None;
    for c in choose::order(into) {
        let Some(room) = books.room(c.folder) else { return Some((c.folder, u64::MAX)) };
        let need = (u64::MAX / 4, if books.folders[c.folder].at_most.is_some() { u64::MAX / 4 } else { 0 });
        let mut left = Left::new(books);
        let (mut drive, mut own) = (0, 0);
        for p in pieces(need, c.folder, units, books, &left) {
            let Some(t) = p.to.iter().copied().filter(|t| left.takes(*t)).max_by_key(|t| (t.2, Reverse(left.drive[left.drive_of[t.0]]))) else { continue };
            left.put(t);
            drive += if t.2 { p.unit.bytes } else { 0 };
            own += if p.own { p.unit.bytes } else { 0 };
        }
        let (f, d) = (&books.folders[c.folder], &books.drives[books.folders[c.folder].drive]);
        let on_drive = d.free.map_or(u64::MAX, |v| v.saturating_add(drive).saturating_sub(d.keep).saturating_sub(d.promised));
        let in_folder = f.at_most.map_or(u64::MAX, |m| m.saturating_add(own).saturating_sub(f.used).saturating_sub(f.promised));
        let sum = on_drive.min(in_folder).max(room);
        if best.is_none_or(|b| sum > b.1) {
            best = Some((c.folder, sum));
        }
    }
    best
}

/// A yes to `agreed` is a yes to `now`: only downloads named there, only folders named there.
pub fn still_covers(agreed: &Plan, now: &Plan) -> bool {
    now.moves.iter().all(|m| agreed.moves.iter().any(|a| a.id == m.id) && agreed.moves.iter().any(|a| a.to == m.to))
}

pub const FIRST_SPEED: f64 = 100_000_000.0;
pub const FIRST_SPEED_REMOTE: f64 = 40_000_000.0;

/// Seconds for copying and comparing. `drive_of`: the drive of a folder, and whether it is remote.
pub fn seconds(moves: &[Move], drive_of: &dyn Fn(usize) -> (String, bool), speeds: &BTreeMap<String, Speed>) -> u64 {
    let speed = |f: usize| {
        let (id, remote) = drive_of(f);
        let first = if remote { FIRST_SPEED_REMOTE } else { FIRST_SPEED };
        let s = speeds.get(&id).copied().unwrap_or_default();
        let or = |v: f64| if v.is_finite() && v > 1.0 { v } else { first };
        (id, or(s.read), or(s.write))
    };
    let all: f64 = moves
        .iter()
        .map(|m| {
            let ((a, read, _), (b, back, write)) = (speed(m.from), speed(m.to));
            if a == b { 1.0 } else { m.bytes as f64 / read.min(write) + m.bytes as f64 / read.min(back) }
        })
        .sum();
    all.round() as u64
}

#[cfg(test)]
mod tests {
    use super::super::space::{DriveRoom, FolderRoom};
    use super::*;

    struct Dice(u64);
    impl Dice {
        fn roll(&mut self, n: u64) -> u64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            self.0 % n
        }
    }

    fn cand(folder: usize) -> Candidate {
        Candidate { folder, rank: 0, near: 0, max_file: None }
    }
    fn unit(id: &str, mib: u64, from: usize, to: &[usize]) -> Unit {
        Unit { id: id.into(), bytes: mib * MIB, extra: 0, files: 1, from, to: to.to_vec(), weight: 0 }
    }
    /// Folder i on drive `of[i]`, free MiB per drive.
    fn books(free: &[u64], of: &[usize]) -> Books {
        Books {
            drives: free.iter().map(|f| DriveRoom { free: Some(f * MIB), ..Default::default() }).collect(),
            folders: of.iter().map(|&drive| FolderRoom { drive, ..Default::default() }).collect(),
        }
    }

    #[test]
    fn small_files_beside_it_free_nothing_but_take_room() {
        let units = [Unit { extra: 8 * MIB, ..unit("a", 10, 0, &[1]) }];
        let plan = |need: u64, there: u64| make_room(need * MIB, &[cand(0)], &units, &books(&[0, there], &[0, 1]), STEPS).map(|p| p.moves.len());
        assert_eq!((plan(10, 18), plan(11, 18), plan(10, 17)), (Some(1), None, None));
    }

    /// The rule of the spec by trying every choice: (bytes, files) in MiB.
    fn by_hand(need: Two, into: usize, units: &[Unit], b: &Books, slack: u64) -> Option<(u64, usize)> {
        let drive = b.folders[into].drive;
        let room = |f: usize| b.folders[f].at_most.map_or(u64::MAX, |m| m.saturating_sub(b.folders[f].used + b.folders[f].promised));
        let free = |d: usize| b.drives[d].free.unwrap().saturating_sub(b.drives[d].keep + b.drives[d].promised);
        // The useful moves of each unit on its own.
        let useful: Vec<Vec<usize>> = units
            .iter()
            .map(|u| {
                let ok = |t: &&usize| {
                    let d = b.folders[**t].drive;
                    let (off, own) = (d != drive, u.from == into);
                    **t != into && **t != u.from && (need.0 > 0 && off || need.1 > 0 && own) && room(**t) >= u.bytes && (!off || free(d) >= u.bytes)
                };
                if b.folders[u.from].drive == drive { u.to.iter().filter(ok).copied().collect() } else { vec![] }
            })
            .collect();
        let least = |need: u64, pick: &dyn Fn(usize) -> bool| -> Option<u64> {
            let v: Vec<u64> = (0..units.len()).filter(|i| !useful[*i].is_empty() && pick(*i)).map(|i| units[i].bytes / MIB).collect();
            (0..1u32 << v.len()).map(|m| (0..v.len()).filter(|i| m >> i & 1 == 1).map(|i| v[i]).sum::<u64>()).filter(|s| *s >= need).min()
        };
        let low = least(need.0, &|i| useful[i].iter().any(|t| b.folders[*t].drive != drive))?.max(least(need.1, &|i| units[i].from == into)?);
        let mut all = Vec::new();
        let ways: usize = useful.iter().map(|u| u.len() + 1).product();
        for mut w in 0..ways {
            let (mut sum, mut n, mut got) = (0, 0, (0, 0));
            let mut drives = vec![0; b.drives.len()];
            let mut folders = vec![0; b.folders.len()];
            for (u, to) in units.iter().zip(&useful) {
                let k = w % (to.len() + 1);
                w /= to.len() + 1;
                if k == 0 {
                    continue;
                }
                let t = to[k - 1];
                let off = b.folders[t].drive != drive;
                sum += u.bytes / MIB;
                n += 1;
                folders[t] += u.bytes;
                got.1 += if u.from == into { u.bytes / MIB } else { 0 };
                if off {
                    drives[b.folders[t].drive] += u.bytes;
                    got.0 += u.bytes / MIB;
                }
            }
            if got.0 >= need.0 && got.1 >= need.1 && (0..drives.len()).all(|d| drives[d] == 0 || drives[d] <= free(d)) && (0..folders.len()).all(|f| folders[f] == 0 || folders[f] <= room(f)) {
                all.push((n, sum));
            }
        }
        let cap = low + slack.max(low / 20);
        let near = all.iter().filter(|a| a.1 <= cap).min().map(|a| (a.1, a.0));
        near.or_else(|| all.iter().map(|a| (a.1, a.0)).min())
    }

    /// A plan keeps every limit and gives what is missing.
    fn check(p: &Plan, need: Two, units: &[Unit], b: &Books) {
        let mut b2 = b.clone();
        let (mut off, mut own) = (0, 0);
        for m in &p.moves {
            let u = units.iter().find(|u| u.id == m.id).unwrap();
            assert!(u.from == m.from && u.to.contains(&m.to) && b2.takes(m.from, m.to, m.bytes), "{p:?}");
            b2.moved(m.from, m.to, m.bytes);
            if b.folders[m.from].drive == b.folders[p.into].drive {
                off += if b.folders[m.to].drive != b.folders[p.into].drive { m.bytes / MIB } else { 0 };
                own += if m.from == p.into { m.bytes / MIB } else { 0 };
            }
        }
        assert!(off >= need.0 && own >= need.1, "{p:?}");
        let mut ids: Vec<&str> = p.moves.iter().map(|m| m.id.as_str()).collect();
        ids.sort();
        ids.dedup();
        assert_eq!(ids.len(), p.moves.len());
        assert_eq!(p.bytes, p.moves.iter().map(|m| m.bytes).sum::<u64>());
    }

    #[test]
    fn the_same_as_trying_everything() {
        let mut r = Dice(88172645463325252);
        let (mut some, mut both, mut own, mut shared) = (0, 0, 0, 0);
        for case in 0..6000 {
            // Folder 0 is short; the others are on its drive or on up to three more, some of them shared.
            let folders = 2 + r.roll(3) as usize;
            let of: Vec<usize> = (0..folders).map(|i| if i == 0 { 0 } else { r.roll(4) as usize }).collect();
            let mut b = books(&[r.roll(10), r.roll(50), r.roll(50), r.roll(50)], &of);
            for folder in &mut b.folders[1..folders] {
                if r.roll(4) == 0 {
                    folder.at_most = Some(r.roll(40) * MIB);
                }
            }
            let units: Vec<Unit> = (0..1 + r.roll(6))
                .map(|i| {
                    let all = r.roll(2) == 0;
                    let from = if r.roll(3) == 0 { r.roll(folders as u64) as usize } else { 0 };
                    let to: Vec<usize> = (0..folders).filter(|t| *t != from && (all || r.roll(3) > 0)).collect();
                    unit(&format!("u{i}"), 1 + r.roll(30), from, &to)
                })
                .collect();
            let need = match r.roll(4) {
                0 => (0, 1 + r.roll(60)),
                1 => (1 + r.roll(60), 1 + r.roll(60)),
                _ => (1 + r.roll(70), 0),
            };
            let got = into_one(need, 0, &units, &b, 3, u32::MAX);
            if let Some(p) = &got {
                check(p, need, &units, &b);
                assert!(p.smallest);
                some += 1;
                both += (need.0 > 0 && need.1 > 0) as u32;
                own += (need.0 == 0) as u32;
                shared += (1..folders).any(|f| of[f] > 0 && (1..f).any(|g| of[g] == of[f])) as u32;
            }
            assert_eq!(got.map(|p| (p.bytes / MIB, p.moves.len())), by_hand(need, 0, &units, &b, 3), "case {case}: {need:?} {units:?} {b:?}");
        }
        assert!(some > 1400 && both > 50 && own > 200 && shared > 300, "{some} {both} {own} {shared}");
    }

    const GB: f64 = 1e9 / (1 << 20) as f64;
    fn films(gb: &[f64], from: usize, to: &[usize]) -> Vec<Unit> {
        gb.iter().enumerate().map(|(i, g)| unit(&format!("{from}:{g}:{i}"), (g * GB).ceil() as u64, from, to)).collect()
    }

    #[test]
    fn the_60_gb_film() {
        let gb = |g: f64| (g * GB) as u64;
        let b = books(&[gb(30.0), gb(19.4), gb(24.4)], &[0, 1, 2]);
        let mut u = films(&[41.0, 22.0, 14.0, 12.0, 8.0], 0, &[1, 2]);
        u.extend(films(&[48.0, 6.0], 2, &[0, 1]));
        let need = gb(60.5) * MIB;
        let p = make_room(need, &[cand(0)], &u, &b, STEPS).unwrap();
        assert_eq!(p.moves.iter().map(|m| (m.id.as_str(), m.to)).collect::<Vec<_>>(), [("0:22:1", 2), ("0:12:3", 1)]);
        assert!(p.smallest);
        // Into the third folder it is impossible, and all together still choose the first.
        assert_eq!(make_room(need, &[cand(2)], &u[5..], &b, STEPS), None);
        assert_eq!(make_room(need, &[cand(2), cand(0)], &u, &b, STEPS).unwrap().into, 0);
        let (f, most) = most_room(&[cand(2)], &u, &b).unwrap();
        assert_eq!((f, most / MIB / 1000), (2, 28));
        // Enough room already.
        assert_eq!(make_room(MIB, &[cand(0)], &u, &b, STEPS).unwrap().moves, []);
    }

    #[test]
    fn two_folders_on_one_drive() {
        // The folders 0 and 1 share a drive: what leaves for the other one helps nothing.
        let b = books(&[0, 100], &[0, 0, 1]);
        let u = [unit("a", 10, 0, &[1, 2]), unit("b", 12, 1, &[0, 2])];
        let p = make_room(12 * MIB, &[cand(0)], &u, &b, STEPS).unwrap();
        assert_eq!(p.moves, [Move { id: "b".into(), from: 1, to: 2, bytes: 12 * MIB }]);
        assert_eq!(make_room(12 * MIB, &[cand(0)], &[unit("a", 20, 0, &[1])], &b, STEPS), None);
        // Two receivers on one drive do not each have its room.
        let b = books(&[0, 15], &[0, 1, 1]);
        let u = [unit("a", 10, 0, &[1, 2]), unit("b", 10, 0, &[1, 2])];
        assert_eq!(make_room(20 * MIB, &[cand(0)], &u, &b, STEPS), None);
        // "Use at most" is reached: its neighbour on the same drive takes it, the drive may be full.
        let mut b = books(&[30, 0], &[0, 0, 1]);
        b.folders[0].at_most = Some(20 * MIB);
        b.folders[0].used = 20 * MIB;
        let u = [unit("a", 15, 0, &[1, 2]), unit("b", 15, 1, &[2])];
        let p = make_room(10 * MIB, &[cand(0)], &u, &b, STEPS).unwrap();
        assert_eq!((p.moves[0].id.as_str(), p.moves[0].to, p.moves.len()), ("a", 1, 1));
    }

    #[test]
    fn promised_space_is_not_given_twice() {
        let mut b = books(&[0, 100, 20], &[0, 1, 2]);
        b.promise(1, 95 * MIB);
        let u = [unit("a", 10, 0, &[1, 2])];
        assert_eq!(make_room(10 * MIB, &[cand(0)], &u, &b, STEPS).unwrap().moves[0].to, 2);
        b.promise(2, 15 * MIB);
        assert_eq!(make_room(10 * MIB, &[cand(0)], &u, &b, STEPS), None);
        // What is promised in the goal is missing too.
        let mut b = books(&[30, 100], &[0, 1]);
        b.promise(0, 25 * MIB);
        let u = [unit("a", 5, 0, &[1]), unit("b", 9, 0, &[1])];
        assert_eq!(make_room(10 * MIB, &[cand(0)], &u, &b, STEPS).unwrap().bytes, 5 * MIB);
        assert_eq!(make_room(12 * MIB, &[cand(0)], &u, &b, STEPS).unwrap().bytes, 9 * MIB);
    }

    #[test]
    fn over_a_third_drive() {
        // The film fits only on drive 1, where a smaller one must go on to drive 2 first.
        let b = books(&[0, 20, 15], &[0, 1, 2]);
        let u = [unit("film", 30, 0, &[1]), unit("small", 12, 1, &[2]), unit("tiny", 3, 1, &[2])];
        let p = make_room(25 * MIB, &[cand(0)], &u, &b, STEPS).unwrap();
        assert_eq!(p.moves.iter().map(|m| (m.id.as_str(), m.to)).collect::<Vec<_>>(), [("small", 2), ("film", 1)]);
        assert_eq!(p.bytes, 42 * MIB);
        check(&p, (25, 0), &u, &b);
        // Folders that do not take it are no way out.
        let u = [unit("film", 30, 0, &[1]), unit("small", 12, 1, &[])];
        assert_eq!(make_room(25 * MIB, &[cand(0)], &u, &b, STEPS), None);
    }

    #[test]
    fn many_downloads_end_in_time() {
        let mut r = Dice(7);
        let b = books(&[0, 60_000, 60_000, 60_000], &[0, 1, 2, 3]);
        let u: Vec<Unit> = (0..3000).map(|i| unit(&format!("{i}"), 700 + r.roll(1800), 0, &[1, 2, 3])).collect();
        let start = std::time::Instant::now();
        for need in [5_000, 30_000, 100_000, 170_000] {
            let p = make_room(need * MIB, &[cand(0)], &u, &b, STEPS).unwrap();
            check(&p, (need, 0), &u, &b);
            assert!(p.bytes / MIB <= need + need / 10);
        }
        // The budget is spent after a few steps: still a plan.
        let p = into_one((100_000, 0), 0, &u, &b, 1900, 400).unwrap();
        check(&p, (100_000, 0), &u, &b);
        assert!(start.elapsed().as_secs() < 60, "{:?}", start.elapsed());
    }

    #[test]
    fn a_yes_covers_a_part_of_it() {
        let m = |id: &str, to| Move { id: id.into(), from: 0, to, bytes: 1 };
        let p = |moves| Plan { into: 0, moves, bytes: 0, smallest: true };
        let yes = p(vec![m("a", 1), m("b", 2)]);
        assert!(still_covers(&yes, &p(vec![m("b", 2)])) && still_covers(&yes, &p(vec![m("b", 1)])) && still_covers(&yes, &p(vec![])));
        assert!(!still_covers(&yes, &p(vec![m("c", 1)])) && !still_covers(&yes, &p(vec![m("a", 3)])));
    }

    #[test]
    fn the_time() {
        let m = [Move { id: "a".into(), from: 0, to: 1, bytes: 34_000_000_000 }, Move { id: "b".into(), from: 0, to: 2, bytes: 1 << 40 }];
        let of = |f: usize| (["e", "f", "e"][f].to_owned(), f == 1);
        assert_eq!(seconds(&m, &of, &BTreeMap::new()), 1701);
        let speeds = [("e".to_owned(), Speed { read: 200e6, write: 100e6 }), ("f".to_owned(), Speed { read: 100e6, write: 50e6 })].into();
        assert_eq!(seconds(&m, &of, &speeds), 680 + 340 + 1);
    }
}
