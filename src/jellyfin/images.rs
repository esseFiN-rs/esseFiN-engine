//! Which picture an item shows, and its URL (parity `X` section 1, `LIB-178`): pure functions that
//! follow jellyfin-web's rules (`components/cardbuilder/utils/url.ts`,
//! `components/listview/List/listHelper.ts`, `lib/jellyfin-apiclient/utils/backdropImage.ts`,
//! `components/backdrop/backdrop.js`). [`pictures`](super::pictures) fetches them.

use std::hash::{BuildHasher, Hasher};

use jellyfin_api::Client;
use jellyfin_api::generated::api::{GetItemImageByIndexParams, GetItemImageParams, GetUserImageParams};
use jellyfin_api::models::{BaseItemDto, BaseItemKind, ImageType, MediaType};

use super::pictures::Picture;

/// Quality used for every card image (X-003).
pub const CARD_IMAGE_QUALITY: i32 = 96;
/// Default quality when a size is requested without one (X-002).
pub const DEFAULT_SCALED_QUALITY: i32 = 90;
/// How wide the system's media controls get a picture.
pub const MEDIA_IMAGE_WIDTH: u32 = 512;
/// Blurhash placeholders are decoded at this size and stretched (X-018).
pub const BLURHASH_DECODE_SIZE: u32 = 20;
/// Standard backdrop widths the window width snaps to (X-026, `utils/dom.ts`).
pub const STANDARD_BACKDROP_WIDTHS: [u32; 9] = [480, 720, 1280, 1440, 1920, 2560, 3840, 5120, 7680];

// ---------------------------------------------------------------------------------------------
// Shapes and aspect ratios
// ---------------------------------------------------------------------------------------------

/// Aspect (width / height) of a portrait card (X-005).
pub const ASPECT_PORTRAIT: f64 = 2.0 / 3.0;
/// Aspect of a backdrop (landscape) card.
pub const ASPECT_BACKDROP: f64 = 16.0 / 9.0;
/// Aspect of a square card.
pub const ASPECT_SQUARE: f64 = 1.0;
/// Aspect of a banner card.
pub const ASPECT_BANNER: f64 = 1000.0 / 185.0;

/// Card shapes of jellyfin-web's card builder (X-005, `components/cardbuilder/utils/shape.ts`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CardShape {
    Backdrop,
    OverflowBackdrop,
    Banner,
    Portrait,
    OverflowPortrait,
    Square,
    OverflowSquare,
    Auto,
    AutoHome,
    AutoOverflow,
    AutoVertical,
    Mixed,
    MixedSquare,
    MixedBackdrop,
    MixedPortrait,
}

impl CardShape {
    /// The web name of the shape (`overflowPortrait`, `autoVertical`, …).
    pub fn as_str(self) -> &'static str {
        match self {
            CardShape::Backdrop => "backdrop",
            CardShape::OverflowBackdrop => "overflowBackdrop",
            CardShape::Banner => "banner",
            CardShape::Portrait => "portrait",
            CardShape::OverflowPortrait => "overflowPortrait",
            CardShape::Square => "square",
            CardShape::OverflowSquare => "overflowSquare",
            CardShape::Auto => "auto",
            CardShape::AutoHome => "autohome",
            CardShape::AutoOverflow => "autooverflow",
            CardShape::AutoVertical => "autoVertical",
            CardShape::Mixed => "mixed",
            CardShape::MixedSquare => "mixedSquare",
            CardShape::MixedBackdrop => "mixedBackdrop",
            CardShape::MixedPortrait => "mixedPortrait",
        }
    }

    /// Desired aspect ratio of the shape, `None` for auto/mixed shapes (X-005).
    pub fn aspect(self) -> Option<f64> {
        shape_aspect(self.as_str())
    }
}

/// `getDesiredAspect`: substring match on the lower-cased shape name (X-005).
///
/// Note that `mixedPortrait` etc. match by substring exactly like the web client.
pub fn shape_aspect(shape: &str) -> Option<f64> {
    let s = shape.to_ascii_lowercase();
    if s.contains("portrait") {
        Some(ASPECT_PORTRAIT)
    } else if s.contains("backdrop") {
        Some(ASPECT_BACKDROP)
    } else if s.contains("square") {
        Some(ASPECT_SQUARE)
    } else if s.contains("banner") {
        Some(ASPECT_BANNER)
    } else {
        None
    }
}

/// `getPrimaryImageAspectRatio`: median of the non-zero `PrimaryImageAspectRatio` values, snapped
/// to 2:3, 16:9, 1:1 or 4:3 when close (X-009). `None` when no item has a ratio.
pub fn primary_aspect_ratio(items: &[BaseItemDto]) -> Option<f64> {
    let mut values: Vec<f64> =
        items.iter().filter_map(|i| i.primary_image_aspect_ratio).filter(|r| *r != 0.0 && r.is_finite()).collect();
    if values.is_empty() {
        return None;
    }
    values.sort_by(|a, b| a.total_cmp(b));
    let half = values.len() / 2;
    let result = if values.len() % 2 == 1 { values[half] } else { (values[half - 1] + values[half]) / 2.0 };
    const SNAPS: [(f64, f64); 4] = [(2.0 / 3.0, 0.15), (16.0 / 9.0, 0.2), (1.0, 0.15), (4.0 / 3.0, 0.15)];
    for (aspect, tolerance) in SNAPS {
        if (aspect - result).abs() <= tolerance {
            return Some(aspect);
        }
    }
    Some(result)
}

// ---------------------------------------------------------------------------------------------
// Item image selection
// ---------------------------------------------------------------------------------------------

/// A resolved image of some item: `GET /Items/{item_id}/Images/{image_type}[/{index}]?tag=…`.
#[derive(Debug, Clone, PartialEq)]
pub struct ImageRef {
    /// Item that owns the image (the item itself, or its series/season/album/parent).
    pub item_id: String,
    pub image_type: ImageType,
    pub tag: String,
    /// Image index for indexed types (Backdrop, Chapter); `None` means the first one.
    pub index: Option<i32>,
}

fn non_empty(s: Option<&String>) -> Option<&String> {
    s.filter(|s| !s.is_empty())
}

