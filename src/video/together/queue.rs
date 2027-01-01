//! What a Play button starts for a group. The server takes the whole queue at once and goes on only
//! inside it, so an episode comes with its whole season.

use jellyfin_api::Client;
use jellyfin_api::generated::api::{GetEpisodesParams, GetItemParams};
use jellyfin_api::models::{BaseItemDto, BaseItemKind as K, MediaType};

use super::model::plain;
use crate::video::manager::PlayOptions;
use crate::video::manager::expand::{One, expand_items, one_episode};

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Start {
    pub items: Vec<String>,
    pub at: usize,
    pub position_ms: i64,
}

/// Whether a group can have it: films and shows, not music, pictures or a broadcast, nor something
/// that only this computer has (a trailer of the web).
pub fn fits(items: &[BaseItemDto]) -> bool {
    let one = |i: &BaseItemDto| {
        let kind = matches!(i.r#type, Some(K::Movie | K::Episode | K::Series | K::Season | K::Video | K::MusicVideo | K::BoxSet | K::Playlist | K::Folder));
        kind && i.id.is_some() && !matches!(i.media_type, Some(MediaType::Audio | MediaType::Photo | MediaType::Book))
    };
    !items.is_empty() && items.iter().all(one)
}

/// None: there is nothing to play in it.
pub async fn start(api: &Client, user_id: &str, items: Vec<BaseItemDto>, options: &PlayOptions) -> jellyfin_api::Result<Option<Start>> {
    let container = matches!(items.as_slice(), [i] if matches!(i.r#type, Some(K::Series | K::Season)));
    // One episode, or the next one of a show: its season comes with it.
    let (all, at) = match one_episode(api, user_id, &items, options).await? {
        One::Episode(one, _) => with_season(api, user_id, one).await?,
        other => {
            let (all, at, _) = expand_items(api, user_id, items, options, matches!(other, One::NothingNext)).await?;
            (all, at)
        }
    };
    let Some(first) = all.get(at).or(all.first()).cloned() else { return Ok(None) };
    let missing = |i: &BaseItemDto| i.is_place_holder.unwrap_or(false) || i.media_type != Some(MediaType::Video);
    let items: Vec<String> = all.iter().filter(|i| !missing(i)).filter_map(|i| i.id.as_deref().map(plain)).collect();
    let first_id = first.id.as_deref().map(plain).unwrap_or_default();
    let Some(at) = items.iter().position(|i| *i == first_id).or((!items.is_empty()).then_some(0)) else { return Ok(None) };
    // (Nobody else goes back a little first.)
    let begin = if items[at] == first_id { media_rules::play::begin(options.start_ticks, false, container, options.shuffle, &first, 0) } else { None };
    Ok(Some(Start { items, at, position_ms: begin.unwrap_or(0) / 10_000 }))
}

/// The episodes of its season that are there. Without any the episode alone, with its parts.
async fn with_season(api: &Client, user_id: &str, one: Vec<BaseItemDto>) -> jellyfin_api::Result<(Vec<BaseItemDto>, usize)> {
    let Some(episode) = one.first() else { return Ok((one, 0)) };
    let whole = match (&episode.season_id, &episode.id) {
        (None, Some(id)) => api.get_item(id, &GetItemParams { user_id: Some(user_id.to_owned()) }).await.unwrap_or_else(|_| episode.clone()),
        _ => episode.clone(),
    };
    let (Some(series), Some(season)) = (whole.series_id.as_deref(), whole.season_id.clone()) else { return Ok((one, 0)) };
    let params = GetEpisodesParams { season_id: Some(season), is_missing: Some(false), user_id: Some(user_id.to_owned()), ..Default::default() };
    let all = api.get_episodes(series, &params).await?.items.unwrap_or_default();
    let id = whole.id.as_deref().map(plain);
    Ok(match all.iter().position(|e| e.id.as_deref().map(plain) == id) {
        Some(at) => {
            let mut all = all;
            // (What is known of it here is more: how far it was watched, for one.)
            all[at] = whole;
            (all, at)
        }
        None => (one, 0),
    })
}

#[cfg(test)]
mod tests {
    use fake_server::{Answer, Fake, Rule, TOKEN, USER_ID};
    use serde_json::{Value, json};

    use super::*;

    const SERIES: &str = "5e000000000000000000000000000001";
    const SEASON: &str = "5ea50000000000000000000000000001";

    async fn server() -> (Fake, Client) {
        let fake = fake_server::start(0).await;
        let client = Client::new(jellyfin_api::DeviceInfo { client: "esseFiN".into(), device: "t".into(), device_id: "t".into(), version: "1".into() }).unwrap();
        client.set_base_url(format!("http://{}", fake.addr).parse().unwrap());
        client.set_token(Some(TOKEN.into()));
        client.set_user_id(Some(USER_ID.into()));
        (fake, client)
    }

    fn rule(fake: &Fake, path: &str, answer: Value) {
        fake.rule(Rule { path: path.into(), answer: Answer::Json(answer), ..Default::default() });
    }

    fn episode(n: u32, played: bool, at_secs: i64) -> Value {
        json!({ "Id": format!("{n:032x}"), "Name": format!("Part {n}"), "Type": "Episode", "MediaType": "Video", "SeriesId": SERIES, "SeasonId": SEASON,
            "ParentIndexNumber": 1, "IndexNumber": n, "RunTimeTicks": 600_000_000i64, "UserData": { "Played": played, "PlaybackPositionTicks": at_secs * 10_000_000 } })
    }

    fn item(v: Value) -> BaseItemDto {
        serde_json::from_value(v).unwrap()
    }

    fn ids(all: &[u32]) -> Vec<String> {
        all.iter().map(|n| format!("{n:032x}")).collect()
    }

    async fn starts(client: &Client, what: Value, options: PlayOptions) -> Option<Start> {
        start(client, USER_ID, vec![item(what)], &options).await.unwrap()
    }

    #[tokio::test]
    async fn a_film_starts_alone_where_it_was_left() {
        let (_fake, client) = server().await;
        let film = json!({ "Id": format!("{:032x}", 1), "Type": "Movie", "MediaType": "Video", "RunTimeTicks": 600_000_000i64 });
        let options = PlayOptions { start_ticks: Some(200_000_000), resume: true, ..Default::default() };
        assert_eq!(starts(&client, film, options).await, Some(Start { items: ids(&[1]), at: 0, position_ms: 20_000 }), "and not a little before");
    }

    #[tokio::test]
    async fn an_episode_brings_its_season() {
        let (fake, client) = server().await;
        let all = [episode(1, true, 0), episode(2, false, 30), episode(3, false, 0)];
        rule(&fake, &format!("/Shows/{SERIES}/Episodes"), json!({ "Items": all, "TotalRecordCount": 3 }));
        let options = PlayOptions { start_ticks: Some(300_000_000), resume: true, ..Default::default() };
        assert_eq!(starts(&client, episode(2, false, 30), options).await, Some(Start { items: ids(&[1, 2, 3]), at: 1, position_ms: 30_000 }));
        // From the beginning, as its button says.
        let options = PlayOptions { start_ticks: Some(0), ..Default::default() };
        assert_eq!(starts(&client, episode(2, false, 30), options).await, Some(Start { items: ids(&[1, 2, 3]), at: 1, position_ms: 0 }));
    }

    #[tokio::test]
    async fn a_season_starts_at_what_was_not_seen() {
        let (fake, client) = server().await;
        let all = [episode(1, true, 0), episode(2, false, 0), episode(3, false, 0)];
        rule(&fake, &format!("/Shows/{SERIES}/Episodes"), json!({ "Items": all, "TotalRecordCount": 3 }));
        let season = json!({ "Id": SEASON, "Type": "Season", "SeriesId": SERIES });
        assert_eq!(starts(&client, season.clone(), Default::default()).await, Some(Start { items: ids(&[1, 2, 3]), at: 1, position_ms: 0 }));
        rule(&fake, &format!("/Shows/{SERIES}/Episodes"), json!({ "Items": [], "TotalRecordCount": 0 }));
        assert_eq!(starts(&client, season, Default::default()).await, None);
    }

    #[tokio::test]
    async fn a_show_goes_on_with_its_next_episode() {
        let (fake, client) = server().await;
        let all = [episode(1, true, 0), episode(2, false, 30), episode(3, false, 0)];
        rule(&fake, &format!("/Shows/{SERIES}/Episodes"), json!({ "Items": all, "TotalRecordCount": 3 }));
        rule(&fake, "/Shows/NextUp", json!({ "Items": [episode(2, false, 30)], "TotalRecordCount": 1 }));
        let show = json!({ "Id": SERIES, "Type": "Series" });
        assert_eq!(starts(&client, show, Default::default()).await, Some(Start { items: ids(&[1, 2, 3]), at: 1, position_ms: 30_000 }));
    }

    /// Everything of it was watched: it begins anew, and the server is asked about that once.
    #[tokio::test]
    async fn a_show_with_nothing_next_starts_at_its_first_episode() {
        let (fake, client) = server().await;
        let all = [episode(1, true, 0), episode(2, true, 0)];
        rule(&fake, &format!("/Shows/{SERIES}/Episodes"), json!({ "Items": all, "TotalRecordCount": 2 }));
        rule(&fake, "/Shows/NextUp", json!({ "Items": [], "TotalRecordCount": 0 }));
        let show = json!({ "Id": SERIES, "Type": "Series" });
        assert_eq!(starts(&client, show, Default::default()).await, Some(Start { items: ids(&[1, 2]), at: 0, position_ms: 0 }));
        assert_eq!(fake.seen().iter().filter(|r| r.path == "/Shows/NextUp").count(), 1);
    }

    #[test]
    fn a_group_watches_films_and_shows() {
        let of = |kind: &str, media: &str| fits(&[item(json!({ "Id": "1", "Type": kind, "MediaType": media }))]);
        assert!(of("Movie", "Video") && of("Episode", "Video") && fits(&[item(json!({ "Id": "1", "Type": "Series" }))]));
        assert!(!of("Audio", "Audio") && !of("Photo", "Photo") && !of("TvChannel", "Video") && !fits(&[]));
        assert!(!fits(&[item(json!({ "Type": "Trailer", "MediaType": "Video" }))]));
    }
}
