//! The menu of an item (ITEM-081…ITEM-114, KUR-025…KUR-028): what it offers this user, and what
//! comes of a choice.
//!
//! What the engine can do itself is done here. For the rest a choice says what to hand to the
//! player or which page to open.

pub mod entries;
pub mod media_info;

use std::sync::Arc;
use std::time::Duration;

use chrono::Utc;
use jellyfin_api::generated::api::{GetAncestorsParams, GetItemParams, RefreshItemParams, RemoveItemFromPlaylistParams};
use jellyfin_api::models::{BaseItemDto, BaseItemKind as K, MediaSourceInfo, MetadataRefreshMode};
use jellyfin_api::{Client, Error};
use serde_json::json;
use tokio::time::timeout;

pub use entries::{Action, Entry, Env, Options, PlaylistEntry, State, Timer, play_menu, sentence_case};

use super::adding::{AddTo, Adding};
use super::details::sections::{Section, Within};
use super::items;
use super::live::News;
use super::route::{DetailsTarget, Route, route_for_item};
use super::session::Session;
use super::start::{self, Start};

/// The key of a text to say: it did not work.
pub type Failure = &'static str;

/// The menu waits so long for the server before it opens with what is known. It does not change
/// while it is open.
pub const WAIT: Duration = Duration::from_millis(150);

/// Deleting goes on without knowing the folders of the item after this.
const FOLDERS_WAIT: Duration = Duration::from_secs(2);

/// A menu that is open.
#[derive(Clone)]
pub struct Menu {
    session: Arc<Session>,
    options: Options,
    /// As the server has it now, else as the card had it.
    pub item: BaseItemDto,
    /// With a line between them.
    pub groups: Vec<Vec<Entry>>,
}

/// What comes of a choice.
#[derive(Clone)]
pub enum Chosen {
    /// It is done, or it will be: [`Marks::events`](super::marks::Marks::events) tells the rest,
    /// and the pages follow by themselves.
    Done,
    /// It is not in this menu, or it is off.
    Nothing,
    /// It comes with this stage.
    NotYet(u8),
    Failed(Failure),
    Play(Start),
    /// Into the player's queue: at its end, or after what plays now.
    Queue { item: BaseItemDto, next: bool },
    StopPlayback,
    ClearQueue,
    /// The player keeps what is remembered.
    ForgetShow,
    Select,
    Open(Route),
    /// Into the clipboard; say "LinkCopied" then, or "CopyStreamURLHoldsSignIn" for a secret one.
    /// Where that fails, show it.
    Copy {
        text: String,
        /// Whoever has it can act as this user: never write it down.
        secret: bool,
    },
    MediaInfo(Vec<MediaSourceInfo>),
    AskDelete(Delete),
    AskRefresh(Refresh),
}

/// Opens the menu, after 150 ms at most. Without any group there is no menu.
pub async fn open(session: Arc<Session>, card: BaseItemDto, options: Options, env: &Env) -> Menu {
    open_within(session, card, options, env, WAIT).await
}

pub async fn open_within(session: Arc<Session>, card: BaseItemDto, options: Options, env: &Env, wait: Duration) -> Menu {
    let user = session.user_id();
    let id = options.version.clone().or(card.id.clone());
    let ask = id.as_deref().filter(|_| options.timer.is_none() && !env.offline);
    let fresh = async {
        let params = GetItemParams { user_id: Some(user.clone()) };
        timeout(wait, session.client.get_item(ask?, &params)).await.ok()?.ok()
    };
    let right = async {
        let playlist = ask.filter(|_| card.r#type == Some(K::Playlist))?;
        timeout(wait, session.client.get_playlist_user(playlist, &user)).await.ok().and_then(right)
    };
    let (fresh, may_edit) = futures_util::future::join(fresh, right).await;
    let mut item = match fresh {
        // Only the playlist itself knows its entries.
        Some(fresh) => BaseItemDto { playlist_item_id: card.playlist_item_id, ..fresh },
        None => BaseItemDto { id, ..card },
    };
    session.marks.overlay(std::slice::from_mut(&mut item));
    let policy = session.policy();
    let known = entries::Known { policy: policy.as_ref(), hidden: session.is_hidden(&item), may_edit: may_edit != Some(false), now: Utc::now() };
    let groups = entries::groups(&item, &options, env, &known);
    Menu { session, options, item, groups }
}

/// What the server says about the right to a playlist. None: it said nothing.
pub(super) fn right(answer: jellyfin_api::Result<jellyfin_api::models::PlaylistUserPermissions>) -> Option<bool> {
    match answer {
        Ok(right) => Some(right.can_edit == Some(true)),
        // It does not find the playlist for those who only see it.
        Err(e) => matches!(e.status().map(|s| s.as_u16()), Some(403 | 404)).then_some(false),
    }
}

/// Whether the user may change a playlist. Where the question fails, no.
pub async fn playlist_right(client: &Client, playlist: &str, user: &str) -> bool {
    let answer = client.get_playlist_user(playlist, user).await;
    if let Err(e) = &answer {
        log::debug!("no right to change the playlist: {e}");
    }
    right(answer) == Some(true)
}

impl Options {
    /// For item `i` of a list on the page of an item.
    pub fn in_section(section: &Section, i: usize) -> Self {
        let items = &section.row.items;
        let has_id = |i: &&BaseItemDto| i.id.is_some();
        let from_here = items.get(i).filter(|i| i.r#type == Some(K::Season) || i.is_folder != Some(true)).map(|_| {
            let before = items[..i].iter().filter(has_id).count();
            Start::list(items.iter().filter(has_id).cloned().collect(), before)
        });
        let (collection, playlist_entry) = match &section.within {
            Within::Collection(id) => (Some(id.clone()), None),
            Within::Playlist { id, may_edit: true } => (None, Some(PlaylistEntry { playlist: id.clone(), index: i, count: items.len() })),
            _ => (None, None),
        };
        Options { from_here, collection, playlist_entry, ..Default::default() }
    }
}