fn own_tag<'a>(item: &'a BaseItemDto, ty: &str) -> Option<&'a String> {
    non_empty(item.image_tags.as_ref().and_then(|t| t.get(ty)))
}

fn first_tag(tags: Option<&Vec<String>>) -> Option<&String> {
    non_empty(tags.and_then(|t| t.first()))
}

fn image_ref(item_id: Option<&String>, ty: ImageType, tag: Option<&String>) -> Option<ImageRef> {
    Some(ImageRef {
        item_id: non_empty(item_id)?.clone(),
        image_type: ty,
        tag: non_empty(tag)?.clone(),
        index: None,
    })
}

/// Options of a card image (the subset of jellyfin-web `CardOptions` that affects the image).
#[derive(Debug, Clone, Default)]
pub struct CardImageOptions {
    /// Card image width in logical pixels (CSS px).
    pub width: Option<f64>,
    /// Window scale factor (devicePixelRatio, X-003, LIB-W03). Values ≤ 0 mean 1.
    pub scale_factor: f64,
    /// Card shape; drives the desired aspect (X-005).
    pub shape: Option<CardShape>,
    pub prefer_thumb: bool,
    pub prefer_banner: bool,
    pub prefer_disc: bool,
    pub prefer_logo: bool,
    pub prefer_parent_poster: bool,
    /// `inheritThumb`; `None` behaves as `true` (the web checks `!== false`).
    pub inherit_thumb: Option<bool>,
    /// `showTitle`; `None` behaves as `true`.
    pub show_title: Option<bool>,
    /// `PrimaryImageItemId` + `PrimaryImageTag` of DTOs that carry them (series timers); rule 13.
    pub primary_image: Option<(String, String)>,
}

/// What [`select_card_image`] picked (X-006, X-007, X-008).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct CardImageChoice {
    /// The chosen image, `None` when no rule produced an id + tag.
    pub image: Option<ImageRef>,
    /// Image height in logical px for `fillHeight` (before the scale factor), when known.
    pub height: Option<f64>,
    /// Draw the image with cover (crop) instead of contain (X-007).
    pub cover_image: bool,
    /// Always show the card title (X-008).
    pub force_name: bool,
}

/// `getCardImageUrl` image choice, rule by rule in the exact web order (X-006 / LIB-178).
///
/// The caller substitutes `item.ProgramInfo` for timers/recordings before calling (the field is
/// not part of `BaseItemDto`).
pub fn select_card_image(item: &BaseItemDto, opts: &CardImageOptions) -> CardImageChoice {
    let width = opts.width.filter(|w| *w > 0.0);
    let ratio = item.primary_image_aspect_ratio.filter(|r| *r != 0.0);
    let ui_aspect = opts.shape.and_then(CardShape::aspect);
    let inherit = opts.inherit_thumb != Some(false);
    let is_episode = item.r#type == Some(BaseItemKind::Episode);
    let skip_episode_parent_poster = is_episode && ui_aspect.is_some_and(|a| a > 1.0);
    let banner_shape = opts.shape == Some(CardShape::Banner);
    let thumb = own_tag(item, "Thumb");
    let primary = own_tag(item, "Primary");
    let backdrop0 = first_tag(item.backdrop_image_tags.as_ref());
    let parent_backdrop0 = first_tag(item.parent_backdrop_image_tags.as_ref());
    let series_thumb = non_empty(item.series_thumb_image_tag.as_ref());
    let series_primary = non_empty(item.series_primary_image_tag.as_ref());
    let parent_primary = non_empty(item.parent_primary_image_tag.as_ref());
    let parent_thumb_item = non_empty(item.parent_thumb_item_id.as_ref());

    let mut force_name = false;
    let mut cover_image = false;
    let mut height = None;
    // Primary-type branches (11, 13, 15) size by the item's aspect and compute cover.
    let primary_sizing = |height: &mut Option<f64>, cover: &mut bool| {
        *height = match (width, ratio) {
            (Some(w), Some(r)) => Some(w / r),
            _ => None,
        };
        if let (Some(r), Some(ui)) = (ratio, ui_aspect) {
            *cover = (r - ui).abs() / ui <= 0.2;
        }
    };

    use ImageType as T;
    // (type, tag, item id) — `None` id means the item itself.
    let picked: Option<(ImageType, Option<&String>, Option<&String>)> = if opts.prefer_thumb && thumb.is_some() {
        Some((T::Thumb, thumb, None))
    } else if (opts.prefer_banner || banner_shape) && own_tag(item, "Banner").is_some() {
        Some((T::Banner, own_tag(item, "Banner"), None))
    } else if opts.prefer_disc && own_tag(item, "Disc").is_some() {
        Some((T::Disc, own_tag(item, "Disc"), None))
    } else if opts.prefer_logo && own_tag(item, "Logo").is_some() {
        Some((T::Logo, own_tag(item, "Logo"), None))
    } else if opts.prefer_logo
        && non_empty(item.parent_logo_image_tag.as_ref()).is_some()
        && non_empty(item.parent_logo_item_id.as_ref()).is_some()
    {
        Some((T::Logo, item.parent_logo_image_tag.as_ref(), item.parent_logo_item_id.as_ref()))
    } else if opts.prefer_thumb && series_thumb.is_some() && inherit {
        Some((T::Thumb, series_thumb, item.series_id.as_ref()))
    } else if opts.prefer_thumb
        && parent_thumb_item.is_some()
        && inherit
        && item.media_type != Some(MediaType::Photo)
    {
        Some((T::Thumb, item.parent_thumb_image_tag.as_ref(), parent_thumb_item))
    } else if opts.prefer_thumb && backdrop0.is_some() {
        force_name = true;
        Some((T::Backdrop, backdrop0, None))
    } else if opts.prefer_thumb && parent_backdrop0.is_some() && inherit && is_episode {
        Some((T::Backdrop, parent_backdrop0, item.parent_backdrop_item_id.as_ref()))
    } else if opts.prefer_parent_poster
        && !opts.prefer_thumb
        && is_episode
        && ((parent_primary.is_some() && non_empty(item.parent_primary_image_item_id.as_ref()).is_some())
            || (series_primary.is_some() && non_empty(item.series_id.as_ref()).is_some()))
    {
        if parent_primary.is_some() && non_empty(item.parent_primary_image_item_id.as_ref()).is_some() {
            Some((T::Primary, parent_primary, item.parent_primary_image_item_id.as_ref()))
        } else {
            Some((T::Primary, series_primary, item.series_id.as_ref()))
        }
    } else if primary.is_some() && (!is_episode || item.child_count != Some(0)) {
        primary_sizing(&mut height, &mut cover_image);
        if opts.prefer_thumb && opts.show_title != Some(false) {
            force_name = true;
        }
        Some((T::Primary, primary, None))
    } else if series_primary.is_some() && !skip_episode_parent_poster {
        Some((T::Primary, series_primary, item.series_id.as_ref()))
    } else if let Some((pid, ptag)) = opts.primary_image.as_ref().filter(|(_, t)| !t.is_empty()) {
        primary_sizing(&mut height, &mut cover_image);
        if opts.prefer_thumb && opts.show_title != Some(false) {
            force_name = true;
        }
        Some((T::Primary, Some(ptag), Some(pid)))
    } else if parent_primary.is_some() && !skip_episode_parent_poster {
        Some((T::Primary, parent_primary, item.parent_primary_image_item_id.as_ref()))
    } else if non_empty(item.album_id.as_ref()).is_some()
        && non_empty(item.album_primary_image_tag.as_ref()).is_some()
    {
        primary_sizing(&mut height, &mut cover_image);
        Some((T::Primary, item.album_primary_image_tag.as_ref(), item.album_id.as_ref()))
    } else if item.r#type == Some(BaseItemKind::Season) && thumb.is_some() {
        Some((T::Thumb, thumb, None))
    } else if backdrop0.is_some() {
        Some((T::Backdrop, backdrop0, None))
    } else if thumb.is_some() {
        Some((T::Thumb, thumb, None))
    } else if series_thumb.is_some() && inherit {
        Some((T::Thumb, series_thumb, item.series_id.as_ref()))
    } else if parent_thumb_item.is_some() && inherit {
        Some((T::Thumb, item.parent_thumb_image_tag.as_ref(), parent_thumb_item))
    } else if parent_backdrop0.is_some() && inherit {
        Some((T::Backdrop, parent_backdrop0, item.parent_backdrop_item_id.as_ref()))
    } else {
        None
    };

    let image = picked.and_then(|(ty, tag, id)| {
        // `if (!itemId) itemId = item.Id;`
        let id = non_empty(id).or(item.id.as_ref());
        image_ref(id, ty, tag)
    });
    // `components/common/Media.tsx`: logos and TV channels are always contained (X-007).
    if item.r#type == Some(BaseItemKind::TvChannel) || image.as_ref().is_some_and(|i| i.image_type == ImageType::Logo) {
        cover_image = false;
    }
    if image.is_some()
        && height.is_none()
        && let (Some(w), Some(ui)) = (width, ui_aspect)
    {
        height = Some(w / ui);
    }
    CardImageChoice { image, height, cover_image, force_name }
}

