//! What is true of the page now, and what can be read from it.

use std::sync::Arc;

use jellyfin_api::models::{BaseItemDto, BaseItemKind as K, SeriesTimerInfoDto};
use media_rules::play::PlayTarget;
use media_rules::problem::LoadProblem;

use super::header::{self, Header};
use super::pictures::{self, Layout, Pictures};
use super::play::{self, Buttons};
use super::rules;
use super::sections::{self, Ask, Look, Part, Section};
use super::tracks::{self, Picked, Tracks};
use crate::jellyfin::events::{self, UserDataChange, same_id};
use crate::jellyfin::mediainfo::Ctx;
use crate::jellyfin::rows::CardAction;
use crate::jellyfin::route::{DetailsLookup, DetailsTarget};
use crate::jellyfin::session::Session;
use crate::jellyfin::start::{Remembered, Start};

#[derive(Debug, Clone)]
pub struct DetailsState {
    pub target: DetailsTarget,
    /// The item as it was opened, with all its versions. None: it is not here yet.
    pub opened: Option<Arc<BaseItemDto>>,
    /// What the header is about: `opened`, or the version of it that was picked.
    pub item: Option<Arc<BaseItemDto>>,
    /// The page is about a planned series.
    pub timer: Option<Arc<SeriesTimerInfoDto>>,
    pub picked: Picked,
    /// In their order.
    pub sections: Arc<Vec<Section>>,
    /// The seasons beside the one that is shown.
    pub seasons: Arc<Vec<BaseItemDto>>,
    /// More is to come, or everything is read again.
    pub loading: bool,
    /// Something did not come. With an item on the page it is a notice, without one it is the page.
    pub problem: Option<LoadProblem>,
}

/// The list of seasons, for the jump between them (KUR-032).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SeasonPicker {
    pub seasons: Vec<SeasonChoice>,
    pub before: bool,
    pub after: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SeasonChoice {
    pub id: String,
    pub name: String,
    /// "12 of 24 watched", or "".
    pub watched: String,
    pub selected: bool,
}

impl DetailsState {
    pub(super) fn new(target: DetailsTarget) -> Self {
        DetailsState {
            target,
            opened: None,
            item: None,
            timer: None,
            picked: Picked::default(),
            sections: Arc::default(),
            seasons: Arc::default(),
            loading: true,
            problem: None,
        }
    }

    // ------------------------------------------------------------ what the page shows

    /// Title, pictures and description must not say too much yet. All versions are one episode.
    pub fn is_hidden(&self, session: &Session) -> bool {
        self.opened.as_ref().is_some_and(|i| session.is_hidden(i))
    }

    pub fn header(&self, session: &Session, c: &Ctx) -> Option<Header> {
        Some(header::header(self.item.as_ref()?, self.timer.as_deref(), self.is_hidden(session), c))
    }

    /// `width`: of the window, in points; `scale`: pixels to a point.
    pub fn pictures(&self, session: &Session, layout: Layout, width: f32, scale: f64) -> Option<Pictures> {
        Some(pictures::pictures(session, self.item.as_ref()?, self.is_hidden(session), layout, width, scale))
    }

    pub fn buttons(&self, session: &Session, c: &Ctx) -> Option<Buttons> {
        let policy = session.policy().unwrap_or_default();
        let mut b = play::buttons(self.item.as_ref()?, self.timer.as_deref(), self.play_target().as_ref(), &policy, session.is_admin(), c);
        let inside: Vec<&Section> = self.sections.iter().filter(|s| s.part == Part::Collection && s.look != Look::Failed).collect();
        if !inside.is_empty() && !inside.iter().any(|s| rules::any_playable(&s.row.items, c.now)) {
            (b.play, b.shuffle) = (None, false);
        }
        Some(b)
    }

    /// Versions, audio and subtitles. None: there is nothing to choose. `memory`: the player's.
    pub fn tracks(&self, session: &Session, memory: &dyn Remembered, c: &Ctx) -> Option<Tracks> {
        tracks::tracks(self.opened.as_ref()?, &self.picked, memory, self.is_hidden(session), c.now, c.tr_args)
    }

