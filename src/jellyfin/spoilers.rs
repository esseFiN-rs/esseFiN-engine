//! "Hide spoilers": which episodes are covered, and which the user wants to see all the same.
//! What a covered episode looks like is in [`media_rules::spoilers`].

use std::borrow::Cow;
use std::collections::HashSet;

use jellyfin_api::models::{BaseItemDto, ImageType};
use media_rules::spoilers;
use tokio::sync::broadcast;

use super::cards::CardModel;
use super::images;
use super::live::News;
use super::session::Session;
use crate::settings::Shared;

/// The episodes shown for this session. They are covered again after the next sign-in.
pub struct Revealed {
    ids: Shared<HashSet<String>>,
    news: broadcast::Sender<News>,
}

impl Revealed {
    pub(super) fn new(news: broadcast::Sender<News>) -> Self {
        Self { ids: Shared::new(HashSet::new()), news }
    }
}

impl Session {
    /// Hiding is on, and this is an episode the user has not watched. The only place that knows.
    pub fn is_hidden(&self, item: &BaseItemDto) -> bool {
        spoilers::unwatched_episode(item) && self.settings.hide_spoilers() && !item.id.as_ref().is_some_and(|id| self.revealed.ids.lock().contains(id))
    }

    /// "Show" for one episode. Each of its versions is an item of its own for the server: they
    /// are shown with it.
    pub fn reveal(&self, item: &BaseItemDto) {
        let versions = item.media_sources.iter().flatten().filter_map(|s| s.id.clone());
        self.revealed.ids.lock().extend(item.id.iter().cloned().chain(versions));
        self.look_changed();
    }

    /// Every page draws its items anew: after the setting "Hide spoilers" was changed.
    pub fn look_changed(&self) {
        // An error only says that nobody listens.
        let _ = self.revealed.news.send(News::Look);
    }

    /// The item as it may be shown: itself, or with a neutral title and the pictures of its
    /// series. `with_season`: in a list of several seasons.
    pub fn covered<'a>(&self, item: &'a BaseItemDto, with_season: bool, tr_args: spoilers::Tr) -> Cow<'a, BaseItemDto> {
        if self.is_hidden(item) { Cow::Owned(spoilers::cover(item, with_season, tr_args)) } else { Cow::Borrowed(item) }
    }
}

/// The card of a covered episode: the soft colours of its own picture in place of a picture.
/// `item` as the server gave it.
pub fn soften(card: &mut CardModel, item: &BaseItemDto) {
    let tag = item.image_tags.as_ref().and_then(|t| t.get(ImageType::Primary.as_str()));
    card.image_url = None;
    card.blurhash = tag.and_then(|tag| images::item_blurhash(item, &ImageType::Primary, tag));
}