impl Menu {
    pub fn is_empty(&self) -> bool {
        self.groups.is_empty()
    }

    /// For "Add to collection" and "Add to playlist", which are ready with [`Env::adds`]: what the
    /// dialog is about. [`Menu::choose`] does nothing then.
    pub fn adding(&self, action: Action) -> Option<Adding> {
        let to = match action {
            Action::AddToCollection => AddTo::Collection,
            Action::AddToPlaylist => AddTo::Playlist,
            _ => return None,
        };
        let ready = self.groups.iter().flatten().any(|e| e.action == action && e.state == State::Ready);
        ready.then(|| Adding::of(self.session.clone(), to, vec![self.item.clone()], Vec::new()))
    }

    pub async fn choose(&self, action: Action) -> Chosen {
        let Some(entry) = self.groups.iter().flatten().find(|e| e.action == action) else { return Chosen::Nothing };
        match entry.state {
            State::Ready => {}
            State::NeedsServer => return Chosen::Failed("NeedsServer"),
            State::Later(stage) => return Chosen::NotYet(stage),
        }
        let (s, item) = (&self.session, &self.item);
        let played = |r: Result<Start, _>| r.map_or_else(Chosen::Failed, Chosen::Play);
        let page = |id: Option<&String>| id.map_or(Chosen::Nothing, |id| Chosen::Open(Route::Details(DetailsTarget::item(id.clone(), item.server_id.clone()))));
        match action {
            Action::Resume if item.r#type == Some(K::Program) => played(start::channel_of(s, item).await),
            Action::Resume => Chosen::Play(Start::resume(item.clone())),
            Action::PlayFromBeginning => Chosen::Play(Start::from_beginning(item.clone())),
            Action::PlayAllFromHere => self.options.from_here.clone().map_or(Chosen::Nothing, Chosen::Play),
            Action::Shuffle => Chosen::Play(Start::shuffled(item.clone())),
            Action::InstantMix => played(start::mix(s, item).await),
            Action::MarkPlayed | Action::MarkUnplayed => {
                s.marks.played(item, action == Action::MarkPlayed);
                Chosen::Done
            }
            Action::Favorite | Action::Unfavorite => {
                s.marks.favorite(item, action == Action::Favorite);
                Chosen::Done
            }
            Action::MarkEarlier => {
                s.marks.earlier_played(item);
                Chosen::Done
            }
            Action::RemoveFromResume => {
                s.marks.forget_position(item);
                Chosen::Done
            }
            Action::Reveal => {
                s.reveal(item);
                Chosen::Done
            }
            Action::GoToSeries => page(item.series_id.as_ref()),
            Action::GoToSeason => page(item.season_id.as_ref()),
            Action::Album => page(item.album_id.as_ref()),
            Action::Artist => page(item.album_artists.iter().flatten().find_map(|a| a.id.as_ref())),
            // The page of the song has them.
            Action::Lyrics => Chosen::Open(route_for_item(item, None)),
            Action::ForgetShow => Chosen::ForgetShow,
            Action::StopPlayback => Chosen::StopPlayback,
            Action::ClearQueue => Chosen::ClearQueue,
            Action::Queue | Action::QueueNext => Chosen::Queue { item: item.clone(), next: action == Action::QueueNext },
            Action::Select => Chosen::Select,
            Action::CopyStream => Chosen::Copy { text: s.client.get_download_url(&self.id()), secret: true },
            Action::Share => match s.client.base_url() {
                Some(base) => {
                    let (base, server) = (base.as_str().trim_end_matches('/'), item.server_id.as_deref().unwrap_or_default());
                    Chosen::Copy { text: format!("{base}/web/#/details?id={}&serverId={server}", self.id()), secret: false }
                }
                None => Chosen::Nothing,
            },
            Action::MoreMediaInfo => self.media_info().await,
            Action::Delete => Chosen::AskDelete(Delete { session: s.clone(), item: item.clone() }),
            Action::Refresh => Chosen::AskRefresh(Refresh { session: s.clone(), items: vec![self.id()] }),
            Action::RemoveFromPlaylist | Action::MoveToTop | Action::MoveToBottom => self.change_playlist(action).await,
            Action::RemoveFromCollection => {
                let Some(collection) = &self.options.collection else { return Chosen::Nothing };
                self.changed(s.client.remove_from_collection(collection, &[self.id()]).await)
            }
            // ([`Menu::adding`] has them.)
            Action::AddToCollection | Action::AddToPlaylist => Chosen::Nothing,
            // They come later, and their entries have said so.
            Action::CancelTimer
            | Action::CancelSeriesTimer
            | Action::DownloadAll
            | Action::Download
            | Action::HideDiscord
            | Action::ShowDiscord
            | Action::EditPlaylist
            | Action::Edit
            | Action::EditImages
            | Action::EditSubtitles
            | Action::EditLyrics
            | Action::Identify
            | Action::Record => Chosen::Nothing,
        }
    }

