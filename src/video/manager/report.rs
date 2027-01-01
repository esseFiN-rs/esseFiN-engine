//! What the server hears of what plays: start, progress and stop, each in its order
//! (PLAY-061…PLAY-066).

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use jellyfin_api::Client;
use jellyfin_api::models::{PlayMethod, PlaybackOrder, PlaybackProgressInfo, PlaybackStopInfo, QueueItem, RepeatMode as ApiRepeat};
use media_rules::tracks::is_own;

use super::rules::server_volume_level;
use super::{LOOK_AGAIN, Manager, bg, mono_secs};
use crate::video::core::every;
use crate::video::queue::{RepeatMode, ShuffleMode};
use crate::video::reporting::{secs_to_ticks, ticks_to_secs};

/// How long one session report may take (connect + response). Reports post in order under
/// [`ReportQueue`]; without a bound, one request on a connection that died silently held the lock
/// forever and the Stopped report queued behind it was never sent (the server kept the session
/// "playing", its position advancing).
pub const REPORT_TIMEOUT: Duration = Duration::from_secs(12);

/// Run one report request with [`REPORT_TIMEOUT`] (`limit` in tests).
pub async fn bounded<T, E: std::fmt::Display>(limit: Duration, fut: impl std::future::Future<Output = Result<T, E>>) -> anyhow::Result<T> {
    match tokio::time::timeout(limit, fut).await {
        Ok(Ok(v)) => Ok(v),
        Ok(Err(e)) => Err(anyhow::anyhow!("{e}")),
        Err(_) => Err(anyhow::anyhow!("timed out after {} s", limit.as_secs_f64())),
    }
}

/// Orders the session reports. Progress reports are fire-and-forget, so one sent just before a
/// Stopped report (mpv flips `pause` off while unloading a paused file) could reach the server
/// after it and re-create a ghost "now playing" session that keeps counting. Every report posts
/// while holding the queue's lock; a Stopped report raises the epoch first, and a progress
/// report from an older epoch that has not been sent yet is dropped.
///
/// The Stopped report never waits behind a progress report: it cancels the ones in flight (a
/// progress report is worth nothing once playback has stopped, and one stuck on a dead connection
/// used to hold the Stopped report back for up to [`REPORT_TIMEOUT`] while the server showed the
/// session still playing, its position advancing).
#[derive(Default)]
pub struct ReportQueue {
    lock: tokio::sync::Mutex<()>,
    in_flight: std::sync::Mutex<Vec<tokio::task::AbortHandle>>,
    epoch: AtomicU64,
}

/// How long a Stopped report waits for a report it cannot cancel (the Start report being sent).
pub const STOP_QUEUE_WAIT: Duration = Duration::from_secs(2);

impl ReportQueue {
    pub fn epoch(&self) -> u64 {
        self.epoch.load(Ordering::SeqCst)
    }

    /// A Stopped report is about to be queued: progress reports not sent yet are stale.
    pub fn bump(&self) {
        self.epoch.fetch_add(1, Ordering::SeqCst);
    }

    /// Take the queue in order (Start and Progress reports).
    pub async fn ordered(&self) -> tokio::sync::MutexGuard<'_, ()> {
        self.lock.lock().await
    }

    /// A progress report task: cancelled when a Stopped report is queued.
    pub fn track(&self, task: tokio::task::AbortHandle) {
        let mut v = self.in_flight.lock().unwrap_or_else(|e| e.into_inner());
        v.retain(|h| !h.is_finished());
        v.push(task);
    }

    /// Take the queue for a Stopped report: progress reports in flight are cancelled (which
    /// releases the queue at once); anything else is waited for at most [`STOP_QUEUE_WAIT`].
    pub async fn for_stop(&self) -> Option<tokio::sync::MutexGuard<'_, ()>> {
        let tasks: Vec<_> = std::mem::take(&mut *self.in_flight.lock().unwrap_or_else(|e| e.into_inner()));
        for t in &tasks {
            t.abort();
        }
        tokio::time::timeout(STOP_QUEUE_WAIT, self.lock.lock()).await.ok()
    }
}

