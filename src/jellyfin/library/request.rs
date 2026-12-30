//! What a tab or a list asks the server for: all of it, a part, or only the ids.

use std::collections::{HashMap, HashSet};

use jellyfin_api::Client;
use jellyfin_api::generated::api::GetItemsParams;
use jellyfin_api::models::{BaseItemDto, ItemSortBy, SortOrder};

use super::list_page::{self, ListRequest};
use super::query::{self, ItemsRequest, Page};

/// All of the list; [`Request::part`] is a part of it.
#[derive(Clone, Debug)]
#[allow(clippy::large_enum_variant)] // One at a time.
pub(super) enum Request {
    Tab(ItemsRequest),
    List(ListRequest),
}

impl Request {
    /// The same for the same list.
    pub fn key(&self) -> String {
        format!("{self:?}")
    }

    fn items(&self) -> Option<&GetItemsParams> {
        match self {
            Request::Tab(ItemsRequest::Items(p)) | Request::List(ListRequest::Items(p)) => Some(p),
            _ => None,
        }
    }

    pub fn part(&self, start: usize, limit: Option<usize>) -> Request {
        let (start, limit) = (start as i32, limit.map(|n| n as i32));
        match self {
            Request::Tab(r) => Request::Tab(query::with_range(r, start, limit)),
            Request::List(r) => {
                let mut r = r.clone();
                let (s, l) = match &mut r {
                    ListRequest::Recordings(p) => (&mut p.start_index, &mut p.limit),
                    ListRequest::Programs(p) => (&mut p.start_index, &mut p.limit),
                    ListRequest::Recommended(p) => (&mut p.start_index, &mut p.limit),
                    ListRequest::NextUp(p) => (&mut p.start_index, &mut p.limit),
                    ListRequest::Items(p) => (&mut p.start_index, &mut p.limit),
                    ListRequest::Persons(p) => (&mut p.start_index, &mut p.limit),
                };
                (*s, *l) = (Some(start), limit);
                Request::List(r)
            }
        }
    }

    /// The server shuffles for every request anew.
    pub fn is_random(&self) -> bool {
        self.items().is_some_and(|p| p.sort_by.iter().flatten().next() == Some(&ItemSortBy::Random))
    }

    pub fn shuffled(mut self) -> Request {
        if let Request::Tab(ItemsRequest::Items(p)) | Request::List(ListRequest::Items(p)) = &mut self {
            (p.sort_by, p.sort_order) = (Some(vec![ItemSortBy::Random]), Some(vec![SortOrder::Ascending]));
        }
        self
    }

    /// Whether the server says how many there are in all: for people it gives the length of the
    /// answer.
    pub fn is_counted(&self) -> bool {
        !matches!(self, Request::Tab(ItemsRequest::Persons(_)) | Request::List(ListRequest::Persons(_)))
    }

    /// Whether the items stand in the order of their names, and then: downwards.
    pub fn by_name(&self) -> Option<bool> {
        let p = self.items().filter(|p| p.sort_by.iter().flatten().next() == Some(&ItemSortBy::SortName))?;
        Some(p.sort_order.iter().flatten().next() == Some(&SortOrder::Descending))
    }

    fn how_many(&self, change: impl FnOnce(&mut GetItemsParams)) -> Option<Request> {
        let mut p = self.items()?.clone();
        (p.start_index, p.limit, p.enable_total_record_count) = (None, Some(1), Some(true));
        change(&mut p);
        Some(Request::Tab(ItemsRequest::Items(p)))
    }

    /// The total is how many names start like this. None: the list has only other names.
    pub fn starting_with(&self, typed: &str) -> Option<Request> {
        let letter = self.items()?.name_starts_with.as_deref().unwrap_or_default().to_uppercase();
        let r = self.how_many(|p| p.name_starts_with = Some(typed.to_owned()))?;
        typed.to_uppercase().starts_with(&letter).then_some(r)
    }

    /// The total is how many names stand before this.
    pub fn before(&self, typed: &str) -> Option<Request> {
        self.how_many(|p| p.name_less_than = Some(typed.to_owned()))
    }

    /// All of the list with next to nothing about each.
    fn only_ids(&self) -> Request {
        let Some(p) = self.items() else { return self.part(0, None) };
        Request::Tab(ItemsRequest::Items(GetItemsParams {
            start_index: None,
            limit: None,
            fields: None,
            image_type_limit: None,
            enable_image_types: None,
            enable_images: Some(false),
            enable_user_data: Some(false),
            enable_total_record_count: Some(false),
            ..p.clone()
        }))
    }

