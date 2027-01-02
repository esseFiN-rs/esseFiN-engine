//! Putting items into a collection or a playlist, one that is there or a new one. The program shows
//! a dialog with [`Adding::places`], a field for a name and, for playlists, the play queue.

use std::sync::Arc;
use std::time::Duration;

use futures_util::{StreamExt, stream};
use jellyfin_api::generated::api::{AddItemToPlaylistParams, CreateCollectionParams, CreatePlaylistParams, GetItemsParams, GetUserViewsParams};
use jellyfin_api::models::{BaseItemDto, BaseItemKind as K, CollectionType, CreatePlaylistDto, ItemFields, ItemSortBy, SortOrder};
use jellyfin_api::{Client, Error};
use serde_json::json;
use tokio::time::timeout;

use super::item_menu::{Failure, entries, right};
use super::items;
use super::live::News;
use super::route::{DetailsTarget, Route};
use super::session::Session;
use crate::runtime;

/// The ids stand in the address of a request, which may not be of any length.
const PART: usize = 100;
/// Requests at the same time.
const AT_ONCE: usize = 6;
/// The pages do without the name of their library after this.
const VIEWS_WAIT: Duration = Duration::from_secs(5);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AddTo {
    Collection,
    Playlist,
}

impl AddTo {
    /// Whether this user may add to one, or make one. (A playlist is the user's own.)
    pub fn allowed(self, session: &Session) -> bool {
        let collections = || session.policy().is_some_and(|p| p.is_administrator == Some(true) || p.enable_collection_management == Some(true));
        self == AddTo::Playlist || collections()
    }

    /// Whether there is a place in it for this one.
    pub(super) fn takes(self, item: &BaseItemDto) -> bool {
        match self {
            AddTo::Collection => items::supports_adding_to_collection(item),
            AddTo::Playlist => items::supports_adding_to_playlist(item),
        }
    }

    fn kind(self) -> K {
        match self {
            AddTo::Collection => K::BoxSet,
            AddTo::Playlist => K::Playlist,
        }
    }
}

/// What is to be added, and to which of the two. Without any item it is only for a new one.
#[derive(Clone)]
pub struct Adding {
    session: Arc<Session>,
    pub to: AddTo,
    items: Vec<BaseItemDto>,
    /// Ids of more, selected in a list that has not read them.
    unread: Vec<String>,
}

/// A collection or a playlist that the user may add to.
#[derive(Clone, Debug)]
pub struct Place {
    pub id: String,
    pub name: String,
    /// For its picture.
    pub item: BaseItemDto,
}

/// It is done: a text to say, as a key with the name that goes into it, and the page to open.
#[derive(Clone, Debug)]
pub struct Added {
    pub text_key: &'static str,
    pub name: String,
    pub route: Route,
}

/// The places whose names have every word of `text`, in the same order.
pub fn matching<'a>(places: &'a [Place], text: &str) -> Vec<&'a Place> {
    let words: Vec<String> = text.split_whitespace().map(str::to_lowercase).collect();
    places.iter().filter(|p| words.iter().all(|w| p.name.to_lowercase().contains(w))).collect()
}

impl Adding {
    /// "New" in a library of collections or playlists: nothing is in it at first.
    pub fn nothing(session: Arc<Session>, to: AddTo) -> Self {
        Self::of(session, to, Vec::new(), Vec::new())
    }

    pub(super) fn of(session: Arc<Session>, to: AddTo, items: Vec<BaseItemDto>, unread: Vec<String>) -> Self {
        Self { session, to, items, unread }
    }

    pub fn count(&self) -> usize {
        self.items.len() + self.unread.len()
    }

    /// "Add to play queue" stands above the playlists while something plays (`playing`).
    pub fn offers_queue(&self, playing: bool) -> bool {
        self.to == AddTo::Playlist && self.count() > 0 && (!self.unread.is_empty() || self.items.iter().any(|i| entries::can_queue(i, playing))) && playing
    }

    /// The items themselves, for the play queue.
    pub async fn items(&self) -> Result<Vec<BaseItemDto>, Failure> {
        let mut all = self.items.clone();
        for ids in self.unread.chunks(PART) {
            let params = GetItemsParams { user_id: Some(self.session.user_id()), ids: Some(ids.to_vec()), ..Default::default() };
            let found = self.session.client.get_items(&params).await.map_err(|e| failed("items to add", &e))?;
            all.extend(found.items.unwrap_or_default());
        }
        Ok(all)
    }

    /// Those that the user may add to, the newest first.
    pub async fn places(&self) -> Result<Vec<Place>, Failure> {
        let (client, user) = (&self.session.client, self.session.user_id());
        let params = GetItemsParams {
            user_id: Some(user.clone()),
            include_item_types: Some(vec![self.to.kind()]),
            recursive: Some(true),
            sort_by: Some(vec![ItemSortBy::DateCreated, ItemSortBy::SortName]),
            sort_order: Some(vec![SortOrder::Descending, SortOrder::Ascending]),
            fields: Some(vec![ItemFields::DateCreated, ItemFields::PrimaryImageAspectRatio]),
            enable_total_record_count: Some(false),
            ..Default::default()
        };
        let found = client.get_items(&params).await.map_err(|e| failed("places to add to", &e))?.items.unwrap_or_default();
        let all = found.into_iter().filter_map(|item| Some(Place { id: item.id.clone()?, name: item.name.clone().unwrap_or_default(), item }));
        if self.to == AddTo::Collection {
            return Ok(all.collect());
        }
        // (Others show their playlists too. Where the question fails, adding says why it cannot be.)
        let may = async |place: Place| (right(client.get_playlist_user(&place.id, &user).await) != Some(false)).then_some(place);
        let all: Vec<_> = stream::iter(all.map(may)).buffered(AT_ONCE).collect().await;
        Ok(all.into_iter().flatten().collect())
    }