    /// None: this is no season, or its series has no others that are known yet.
    pub fn season_picker(&self, tr_args: &dyn Fn(&str, &[&str]) -> String) -> Option<SeasonPicker> {
        let (at, len) = (self.season_place()?, self.seasons.len());
        let one = |(i, s): (usize, &BaseItemDto)| SeasonChoice {
            id: s.id.clone().unwrap_or_default(),
            name: s.name.clone().unwrap_or_default(),
            watched: rules::watched_of(s).map(|(n, all)| tr_args("WatchedOf", &[&n.to_string(), &all.to_string()])).unwrap_or_default(),
            selected: i == at,
        };
        Some(SeasonPicker {
            seasons: self.seasons.iter().enumerate().map(one).collect(),
            before: rules::season_at(Some(at), len, -1).is_some(),
            after: rules::season_at(Some(at), len, 1).is_some(),
        })
    }

    fn season_place(&self) -> Option<usize> {
        let DetailsLookup::Item(id) = &self.target.lookup else { return None };
        self.seasons.iter().position(|s| same_id(s.id.as_deref(), Some(id)))
    }

    /// The season before (-1) or after (1) this one. To be shown in place of this page, so that
    /// "back" still leads to where the user came from.
    pub fn season_beside(&self, by: i32) -> Option<DetailsTarget> {
        let at = rules::season_at(self.season_place(), self.seasons.len(), by)?;
        Some(DetailsTarget::item(self.seasons[at].id.clone()?, self.target.server_id.clone()))
    }

    // ------------------------------------------------------------ what it starts

    /// The episode that Play starts, of a series or season.
    pub fn play_target(&self) -> Option<PlayTarget> {
        let list = |part| self.sections.iter().find(|s| s.part == part).map(|s| s.row.items.as_slice()).unwrap_or_default();
        play::target(self.item.as_ref()?, list(Part::NextUp), list(Part::List))
    }

    /// What "Shuffle" starts.
    pub fn shuffled(&self) -> Option<Start> {
        Some(Start::shuffled(BaseItemDto::clone(self.item.as_ref()?)))
    }

    /// Plays from this chapter on, with the version and tracks that are picked.
    pub fn scene(&self, index: usize) -> Option<Start> {
        let item = self.item.as_ref()?;
        let at = item.chapters.as_ref()?.get(index)?.start_position_ticks;
        let start = play::start(item, None, &self.picked, true, chrono::Utc::now());
        Some(Start { at, ..start })
    }

    // ------------------------------------------------------------ changes, by the service

    /// People and scenes, which are known with the item.
    pub(super) fn fill_known(&mut self, session: &Session) {
        let (Some(opened), Some(item)) = (&self.opened, &self.item) else { return };
        if self.timer.is_some() {
            return;
        }
        let hidden = self.is_hidden(session);
        let new = sections::known(opened).into_iter().chain(sections::scenes(item).filter(|_| !hidden));
        let list = Arc::make_mut(&mut self.sections);
        list.retain(|s| !matches!(s.part, Part::Cast | Part::GuestCast | Part::Scenes));
        new.for_each(|s| sections::insert(list, s));
    }

    pub(super) fn answer(&mut self, ask: &Ask, new: Vec<Section>) {
        if let Some(item) = self.opened.clone() {
            sections::put(Arc::make_mut(&mut self.sections), ask, &item, new);
        }
    }

    /// What is shown of it stays. If there is nothing, the place says so.
    pub(super) fn failed(&mut self, ask: &Ask, problem: LoadProblem) {
        let Some(item) = self.opened.clone().filter(|_| ask.is_needed()) else { return };
        self.problem = Some(self.problem.map_or(problem, |old| media_rules::problem::worst(old, problem)));
        if !self.sections.iter().any(|s| ask.owns(&item, s)) {
            self.answer(ask, ask.failed(&item).into_iter().collect());
        }
    }