/// Result of [`card_image`]: the web `getCardImageUrl` return value.
#[derive(Clone, PartialEq, Default)]
pub struct CardImage {
    pub url: Option<String>,
    /// Blurhash of the chosen image, if the item carries one (X-018).
    pub blurhash: Option<String>,
    pub cover_image: bool,
    pub force_name: bool,
    /// The chosen image (also when no URL could be built).
    pub image: Option<ImageRef>,
}

/// The address is shown without its token.
impl std::fmt::Debug for CardImage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CardImage")
            .field("url", &self.url.as_deref().map(jellyfin_api::without_secrets))
            .field("cover_image", &self.cover_image)
            .field("image", &self.image)
            .finish_non_exhaustive()
    }
}

/// Card image URL: [`select_card_image`] + `fillWidth`/`fillHeight` = ceil(size × scale factor),
/// `quality=96`, `tag` (X-003, X-004, LIB-176).
pub fn card_image(api: &Client, item: &BaseItemDto, opts: &CardImageOptions) -> CardImage {
    let choice = select_card_image(item, opts);
    let dpr = if opts.scale_factor > 0.0 { opts.scale_factor } else { 1.0 };
    let width = opts.width.filter(|w| *w > 0.0);
    let url = choice.image.as_ref().map(|img| {
        let params = GetItemImageParams {
            fill_width: width.map(|w| (w * dpr).ceil() as i32),
            fill_height: choice.height.filter(|h| *h > 0.0).map(|h| (h * dpr).ceil() as i32),
            quality: Some(CARD_IMAGE_QUALITY),
            tag: Some(img.tag.clone()),
            ..Default::default()
        };
        api.get_item_image_url(&img.item_id, &img.image_type, &params)
    });
    let blurhash = choice.image.as_ref().and_then(|img| item_blurhash(item, &img.image_type, &img.tag));
    CardImage { url, blurhash, cover_image: choice.cover_image, force_name: choice.force_name, image: choice.image }
}

