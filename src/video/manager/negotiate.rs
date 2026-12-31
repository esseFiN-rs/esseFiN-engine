//! How the server gives a file: directly, repacked or converted (PLAY-032…PLAY-060), and what its
//! tracks are.

use jellyfin_api::Client;
use jellyfin_api::generated::api::{GetPostedPlaybackInfoParams, GetSessionsParams, OpenLiveStreamParams};
use jellyfin_api::models::{
    BaseItemDto, MediaSourceInfo, MediaStream, MediaStreamType, MediaType, OpenLiveStreamDto, PlayMethod, PlaybackInfoDto, SubtitleDeliveryMethod,
};
use media_rules::tracks::is_own;
use tokio::task::spawn_local;

use super::rules::{burn_in_all_subtitles, error_key};
use super::{Manager, NowPlaying, PlaybackEvent, bg, mono_secs, now_ticks};
use crate::video::core::{LoadOptions, StreamSelection, TrackKind, tracks};
use crate::video::reporting::ticks_to_secs;
use crate::video::stream::{self, Endpoint};
use crate::video::{bitrate, device_profile, trailers};

/// Result of a PlaybackInfo negotiation.
pub(super) struct Negotiated {
    pub(super) now: NowPlaying,
    pub(super) url: String,
    pub(super) load: LoadOptions,
}

/// Re-query live stream media info after this long (PLAY-060).
pub(super) const LIVE_INFO_INTERVAL: f64 = 600.0;

impl Manager {
    pub(super) async fn endpoint(&self, api: &Client) -> Endpoint {
        if let Some(e) = self.inner.borrow().endpoint {
            return e;
        }
        let api = api.clone();
        let e = bg(async move { api.get_endpoint_info().await })
            .await
            .map(|e| Endpoint { is_in_network: e.is_in_network.unwrap_or(false), is_local: e.is_local.unwrap_or(false) })
            .unwrap_or_default();
        self.inner.borrow_mut().endpoint = Some(e);
        e
    }

    /// Learns while nothing plays what a start needs to know of the connection (AUTH-114).
    pub async fn look_ahead(&self) {
        if self.now_playing().is_some() || self.is_starting() {
            return;
        }
        let (Some(api), Some(ctx)) = ((self.deps.api)(), self.ctx()) else { return };
        // (At home it would change nothing.)
        if self.endpoint(&api).await.is_in_network || !ctx.app().enable_automatic_bitrate_detection(false, "Video") {
            return;
        }
        // Each time costs megabytes: not again before something was played with the last result.
        let played = Some(self.inner.borrow().generation);
        if bitrate::is_old(&api) && self.inner.borrow().measured_for != played {
            self.inner.borrow_mut().measured_for = played;
            bg(async move { bitrate::detect(&api, false, false).await }).await;
        }
    }

    /// The connection was gone: the server may be reached another way now.
    pub fn connection_changed(&self) {
        {
            let mut i = self.inner.borrow_mut();
            (i.endpoint, i.measured_for) = (None, None);
        }
        if let Some(api) = (self.deps.api)() {
            bitrate::make_old(&api);
        }
    }

    /// Saved/auto max bitrate for an item (PLAY-032/033). Returns (bitrate, auto).
    pub(super) async fn max_bitrate(&self, api: &Client, item: &BaseItemDto, ep: Endpoint) -> (Option<i64>, bool) {
        let Some(ctx) = self.ctx() else { return ((self.deps.settings)().max_streaming_bitrate.map(i64::from), false) };
        let mt = if item.media_type == Some(MediaType::Audio) { "Audio" } else { "Video" };
        let app = &ctx.app();
        let auto = app.enable_automatic_bitrate_detection(ep.is_in_network, mt);
        if crate::jellyfin::items::is_local(item) || item.id.is_none() {
            return (None, auto);
        }
        if auto && matches!(item.media_type, Some(MediaType::Video | MediaType::Audio)) && !(ep.is_in_network && mt == "Audio") {
            let api = api.clone();
            let in_net = ep.is_in_network;
            if let Some(b) = bg(async move { bitrate::for_start(&api, in_net).await }).await {
                app.set_max_streaming_bitrate(ep.is_in_network, mt, b);
                return (Some(b), true);
            }
        }
        (Some(app.max_streaming_bitrate(ep.is_in_network, mt)), auto)
    }