    /// Puts what was watched on everything that is shown. True: some of it was meant.
    pub(super) fn apply(&mut self, changes: &[UserDataChange]) -> bool {
        let one = |item: &mut Arc<BaseItemDto>| meant(item, changes) && change(Arc::make_mut(item), changes);
        let own = self.opened.as_mut().is_some_and(one) | self.item.as_mut().is_some_and(one);
        let seasons = change_all(&mut self.seasons, changes);
        let listed = self.sections.iter().any(|s| s.row.items.iter().any(|i| meant(i, changes)));
        if listed {
            Arc::make_mut(&mut self.sections).iter_mut().for_each(|s| _ = change_all(&mut s.row.items, changes));
        }
        own || seasons || listed
    }

    /// Takes out what the server does not have any more. True: something went.
    pub(super) fn take_out(&mut self, gone: &[String]) -> bool {
        let is_gone = |i: &BaseItemDto| gone.iter().any(|g| same_id(i.id.as_deref(), Some(g)));
        // (People stand beside a list of their own.)
        let here = |s: &Section| !matches!(s.look, Look::People(_)) && s.row.items.iter().any(is_gone);
        if !self.sections.iter().any(here) {
            return false;
        }
        for s in Arc::make_mut(&mut self.sections).iter_mut().filter(|s| here(s)) {
            Arc::make_mut(&mut s.row.items).retain(|i| !is_gone(i));
        }
        true
    }

    /// Puts an entry of the playlist at this place. False: it is there already, or gone.
    pub(super) fn put_entry(&mut self, entry: &str, to: usize) -> bool {
        let Some(n) = self.sections.iter().position(|s| matches!(s.look, Look::Playlist)) else { return false };
        let items = &self.sections[n].row.items;
        let Some(from) = items.iter().position(|i| i.playlist_item_id.as_deref() == Some(entry)) else { return false };
        let to = to.min(items.len() - 1);
        if from != to {
            let items = Arc::make_mut(&mut Arc::make_mut(&mut self.sections)[n].row.items);
            let moved = items.remove(from);
            items.insert(to, moved);
        }
        from != to
    }

    /// A playlist or a collection: what is in it can be changed from the menu of its items.
    pub(super) fn is_list(&self) -> bool {
        self.opened.as_ref().is_some_and(|i| matches!(i.r#type, Some(K::Playlist | K::BoxSet)))
    }

    /// A season, a series or an episode: marks move what comes next.
    pub(super) fn has_episodes(&self) -> bool {
        matches!(self.opened.as_ref().and_then(|i| i.r#type.clone()), Some(K::Series | K::Season | K::Episode))
    }
}

fn meant(item: &BaseItemDto, changes: &[UserDataChange]) -> bool {
    changes.iter().any(|c| same_id(item.id.as_deref(), Some(&c.item_id)))
}

/// Every change is applied, not only the first that fits.
pub(super) fn change(item: &mut BaseItemDto, changes: &[UserDataChange]) -> bool {
    changes.iter().filter(|c| events::apply_user_data(item, c)).count() > 0
}

fn change_all(items: &mut Arc<Vec<BaseItemDto>>, changes: &[UserDataChange]) -> bool {
    items.iter().any(|i| meant(i, changes)) && Arc::make_mut(items).iter_mut().filter_map(|i| change(i, changes).then_some(())).count() > 0
}

impl Section {
    /// What a press on item `i` starts, where that is not to open it. The list goes on with those
    /// after it.
    pub fn play_from(&self, i: usize) -> Option<Start> {
        let item = self.row.items.get(i).filter(|i| i.id.is_some())?;
        match self.row.click {
            CardAction::PlayAllFromHere => {
                let before = self.row.items[..i].iter().filter(|i| i.id.is_some()).count();
                Some(Start::list(self.row.items.iter().filter(|i| i.id.is_some()).cloned().collect(), before))
            }
            CardAction::Play => Some(Start::from(item.clone())),
            _ => None,
        }
    }
}