    /// What is in it already is the server's to know: it stays there once.
    pub async fn add(&self, place: &Place) -> Result<Added, Failure> {
        let whole = self.send(&place.id, &self.ids()).await?;
        self.tell(None);
        Ok(self.added(if whole { "AddedToValue" } else { "AddedInPartToValue" }, &place.id, &place.name))
    }

    /// A new one with this name, and with the items in it. Only its own user sees a new playlist.
    pub async fn create(&self, name: &str) -> Result<Added, Failure> {
        let (client, name, mut ids) = (&self.session.client, name.trim(), self.ids());
        if name.is_empty() {
            return Err("NameIsMissing");
        }
        let (id, rest) = match self.to {
            AddTo::Collection => {
                let rest = ids.split_off(ids.len().min(PART));
                let params = CreateCollectionParams { name: Some(name.to_owned()), ids: (!ids.is_empty()).then_some(ids), ..Default::default() };
                (client.create_collection(&params).await.map(|made| made.id), rest)
            }
            AddTo::Playlist => {
                let body = CreatePlaylistDto { name: Some(name.to_owned()), ids: Some(ids), user_id: Some(self.session.user_id()), is_public: Some(false), ..Default::default() };
                (client.create_playlist(&CreatePlaylistParams::default(), &body).await.map(|made| made.id), Vec::new())
            }
        };
        let id = id.map_err(|e| failed("new place", &e))?.ok_or("AddingFailed")?;
        // (It is there by now: a second try would make another one.)
        let whole = rest.is_empty() || self.send(&id, &rest).await.unwrap_or(false);
        self.tell(Some(&id));
        let text_key = match whole {
            false => "AddedInPartToValue",
            true if self.count() == 0 => "CreatedValue",
            true => "AddedToValue",
        };
        Ok(self.added(text_key, &id, name))
    }

    fn ids(&self) -> Vec<String> {
        self.items.iter().filter_map(|i| i.id.clone()).chain(self.unread.iter().cloned()).collect()
    }

    /// False: some of them are in it, and then the server took no more.
    async fn send(&self, place: &str, ids: &[String]) -> Result<bool, Failure> {
        for (n, part) in ids.chunks(PART).enumerate() {
            if let Err(e) = send(&self.session.client, self.to, place, part, &self.session.user_id()).await {
                let why = failed("adding", &e);
                return if n == 0 { Err(why) } else { Ok(false) };
            }
        }
        Ok(true)
    }

    fn added(&self, text_key: &'static str, id: &str, name: &str) -> Added {
        let route = Route::Details(DetailsTarget::item(id, Some(self.session.server.id.clone())));
        Added { text_key, name: name.to_owned(), route }
    }

    /// The pages follow at once: the server says it much later, if at all.
    fn tell(&self, new: Option<&str>) {
        let teller = self.session.live.teller();
        // An error only says that nobody listens.
        _ = teller.send(News::Marked);
        let Some(new) = new.map(str::to_owned) else { return };
        let (session, kind) = (self.session.clone(), if self.to == AddTo::Collection { CollectionType::Boxsets } else { CollectionType::Playlists });
        runtime::handle().spawn(async move {
            let params = GetUserViewsParams { user_id: Some(session.user_id()), ..Default::default() };
            let views = timeout(VIEWS_WAIT, session.client.get_user_views(&params)).await.ok().and_then(Result::ok).and_then(|v| v.items).unwrap_or_default();
            let folders: Vec<String> = views.into_iter().filter(|v| v.collection_type.as_ref() == Some(&kind)).filter_map(|v| v.id).collect();
            _ = teller.send(News::Message(Arc::new(json!({ "MessageType": "LibraryChanged", "Data": { "ItemsAdded": [new], "FoldersAddedTo": folders } }))));
        });
    }
}

async fn send(client: &Client, to: AddTo, place: &str, ids: &[String], user: &str) -> Result<(), Error> {
    match to {
        AddTo::Collection => client.add_to_collection(place, ids).await,
        AddTo::Playlist => client.add_item_to_playlist(place, &AddItemToPlaylistParams { ids: Some(ids.to_vec()), user_id: Some(user.to_owned()), ..Default::default() }).await,
    }
}

/// Why, as the key of a text.
fn failed(what: &str, e: &Error) -> Failure {
    log::warn!("{what}: {e}");
    match e.status().map(|s| s.as_u16()) {
        Some(401 | 403) => "AddingNotAllowed",
        Some(404) => "ItemGone",
        Some(_) => "AddingFailed",
        None => "AddingNoAnswer",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::text::is_known;

    #[test]
    fn places_are_found_by_their_words() {
        let all: Vec<Place> = ["Evening list", "Films by the sea", "Élan"].map(|n| Place { id: n.into(), name: n.into(), item: BaseItemDto::default() }).into();
        let of = |text: &str| matching(&all, text).into_iter().map(|p| p.name.as_str()).collect::<Vec<_>>();
        assert_eq!(of(" "), ["Evening list", "Films by the sea", "Élan"]);
        assert_eq!((of("SEA films"), of("élan"), of("list sea")), (vec!["Films by the sea"], vec!["Élan"], vec![]));
    }

    #[test]
    fn every_text_is_known() {
        let all = ["AddedToValue", "AddedInPartToValue", "CreatedValue", "NameIsMissing", "AddingFailed", "AddingNotAllowed", "AddingNoAnswer", "ItemGone"];
        all.iter().for_each(|key| assert!(is_known(key), "{key}"));
    }
}