    /// Negotiate PlaybackInfo for `item` and build the mpv load (PLAY-037…PLAY-046).
    #[allow(clippy::too_many_arguments)]
    pub(super) async fn negotiate(
        &self,
        api: &Client,
        item: &BaseItemDto,
        start_ticks: i64,
        audio_index: Option<i32>,
        subtitle_index: Option<i32>,
        media_source_id: Option<String>,
        live_stream_id: Option<String>,
    ) -> Result<Negotiated, String> {
        {
            let mut i = self.inner.borrow_mut();
            i.used_retry = i.retry;
        }
        // URL items (remote trailers): no PlaybackInfo; YouTube through mpv's
        // ytdl hook when yt-dlp is available, other URLs have no player (`ErrorPlayerNotFound`).
        if item.id.is_none() {
            let url = item.path.clone().filter(|p| p.starts_with("http://") || p.starts_with("https://"));
            let Some(url) = url else { return Err("PlaybackError.NO_MEDIA_ERROR".into()) };
            if !trailers::can_play_url(&url) {
                return Err("ErrorPlayerNotFound".into());
            }
            let load = LoadOptions { start_secs: 0.0, autoplay: true, ytdl: trailers::is_youtube(&url), ..Default::default() };
            let stream = stream::StreamInfo {
                url: url.clone(),
                play_method: jellyfin_api::models::PlayMethod::DirectPlay,
                play_session_id: None,
                media_source_id: None,
                live_stream_id: None,
                transcoding_offset_ticks: 0,
                is_hls: false,
            };
            return Ok(Negotiated {
                now: NowPlaying {
                    item: item.clone(),
                    source: MediaSourceInfo { path: Some(url.clone()), ..Default::default() },
                    stream,
                    audio_index: None,
                    subtitle_index: None,
                    failed_subtitle: None,
                    position: 0.0,
                    duration: 0.0,
                    paused: false,
                    volume: self.player.volume(),
                    muted: self.player.muted(),
                    rate: 1.0,
                    start_wall_ticks: now_ticks(),
                    started: false,
                    chapters: Vec::new(),
                    max_bitrate: None,
                    auto_bitrate: false,
                    live_info_at: mono_secs(),
                    has_alternate_versions: false,
                    buffered: Vec::new(),
                },
                url,
                load,
            });
        }
        // (Downloads, stage 2: no file of it is on this computer.)
        let settings = (self.deps.settings)();
        let ep = self.endpoint(api).await;
        let item_id = item.id.clone().unwrap_or_default();
        let retry = self.inner.borrow_mut().retry.take();
        let override_bitrate = self.inner.borrow_mut().bitrate_override.take();
        let (bitrate, auto) = match override_bitrate {
            Some((b, auto)) => (Some(b), auto),
            None => self.max_bitrate(api, item, ep).await,
        };
        let max = bitrate.map(|b| b.min(i32::MAX as i64) as i32);
        let mut profile = settings.profile.clone();
        profile.max_streaming_bitrate = max;
        log::debug!(
            "playback info: Dolby Vision profile 5 {}",
            if profile.force_transcode_dovi { "transcoded (force_transcode_dovi)" } else { "played directly" }
        );
        let body = PlaybackInfoDto {
            enable_direct_play: retry.map(|_| false),
            enable_direct_stream: retry.map(|r| r.enable_direct_stream),
            allow_video_stream_copy: retry.map(|r| r.allow_video_stream_copy),
            allow_audio_stream_copy: retry.and_then(|r| r.allow_audio_stream_copy),
            user_id: api.user_id(),
            max_streaming_bitrate: max,
            start_time_ticks: Some(start_ticks),
            audio_stream_index: audio_index,
            // An added file is this app's: the server burns nothing in and starts with none.
            subtitle_stream_index: subtitle_index.map(|i| if is_own(i) { -1 } else { i }),
            media_source_id,
            live_stream_id,
            device_profile: Some(device_profile::build(&profile)),
            auto_open_live_stream: Some(true),
            always_burn_in_subtitle_when_transcoding: Some(settings.always_burn_in),
            ..Default::default()
        };
        let info = bg({
            let api = api.clone();
            let id = item_id.clone();
            async move {
                api.get_posted_playback_info(&id, &GetPostedPlaybackInfoParams { user_id: api.user_id(), ..Default::default() }, &body).await
            }
        })
        .await
        .map_err(|e| error_key(&e))?;
        if let Some(code) = info.error_code.as_ref() {
            return Err(match code.as_str() {
                "NoCompatibleStream" => "PlaybackErrorNoCompatibleStream".to_string(),
                other => format!("PlaybackError.{other}"),
            });
        }
        let sources = info.media_sources.unwrap_or_default();
        let mut source = stream::optimal_source(item, &sources, ep).cloned().ok_or("PlaybackError.NO_MEDIA_ERROR")?;
        let has_alternate_versions = sources.len() > 1 || (source.id.is_some() && source.id != item.id);
        // Live streams that need opening (PLAY-043, LTV-151): track indexes are cleared, then
        // direct play is recomputed for the returned source.
        let (mut audio_index, mut subtitle_index) = (audio_index, subtitle_index);
        if source.requires_opening.unwrap_or(false) && source.live_stream_id.is_none() {
            audio_index = None;
            subtitle_index = None;
            let params = OpenLiveStreamParams {
                open_token: source.open_token.clone(),
                user_id: api.user_id(),
                play_session_id: info.play_session_id.clone(),
                max_streaming_bitrate: max,
                start_time_ticks: Some(start_ticks),
                item_id: Some(item_id.clone()),
                ..Default::default()
            };
            let dto = OpenLiveStreamDto {
                open_token: source.open_token.clone(),
                user_id: api.user_id(),
                play_session_id: info.play_session_id.clone(),
                max_streaming_bitrate: max,
                start_time_ticks: Some(start_ticks),
                item_id: Some(item_id.clone()),
                device_profile: Some(device_profile::build(&profile)),
                ..Default::default()
            };
            let api2 = api.clone();
            let opened = bg(async move { api2.open_live_stream(&params, &dto).await }).await.map_err(|e| error_key(&e))?;
            if let Some(ms) = opened.media_source {
                source = ms;
            }
        }
        if let Some(streams) = source.media_streams.as_mut() {
            stream::absolutize_streams(api, streams);
        }
        // (After it: their addresses are paths.)
        let subtitle_index = self.put_own_streams(item, &mut source, subtitle_index);
        let is_audio = item.media_type == Some(MediaType::Audio);
        let si = stream::create_stream_info(api, &item_id, is_audio, &source, info.play_session_id.as_deref(), start_ticks, ep)
            .ok_or("PlaybackError.NO_MEDIA_ERROR")?;
        if si.url.is_empty() {
            return Err("PlaybackError.NO_MEDIA_ERROR".into());
        }
        let streams = source.media_streams.clone().unwrap_or_default();
        let audio_idx = audio_index.or(source.default_audio_stream_index);
        let sub_idx = subtitle_index.or(source.default_subtitle_stream_index);
        let audio_sel = tracks::map_stream(&streams, MediaStreamType::Audio, audio_idx, Some(&si.play_method));
        let sub_sel = tracks::map_stream(&streams, MediaStreamType::Subtitle, sub_idx, Some(&si.play_method));
        let start_secs = ticks_to_secs(start_ticks - si.transcoding_offset_ticks).max(0.0);
        let load = LoadOptions {
            start_secs,
            autoplay: true,
            audio: Some(audio_sel),
            subtitle: Some(sub_sel),
            is_music: is_audio,
            user_agent: jellyfin_api::user_agent(),
            ytdl: false,
            headers: vec![],
            exact_start: false,
        };
        let duration = item.run_time_ticks.map(ticks_to_secs).unwrap_or(0.0);
        let url = si.url.clone();
        Ok(Negotiated {
            now: NowPlaying {
                item: item.clone(),
                source,
                stream: si,
                audio_index: audio_idx,
                subtitle_index: sub_idx,
                failed_subtitle: None,
                position: ticks_to_secs(start_ticks),
                duration,
                paused: false,
                volume: self.player.volume(),
                muted: self.player.muted(),
                rate: 1.0,
                start_wall_ticks: now_ticks(),
                started: false,
                chapters: Vec::new(),
                max_bitrate: bitrate,
                auto_bitrate: auto,
                live_info_at: mono_secs(),
                has_alternate_versions,
                buffered: Vec::new(),
            },
            url,
            load,
        })
    }