/// The image of `kind` to show for `item`, with the parent/series/album fallbacks the web client
/// uses for that kind:
///
/// * Primary — own → album → series → parent (season) primary (X-010).
/// * Backdrop — own first backdrop → parent backdrop (X-012 without the Primary fallback; use
///   [`backdrop_image_url`] for that).
/// * Thumb — own → series thumb → parent thumb → own backdrop → parent backdrop (the `preferThumb`
///   rules 1, 6–9 of X-006 with inheritance on).
/// * Logo — own → parent logo (X-013). Art — own → parent art.
/// * Other types — own tag only.
pub fn select_item_image(item: &BaseItemDto, kind: &ImageType) -> Option<ImageRef> {
    let id = item.id.as_ref();
    let own = || image_ref(id, kind.clone(), own_tag(item, kind.as_str()));
    match kind {
        ImageType::Primary => own()
            .or_else(|| image_ref(item.album_id.as_ref(), ImageType::Primary, item.album_primary_image_tag.as_ref()))
            .or_else(|| image_ref(item.series_id.as_ref(), ImageType::Primary, item.series_primary_image_tag.as_ref()))
            .or_else(|| {
                image_ref(
                    item.parent_primary_image_item_id.as_ref(),
                    ImageType::Primary,
                    item.parent_primary_image_tag.as_ref(),
                )
            }),
        ImageType::Backdrop => image_ref(id, ImageType::Backdrop, first_tag(item.backdrop_image_tags.as_ref()))
            .or_else(|| {
                image_ref(
                    item.parent_backdrop_item_id.as_ref(),
                    ImageType::Backdrop,
                    first_tag(item.parent_backdrop_image_tags.as_ref()),
                )
            }),
        ImageType::Thumb => own()
            .or_else(|| image_ref(item.series_id.as_ref(), ImageType::Thumb, item.series_thumb_image_tag.as_ref()))
            .or_else(|| {
                if item.media_type == Some(MediaType::Photo) {
                    return None;
                }
                image_ref(item.parent_thumb_item_id.as_ref(), ImageType::Thumb, item.parent_thumb_image_tag.as_ref())
            })
            .or_else(|| select_item_image(item, &ImageType::Backdrop)),
        ImageType::Logo => own().or_else(|| {
            image_ref(item.parent_logo_item_id.as_ref(), ImageType::Logo, item.parent_logo_image_tag.as_ref())
        }),
        ImageType::Art => own()
            .or_else(|| image_ref(item.parent_art_item_id.as_ref(), ImageType::Art, item.parent_art_image_tag.as_ref())),
        _ => own(),
    }
}

/// Typical aspect of an image type, used for `fillHeight` when the real one is unknown.
fn type_aspect(ty: &ImageType) -> f64 {
    match ty {
        ImageType::Primary | ImageType::Box | ImageType::BoxRear => ASPECT_PORTRAIT,
        ImageType::Banner => ASPECT_BANNER,
        ImageType::Disc | ImageType::Profile => ASPECT_SQUARE,
        ImageType::Logo => 1000.0 / 388.0,
        _ => ASPECT_BACKDROP,
    }
}

/// URL of the `kind` image of `item` (with the fallbacks of [`select_item_image`]) sized to fill
/// `max_w` physical pixels: `fillWidth=max_w`, `fillHeight=round(max_w / aspect)` (the item's
/// `PrimaryImageAspectRatio` for its own Primary, else the type's usual aspect), `quality=96`,
/// `tag` (X-001, X-003, X-004). Both fill dimensions are always sent because the server only
/// scales when it has both.
pub fn item_image_url(api: &Client, item: &BaseItemDto, kind: ImageType, max_w: u32) -> Option<String> {
    let img = select_item_image(item, &kind)?;
    let own_primary = img.image_type == ImageType::Primary && item.id.as_ref() == Some(&img.item_id);
    let aspect = item
        .primary_image_aspect_ratio
        .filter(|r| own_primary && *r > 0.0 && r.is_finite())
        .unwrap_or_else(|| type_aspect(&img.image_type));
    let max_w = max_w.max(1);
    let params = GetItemImageParams {
        fill_width: Some(max_w as i32),
        fill_height: Some((max_w as f64 / aspect).round().max(1.0) as i32),
        quality: Some(CARD_IMAGE_QUALITY),
        tag: Some(img.tag.clone()),
        ..Default::default()
    };
    Some(api.get_item_image_url(&img.item_id, &img.image_type, &params))
}

/// What the system's media controls show of an item (DESK-215): the series, the album or the film
/// it belongs to rather than its own small picture. The address holds no token.
pub fn media_image_url(api: &Client, item: &BaseItemDto) -> Option<String> {
    let primary = |id: Option<&String>, tag: Option<&String>| image_ref(id, ImageType::Primary, tag);
    let own = || primary(item.id.as_ref(), own_tag(item, "Primary"));
    let shown = match item.r#type {
        Some(BaseItemKind::Audio) => primary(item.album_id.as_ref(), item.album_primary_image_tag.as_ref()).or_else(own),
        Some(BaseItemKind::Episode) => {
            let season = item.parent_primary_image_item_id.as_ref().or(item.season_id.as_ref());
            primary(item.series_id.as_ref(), item.series_primary_image_tag.as_ref())
                .or_else(|| primary(season, item.parent_primary_image_tag.as_ref()))
                .or_else(own)
        }
        Some(BaseItemKind::Movie) => {
            own().or_else(|| image_ref(item.id.as_ref(), ImageType::Backdrop, first_tag(item.backdrop_image_tags.as_ref())))
        }
        _ if item.media_type == Some(MediaType::Audio) => primary(item.album_id.as_ref(), item.album_primary_image_tag.as_ref()).or_else(own),
        _ => own(),
    }?;
    let kind = if shown.image_type == ImageType::Backdrop { "Backdrop/0" } else { "Primary" };
    let path = format!("/Items/{}/Images/{kind}", jellyfin_api::encode_path(&shown.item_id));
    Some(api.url(&path, &[("tag", shown.tag), ("maxWidth", MEDIA_IMAGE_WIDTH.to_string())]))
}

/// `normalizeImageOptions`: default `quality=90` when any size is requested without a quality
/// (X-002). Applies to URLs built like `apiClient.getScaledImageUrl`.
pub fn normalize_quality(
    quality: &mut Option<i32>,
    sizes: [Option<i32>; 6], // maxWidth, width, maxHeight, height, fillWidth, fillHeight
) {
    if quality.is_none() && sizes.iter().any(|s| s.is_some_and(|v| v != 0)) {
        *quality = Some(DEFAULT_SCALED_QUALITY);
    }
}

fn scaled_url(api: &Client, item_id: &str, ty: &ImageType, index: Option<i32>, tag: &str, max_width: Option<u32>) -> String {
    let max_width = max_width.map(|w| w as i32);
    let mut quality = None;
    normalize_quality(&mut quality, [max_width, None, None, None, None, None]);
    match index {
        Some(index) => api.get_item_image_by_index_url(
            item_id,
            ty,
            &index,
            &GetItemImageByIndexParams { max_width, quality, tag: Some(tag.to_string()), ..Default::default() },
        ),
        None => api.get_item_image_url(
            item_id,
            ty,
            &GetItemImageParams { max_width, quality, tag: Some(tag.to_string()), ..Default::default() },
        ),
    }
}