impl Manager {
    pub(super) fn queue_for_report(&self) -> Vec<QueueItem> {
        self.inner
            .borrow()
            .queue
            .items()
            .iter()
            .map(|q| QueueItem { id: q.item.id.clone(), playlist_item_id: Some(q.playlist_item_id.clone()) })
            .collect()
    }

    pub(super) fn progress_info(&self) -> Option<PlaybackProgressInfo> {
        let i = self.inner.borrow();
        let n = i.now.as_ref()?;
        Some(PlaybackProgressInfo {
            can_seek: Some(n.can_seek()),
            item_id: n.item.id.clone(),
            media_source_id: n.source.id.clone(),
            audio_stream_index: n.audio_index,
            subtitle_stream_index: n.chosen_subtitle().filter(|i| !is_own(*i)),
            is_paused: Some(n.paused),
            is_muted: Some(n.muted),
            position_ticks: Some(secs_to_ticks(n.position) + n.stream.transcoding_offset_ticks),
            playback_start_time_ticks: Some(n.start_wall_ticks),
            volume_level: Some(server_volume_level(n.volume)),
            play_method: Some(n.stream.play_method.clone()),
            live_stream_id: n.stream.live_stream_id.clone(),
            play_session_id: n.stream.play_session_id.clone(),
            repeat_mode: Some(match i.queue.repeat {
                RepeatMode::RepeatNone => ApiRepeat::RepeatNone,
                RepeatMode::RepeatAll => ApiRepeat::RepeatAll,
                RepeatMode::RepeatOne => ApiRepeat::RepeatOne,
            }),
            playback_order: Some(if i.queue.shuffle_mode() == ShuffleMode::Shuffle { PlaybackOrder::Shuffle } else { PlaybackOrder::Default }),
            playlist_item_id: i.queue.current_id().map(str::to_owned),
            ..Default::default()
        })
    }

    /// The PlayState fields the typed DTOs lack (SYNC-101, PLAY-061): EventName, MaxStreamingBitrate,
    /// PlaybackRate, BufferedRanges (ticks), SecondarySubtitleStreamIndex.
    pub(super) fn report_body(&self, p: &PlaybackProgressInfo, event: Option<&str>, with_queue: bool) -> serde_json::Value {
        let mut v = serde_json::to_value(p).unwrap_or_default();
        let (max, rate, buffered, offset) = {
            let i = self.inner.borrow();
            match i.now.as_ref() {
                Some(n) => (n.max_bitrate, n.rate, n.buffered.clone(), n.stream.transcoding_offset_ticks),
                None => (None, 1.0, Vec::new(), 0),
            }
        };
        if let Some(o) = v.as_object_mut() {
            extend_play_state(o, event, max, rate, &buffered, offset);
            // ShuffleMode next to PlaybackOrder (SYNC-101).
            let shuffle = if self.shuffle_mode() == ShuffleMode::Shuffle { "Shuffle" } else { "Sorted" };
            o.insert("ShuffleMode".into(), serde_json::Value::from(shuffle));
            if with_queue {
                o.insert("NowPlayingQueue".into(), serde_json::to_value(self.queue_for_report()).unwrap_or_default());
            }
        }
        v
    }

    /// The transcode of an item the server was not told about: what keeps and ends it.
    pub(super) fn quiet_transcode(&self) -> Option<String> {
        let i = self.inner.borrow();
        let n = i.now.as_ref().filter(|n| i.now_quiet && !n.started && n.stream.play_method == PlayMethod::Transcode)?;
        n.stream.play_session_id.clone()
    }