    fn id(&self) -> String {
        self.item.id.clone().unwrap_or_default()
    }

    async fn media_info(&self) -> Chosen {
        if let Some(versions) = self.item.media_sources.clone() {
            return Chosen::MediaInfo(versions);
        }
        let params = GetItemParams { user_id: Some(self.session.user_id()) };
        match self.session.client.get_item(&self.id(), &params).await {
            Ok(item) => Chosen::MediaInfo(item.media_sources.unwrap_or_default()),
            Err(e) => Chosen::Failed(start::failed("media info", &e, "OpenItemFailed")),
        }
    }

    async fn change_playlist(&self, action: Action) -> Chosen {
        let (Some(at), Some(entry)) = (&self.options.playlist_entry, self.item.playlist_item_id.clone()) else { return Chosen::Nothing };
        let client = &self.session.client;
        self.changed(match action {
            Action::RemoveFromPlaylist => client.remove_item_from_playlist(&at.playlist, &RemoveItemFromPlaylistParams { entry_ids: Some(vec![entry]) }).await,
            Action::MoveToTop => client.move_item(&at.playlist, &entry, &0).await,
            _ => client.move_item(&at.playlist, &entry, &(at.count.saturating_sub(1) as i32)).await,
        })
    }

    /// The lists are read again at once: the server says it much later, if at all.
    fn changed(&self, answer: Result<(), Error>) -> Chosen {
        if let Err(e) = answer {
            return Chosen::Failed(start::failed("item menu", &e, "ItemNotUpdated"));
        }
        // An error only says that nobody listens.
        _ = self.session.live.teller().send(News::Marked);
        Chosen::Done
    }
}

/// Deletes the item with its files, once the user has said yes. There is no way back.
#[derive(Clone)]
pub struct Delete {
    session: Arc<Session>,
    item: BaseItemDto,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Question {
    pub title: String,
    pub text: String,
    /// On the button that does it.
    pub button: String,
}

impl Delete {
    /// "HeaderDeleteItem" and the like. The title of a hidden episode stays hidden.
    pub fn question(&self, tr_args: &dyn Fn(&str, &[&str]) -> String) -> Question {
        question(&self.session.covered(&self.item, true, tr_args), tr_args)
    }