    /// The added files become tracks of `source`. Gives `index` back, unless it is one that is gone.
    pub(super) fn put_own_streams(&self, item: &BaseItemDto, source: &mut MediaSourceInfo, index: Option<i32>) -> Option<i32> {
        (self.deps.own_streams)(item, source);
        index.filter(|i| !is_own(*i) || source.media_streams.iter().flatten().any(|s| s.index == Some(*i)))
    }

    /// A subtitle file was added while the item plays.
    pub fn add_stream(&self, s: MediaStream) {
        {
            let mut i = self.inner.borrow_mut();
            let Some(n) = i.now.as_mut() else { return };
            let streams = n.source.media_streams.get_or_insert_default();
            match streams.iter_mut().find(|x| x.index == s.index) {
                Some(old) => *old = s,
                None => streams.push(s),
            }
        }
        self.emit(PlaybackEvent::Tracks);
    }

    /// An added file is another one on the disk now: the player takes that. `second`: as the second
    /// line, when it is not the main track.
    pub fn swap_stream(&self, s: MediaStream, second: bool) {
        let Some(n) = self.now_playing() else { return };
        let (index, to) = (s.index, s.delivery_url.clone());
        let old = n.source.media_streams.iter().flatten().find(|x| x.index == index).and_then(|x| x.delivery_url.clone());
        self.add_stream(s);
        let Some(old) = old.filter(|o| Some(o) != to.as_ref()) else { return };
        let sel = to.map_or(StreamSelection::None, StreamSelection::External);
        // (The new one first: the player would give it the number of the old one.)
        if n.subtitle_index == index {
            self.player.select(TrackKind::Sub, &sel);
        } else if second {
            self.player.select_secondary_sub(&sel);
        }
        self.player.remove_external_sub(&old);
    }

