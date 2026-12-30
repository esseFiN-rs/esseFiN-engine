//! What the pages made of rows share: a title, items and how their cards look.

use std::sync::Arc;

use jellyfin_api::models::{BaseItemDto, MediaType};

use super::cards::CardOptions;
use super::route::Route;

/// A title that the interface puts into the user's language.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum Title {
    #[default]
    None,
    Key(&'static str),
    KeyArgs(&'static str, Vec<String>),
    /// A name from the server.
    Text(String),
}

impl Title {
    pub fn text(&self, tr_args: &dyn Fn(&str, &[&str]) -> String) -> String {
        match self {
            Title::None => String::new(),
            Title::Key(key) => tr_args(key, &[]),
            Title::KeyArgs(key, args) => tr_args(key, &args.iter().map(String::as_str).collect::<Vec<_>>()),
            Title::Text(text) => text.clone(),
        }
    }
}

/// What a click on a card does.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CardAction {
    /// Opens the item ([`super::route::route_for_item`]).
    #[default]
    Link,
    Play,
    /// Plays a mix that starts with the item.
    InstantMix,
    /// Plays the row from this item on.
    PlayAllFromHere,
    None,
}

/// The action for one item: a photo is shown at once, a folder is opened (LIB-044, LIB-200).
pub fn item_action(default: CardAction, item: &BaseItemDto) -> CardAction {
    if default == CardAction::Play && item.is_folder == Some(true) {
        CardAction::Link
    } else if item.media_type == Some(MediaType::Photo) {
        CardAction::Play
    } else {
        default
    }
}

/// Items under a title.
#[derive(Debug, Clone)]
pub struct ItemRow {
    /// The same after a refresh, so that the interface keeps its place.
    pub id: String,
    pub title: Title,
    /// Where the title leads.
    pub link: Option<Route>,
    pub items: Arc<Vec<BaseItemDto>>,
    pub card: CardOptions,
    pub click: CardAction,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn photos_open_and_folders_do_not_play() {
        let photo = BaseItemDto { media_type: Some(MediaType::Photo), ..Default::default() };
        let folder = BaseItemDto { is_folder: Some(true), ..Default::default() };
        assert_eq!(item_action(CardAction::Link, &photo), CardAction::Play);
        assert_eq!(item_action(CardAction::Play, &folder), CardAction::Link);
        assert_eq!(item_action(CardAction::InstantMix, &BaseItemDto::default()), CardAction::InstantMix);
    }

    #[test]
    fn titles_in_words() {
        let tr = |key: &str, args: &[&str]| format!("{key}({})", args.join(","));
        assert_eq!(Title::Key("NextUp").text(&tr), "NextUp()");
        assert_eq!(Title::KeyArgs("MoreFromValue", vec!["Season 1".into()]).text(&tr), "MoreFromValue(Season 1)");
        assert_eq!(Title::Text("Drama".into()).text(&tr), "Drama");
    }
}
