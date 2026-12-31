//! What the interface draws of a library or a list: cards, and the rows of the list view. They
//! are made for the items on the screen only, whenever these come into view.

use std::ops::Range;

use chrono::{DateTime, Utc};
use jellyfin_api::models::BaseItemDto;

use super::list_rows::{self, ListOptions};
use super::service::LibraryState;
use crate::jellyfin::cards::{self, CardModel, CardOptions};
use crate::jellyfin::images::CardShape;
use crate::jellyfin::mediainfo::{self, Chip};
use crate::jellyfin::rows::{CardAction, ItemRow, item_action};
use crate::jellyfin::session::Session;
use crate::jellyfin::spoilers;

/// What the interface knows and the engine does not.
#[derive(Clone, Copy)]
pub struct Draw<'a> {
    /// Of a card, before `scale`.
    pub width: f64,
    pub scale: f64,
    pub locale: &'a str,
    pub now: DateTime<Utc>,
    pub tr_args: &'a dyn Fn(&str, &[&str]) -> String,
}

/// How the items are shown.
#[derive(Clone, Debug)]
pub struct Look {
    pub card: CardOptions,
    /// Some: as a list.
    pub rows: Option<ListOptions>,
    /// Of all cards. It stays as long as the list does.
    pub shape: CardShape,
    pub cover: bool,
}

impl Default for Look {
    fn default() -> Self {
        Self::new(Default::default(), &[])
    }
}

impl Look {
    pub(super) fn new((card, rows): (CardOptions, Option<ListOptions>), head: &[BaseItemDto]) -> Self {
        let (shape, cover) = cards::resolve_shape(head, &card);
        Self { card, rows, shape, cover }
    }
}

/// A row of the list view.
#[derive(Clone, Debug, PartialEq)]
pub struct ListRow {
    pub id: String,
    /// The first one is the title.
    pub lines: Vec<String>,
    pub picture: Option<String>,
    pub blurhash: Option<String>,
    /// In place of a picture.
    pub icon: String,
    /// Year, length, rating …, at the side.
    pub info: Vec<Chip>,
    /// Stands above this row (LIB-217).
    pub header: Option<String>,
    pub played: bool,
    pub favorite: bool,
    /// 0 to 1, negative without any.
    pub progress: f32,
    pub badge: String,
    pub played_button: bool,
    pub favorite_button: bool,
    pub more_button: bool,
}

fn card(session: &Session, item: &BaseItemDto, look: (&CardOptions, CardShape, bool), draw: &Draw) -> CardModel {
    let (options, shape, cover) = look;
    let options = CardOptions { width: draw.width, scale_factor: draw.scale, ..options.clone() };
    // Not under the title of its season: the season belongs to the name.
    let shown = session.covered(item, true, draw.tr_args);
    let mut card = cards::build(&session.client, &shown, shape, cover, &options, draw.locale, draw.now, draw.tr_args);
    if session.is_hidden(item) {
        spoilers::soften(&mut card, item);
    }
    card
}

/// The cards of one row of suggestions, genres or days.
pub fn row_cards(session: &Session, row: &ItemRow, draw: &Draw) -> Vec<CardModel> {
    let (shape, cover) = cards::resolve_shape(&row.items, &row.card);
    row.items.iter().map(|i| card(session, i, (&row.card, shape, cover), draw)).collect()
}

/// The same for a search: whoever looks for an episode by its name knows it, so nothing is covered
/// (KUR-036).
pub fn open_row_cards(session: &Session, row: &ItemRow, draw: &Draw) -> Vec<CardModel> {
    let (shape, cover) = cards::resolve_shape(&row.items, &row.card);
    let options = CardOptions { width: draw.width, scale_factor: draw.scale, ..row.card.clone() };
    row.items.iter().map(|i| cards::build(&session.client, i, shape, cover, &options, draw.locale, draw.now, draw.tr_args)).collect()
}

impl LibraryState {
    /// None: item `i` was not read yet.
    pub fn card(&self, session: &Session, i: usize, draw: &Draw) -> Option<CardModel> {
        let look = (&self.look.card, self.look.shape, self.look.cover);
        self.items.get(i).map(|item| card(session, item, look, draw))
    }

    pub fn cards(&self, session: &Session, range: Range<usize>, draw: &Draw) -> Vec<Option<CardModel>> {
        range.map(|i| self.card(session, i, draw)).collect()
    }

    /// What stands above row `i` of the list view, where another group begins.
    pub fn header(&self, i: usize, tr_args: &dyn Fn(&str, &[&str]) -> String) -> Option<String> {
        let by = self.look.rows.as_ref()?.index.as_deref()?;
        let of = |item: &BaseItemDto| list_rows::list_index(item, by, tr_args);
        let above = i.checked_sub(1).and_then(|i| self.items.get(i)).map(of);
        Some(of(self.items.get(i)?)).filter(|h| !h.is_empty() && above.as_ref() != Some(h))
    }

    /// Row `i` of the list view.
    pub fn row(&self, session: &Session, i: usize, draw: &Draw) -> Option<ListRow> {
        let (item, look) = (self.items.get(i)?, self.look.rows.as_ref()?);
        let hidden = session.is_hidden(item);
        let shown = session.covered(item, true, draw.tr_args);
        let guide = |kind: &str| session.settings.guide_indicator(kind);
        let tr = |key: &str| (draw.tr_args)(key, &[]);
        let words = mediainfo::Ctx { tr: &tr, tr_args: draw.tr_args, locale: draw.locale, now: draw.now, guide_indicator: &guide };
        let mut card = card(session, item, (&self.look.card, self.look.shape, self.look.cover), draw);
        let (played_button, favorite_button) = list_rows::row_buttons(item, look);
        Some(ListRow {
            lines: list_rows::list_lines(&shown, look, draw.tr_args),
            picture: if hidden { None } else { list_rows::list_image(&session.client, &shown, look, draw.scale) },
            blurhash: card.blurhash.take(),
            icon: card.icon,
            info: mediainfo::primary(&shown, mediainfo::Options::list_side(), &words),
            header: self.header(i, draw.tr_args),
            played: card.played,
            favorite: card.favorite,
            progress: card.progress,
            badge: card.badge,
            played_button,
            favorite_button,
            more_button: look.more_button,
            id: card.id,
        })
    }

    /// What a click on item `i` does.
    pub fn click(&self, i: usize) -> CardAction {
        self.items.get(i).map_or(CardAction::None, |item| item_action(self.look.rows.as_ref().map_or(self.click, |r| r.action), item))
    }
}