    /// These items, as this list wants them.
    fn of(&self, user_id: &str, ids: &[String]) -> Request {
        let p = self.items();
        Request::Tab(ItemsRequest::Items(GetItemsParams {
            user_id: Some(user_id.to_owned()),
            ids: Some(ids.to_vec()),
            fields: p.and_then(|p| p.fields.clone()),
            image_type_limit: p.and_then(|p| p.image_type_limit),
            enable_image_types: p.and_then(|p| p.enable_image_types.clone()),
            enable_total_record_count: Some(false),
            ..Default::default()
        }))
    }

    pub async fn fetch(self, api: &Client) -> jellyfin_api::Result<Page> {
        match self {
            Request::Tab(r) => query::fetch(api, r).await,
            Request::List(r) => list_page::fetch(api, r).await,
        }
    }

    pub async fn fetch_ids(&self, api: &Client) -> jellyfin_api::Result<Vec<String>> {
        Ok(self.only_ids().fetch(api).await?.items.into_iter().filter_map(|i| i.id).collect())
    }

    /// In the order of `ids`. What the server no longer has is left out.
    pub async fn fetch_these(&self, api: &Client, user_id: &str, ids: &[String]) -> jellyfin_api::Result<Vec<BaseItemDto>> {
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        let found = self.of(user_id, ids).fetch(api).await?.items;
        let mut found: HashMap<String, BaseItemDto> = found.into_iter().filter_map(|i| Some((i.id.clone()?, i))).collect();
        Ok(ids.iter().filter_map(|id| found.remove(id)).collect())
    }
}

/// The order after the server was asked again: what was there keeps its place, new items follow.
pub(super) fn kept_order(old: &[String], new: Vec<String>) -> Vec<String> {
    let mut left: HashSet<&str> = new.iter().map(String::as_str).collect();
    let mut order: Vec<String> = old.iter().filter(|id| left.remove(id.as_str())).cloned().collect();
    order.extend(new.iter().filter(|id| left.contains(id.as_str())).cloned());
    order
}

#[cfg(test)]
mod tests {
    use jellyfin_api::generated::api::GetPersonsParams;
    use jellyfin_api::models::ItemFields;

    use super::*;

    fn films(by: ItemSortBy) -> Request {
        Request::Tab(ItemsRequest::Items(GetItemsParams {
            parent_id: Some("lib".into()),
            sort_by: Some(vec![by]),
            fields: Some(vec![ItemFields::SortName]),
            ..Default::default()
        }))
    }

    #[test]
    fn parts_and_ids() {
        let r = films(ItemSortBy::SortName);
        let part = r.part(200, Some(100));
        let p = part.items().unwrap();
        assert_eq!((p.start_index, p.limit, p.parent_id.as_deref()), (Some(200), Some(100), Some("lib")));
        assert_ne!(r.key(), films(ItemSortBy::Random).key());
        let all = r.part(200, Some(100)).only_ids();
        let p = all.items().unwrap();
        assert_eq!((p.start_index, p.limit, p.parent_id.as_deref(), &p.fields), (None, None, Some("lib"), &None));
        let these = r.of("u", &["a".into()]);
        let p = these.items().unwrap();
        assert_eq!((p.parent_id.as_deref(), p.ids.as_deref(), p.fields.is_some()), (None, Some(&["a".to_owned()][..]), true));
    }

    #[test]
    fn what_kind_of_list() {
        assert!(films(ItemSortBy::Random).is_random() && !films(ItemSortBy::SortName).is_random());
        assert!(films(ItemSortBy::SortName).shuffled().is_random());
        let people = Request::List(ListRequest::Persons(GetPersonsParams::default()));
        assert!(!people.is_counted() && films(ItemSortBy::SortName).is_counted());
        assert!(matches!(people.part(100, Some(100)), Request::List(ListRequest::Persons(p)) if p.start_index == Some(100)));
    }

    #[test]
    fn a_shuffled_list_keeps_its_order() {
        let ids = |s: &str| s.chars().map(String::from).collect::<Vec<_>>();
        assert_eq!(kept_order(&ids("cab"), ids("xabyc")), ids("cabxy"));
        assert_eq!(kept_order(&ids("cab"), ids("bc")), ids("cb"));
        assert_eq!(kept_order(&[], ids("ba")), ids("ba"));
    }
}