    /// The progress reports keep a transcode alive; a quiet one is only pinged.
    pub(super) fn keep_quiet_transcode(&self) {
        let (Some(api), Some(id)) = ((self.deps.api)(), self.quiet_transcode()) else { return };
        tokio::spawn(async move {
            if let Err(e) = bounded(REPORT_TIMEOUT, api.ping_playback_session(&id)).await {
                log::debug!("ping playback session: {e}");
            }
        });
    }

    pub(super) async fn report_start(&self) {
        if self.is_quiet() {
            log::info!("report start: held back (a look at one line)");
            return;
        }
        let Some(api) = (self.deps.api)() else { return };
        let Some(p) = self.progress_info() else { return };
        // URL items (remote trailers) are not server items: nothing is reported for them.
        if p.item_id.is_none() {
            return;
        }
        let body = self.report_body(&p, None, true);
        if let Some(n) = self.inner.borrow_mut().now.as_mut() {
            n.started = true;
        }
        log::info!("report start: item {} at {:.1} s", p.item_id.as_deref().unwrap_or("?"), ticks_to_secs(p.position_ticks.unwrap_or(0)));
        let reports = self.reports.clone();
        let epoch = reports.epoch();
        let sent = bg(async move {
            let _order = reports.ordered().await;
            if reports.epoch() != epoch {
                return Ok(());
            }
            bounded(REPORT_TIMEOUT, post_json(&api, "/Sessions/Playing", &body)).await
        });
        if let Err(e) = sent.await {
            log::warn!("report start: {e}");
        }
    }

    /// Send a progress report (PLAY-063). `with_queue` adds NowPlayingQueue.
    pub fn report_progress(&self, event: &str, with_queue: bool) {
        let Some(api) = (self.deps.api)() else { return };
        let Some(p) = self.progress_info() else { return };
        {
            let mut i = self.inner.borrow_mut();
            let Some(n) = i.now.as_ref() else { return };
            if !n.started {
                return;
            }
            let (pos, rate, paused) = (n.position, n.rate, n.paused);
            if !i.throttle.should_send(event, mono_secs(), pos, rate, paused) {
                return;
            }
            // One line per report sent (diagnosing playback and reporting problems).
            log::debug!("report progress ({event}): {pos:.1} s{}", if paused { ", paused" } else { "" });
        }
        let body = self.report_body(&p, Some(event), with_queue);
        let reports = self.reports.clone();
        let epoch = reports.epoch();
        let task = tokio::spawn(async move {
            let _order = reports.ordered().await;
            if reports.epoch() != epoch {
                return;
            }
            if let Err(e) = bounded(REPORT_TIMEOUT, post_json(&api, "/Sessions/Playing/Progress", &body)).await {
                log::debug!("report progress: {e}");
            }
        });
        self.reports.track(task.abort_handle());
    }

    pub(super) fn stop_body(&self, next_media_type: Option<String>) -> Option<(PlaybackStopInfo, bool)> {
        let i = self.inner.borrow();
        let n = i.now.as_ref()?;
        Some((
            PlaybackStopInfo {
                item_id: n.item.id.clone(),
                media_source_id: n.source.id.clone(),
                position_ticks: Some(secs_to_ticks(n.position) + n.stream.transcoding_offset_ticks),
                live_stream_id: n.stream.live_stream_id.clone(),
                play_session_id: n.stream.play_session_id.clone(),
                next_media_type,
                playlist_item_id: i.queue.current_id().map(str::to_owned),
                ..Default::default()
            },
            n.started,
        ))
    }

    pub(super) async fn report_stopped(&self, next_media_type: Option<String>) -> bool {
        self.report_stopped_inner(next_media_type, true).await
    }

    /// Report stopped; `close_live` closes an opened live stream afterwards (LTV-151) unless the
    /// same item is being renegotiated. True when the player was left meanwhile, with another item
    /// on its way: `Stopped` was told here.
    pub(super) async fn report_stopped_inner(&self, next_media_type: Option<String>, close_live: bool) -> bool {
        match self.begin_stop(next_media_type, close_live) {
            Some(told) => told.await,
            None => false,
        }
    }

