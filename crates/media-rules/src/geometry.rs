//! Where the small window of the mini player goes and how large it is: plain numbers in physical
//! pixels of the desktop, so that every rule can be tested without a window.

use serde::{Deserialize, Serialize};

/// The size it opens with, and the smallest one, in logical pixels.
const FIRST_WIDTH: f64 = 400.0;
const MIN_WIDTH: f64 = 240.0;
/// How near a corner of the work area it jumps there, and how far from the edges it then stands.
const SNAP: f64 = 48.0;
const MARGIN: f64 = 16.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

impl Rect {
    pub fn right(&self) -> i32 {
        self.x + self.w
    }

    pub fn bottom(&self) -> i32 {
        self.y + self.h
    }

    /// The part of `other` that lies in this one, in square pixels.
    fn shared(&self, other: &Rect) -> i64 {
        let w = (self.right().min(other.right()) - self.x.max(other.x)).max(0) as i64;
        let h = (self.bottom().min(other.bottom()) - self.y.max(other.y)).max(0) as i64;
        w * h
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct Pt {
    pub x: i32,
    pub y: i32,
}

/// A display: its name, the part of it the taskbar leaves free, and its scaling.
#[derive(Clone, Debug, PartialEq)]
pub struct Screen {
    pub name: String,
    pub work: Rect,
    pub scale: f64,
    /// The one the main window is on: where the small window goes when its own display is gone.
    pub main: bool,
}

/// The narrowest and the widest it may be on a display.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Limits {
    pub min_w: i32,
    pub max_w: i32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Corner {
    TopLeft,
    TopRight,
    BottomLeft,
    BottomRight,
}

impl Corner {
    pub const ALL: [Corner; 4] = [Corner::TopLeft, Corner::TopRight, Corner::BottomLeft, Corner::BottomRight];

    fn left(self) -> bool {
        matches!(self, Corner::TopLeft | Corner::BottomLeft)
    }

    fn top(self) -> bool {
        matches!(self, Corner::TopLeft | Corner::TopRight)
    }

    fn opposite(self) -> Corner {
        match self {
            Corner::TopLeft => Corner::BottomRight,
            Corner::TopRight => Corner::BottomLeft,
            Corner::BottomLeft => Corner::TopRight,
            Corner::BottomRight => Corner::TopLeft,
        }
    }
}

/// What is remembered of it: the place in physical pixels of the desktop, the width in logical ones
/// (so that it looks as large on a display with other scaling).
#[derive(Clone, Debug, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Saved {
    pub x: i32,
    pub y: i32,
    pub w: f64,
    pub display: String,
}

/// A picture's shape as the window can take it: a missing or senseless one is 16:9.
fn shape(aspect: f64) -> f64 {
    if aspect.is_finite() && aspect > 0.0 { aspect.clamp(0.4, 4.0) } else { 16.0 / 9.0 }
}

fn px(logical: f64, scale: f64) -> i32 {
    (logical * if scale > 0.0 { scale } else { 1.0 }).round() as i32
}

fn height(w: i32, aspect: f64) -> i32 {
    (w as f64 / shape(aspect)).round() as i32
}

/// At least 240 logical pixels wide, at most half of the work area in both directions.
pub fn limits(work: Rect, aspect: f64, scale: f64) -> Limits {
    let min_w = px(MIN_WIDTH, scale);
    let max_w = (work.w as f64 / 2.0).min(work.h as f64 / 2.0 * shape(aspect)).floor() as i32;
    Limits { min_w, max_w: max_w.max(min_w) }
}

/// The place with `corner` in that corner of the work area.
fn cornered(w: i32, h: i32, corner: Corner, work: Rect, scale: f64) -> Rect {
    let m = px(MARGIN, scale);
    Rect {
        x: if corner.left() { work.x + m } else { work.right() - m - w },
        y: if corner.top() { work.y + m } else { work.bottom() - m - h },
        w,
        h,
    }
}

/// Moved so that all of it is on the work area (its top left corner, when it is larger).
fn pulled_in(r: Rect, work: Rect) -> Rect {
    Rect { x: r.x.min(work.right() - r.w).max(work.x), y: r.y.min(work.bottom() - r.h).max(work.y), ..r }
}

/// The first time: the bottom right corner.
pub fn first_place(work: Rect, aspect: f64, scale: f64) -> Rect {
    let l = limits(work, aspect, scale);
    let w = px(FIRST_WIDTH, scale).clamp(l.min_w, l.max_w);
    cornered(w, height(w, aspect), Corner::BottomRight, work, scale)
}

/// Where it stood last time, if that display is still there; its first place on the main window's
/// display if not, with the remembered width.
pub fn restore(saved: &Saved, screens: &[Screen], aspect: f64) -> Rect {
    let own = screens.iter().find(|s| s.name == saved.display);
    let Some(screen) = own.or_else(|| screens.iter().find(|s| s.main)).or(screens.first()) else {
        return first_place(Rect { x: 0, y: 0, w: 1280, h: 720 }, aspect, 1.0);
    };
    let first = first_place(screen.work, aspect, screen.scale);
    if !(saved.w.is_finite() && saved.w > 0.0) {
        return first;
    }
    let l = limits(screen.work, aspect, screen.scale);
    let w = px(saved.w, screen.scale).clamp(l.min_w, l.max_w);
    let h = height(w, aspect);
    if own.is_none() {
        return cornered(w, h, Corner::BottomRight, screen.work, screen.scale);
    }
    released(Rect { x: saved.x, y: saved.y, w, h }, screen.work, screen.scale)
}

/// The window follows the pointer; both points are places on the desktop.
pub fn dragged(start: Rect, from: Pt, to: Pt) -> Rect {
    Rect { x: start.x + to.x - from.x, y: start.y + to.y - from.y, ..start }
}

/// `corner` goes to `to`, the opposite one stays, and so does the picture's shape.
pub fn resized(start: Rect, corner: Corner, to: Pt, aspect: f64, limits: Limits) -> Rect {
    let dx = if corner.left() { start.right() - to.x } else { to.x - start.x };
    let dy = if corner.top() { start.bottom() - to.y } else { to.y - start.y };
    let w = (dx as f64).max(dy as f64 * shape(aspect)).round() as i32;
    anchored(start, corner.opposite(), w.clamp(limits.min_w, limits.max_w), aspect)
}

/// A new width with `fixed` left where it is.
fn anchored(r: Rect, fixed: Corner, w: i32, aspect: f64) -> Rect {
    let h = height(w, aspect);
    Rect {
        x: if fixed.left() { r.x } else { r.right() - w },
        y: if fixed.top() { r.y } else { r.bottom() - h },
        w,
        h,
    }
}

/// The corner of the work area `r` stands in, as [`released`] puts it there.
fn standing_in(r: Rect, work: Rect, scale: f64) -> Option<Corner> {
    Corner::ALL.into_iter().find(|c| {
        let at = cornered(r.w, r.h, *c, work, scale);
        (at.x - r.x).abs() <= 1 && (at.y - r.y).abs() <= 1
    })
}

/// Another width (wheel, keys, pinch) or another shape (the next video): a window in a corner stays
/// in it, one that stands free keeps its middle for a new width and its top left for a new shape.
pub fn sized(r: Rect, w: i32, aspect: f64, work: Rect, scale: f64) -> Rect {
    let l = limits(work, aspect, scale);
    let w = w.clamp(l.min_w, l.max_w);
    let h = height(w, aspect);
    if let Some(c) = standing_in(r, work, scale) {
        return cornered(w, h, c, work, scale);
    }
    let free = if w == r.w { Rect { h, ..r } } else { Rect { x: r.x + (r.w - w) / 2, y: r.y + (r.h - h) / 2, w, h } };
    pulled_in(free, work)
}

/// Let go: fully on the display, and in a corner of the work area if one is near.
pub fn released(r: Rect, work: Rect, scale: f64) -> Rect {
    let r = pulled_in(r, work);
    let near = px(SNAP, scale);
    let gap = |c: Corner| {
        let x = if c.left() { r.x - work.x } else { work.right() - r.right() };
        let y = if c.top() { r.y - work.y } else { work.bottom() - r.bottom() };
        x.abs().max(y.abs())
    };
    match Corner::ALL.into_iter().min_by_key(|c| gap(*c)) {
        Some(c) if gap(c) <= near => cornered(r.w, r.h, c, work, scale),
        _ => r,
    }
}

/// The display a window is on: the one with the largest part of it, else the main window's.
pub fn screen_of<'a>(r: &Rect, screens: &'a [Screen]) -> Option<&'a Screen> {
    screens
        .iter()
        .filter(|s| s.work.shared(r) > 0)
        .max_by_key(|s| s.work.shared(r))
        .or_else(|| screens.iter().find(|s| s.main))
        .or(screens.first())
}