    /// An added file goes. Another track is on already.
    pub fn remove_stream(&self, index: i32) {
        if let Some(n) = self.inner.borrow_mut().now.as_mut() {
            n.source.media_streams.iter_mut().for_each(|v| v.retain(|s| s.index != Some(index)));
        }
        self.emit(PlaybackEvent::Tracks);
    }

    /// `getPlaybackMediaSources` (PLAY-049): the MediaSources PlaybackInfo returns for an item
    /// (device profile, saved max bitrate, no track indexes, live streams not opened), for the
    /// details page's version/audio/subtitle pickers.
    pub async fn playback_media_sources(&self, item: &BaseItemDto) -> Option<Vec<MediaSourceInfo>> {
        let api = (self.deps.api)()?;
        let id = item.id.clone()?;
        let settings = (self.deps.settings)();
        let ep = self.endpoint(&api).await;
        let max = self.ctx().map(|c| {
            let mt = if item.media_type == Some(MediaType::Audio) { "Audio" } else { "Video" };
            c.app().max_streaming_bitrate(ep.is_in_network, mt).min(i32::MAX as i64) as i32
        });
        let mut profile = settings.profile.clone();
        profile.max_streaming_bitrate = max;
        let body = PlaybackInfoDto {
            user_id: api.user_id(),
            max_streaming_bitrate: max,
            device_profile: Some(device_profile::build(&profile)),
            auto_open_live_stream: Some(false),
            always_burn_in_subtitle_when_transcoding: Some(settings.always_burn_in),
            ..Default::default()
        };
        let api2 = api.clone();
        let info = bg(async move {
            api2.get_posted_playback_info(&id, &GetPostedPlaybackInfoParams { user_id: api2.user_id(), ..Default::default() }, &body).await
        })
        .await
        .ok()?;
        let mut sources = info.media_sources?;
        for s in &mut sources {
            if let Some(streams) = s.media_streams.as_mut() {
                stream::absolutize_streams(&api, streams);
            }
        }
        Some(sources)
    }

