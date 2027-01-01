//! The server of the session, as a group needs it.

use std::time::Duration;

use jellyfin_api::models::*;
use jellyfin_api::{Client, Error, Result as Asked};

use super::model::{Group, ms, ticks, time};
use super::session::{Doing, Report, Server, Tell};

/// Whoever waits longer has no answer: what stands behind it has to get there too.
const LONGEST: Duration = Duration::from_secs(10);

pub struct Jellyfin(pub Client);

impl Jellyfin {
    /// On the engine's threads, and not for ever.
    fn ask<T, F>(&self, ask: impl FnOnce(Client) -> F) -> Doing<Result<T, String>>
    where
        T: Send + 'static,
        F: Future<Output = Asked<T>> + Send + 'static,
    {
        let asked = tokio::spawn(tokio::time::timeout(LONGEST, ask(self.0.clone())));
        Box::pin(async move {
            match asked.await {
                Ok(Ok(answer)) => answer.map_err(|e| e.to_string()),
                Ok(Err(_)) => Err("no answer in time".into()),
                Err(e) => Err(e.to_string()),
            }
        })
    }
}

impl Server for Jellyfin {
    fn tell(&self, what: Tell) -> Doing<Result<(), String>> {
        self.ask(|api| async move { tell(&api, what).await })
    }

    fn groups(&self) -> Doing<Result<Vec<Group>, String>> {
        self.ask(|api| async move {
            let all = api.sync_play_get_groups().await?;
            Ok(all.iter().filter_map(|g| Group::of(&serde_json::to_value(g).ok()?)).collect())
        })
    }

    fn time(&self) -> Doing<Result<(i64, i64), String>> {
        let asked = self.ask(|api| async move { api.get_utc_time().await });
        Box::pin(async move {
            let answer = asked.await?;
            let read = |t: Option<String>| t.as_deref().and_then(ms).ok_or_else(|| "no time in the answer".to_owned());
            Ok((read(answer.request_reception_time)?, read(answer.response_transmission_time)?))
        })
    }
}

async fn tell(api: &Client, what: Tell) -> Asked<()> {
    match what {
        Tell::Create(name) => match api.sync_play_create_group(&NewGroupRequestDto { group_name: Some(name) }).await {
            // (Servers before 10.11 answer without the group. It comes over the web socket as well.)
            Ok(_) | Err(Error::Decode(_)) => Ok(()),
            Err(e) => Err(e),
        },
        Tell::Join(id) => api.sync_play_join_group(&JoinGroupRequestDto { group_id: Some(id) }).await,
        Tell::Leave => api.sync_play_leave_group().await,
        Tell::Queue { items, at, position_ms } => {
            let queue = PlayRequestDto { playing_queue: Some(items), playing_item_position: Some(at as i32), start_position_ticks: Some(ticks(position_ms)) };
            api.sync_play_set_new_queue(&queue).await
        }
        Tell::Play => api.sync_play_unpause().await,
        Tell::Pause => api.sync_play_pause().await,
        Tell::Stop => api.sync_play_stop().await,
        Tell::Seek(ms) => api.sync_play_seek(&SeekRequestDto { position_ticks: Some(ticks(ms)) }).await,
        Tell::Next(entry) => api.sync_play_next_item(&NextItemRequestDto { playlist_item_id: Some(entry) }).await,
        Tell::Previous(entry) => api.sync_play_previous_item(&PreviousItemRequestDto { playlist_item_id: Some(entry) }).await,
        Tell::IgnoreWait(ignore) => api.sync_play_set_ignore_wait(&IgnoreWaitRequestDto { ignore_wait: Some(ignore) }).await,
        Tell::Report(Report { ready, at_ms, position_ms, playing, entry }) => {
            let (when, position_ticks, is_playing, playlist_item_id) = (Some(time(at_ms)), Some(ticks(position_ms)), Some(playing), Some(entry));
            if ready {
                api.sync_play_ready(&ReadyRequestDto { when, position_ticks, is_playing, playlist_item_id }).await
            } else {
                api.sync_play_buffering(&BufferRequestDto { when, position_ticks, is_playing, playlist_item_id }).await
            }
        }
        Tell::Ping(ms) => api.sync_play_ping(&PingRequestDto { ping: Some(ms) }).await,
    }
}