#[cfg(test)]
mod tests {
    use super::*;

    const WIDE: f64 = 16.0 / 9.0;

    fn work() -> Rect {
        Rect { x: 0, y: 0, w: 1920, h: 1040 }
    }

    /// A second display to the left and above, with its own scaling.
    fn left() -> Rect {
        Rect { x: -2560, y: -400, w: 2560, h: 1400 }
    }

    fn screens() -> Vec<Screen> {
        vec![
            Screen { name: "one".into(), work: work(), scale: 1.0, main: true },
            Screen { name: "two".into(), work: left(), scale: 1.5, main: false },
        ]
    }

    #[test]
    fn it_opens_at_the_bottom_right() {
        assert_eq!(first_place(work(), WIDE, 1.0), Rect { x: 1504, y: 799, w: 400, h: 225 });
        for scale in [1.0, 1.25, 1.5, 1.75, 2.0] {
            let r = first_place(left(), WIDE, scale);
            assert_eq!(r.w, (400.0 * scale) as i32);
            assert_eq!(r.right(), left().right() - (16.0 * scale) as i32);
            assert_eq!(r.bottom(), left().bottom() - (16.0 * scale) as i32);
        }
    }

    #[test]
    fn the_limits_follow_the_work_area_and_the_shape() {
        assert_eq!(limits(work(), WIDE, 1.0), Limits { min_w: 240, max_w: 924 });
        assert_eq!(limits(work(), 2.4, 1.0), Limits { min_w: 240, max_w: 960 });
        assert_eq!(limits(work(), WIDE, 2.0).min_w, 480);
        // An upright video: its height is what the half is about.
        let l = limits(work(), 9.0 / 16.0, 1.0);
        assert_eq!(l, Limits { min_w: 240, max_w: 292 });
        assert!(first_place(work(), 9.0 / 16.0, 1.0).h <= 520);
        // A display so small that both cannot be had: the smallest size wins, never a crash.
        let l = limits(Rect { x: 0, y: 0, w: 300, h: 200 }, WIDE, 1.0);
        assert_eq!(l, Limits { min_w: 240, max_w: 240 });
        for bad in [0.0, -1.0, f64::NAN, f64::INFINITY] {
            assert_eq!(first_place(work(), bad, 1.0), first_place(work(), WIDE, 1.0));
        }
    }