    /// PLAY-059: with burn-in on, a transcoded video marks every subtitle as Encode.
    pub(super) async fn check_burn_in(&self, api: &Client, always_burn_in: bool, generation: u64) {
        let method = self.inner.borrow().now.as_ref().map(|n| n.stream.play_method.clone());
        let Some(method) = method else { return };
        if !always_burn_in || method == PlayMethod::DirectPlay {
            return;
        }
        let api2 = api.clone();
        let device_id = api.device().device_id;
        let session = bg(async move { api2.get_sessions(&GetSessionsParams { device_id: Some(device_id), ..Default::default() }).await })
            .await
            .ok()
            .and_then(|v| v.into_iter().next());
        let video_direct = session.map(|s| s.transcoding_info.map(|t| t.is_video_direct.unwrap_or(false)));
        let Some(video_direct) = video_direct else { return };
        if self.inner.borrow().generation != generation {
            return;
        }
        if burn_in_all_subtitles(always_burn_in, &method, video_direct)
            && let Some(n) = self.inner.borrow_mut().now.as_mut()
        {
            for s in n.source.media_streams.iter_mut().flatten() {
                if s.r#type == Some(MediaStreamType::Subtitle) && !s.index.is_some_and(is_own) {
                    s.delivery_method = Some(SubtitleDeliveryMethod::Encode);
                }
            }
        }
    }

    /// PLAY-060: re-query live stream media info every 10 minutes and replace the MediaStreams.
    pub(super) fn refresh_live_stream_if_needed(&self) {
        let (live_id, due) = {
            let i = self.inner.borrow();
            let Some(n) = i.now.as_ref() else { return };
            (n.stream.live_stream_id.clone(), mono_secs() - n.live_info_at >= LIVE_INFO_INTERVAL)
        };
        let Some(live_id) = live_id.filter(|_| due) else { return };
        let Some(api) = (self.deps.api)() else { return };
        if let Some(n) = self.inner.borrow_mut().now.as_mut() {
            n.live_info_at = mono_secs();
        }
        let this = self.clone();
        spawn_local(async move {
            let r = bg(async move {
                // `POST /LiveStreams/MediaInfo?LiveStreamId=` (apiclient; not in the stable spec).
                let url = api.url("/LiveStreams/MediaInfo", &[("LiveStreamId", live_id)]);
                let resp = api.http().post(&url).header("Authorization", api.auth_header()).send().await.ok()?;
                if !resp.status().is_success() {
                    return None;
                }
                let bytes = resp.bytes().await.ok()?;
                serde_json::from_slice::<MediaSourceInfo>(&bytes).ok()
            })
            .await;
            let Some(info) = r else { return }; // errors are swallowed
            let Some(streams) = info.media_streams else { return };
            if let Some(n) = this.inner.borrow_mut().now.as_mut() {
                let own = n.source.media_streams.take().into_iter().flatten().filter(|s| s.index.is_some_and(is_own));
                n.source.media_streams = Some(streams.into_iter().chain(own).collect());
            }
            this.emit(PlaybackEvent::Tracks);
        });
    }
}