/// `getItemBackdropImageUrl` (random = false): own first backdrop → parent's first backdrop → the
/// item's Primary; `maxWidth` + `quality=90` (X-012). Details pages pass the window width.
pub fn backdrop_image_url(api: &Client, item: &BaseItemDto, max_width: Option<u32>) -> Option<String> {
    let id = non_empty(item.id.as_ref());
    if let (Some(id), Some(tag)) = (id, first_tag(item.backdrop_image_tags.as_ref())) {
        return Some(scaled_url(api, id, &ImageType::Backdrop, Some(0), tag, max_width));
    }
    if let (Some(pid), Some(tag)) =
        (non_empty(item.parent_backdrop_item_id.as_ref()), first_tag(item.parent_backdrop_image_tags.as_ref()))
    {
        return Some(scaled_url(api, pid, &ImageType::Backdrop, Some(0), tag, max_width));
    }
    if let (Some(id), Some(tag)) = (id, own_tag(item, "Primary")) {
        return Some(scaled_url(api, id, &ImageType::Primary, None, tag, max_width));
    }
    None
}

/// `getScreenWidth`: the window width (logical px; `height × 16/9` for portrait windows) snapped
/// to the nearest [`STANDARD_BACKDROP_WIDTHS`] entry (X-026).
pub fn backdrop_max_width(window_w: f64, window_h: f64) -> u32 {
    let width = if window_h > window_w { window_h * 16.0 / 9.0 } else { window_w };
    STANDARD_BACKDROP_WIDTHS
        .into_iter()
        .min_by(|a, b| (width - *a as f64).abs().total_cmp(&(width - *b as f64).abs()))
        .unwrap_or(1920)
}

/// Page backdrop URLs of an item: one per own backdrop tag, else one per parent backdrop tag,
/// each `/Items/{id}/Images/Backdrop/{index}?maxWidth&quality=90&tag` (X-026).
pub fn item_backdrop_urls(api: &Client, item: &BaseItemDto, max_width: u32) -> Vec<String> {
    let build = |id: &str, tags: &[String]| -> Vec<String> {
        tags.iter()
            .enumerate()
            .map(|(i, tag)| scaled_url(api, id, &ImageType::Backdrop, Some(i as i32), tag, Some(max_width)))
            .collect()
    };
    if let (Some(id), Some(tags)) = (non_empty(item.id.as_ref()), item.backdrop_image_tags.as_ref())
        && !tags.is_empty()
    {
        return build(id, tags);
    }
    if let (Some(pid), Some(tags)) = (non_empty(item.parent_backdrop_item_id.as_ref()), item.parent_backdrop_image_tags.as_ref())
        && !tags.is_empty()
    {
        return build(pid, tags);
    }
    Vec::new()
}

/// Logo for the details header / OSD: own Logo, else `ParentLogoItemId` + `ParentLogoImageTag`
/// (X-013); `maxWidth` + `quality=90`.
pub fn logo_image_url(api: &Client, item: &BaseItemDto, max_width: Option<u32>) -> Option<String> {
    let img = select_item_image(item, &ImageType::Logo)?;
    Some(scaled_url(api, &img.item_id, &ImageType::Logo, None, &img.tag, max_width))
}

/// Chapter (scene) image: `/Items/{id}/Images/Chapter/{index}?maxWidth&quality=90&tag` (X-014).
pub fn chapter_image_url(api: &Client, item_id: &str, index: i32, tag: &str, max_width: Option<u32>) -> String {
    scaled_url(api, item_id, &ImageType::Chapter, Some(index), tag, max_width)
}

/// List-view thumbnail: Primary of item → album → series → parent, square
/// `fillWidth = fillHeight = round(size × scale)`, no quality (X-010).
pub fn list_image_url(api: &Client, item: &BaseItemDto, size: Option<f64>, scale_factor: f64) -> Option<String> {
    let img = select_item_image(item, &ImageType::Primary)?;
    let fill = scaled_square(size, scale_factor);
    Some(api.get_item_image_url(
        &img.item_id,
        &ImageType::Primary,
        &GetItemImageParams { fill_width: fill, fill_height: fill, tag: Some(img.tag), ..Default::default() },
    ))
}

/// Channel logo in lists: `ChannelId` + `ChannelPrimaryImageTag` as a square Primary fill (X-011).
pub fn channel_image_url(api: &Client, item: &BaseItemDto, size: Option<f64>, scale_factor: f64) -> Option<String> {
    let img = image_ref(item.channel_id.as_ref(), ImageType::Primary, item.channel_primary_image_tag.as_ref())?;
    let fill = scaled_square(size, scale_factor);
    Some(api.get_item_image_url(
        &img.item_id,
        &ImageType::Primary,
        &GetItemImageParams { fill_width: fill, fill_height: fill, tag: Some(img.tag), ..Default::default() },
    ))
}

fn scaled_square(size: Option<f64>, scale_factor: f64) -> Option<i32> {
    let dpr = if scale_factor > 0.0 { scale_factor } else { 1.0 };
    size.filter(|s| *s > 0.0).map(|s| (s * dpr).round() as i32)
}

/// User avatar: `GET /UserImage?userId&tag` (the 10.9+ form of `/Users/{id}/Images/Primary`).
/// `None` when the user has no image (show the `person` icon instead; X-015).
pub fn user_image_url(api: &Client, user_id: &str, primary_image_tag: Option<&str>) -> Option<String> {
    let tag = primary_image_tag.filter(|t| !t.is_empty())?;
    Some(api.get_user_image_url(&GetUserImageParams {
        user_id: Some(user_id.to_string()),
        tag: Some(tag.to_string()),
        format: None,
    }))
}

// ---------------------------------------------------------------------------------------------
// Placeholders: blurhash, default colours and icons
// ---------------------------------------------------------------------------------------------

/// `item.ImageBlurHashes[type][tag]` (X-018).
pub fn item_blurhash(item: &BaseItemDto, ty: &ImageType, tag: &str) -> Option<String> {
    item.image_blur_hashes
        .as_ref()?
        .get(ty.as_str())?
        .get(tag)?
        .as_str()
        .map(str::to_string)
}