    /// Nothing is playing any more when this returns; what it gives is over when the server knows.
    /// Reports that come later wait for it by themselves ([`ReportQueue`]).
    pub(super) fn begin_stop(&self, next_media_type: Option<String>, close_live: bool) -> Option<impl Future<Output = bool> + use<>> {
        let api = (self.deps.api)()?;
        let (body, ok) = self.stop_body(next_media_type)?;
        // The report of the stop ends a transcode; without one it is ended here.
        if let Some(id) = self.quiet_transcode() {
            let api = api.clone();
            tokio::spawn(async move { stop_active_encodings(&api, &id).await });
        }
        {
            let mut i = self.inner.borrow_mut();
            i.start.reporting += 1;
            i.progress_timer = None;
            i.now = None;
        }
        self.reports.bump();
        let live = body.live_stream_id.clone().filter(|_| close_live);
        log::info!("report stopped: {:.1} s{}", ticks_to_secs(body.position_ticks.unwrap_or(0)), if ok { "" } else { " (never started; not sent)" });
        let this = self.clone();
        Some(async move { this.send_stop(api, body, ok, live).await })
    }

    async fn send_stop(&self, api: Client, body: PlaybackStopInfo, ok: bool, live: Option<String>) -> bool {
        if ok {
            let (api2, reports) = (api.clone(), self.reports.clone());
            let sent = bg(async move {
                // Progress reports in flight are cancelled: the Stopped report goes out now.
                let _order = reports.for_stop().await;
                let mut r = bounded(REPORT_TIMEOUT, api2.report_playback_stopped(&body)).await;
                if r.is_err() {
                    // One retry: the first attempt may have hit a connection that just died.
                    tokio::time::sleep(Duration::from_millis(500)).await;
                    r = bounded(REPORT_TIMEOUT, api2.report_playback_stopped(&body)).await;
                }
                r
            });
            if let Err(e) = sent.await {
                log::warn!("report stopped: {e}");
            }
        }
        if let Some(id) = live {
            tokio::spawn(async move {
                if let Err(e) = api.close_live_stream(&id).await {
                    log::debug!("close live stream: {e}");
                }
            });
        }
        let left = self.inner.borrow_mut().start.reported();
        if left {
            self.stopped_unless_replaced();
        }
        left
    }

    pub(super) fn start_progress_timer(&self) {
        let weak = self.downgrade();
        let timer = every(Duration::from_secs(10), move || {
            if let Some(pm) = weak() {
                pm.report_progress("timeupdate", false);
                pm.keep_quiet_transcode();
                pm.refresh_live_stream_if_needed();
            }
        });
        self.inner.borrow_mut().progress_timer = Some(timer);
    }

    /// Stops and tells the server, without the next item: the program closes (PLAY-066). Over when
    /// the server knows, also of what was stopped just before, or after `limit`.
    pub fn shutdown(&self, limit: Duration) -> impl Future<Output = ()> + 'static {
        self.ask();
        let quiet = self.quiet_transcode();
        let told = (self.deps.api)().zip(self.stop_body(None));
        let reports = self.reports.clone();
        {
            let mut i = self.inner.borrow_mut();
            i.play_next_after_ended = false;
            i.start.on = false;
            i.generation += 1;
            i.queue.clear();
            if told.is_some() {
                i.start.reporting += 1;
                i.progress_timer = None;
                i.now = None;
                reports.bump();
            }
        }
        self.player.stop();
        // (It goes on beyond the limit, as long as the program does.)
        let own = told.map(|(api, (body, started))| tokio::spawn(async move {
            let live = body.live_stream_id.clone();
            if started {
                let _order = reports.for_stop().await;
                if let Err(e) = bounded(REPORT_TIMEOUT, api.report_playback_stopped(&body)).await {
                    log::warn!("report stopped on exit: {e}");
                }
            }
            if let Some(id) = quiet {
                stop_active_encodings(&api, &id).await;
            }
            if let Some(id) = live {
                let _ = api.close_live_stream(&id).await;
            }
        }));
        let this = self.clone();
        async move {
            let all = async {
                if let Some(own) = own {
                    let _ = own.await;
                    this.inner.borrow_mut().start.reported();
                }
                while this.inner.borrow().start.reporting > 0 {
                    tokio::time::sleep(LOOK_AGAIN).await;
                }
            };
            if tokio::time::timeout(limit, all).await.is_err() {
                log::warn!("the server did not hear in time where it stopped");
            }
        }
    }
}

