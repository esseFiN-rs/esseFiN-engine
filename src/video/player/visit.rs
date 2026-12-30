//! What played while the player was open: leaving it goes to the page of the item that played
//! last, and the pages under it show the new progress.

use jellyfin_api::models::BaseItemDto;

use super::desk::{Desk, is_video};
use crate::jellyfin::route::{DetailsTarget, Route, route_for_item};
use crate::video::manager::expand::main_item_id;

#[derive(Debug, Default, PartialEq)]
pub struct Visit {
    /// Items the player showed since it opened, in order (a part of a film counts as the film).
    pub played: Vec<String>,
    /// The details page of the last one.
    pub last: Option<Route>,
    /// Series and seasons of the items: their counts and "Next up" change too.
    parents: Vec<String>,
}

impl Visit {
    /// `id` started: `main` is the film or episode it is a part of (`id` itself otherwise).
    fn note(&mut self, item: &BaseItemDto, id: &str, main: &str) {
        self.last = Some(if id == main { route_for_item(item, None) } else { Route::Details(DetailsTarget::item(main, item.server_id.clone())) });
        self.played.retain(|p| p != main);
        self.played.push(main.to_owned());
        for p in [&item.season_id, &item.series_id].into_iter().flatten() {
            if !self.parents.contains(p) {
                self.parents.push(p.clone());
            }
        }
    }

    pub fn ids(self) -> Vec<String> {
        self.played.into_iter().chain(self.parents).collect()
    }
}

impl Desk {
    /// The player shows `item`: it plays or is on its way. (Leaving while it loads goes to its page
    /// too: it is what the user went on to.)
    pub(super) fn coming(&self, item: &BaseItemDto) {
        let Some(id) = item.id.clone().filter(|_| is_video(item)) else { return };
        self.visit.borrow_mut().note(item, &id, &main_item_id(&id));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use jellyfin_api::models::BaseItemKind;

    fn episode(id: &str, season: &str) -> BaseItemDto {
        BaseItemDto {
            id: Some(id.into()),
            r#type: Some(BaseItemKind::Episode),
            season_id: Some(season.into()),
            series_id: Some("series".into()),
            ..Default::default()
        }
    }

    #[test]
    fn a_visit_over_a_season_boundary() {
        let mut v = Visit::default();
        for (id, season) in [("s1e10", "s1"), ("s2e1", "s2")] {
            v.note(&episode(id, season), id, id);
        }
        assert_eq!(v.played, ["s1e10", "s2e1"]);
        assert_eq!(v.last, Some(Route::Details(DetailsTarget::item("s2e1", None))));
        assert_eq!(v.ids(), ["s1e10", "s2e1", "s1", "series", "s2"]);
    }

    #[test]
    fn a_part_of_a_film_counts_as_the_film() {
        let film = BaseItemDto { id: Some("film".into()), r#type: Some(BaseItemKind::Movie), ..Default::default() };
        let part = BaseItemDto { id: Some("part2".into()), r#type: Some(BaseItemKind::Movie), ..Default::default() };
        let mut v = Visit::default();
        v.note(&film, "film", "film");
        v.note(&part, "part2", "film");
        assert_eq!(v.played, ["film"]);
        assert_eq!(v.last, Some(Route::Details(DetailsTarget::item("film", None))));
    }

    #[test]
    fn going_back_to_an_earlier_episode_makes_it_the_last() {
        let mut v = Visit::default();
        for id in ["e2", "e3", "e2"] {
            v.note(&episode(id, "s1"), id, id);
        }
        assert_eq!(v.played, ["e3", "e2"]);
        assert_eq!(v.last, Some(Route::Details(DetailsTarget::item("e2", None))));
    }
}