    #[test]
    fn it_snaps_in_every_corner_on_every_scaling() {
        for area in [work(), left()] {
            for scale in [1.0, 1.25, 1.5, 2.0] {
                let (w, h) = (px(400.0, scale), px(225.0, scale));
                let near = px(48.0, scale);
                for c in Corner::ALL {
                    let at = cornered(w, h, c, area, scale);
                    let sx = if c.left() { 1 } else { -1 };
                    let sy = if c.top() { 1 } else { -1 };
                    // 48 px from both edges: still in reach.
                    let edge = near - px(16.0, scale);
                    let r = Rect { x: at.x + sx * edge, y: at.y + sy * edge, w, h };
                    assert_eq!(released(r, area, scale), at, "{c:?} {scale}");
                    // One more in one direction: it stays where it was let go.
                    let r = Rect { x: r.x + sx, ..r };
                    assert_eq!(released(r, area, scale), r, "{c:?} {scale}");
                    let r = Rect { x: at.x, y: at.y + sy * (edge + 1), w, h };
                    assert_eq!(released(r, area, scale), r, "{c:?} {scale}");
                    // Pushed over the edge: back on the display, in the corner.
                    let r = Rect { x: at.x - sx * 300, y: at.y - sy * 200, w, h };
                    assert_eq!(released(r, area, scale), at, "{c:?} {scale}");
                }
            }
        }
    }

    #[test]
    fn it_is_pulled_onto_the_display() {
        let r = released(Rect { x: 1700, y: 400, w: 400, h: 225 }, work(), 1.0);
        assert_eq!(r, Rect { x: 1520, y: 400, w: 400, h: 225 });
        let r = released(Rect { x: -2700, y: 300, w: 400, h: 225 }, left(), 1.0);
        assert_eq!(r, Rect { x: -2560, y: 300, w: 400, h: 225 });
    }

    #[test]
    fn dragging_follows_the_pointer() {
        let r = Rect { x: 1504, y: 799, w: 400, h: 225 };
        assert_eq!(dragged(r, Pt { x: 1600, y: 900 }, Pt { x: -300, y: -100 }), Rect { x: -396, y: -201, w: 400, h: 225 });
        assert_eq!(dragged(r, Pt { x: 5, y: 5 }, Pt { x: 5, y: 5 }), r);
    }

