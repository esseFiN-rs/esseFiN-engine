//! Poster, logo and backdrops of the page (ITEM-010…ITEM-014).

use std::borrow::Cow;

use jellyfin_api::models::{BaseItemDto, BaseItemKind as K, ImageType};
use media_rules::spoilers;

use crate::jellyfin::images;
use crate::jellyfin::pictures::Picture;
use crate::jellyfin::session::Session;

use super::rules;

/// How the pages are laid out (the option "layout").
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Layout {
    #[default]
    Desktop,
    Mobile,
    Tv,
}

impl Layout {
    pub fn from_setting(value: Option<&str>) -> Self {
        match value {
            Some("mobile") => Layout::Mobile,
            Some("tv") => Layout::Tv,
            _ => Layout::Desktop,
        }
    }
}

/// Where a backdrop goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Backdrop {
    /// Across the top, behind the poster.
    pub banner: bool,
    /// The banner covers what is under it: there is no backdrop behind the whole page.
    pub opaque: bool,
    pub shown: bool,
}

/// `width`: of the window, in points. `banner`, `behind`: the user's options for the two places.
pub fn backdrop(layout: Layout, width: f32, banner: bool, behind: bool, kind: Option<&K>) -> Backdrop {
    if layout == Layout::Mobile {
        return Backdrop { banner: true, opaque: false, shown: banner && !matches!(kind, Some(K::Person | K::Book)) };
    }
    if width < 1000.0 {
        return Backdrop::default();
    }
    let banner = banner && layout != Layout::Tv;
    Backdrop { banner, opaque: banner && !behind, shown: banner || behind }
}

/// Every address may take a while: until then there are the soft colours, and the room is kept.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Pictures {
    pub poster: Option<String>,
    /// The soft colours (a "blurhash"). All there is for an episode that is covered.
    pub poster_hash: Option<String>,
    /// Width to height.
    pub poster_aspect: f32,
    /// Shown when there is no poster.
    pub poster_icon: &'static str,
    /// Takes the place of the title. Has empty margins: see [`without_margins`].
    pub logo: Option<String>,
    pub backdrop: Backdrop,
    /// Several take turns. Empty when none is shown.
    pub backdrops: Vec<String>,
    pub backdrop_hash: Option<String>,
}

/// `item` as the server gave it; `hidden`: its pictures must not be seen. `width`: of the window,
/// in points; `scale`: pixels to a point.
pub fn pictures(session: &Session, item: &BaseItemDto, hidden: bool, layout: Layout, width: f32, scale: f64) -> Pictures {
    let api = &session.client;
    let covered = if hidden { Cow::Owned(spoilers::cover(item, false, &|_, _| String::new())) } else { Cow::Borrowed(item) };
    let hash = |item: &BaseItemDto, kind: ImageType| images::select_item_image(item, &kind).and_then(|p| images::item_blurhash(item, &kind, &p.tag));
    let options = &session.settings;
    let backdrop = backdrop(layout, width, options.details_banner(), options.enable_backdrops(), item.r#type.as_ref());
    let tags = |list: &Option<Vec<String>>| list.as_ref().and_then(|t| t.first().cloned());
    let behind = tags(&covered.backdrop_image_tags).or_else(|| tags(&covered.parent_backdrop_image_tags));
    Pictures {
        poster: images::item_image_url(api, &covered, ImageType::Primary, (360.0 * scale).ceil() as u32).filter(|_| !hidden),
        poster_hash: hash(if hidden { item } else { &covered }, ImageType::Primary),
        poster_aspect: rules::poster_aspect(covered.primary_image_aspect_ratio),
        poster_icon: poster_icon(item.r#type.as_ref()),
        logo: images::logo_image_url(api, &covered, Some(840)),
        backdrop,
        backdrops: if backdrop.shown { images::item_backdrop_urls(api, &covered, 1920) } else { vec![] },
        backdrop_hash: behind.filter(|_| backdrop.shown).and_then(|tag| images::item_blurhash(&covered, &ImageType::Backdrop, &tag)),
    }
}

/// Seasons look like their series.
fn poster_icon(kind: Option<&K>) -> &'static str {
    match kind {
        Some(K::TvChannel) => "",
        Some(K::Season) => "tv",
        Some(K::LiveTvChannel) => "live_tv",
        Some(K::Recording) => "fiber_manual_record",
        Some(K::MusicVideo) => "music_video",
        Some(K::Video | K::Trailer) => "ondemand_video",
        k => images::item_type_icon(k, Some("folder")).unwrap_or("folder"),
    }
}

/// Without the empty margins, so that a logo stands in line with the text. None: it has none, or
/// there is nothing in the picture.
pub fn without_margins(p: &Picture) -> Option<Picture> {
    let (w, h) = (p.width as usize, p.height as usize);
    if p.rgba.len() < w * h * 4 {
        return None;
    }
    // Nearly invisible is empty too.
    let seen = |x: usize, y: usize| p.rgba[(y * w + x) * 4 + 3] > 8;
    let row = |y: &usize| (0..w).any(|x| seen(x, *y));
    let (top, bottom) = ((0..h).find(row)?, (0..h).rev().find(row)? + 1);
    let column = |x: &usize| (top..bottom).any(|y| seen(*x, y));
    let (left, right) = ((0..w).find(column)?, (0..w).rev().find(column)? + 1);
    if (left, top, right, bottom) == (0, 0, w, h) {
        return None;
    }
    let rgba = (top..bottom).flat_map(|y| &p.rgba[(y * w + left) * 4..(y * w + right) * 4]).copied().collect();
    Some(Picture { width: (right - left) as u32, height: (bottom - top) as u32, rgba })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn where_the_backdrop_goes() {
        let of = |layout, width, banner, behind, kind| {
            let b = backdrop(layout, width, banner, behind, Some(&kind));
            (b.banner, b.opaque, b.shown)
        };
        use Layout::*;
        assert_eq!(of(Desktop, 1200.0, true, false, K::Movie), (true, true, true));
        assert_eq!(of(Desktop, 1200.0, true, true, K::Movie), (true, false, true));
        assert_eq!(of(Desktop, 1200.0, false, true, K::Movie), (false, false, true));
        assert_eq!(of(Desktop, 1200.0, false, false, K::Movie), (false, false, false));
        assert_eq!(of(Desktop, 800.0, true, true, K::Movie), (false, false, false));
        assert_eq!(of(Tv, 1920.0, true, true, K::Movie), (false, false, true));
        assert_eq!(of(Mobile, 400.0, true, false, K::Movie), (true, false, true));
        assert_eq!(of(Mobile, 400.0, true, true, K::Person), (true, false, false));
        assert_eq!((Layout::from_setting(Some("tv")), Layout::from_setting(Some("experimental")), Layout::from_setting(None)), (Tv, Desktop, Desktop));
    }

    #[test]
    fn a_logo_loses_its_margins() {
        // One white pixel in the second column of the third row, one nearly invisible.
        let mut rgba = vec![0; 4 * 4 * 4];
        rgba[(2 * 4 + 1) * 4..][..4].fill(255);
        rgba[3] = 5;
        let logo = Picture { width: 4, height: 4, rgba };
        let cut = without_margins(&logo).unwrap();
        assert_eq!((cut.width, cut.height, cut.rgba.clone()), (1, 1, vec![255; 4]));
        assert!(without_margins(&cut).is_none(), "nothing to cut");
        assert!(without_margins(&Picture { width: 1, height: 1, rgba: vec![0; 4] }).is_none(), "nothing to see");
        assert!(without_margins(&Picture { width: 9, height: 9, rgba: vec![] }).is_none());
    }
}