/// `DELETE /Videos/ActiveEncodings?deviceId&playSessionId` (PLAY-050).
pub(super) async fn stop_active_encodings(api: &Client, play_session_id: &str) {
    let url = api.url("/Videos/ActiveEncodings", &[("deviceId", api.device().device_id), ("playSessionId", play_session_id.to_string())]);
    if let Err(e) = api.http().delete(url).header("Authorization", api.auth_header()).send().await {
        log::debug!("stop active encodings: {e}");
    }
}

/// Add the PlayState fields the generated DTOs lack (SYNC-101).
pub fn extend_play_state(
    o: &mut serde_json::Map<String, serde_json::Value>,
    event: Option<&str>,
    max_bitrate: Option<i64>,
    rate: f64,
    buffered: &[(f64, f64)],
    offset_ticks: i64,
) {
    use serde_json::{Value, json};
    if let Some(e) = event {
        o.insert("EventName".into(), Value::from(e));
    }
    if let Some(m) = max_bitrate {
        o.insert("MaxStreamingBitrate".into(), Value::from(m));
    }
    o.insert("PlaybackRate".into(), json!(rate));
    o.insert(
        "BufferedRanges".into(),
        Value::Array(
            buffered
                .iter()
                .map(|(s, e)| json!({ "start": secs_to_ticks(*s) + offset_ticks, "end": secs_to_ticks(*e) + offset_ticks }))
                .collect(),
        ),
    );
    o.insert("SecondarySubtitleStreamIndex".into(), Value::from(-1));
}