    #[test]
    fn sizing_keeps_the_shape_and_the_opposite_corner() {
        let r = Rect { x: 1000, y: 500, w: 400, h: 225 };
        let l = limits(work(), WIDE, 1.0);
        for c in Corner::ALL {
            let sx = if c.left() { -1 } else { 1 };
            let to = Pt { x: if c.left() { r.x } else { r.right() } + sx * 160, y: if c.top() { r.y } else { r.bottom() } };
            let n = resized(r, c, to, WIDE, l);
            assert_eq!((n.w, n.h), (560, 315), "{c:?}");
            if c.left() { assert_eq!(n.right(), r.right()) } else { assert_eq!(n.x, r.x) }
            if c.top() { assert_eq!(n.bottom(), r.bottom()) } else { assert_eq!(n.y, r.y) }
        }
        // Up and down alone sizes it too.
        let n = resized(r, Corner::BottomRight, Pt { x: 1400, y: 500 + 315 }, WIDE, l);
        assert_eq!((n.w, n.h), (560, 315));
        // The limits, also past the opposite corner.
        assert_eq!(resized(r, Corner::BottomRight, Pt { x: 5000, y: 5000 }, WIDE, l).w, 924);
        assert_eq!(resized(r, Corner::BottomRight, Pt { x: -5000, y: -5000 }, WIDE, l).w, 240);
    }

    #[test]
    fn another_shape_keeps_the_width_and_the_corner() {
        for c in Corner::ALL {
            let r = cornered(400, 225, c, work(), 1.0);
            let n = sized(r, r.w, 4.0 / 3.0, work(), 1.0);
            assert_eq!(n, cornered(400, 300, c, work(), 1.0), "{c:?}");
            assert_eq!(sized(n, n.w, WIDE, work(), 1.0), r);
        }
        let free = Rect { x: 700, y: 300, w: 400, h: 225 };
        assert_eq!(sized(free, 400, 4.0 / 3.0, work(), 1.0), Rect { x: 700, y: 300, w: 400, h: 300 });
        // At the lower edge the longer one moves up.
        let low = Rect { x: 700, y: 800, w: 400, h: 225 };
        assert_eq!(sized(low, 400, 4.0 / 3.0, work(), 1.0).bottom(), 1040);
    }

    #[test]
    fn another_width_keeps_the_middle_or_the_corner() {
        let free = Rect { x: 700, y: 300, w: 400, h: 225 };
        assert_eq!(sized(free, 480, WIDE, work(), 1.0), Rect { x: 660, y: 278, w: 480, h: 270 });
        let r = cornered(400, 225, Corner::BottomRight, work(), 1.0);
        assert_eq!(sized(r, 480, WIDE, work(), 1.0), cornered(480, 270, Corner::BottomRight, work(), 1.0));
        assert_eq!(sized(r, 9000, WIDE, work(), 1.0).w, 924);
        assert_eq!(sized(r, 1, WIDE, work(), 1.0).w, 240);
    }

    #[test]
    fn it_comes_back_where_it_was() {
        let s = Saved { x: -1500, y: 200, w: 500.0, display: "two".into() };
        // 500 logical pixels on a display with 150 %.
        assert_eq!(restore(&s, &screens(), WIDE), Rect { x: -1500, y: 200, w: 750, h: 422 });
        // Its display is gone: the main window's, bottom right, as wide as it was.
        let one = &screens()[..1];
        assert_eq!(restore(&s, one, WIDE), Rect { x: 1920 - 16 - 500, y: 1040 - 16 - 281, w: 500, h: 281 });
        // The display became smaller: on it, in the corner it is pushed into.
        let s = Saved { x: 3000, y: 2000, w: 400.0, display: "one".into() };
        assert_eq!(restore(&s, &screens(), WIDE), first_place(work(), WIDE, 1.0));
        // Nothing remembered, or nonsense.
        assert_eq!(restore(&Saved::default(), &screens(), WIDE), first_place(work(), WIDE, 1.0));
        assert_eq!(restore(&Saved { w: f64::NAN, ..s.clone() }, &screens(), WIDE), first_place(work(), WIDE, 1.0));
        // No display known at all: a window somewhere, never a crash.
        assert_eq!(restore(&s, &[], WIDE).w, 400);
    }

    #[test]
    fn the_display_with_the_larger_part_counts() {
        let s = screens();
        let name = |r: Rect| screen_of(&r, &s).unwrap().name.clone();
        assert_eq!(name(Rect { x: -300, y: 100, w: 400, h: 225 }), "two");
        assert_eq!(name(Rect { x: -100, y: 100, w: 400, h: 225 }), "one");
        assert_eq!(name(Rect { x: 9000, y: 9000, w: 400, h: 225 }), "one");
        assert!(screen_of(&Rect::default(), &[]).is_none());
    }

    #[test]
    fn what_is_remembered_reads_back() {
        let s = Saved { x: -5, y: 7, w: 400.0, display: r"\\.\DISPLAY1".into() };
        let t = serde_json::to_string(&s).unwrap();
        assert_eq!(serde_json::from_str::<Saved>(&t).unwrap(), s);
        assert_eq!(serde_json::from_str::<Saved>("{}").unwrap(), Saved::default());
    }
}