    /// Its own page is left, and every other one follows. The error is a text to say.
    pub async fn yes(self) -> Result<(), Failure> {
        let (client, id) = (&self.session.client, self.item.id.clone().unwrap_or_default());
        // Its library reads its items again when it hears of a change in it. Afterwards nobody
        // knows any more which one it was.
        let params = GetAncestorsParams { user_id: Some(self.session.user_id()) };
        let folders = timeout(FOLDERS_WAIT, client.get_ancestors(&id, &params)).await;
        let folders: Vec<String> = folders.ok().and_then(Result::ok).unwrap_or_default().into_iter().filter_map(|f| f.id).collect();
        client.delete_item(&id).await.map_err(|e| start::failed("delete", &e, "ErrorDeletingItem"))?;
        // The server says it as well, but not at once.
        let gone = json!({ "MessageType": "LibraryChanged", "Data": { "ItemsRemoved": [id], "FoldersRemovedFrom": folders } });
        let teller = self.session.live.teller();
        // An error only says that nobody listens.
        _ = teller.send(News::Message(Arc::new(gone)));
        _ = teller.send(News::Marked);
        Ok(())
    }
}

fn question(item: &BaseItemDto, tr_args: &dyn Fn(&str, &[&str]) -> String) -> Question {
    let (title, text, button) = items::delete_dialog_keys(item);
    let episodes = item.recursive_item_count.unwrap_or(0).to_string();
    let text = match text {
        "ConfirmDeleteSeries" => tr_args(text, &[&episodes]),
        _ => tr_args(text, &[item.name.as_deref().unwrap_or_default()]),
    };
    Question { title: tr_args(title, &[]), text, button: tr_args(button, &[&episodes]) }
}

/// Lets the server look at the files and the metadata of items again (ITEM-181, ITEM-182).
#[derive(Clone)]
pub struct Refresh {
    session: Arc<Session>,
    items: Vec<String>,
}

/// "LabelRefreshMode". The first one is preset.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum RefreshMode {
    /// New and changed files.
    #[default]
    Scan,
    /// What is missing of the metadata as well.
    Missing,
    /// All metadata anew.
    All,
}

impl RefreshMode {
    pub const EVERY: [(RefreshMode, &str); 3] =
        [(RefreshMode::Scan, "ScanForNewAndUpdatedFiles"), (RefreshMode::Missing, "SearchForMissingMetadata"), (RefreshMode::All, "ReplaceAllMetadata")];

    /// Offer "ReplaceExistingImages" and "ReplaceTrickplayImages".
    pub fn can_replace(self) -> bool {
        self != RefreshMode::Scan
    }
}

impl Refresh {
    pub fn new(session: Arc<Session>, items: Vec<String>) -> Self {
        Refresh { session, items }
    }

    /// The server does it when it has time ("RefreshQueued"), and tells when something changed.
    pub async fn yes(self, mode: RefreshMode, images: bool, trickplay: bool) -> Result<(), Failure> {
        let params = refresh_params(mode, images, trickplay);
        let mut result = Ok(());
        for id in &self.items {
            if let Err(e) = self.session.client.refresh_item(id, &params).await {
                result = Err(start::failed("refresh", &e, "ItemNotUpdated"));
            }
        }
        result
    }
}

fn refresh_params(mode: RefreshMode, images: bool, trickplay: bool) -> RefreshItemParams {
    let full = mode.can_replace();
    let how = if full { MetadataRefreshMode::FullRefresh } else { MetadataRefreshMode::Default };
    RefreshItemParams {
        metadata_refresh_mode: Some(how.clone()),
        image_refresh_mode: Some(how),
        replace_all_metadata: Some(mode == RefreshMode::All),
        replace_all_images: Some(full && images),
        regenerate_trickplay: Some(full && trickplay),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_asked_before_deleting() {
        let tr = |k: &str, a: &[&str]| if a.is_empty() { k.to_owned() } else { format!("{k}({})", a.join(",")) };
        let series = BaseItemDto { r#type: Some(K::Series), recursive_item_count: Some(12), name: Some("S".into()), ..Default::default() };
        let q = question(&series, &tr);
        assert_eq!((q.title.as_str(), q.text.as_str(), q.button.as_str()), ("HeaderDeleteSeries", "ConfirmDeleteSeries(12)", "DeleteEntireSeries(12)"));
        let film = BaseItemDto { r#type: Some(K::Movie), name: Some("Aurora".into()), ..Default::default() };
        assert_eq!(question(&film, &tr).text, "ConfirmDeleteItemByName(Aurora)");
    }

    #[test]
    fn how_metadata_is_read_again() {
        let p = refresh_params(RefreshMode::Scan, true, true);
        assert_eq!((p.metadata_refresh_mode, p.replace_all_images, p.regenerate_trickplay, p.replace_all_metadata), (Some(MetadataRefreshMode::Default), Some(false), Some(false), Some(false)));
        let p = refresh_params(RefreshMode::Missing, true, false);
        assert_eq!((p.image_refresh_mode, p.replace_all_images, p.replace_all_metadata), (Some(MetadataRefreshMode::FullRefresh), Some(true), Some(false)));
        let p = refresh_params(RefreshMode::All, false, true);
        assert_eq!((p.replace_all_metadata, p.regenerate_trickplay), (Some(true), Some(true)));
    }
}