/// POST a JSON report body (the typed DTOs drop fields the web client sends).
async fn post_json(api: &Client, path: &str, body: &serde_json::Value) -> anyhow::Result<()> {
    let r = api.http().post(api.url(path, &[])).header("Authorization", api.auth_header()).json(body).send().await?;
    if !r.status().is_success() {
        anyhow::bail!("{path}: HTTP {}", r.status());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use super::*;

    /// A server that accepts the connection and never answers (a connection that died silently).
    async fn silent_server() -> (std::net::SocketAddr, tokio::task::JoinHandle<()>) {
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = l.local_addr().unwrap();
        let h = tokio::spawn(async move {
            let mut held = Vec::new();
            while let Ok((s, _)) = l.accept().await {
                held.push(s);
            }
        });
        (addr, h)
    }

    #[test]
    fn a_hung_report_gives_up_and_releases_the_queue() {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        rt.block_on(async {
            let (addr, server) = silent_server().await;
            let http = reqwest::Client::new();
            let lock = tokio::sync::Mutex::new(());
            let started = Instant::now();
            // A progress report on the dead connection, holding the queue…
            let progress = async {
                let _order = lock.lock().await;
                bounded(Duration::from_millis(300), http.post(format!("http://{addr}/Sessions/Playing/Progress")).body("{}").send()).await
            };
            // …and the Stopped report queued behind it.
            let stopped = async {
                tokio::time::sleep(Duration::from_millis(20)).await;
                let _order = lock.lock().await;
                bounded(Duration::from_millis(300), http.post(format!("http://{addr}/Sessions/Playing/Stopped")).body("{}").send()).await
            };
            let (a, b) = tokio::join!(progress, stopped);
            assert!(a.unwrap_err().to_string().contains("timed out"));
            assert!(b.is_err());
            // Both attempts finished: the queue never stays blocked.
            assert!(started.elapsed() < Duration::from_secs(3), "{:?}", started.elapsed());
            server.abort();
        });
    }

    #[test]
    fn a_stopped_report_cancels_a_hung_progress_report() {
        use super::ReportQueue;
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        rt.block_on(async {
            let (addr, server) = silent_server().await;
            let queue: &'static ReportQueue = Box::leak(Box::new(ReportQueue::default()));
            let http = reqwest::Client::new();
            // A progress report on a dead connection holds the queue (bounded at 12 s in the app).
            let progress = tokio::spawn(async move {
                let _order = queue.ordered().await;
                bounded(Duration::from_secs(12), http.post(format!("http://{addr}/Sessions/Playing/Progress")).body("{}").send()).await
            });
            queue.track(progress.abort_handle());
            tokio::time::sleep(Duration::from_millis(50)).await;
            let started = Instant::now();
            let order = queue.for_stop().await;
            // The Stopped report has the queue at once (not after the hung report times out).
            assert!(order.is_some());
            assert!(started.elapsed() < Duration::from_millis(500), "{:?}", started.elapsed());
            assert!(progress.await.unwrap_err().is_cancelled());
            server.abort();
        });
    }

    #[test]
    fn a_stopped_report_waits_briefly_for_a_report_it_cannot_cancel() {
        use super::{ReportQueue, STOP_QUEUE_WAIT};
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        rt.block_on(async {
            let queue: &'static ReportQueue = Box::leak(Box::new(ReportQueue::default()));
            // The Start report (not cancellable) holds the queue for 300 ms: Stopped follows it.
            let start = tokio::spawn(async move {
                let _order = queue.ordered().await;
                tokio::time::sleep(Duration::from_millis(300)).await;
            });
            tokio::task::yield_now().await;
            let t = Instant::now();
            assert!(queue.for_stop().await.is_some());
            assert!(t.elapsed() >= Duration::from_millis(250), "{:?}", t.elapsed());
            start.await.unwrap();
            // One that never ends: Stopped goes out after STOP_QUEUE_WAIT anyway.
            let _held = queue.ordered().await;
            let t = Instant::now();
            assert!(queue.for_stop().await.is_none());
            assert!(t.elapsed() >= STOP_QUEUE_WAIT && t.elapsed() < STOP_QUEUE_WAIT + Duration::from_secs(1), "{:?}", t.elapsed());
        });
    }

    #[test]
    fn a_quick_report_passes_through() {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let r: anyhow::Result<u8> = rt.block_on(bounded(Duration::from_secs(1), async { Ok::<u8, std::io::Error>(7) }));
        assert_eq!(r.unwrap(), 7);
        let e: anyhow::Result<u8> = rt.block_on(bounded(Duration::from_secs(1), async { Err::<u8, _>(std::io::Error::other("boom")) }));
        assert_eq!(e.unwrap_err().to_string(), "boom");
    }

    #[test]
    fn report_extras() {
        let mut o = serde_json::Map::new();
        extend_play_state(&mut o, Some("pause"), Some(8_000_000), 1.5, &[(0.0, 10.0)], 0);
        assert_eq!(o["EventName"], "pause");
        assert_eq!(o["MaxStreamingBitrate"], 8_000_000);
        assert_eq!(o["PlaybackRate"], 1.5);
        assert_eq!(o["BufferedRanges"][0]["end"], 100_000_000);
        assert_eq!(o["SecondarySubtitleStreamIndex"], -1);
        let mut o = serde_json::Map::new();
        extend_play_state(&mut o, None, None, 1.0, &[], 0);
        assert!(!o.contains_key("EventName") && !o.contains_key("MaxStreamingBitrate"));
    }
}