/// Average colour of a blurhash (its DC component), used as a flat placeholder. Decoding a single
/// pixel with `punch = 0` zeroes every AC component, leaving exactly the average. `None`
/// for invalid hashes.
pub fn blurhash_color(hash: &str) -> Option<[u8; 3]> {
    match blurhash::decode(hash, 1, 1, 0.0) {
        Ok(px) => px.first_chunk().copied(),
        Err(e) => {
            log::debug!("invalid blurhash {hash:?}: {e}");
            None
        }
    }
}

/// Decode a blurhash at 20×20 for a stretched placeholder (X-018). `None` for invalid hashes
/// (the element is then not blurhashable). Cheap enough to call off or on the UI thread.
pub fn blurhash_pixels(hash: &str) -> Option<Picture> {
    let n = BLURHASH_DECODE_SIZE;
    match blurhash::decode(hash, n, n, 1.0) {
        Ok(rgba) => Some(Picture { width: n, height: n, rgba }),
        Err(e) => {
            log::debug!("invalid blurhash {hash:?}: {e}");
            None
        }
    }
}

/// Image fade-in duration in ms (X-017): 150 with `fastFadein` (default, the Marquee image
/// fade), else 400.
pub fn fade_ms(fast_fadein: bool) -> i64 {
    if fast_fadein { 150 } else { 400 }
}

/// `getDefaultColorIndex`: 1..=5 chosen from the UTF-16 code unit in the middle of `name`
/// (sum of its decimal digits, last digit, mod 5, + 1); random without a name (X-020).
pub fn default_color_index(name: Option<&str>) -> u8 {
    match name.filter(|s| !s.is_empty()) {
        Some(s) => {
            let units: Vec<u16> = s.encode_utf16().collect();
            let code = units[units.len() / 2];
            let sum: u32 = code.to_string().bytes().map(|b| u32::from(b - b'0')).sum();
            ((sum % 10) % 5 + 1) as u8
        }
        None => {
            let r = std::collections::hash_map::RandomState::new().build_hasher().finish();
            (r % 5 + 1) as u8
        }
    }
}

/// `getLibraryIcon`: Material icon name for a library collection type (X-021). `None` (no
/// collection type) gives `ondemand_video`; unknown strings give `folder`.
pub fn library_icon(collection_type: Option<&str>) -> &'static str {
    match collection_type {
        None => "ondemand_video",
        Some("movies") => "movie",
        Some("music") => "music_note",
        Some("homevideos" | "photos") => "photo",
        Some("livetv") => "live_tv",
        Some("tvshows") => "tv",
        Some("trailers") => "theaters",
        Some("musicvideos") => "music_video",
        Some("books") => "book",
        Some("boxsets") => "video_library",
        Some("playlists") => "queue",
        Some("channels") => "videocam",
        Some(_) => "folder",
    }
}

/// `getItemTypeIcon`: Material icon name for an item type, or `default` (X-022).
pub fn item_type_icon(kind: Option<&BaseItemKind>, default: Option<&'static str>) -> Option<&'static str> {
    use BaseItemKind as K;
    let Some(kind) = kind else {
        return default;
    };
    match kind {
        K::MusicAlbum => Some("album"),
        K::MusicArtist | K::Person => Some("person"),
        K::Audio => Some("audiotrack"),
        K::Movie => Some("movie"),
        K::Episode | K::Series => Some("tv"),
        K::Program => Some("live_tv"),
        K::Book => Some("book"),
        K::Folder => Some("folder"),
        K::BoxSet => Some("video_library"),
        K::Playlist => Some("queue"),
        K::Photo => Some("photo"),
        K::PhotoAlbum => Some("photo_album"),
        _ => default,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn api() -> Client {
        let c = Client::new(jellyfin_api::DeviceInfo {
            client: "Kurara".into(),
            device: "test".into(),
            device_id: "dev".into(),
            version: "2.1.0".into(),
        })
        .unwrap();
        c.set_base_url(url::Url::parse("http://srv:8096").unwrap());
        c.set_token(Some("tok".into()));
        c
    }

    fn tags(pairs: &[(&str, &str)]) -> Option<HashMap<String, String>> {
        Some(pairs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect())
    }

    fn movie() -> BaseItemDto {
        BaseItemDto { id: Some("m1".into()), r#type: Some(BaseItemKind::Movie), ..Default::default() }
    }

    fn episode() -> BaseItemDto {
        BaseItemDto {
            id: Some("e1".into()),
            r#type: Some(BaseItemKind::Episode),
            series_id: Some("s1".into()),
            series_thumb_image_tag: Some("st".into()),
            series_primary_image_tag: Some("sp".into()),
            parent_backdrop_item_id: Some("s1".into()),
            parent_backdrop_image_tags: Some(vec!["sb".into()]),
            image_tags: tags(&[("Primary", "ep")]),
            ..Default::default()
        }
    }

    #[test]
    fn the_system_shows_the_series_the_album_or_the_film() {
        let path = |item: &BaseItemDto| Some(media_image_url(&api(), item)?.split("http://srv:8096").nth(1)?.to_owned());
        let ep = episode();
        assert_eq!(path(&ep).unwrap(), "/Items/s1/Images/Primary?tag=sp&maxWidth=512");
        // Without one of the series that of the season, then its own.
        let ep = BaseItemDto { series_primary_image_tag: None, season_id: Some("se".into()), parent_primary_image_tag: Some("pp".into()), ..ep };
        assert_eq!(path(&ep).unwrap(), "/Items/se/Images/Primary?tag=pp&maxWidth=512");
        assert_eq!(path(&BaseItemDto { parent_primary_image_tag: None, ..ep }).unwrap(), "/Items/e1/Images/Primary?tag=ep&maxWidth=512");
        let song = BaseItemDto {
            id: Some("a1".into()),
            r#type: Some(BaseItemKind::Audio),
            album_id: Some("al".into()),
            album_primary_image_tag: Some("at".into()),
            image_tags: tags(&[("Primary", "own")]),
            ..Default::default()
        };
        assert_eq!(path(&song).unwrap(), "/Items/al/Images/Primary?tag=at&maxWidth=512");
        // A film without a poster has a backdrop.
        let film = BaseItemDto { backdrop_image_tags: Some(vec!["b0".into(), "b1".into()]), ..movie() };
        assert_eq!(path(&film).unwrap(), "/Items/m1/Images/Backdrop/0?tag=b0&maxWidth=512");
        assert_eq!(path(&BaseItemDto { image_tags: tags(&[("Primary", "p")]), ..film }).unwrap(), "/Items/m1/Images/Primary?tag=p&maxWidth=512");
        assert_eq!(media_image_url(&api(), &movie()), None);
    }

    #[test]
    fn url_prefers_item_then_parent_backdrop() {
        let api = api();
        let mut item = BaseItemDto {
            backdrop_image_tags: Some(vec!["own0".into(), "own1".into()]),
            parent_backdrop_item_id: Some("p1".into()),
            parent_backdrop_image_tags: Some(vec!["par0".into()]),
            image_tags: tags(&[("Primary", "pri")]),
            ..movie()
        };
        let u = item_image_url(&api, &item, ImageType::Backdrop, 1280).unwrap();
        assert_eq!(
            u,
            "http://srv:8096/Items/m1/Images/Backdrop?quality=96&fillWidth=1280&fillHeight=720&tag=own0&ApiKey=tok"
        );
        let b = backdrop_image_url(&api, &item, Some(1920)).unwrap();
        assert_eq!(b, "http://srv:8096/Items/m1/Images/Backdrop/0?maxWidth=1920&quality=90&tag=own0&ApiKey=tok");
        assert_eq!(item_backdrop_urls(&api, &item, 1920).len(), 2);

        item.backdrop_image_tags = Some(vec![]);
        let u = item_image_url(&api, &item, ImageType::Backdrop, 1280).unwrap();
        assert!(u.starts_with("http://srv:8096/Items/p1/Images/Backdrop?"), "{u}");
        assert!(u.contains("tag=par0"), "{u}");
        let b = backdrop_image_url(&api, &item, None).unwrap();
        assert_eq!(b, "http://srv:8096/Items/p1/Images/Backdrop/0?tag=par0&ApiKey=tok");
        assert_eq!(item_backdrop_urls(&api, &item, 1280), vec![
            "http://srv:8096/Items/p1/Images/Backdrop/0?maxWidth=1280&quality=90&tag=par0&ApiKey=tok".to_string()
        ]);

        // X-012: no backdrops anywhere → the item's Primary; item_image_url(Backdrop) has none.
        item.parent_backdrop_image_tags = None;
        assert!(item_image_url(&api, &item, ImageType::Backdrop, 1280).is_none());
        assert!(backdrop_image_url(&api, &item, None).unwrap().contains("/Items/m1/Images/Primary?tag=pri"));
        assert!(item_backdrop_urls(&api, &item, 1280).is_empty());

        // Card rules 8/9: preferThumb uses own backdrop (forceName), parent backdrop only for episodes.
        let opts = CardImageOptions { prefer_thumb: true, ..Default::default() };
        let item = BaseItemDto { backdrop_image_tags: Some(vec!["own0".into()]), image_tags: None, ..movie() };
        let c = select_card_image(&item, &opts);
        assert_eq!(c.image.unwrap().tag, "own0");
        assert!(c.force_name);
        let ep = BaseItemDto { series_thumb_image_tag: None, image_tags: None, ..episode() };
        let c = select_card_image(&ep, &opts);
        let img = c.image.unwrap();
        assert_eq!((img.item_id.as_str(), img.image_type, img.tag.as_str()), ("s1", ImageType::Backdrop, "sb"));
    }

    #[test]
    fn series_thumb_fallback_for_episodes() {
        let api = api();
        let ep = episode();
        let u = item_image_url(&api, &ep, ImageType::Thumb, 400).unwrap();
        assert_eq!(u, "http://srv:8096/Items/s1/Images/Thumb?quality=96&fillWidth=400&fillHeight=225&tag=st&ApiKey=tok");

        // Card with preferThumb (Next Up / Continue Watching): rule 6.
        let opts = CardImageOptions {
            prefer_thumb: true,
            width: Some(300.0),
            scale_factor: 1.5,
            shape: Some(CardShape::OverflowBackdrop),
            ..Default::default()
        };
        let c = card_image(&api, &ep, &opts);
        assert_eq!(
            c.url.as_deref(),
            Some("http://srv:8096/Items/s1/Images/Thumb?quality=96&fillWidth=450&fillHeight=254&tag=st&ApiKey=tok")
        );
        assert!(!c.force_name);

        // inheritThumb=false ("use episode images"): the episode's own primary, title forced.
        let c = select_card_image(&ep, &CardImageOptions { inherit_thumb: Some(false), ..opts.clone() });
        let img = c.image.unwrap();
        assert_eq!((img.item_id.as_str(), img.tag.as_str()), ("e1", "ep"));
        assert!(c.force_name);

        // Own thumb wins over the series thumb.
        let own = BaseItemDto { image_tags: tags(&[("Thumb", "et")]), ..episode() };
        assert_eq!(select_card_image(&own, &opts).image.unwrap().tag, "et");
        assert_eq!(select_item_image(&own, &ImageType::Thumb).unwrap().item_id, "e1");

        // Primary list fallback: episode without image → series primary (X-010).
        let bare = BaseItemDto { image_tags: None, ..episode() };
        let p = list_image_url(&api, &bare, Some(80.0), 2.0).unwrap();
        assert_eq!(p, "http://srv:8096/Items/s1/Images/Primary?fillWidth=160&fillHeight=160&tag=sp&ApiKey=tok");

        // Rule 12 is skipped for an episode on a wide shape when no thumb inheritance applies.
        let c = select_card_image(
            &bare,
            &CardImageOptions { shape: Some(CardShape::Backdrop), inherit_thumb: Some(false), ..Default::default() },
        );
        assert!(c.image.is_none());
        let c = select_card_image(&bare, &CardImageOptions { shape: Some(CardShape::Portrait), ..Default::default() });
        assert_eq!(c.image.unwrap().tag, "sp");
    }

    #[test]
    fn debug_shows_no_token() {
        let item = BaseItemDto { image_tags: tags(&[("Primary", "p")]), ..movie() };
        let c = card_image(&api(), &item, &CardImageOptions::default());
        assert!(c.url.as_ref().unwrap().ends_with("ApiKey=tok"));
        let shown = format!("{c:?}");
        assert!(shown.contains("/Items/m1/Images/Primary") && !shown.contains("ApiKey=tok"), "{shown}");
    }

    #[test]
    fn card_primary_cover_and_height() {
        let api = api();
        let item = BaseItemDto { image_tags: tags(&[("Primary", "p")]), primary_image_aspect_ratio: Some(0.7), ..movie() };
        let opts = CardImageOptions { width: Some(200.0), shape: Some(CardShape::Portrait), ..Default::default() };
        let c = card_image(&api, &item, &opts);
        assert!(c.cover_image);
        assert_eq!(
            c.url.as_deref(),
            Some("http://srv:8096/Items/m1/Images/Primary?quality=96&fillWidth=200&fillHeight=286&tag=p&ApiKey=tok")
        );
        // Square primary on a backdrop card is contained.
        let sq = BaseItemDto { primary_image_aspect_ratio: Some(1.0), ..item.clone() };
        let c = select_card_image(&sq, &CardImageOptions { shape: Some(CardShape::Backdrop), ..opts.clone() });
        assert!(!c.cover_image);
        // Episode with ChildCount 0 skips its own primary (rule 11) and takes the series one.
        let ep = BaseItemDto { child_count: Some(0), ..episode() };
        assert_eq!(select_card_image(&ep, &opts).image.unwrap().tag, "sp");
        // Album fallback (rule 15).
        let song = BaseItemDto {
            id: Some("a1".into()),
            r#type: Some(BaseItemKind::Audio),
            album_id: Some("al".into()),
            album_primary_image_tag: Some("alp".into()),
            ..Default::default()
        };
        assert_eq!(select_card_image(&song, &opts).image.unwrap().item_id, "al");
        // Blurhash lookup for the chosen image.
        let mut bh = item.clone();
        bh.image_blur_hashes =
            Some(HashMap::from([("Primary".to_string(), serde_json::json!({"p": "LEHV6nWB2yk8pyo0adR*.7kCMdnj"}))]));
        assert_eq!(card_image(&api, &bh, &opts).blurhash.as_deref(), Some("LEHV6nWB2yk8pyo0adR*.7kCMdnj"));
    }

    #[test]
    fn blurhash_average() {
        let (w, h) = (8u32, 8u32);
        let px: Vec<u8> = (0..w * h).flat_map(|_| [200u8, 100, 50, 255]).collect();
        let hash = blurhash::encode(4, 3, w, h, &px).unwrap();
        for (got, want) in blurhash_color(&hash).unwrap().into_iter().zip([200, 100, 50]) {
            assert!((i32::from(got) - want).abs() <= 1, "{got} vs {want}");
        }
        assert_eq!(blurhash_color("nope"), None);
        assert!(blurhash_pixels("nope").is_none());
        let p = blurhash_pixels(&hash).unwrap();
        assert_eq!((p.width, p.height), (20, 20));
    }

    #[test]
    fn helpers_match_web() {
        assert_eq!(default_color_index(Some("Movie")), 1);
        assert_eq!(default_color_index(Some("Avatar")), 4);
        assert!((1..=5).contains(&default_color_index(None)));
        assert_eq!(shape_aspect("overflowPortrait"), Some(ASPECT_PORTRAIT));
        assert_eq!(CardShape::MixedBackdrop.aspect(), Some(ASPECT_BACKDROP));
        assert_eq!(CardShape::AutoVertical.aspect(), None);
        let it = |r: f64| BaseItemDto { primary_image_aspect_ratio: Some(r), ..Default::default() };
        assert_eq!(primary_aspect_ratio(&[it(0.68), it(0.7), it(0.0)]), Some(2.0 / 3.0));
        assert_eq!(primary_aspect_ratio(&[it(1.7), it(1.8)]), Some(16.0 / 9.0));
        assert_eq!(primary_aspect_ratio(&[it(3.0)]), Some(3.0));
        assert_eq!(primary_aspect_ratio(&[]), None);
        assert_eq!(backdrop_max_width(1366.0, 768.0), 1440);
        assert_eq!(backdrop_max_width(1300.0, 700.0), 1280);
        assert_eq!(backdrop_max_width(1000.0, 1200.0), 1920); // portrait: 1200 * 16/9 = 2133
        assert_eq!(library_icon(Some("channels")), "videocam");
        assert_eq!(library_icon(None), "ondemand_video");
        assert_eq!(item_type_icon(Some(&BaseItemKind::PhotoAlbum), None), Some("photo_album"));
        assert_eq!(item_type_icon(Some(&BaseItemKind::Trailer), Some("folder")), Some("folder"));
        let api = api();
        assert_eq!(
            user_image_url(&api, "u1", Some("t")).unwrap(),
            "http://srv:8096/UserImage?userId=u1&tag=t&ApiKey=tok"
        );
        assert!(user_image_url(&api, "u1", None).is_none());
        assert_eq!(
            chapter_image_url(&api, "m1", 3, "ct", Some(400)),
            "http://srv:8096/Items/m1/Images/Chapter/3?maxWidth=400&quality=90&tag=ct&ApiKey=tok"
        );
        let ch = BaseItemDto { channel_id: Some("c1".into()), channel_primary_image_tag: Some("cp".into()), ..movie() };
        assert_eq!(
            channel_image_url(&api, &ch, Some(40.0), 1.0).unwrap(),
            "http://srv:8096/Items/c1/Images/Primary?fillWidth=40&fillHeight=40&tag=cp&ApiKey=tok"
        );
        let logo = BaseItemDto { parent_logo_item_id: Some("s1".into()), parent_logo_image_tag: Some("sl".into()), ..episode() };
        assert!(logo_image_url(&api, &logo, Some(300)).unwrap().starts_with("http://srv:8096/Items/s1/Images/Logo?"));
    }
}
