//! From a wish to a file that plays (PLAY-016…PLAY-026).

use jellyfin_api::Client;
use jellyfin_api::generated::api::{GetIntrosParams, GetItemParams};
use jellyfin_api::models::{BaseItemDto, BaseItemKind as K, MediaType, PlayMethod};
use media_rules::retry::Cause;
use media_rules::tracks::{self as tracks_logic, is_own};
use tokio::sync::oneshot;
use tokio::task::spawn_local;

use super::expand::{One, expand_items, one_episode};
use super::negotiate::Negotiated;
use super::rules::{Left, StartCheck, VideoCheck, error_key, matching_source_id};
use super::{Carried, FailedPlay, Failure, Filling, MainAfterIntros, Manager, PlayOptions, PlaybackEvent, StreamChange, bg};
use crate::video::queue::ShuffleMode;
use crate::video::{experimental, normalization, subtitle_style};

impl Manager {
    /// Play items (PLAY-016…PLAY-023).
    pub fn play(&self, items: Vec<BaseItemDto>, opts: PlayOptions) {
        if opts.group {
            return self.play_for_group(items, opts);
        }
        self.play_asked(self.ask_to_play(opts.fullscreen), items, opts);
    }

    /// [`Self::play`] for a wish with the number `asked`: it ends without a word when something else
    /// is asked for before its items are here.
    pub fn play_asked(&self, asked: u64, items: Vec<BaseItemDto>, mut opts: PlayOptions) {
        if !self.is_last(asked) {
            return;
        }
        let this = self.clone();
        // One series or season: the episode is chosen below, and with it where to start.
        let container = matches!(items.as_slice(), [i] if matches!(i.r#type, Some(K::Series | K::Season)));
        spawn_local(async move {
            let Some(api) = (this.deps.api)() else { return this.nothing_comes() };
            let settings = (this.deps.settings)();
            let user_id = api.user_id().unwrap_or_default();
            // (Offline and downloads, stage 2: the queue always comes from the server.)
            let expanded = bg({
                let api = api.clone();
                let opts = opts.clone();
                let uid = user_id.clone();
                async move {
                    let nothing_next = match one_episode(&api, &uid, &items, &opts).await? {
                        One::Episode(one, series) => return Ok(((one, 0, None), Some(series))),
                        other => matches!(other, One::NothingNext),
                    };
                    expand_items(&api, &uid, items, &opts, nothing_next).await.map(|all| (all, None))
                }
            })
            .await;
            if !this.is_last(asked) {
                return;
            }
            let ((expanded, start_index, media_source_override), series) = match expanded {
                Ok(v) => v,
                Err(e) => return this.refuse(&error_key(&e)),
            };
            if expanded.is_empty() {
                return this.refuse("PlaybackError.NO_MEDIA_ERROR");
            }
            if expanded.iter().any(|i| i.is_place_holder.unwrap_or(false)) {
                return this.refuse("PlaybackErrorPlaceHolder");
            }
            let start_index = if start_index < expanded.len() { start_index } else { 0 };
            let first = expanded[start_index].clone();
            // Before the cinema mode test: a resumed episode plays no intros, like a resumed film.
            let back = settings.resume_back_secs;
            opts.start_ticks = media_rules::play::begin(opts.start_ticks, opts.resume, container, opts.shuffle, &first, back);
            match first.media_type {
                Some(MediaType::Audio | MediaType::Video) => {}
                // No player for this media type (PLAY-027). (Photos and books get theirs in stage 4.)
                _ => return this.refuse("ErrorPlayerNotFound"),
            }
            // Cinema-mode intros (PLAY-022).
            let intros = (settings.enable_cinema_mode
                && !opts.quiet
                && opts.start_ticks.is_none()
                && opts.start_index == 0
                && opts.fullscreen
                && first.media_type == Some(MediaType::Video)
                && first.r#type != Some(K::TvChannel)
                && first.status.as_deref() != Some("InProgress")
                && !crate::jellyfin::items::is_local(&first)
                && first.id.is_some())
            .then(|| {
                let (api, id, uid) = (api.clone(), first.id.clone().unwrap_or_default(), user_id.clone());
                // (Mostly there are none: meanwhile the item itself is asked for.)
                tokio::spawn(async move {
                    api.get_intros(&id, &GetIntrosParams { user_id: Some(uid) }).await.ok().and_then(|r| r.items).unwrap_or_default()
                })
            });
            // Switching from audio to another player fades the audio out first (PLAY-106).
            let audio_playing = this.inner.borrow().now.as_ref().is_some_and(|n| n.is_audio() && !n.paused);
            if audio_playing && first.media_type != Some(MediaType::Audio) {
                let faded = this.fade_out().await;
                if !this.is_last(asked) {
                    if faded && this.is_taken_back() {
                        this.player.play();
                    }
                    return;
                }
            }
            {
                let mut i = this.inner.borrow_mut();
                i.expanding = false;
                i.clicked = opts.fullscreen;
                i.queue.set(expanded, start_index);
                i.stop_after = false;
                if opts.quiet {
                    i.queue.set_quiet();
                }
                let media_source_id = opts.media_source_id.clone().or(media_source_override);
                i.main_after_intros = None;
                i.intros = intros;
                i.play_options = PlayOptions { media_source_id, ..opts.clone() };
                if opts.shuffle {
                    i.queue.set_shuffle(ShuffleMode::Shuffle);
                }
                i.intercept = Some(true);
                i.prefetch = None;
                let last = i.queue.items().last().map(|q| q.playlist_item_id.clone());
                i.filling = series.is_some().then_some(last).flatten().map(|last| Filling { last, next: Vec::new(), wanted: None });
            }
            this.emit(PlaybackEvent::Queue);
            if let Some(series) = series {
                this.fill_queue(api, series, first.id.clone().unwrap_or_default());
            }
            this.start_current(opts.start_ticks.unwrap_or(0), opts.audio_stream_index, opts.subtitle_stream_index, true).await;
        });
    }

    /// A play that changes nothing: what was there goes on.
    fn refuse(&self, key: &str) {
        self.nothing_comes();
        self.emit(PlaybackEvent::RequestError(key.to_owned()));
    }

    /// The item alone, without a question, an intro or a step back before it. The group says so, and
    /// not this user: what they asked for meanwhile is still on its way.
    fn play_for_group(&self, items: Vec<BaseItemDto>, opts: PlayOptions) {
        // (A stop ends it from here on.)
        self.inner.borrow_mut().start.on = true;
        let this = self.clone();
        spawn_local(async move {
            let (ticks, audio, subtitle) = (opts.start_ticks.unwrap_or(0), opts.audio_stream_index, opts.subtitle_stream_index);
            if this.inner.borrow().now.as_ref().is_some_and(|n| n.is_audio() && !n.paused) {
                this.fade_out().await;
            }
            if !this.is_starting() {
                return;
            }
            {
                let mut i = this.inner.borrow_mut();
                i.queue.set(items, 0);
                (i.stop_after, i.clicked, i.filling, i.intercept) = (false, false, None, None);
                (i.main_after_intros, i.intros, i.prefetch) = (None, None, None);
                i.play_options = opts;
            }
            this.emit(PlaybackEvent::Queue);
            this.start_current(ticks, audio, subtitle, true).await;
        });
    }

    /// Intros play right before the requested item. They get only `{fullscreen}`; the item keeps
    /// its options for its turn.
    fn put_intros(&self, intros: Vec<BaseItemDto>) {
        {
            let mut i = self.inner.borrow_mut();
            let Some(main) = i.queue.put_first(intros) else { return };
            i.main_after_intros = Some(MainAfterIntros {
                playlist_item_id: main,
                media_source_id: i.play_options.media_source_id.take(),
                audio_stream_index: i.play_options.audio_stream_index,
                subtitle_stream_index: i.play_options.subtitle_stream_index,
            });
        }
        self.emit(PlaybackEvent::Queue);
    }

    /// The player is left while an item is on its way (the first one, or the next while the one
    /// before ends): that start is dropped instead of opening the player again when its stream is
    /// ready.
    pub(super) fn abandon_pending_start(&self) {
        let left = {
            let mut i = self.inner.borrow_mut();
            let playing = i.now.is_some();
            let left = i.start.leave(playing);
            if left == Left::NoStart {
                return;
            }
            i.generation += 1;
            i.question = None;
            i.play_next_after_ended = false;
            i.changing_stream = false;
            i.stream_change = None;
            i.queue.clear();
            left
        };
        self.emit(PlaybackEvent::Queue);
        self.tell_left(left);
    }

    /// `Stopped` for an item that ended before the player was left: nothing else would tell. (After
    /// its report, so that the pages read the new progress.)
    pub(super) fn tell_left(&self, left: Left) {
        if left != Left::Reported {
            return;
        }
        let this = self.clone();
        spawn_local(async move { this.stopped_unless_replaced() });
    }

    pub(super) fn stopped_unless_replaced(&self) {
        let replaced = {
            let i = self.inner.borrow();
            i.now.is_some() || i.start.on || i.queue.current().is_some()
        };
        if !replaced {
            self.emit(PlaybackEvent::Stopped { next: false });
        }
    }

    /// Pre-play interceptors (PLAY-024): play access validation (-2), then still watching (10).
    pub(super) async fn run_interceptors(&self, item: &BaseItemDto, is_first: bool, fullscreen: bool) -> bool {
        let Some(ctx) = self.ctx() else { return true };
        // PLAY-025.
        if item.server_id.is_some() || item.id.is_some() {
            let allowed = ctx.session.policy().and_then(|p| p.enable_media_playback).unwrap_or(true);
            if !allowed {
                if fullscreen {
                    self.emit(PlaybackEvent::RequestError("MessagePlayAccessRestricted".into()));
                }
                return false;
            }
        }
        // SHELL-137: ISO / Blu-ray / DVD warning, once per ISO week and kind.
        if let Some(key) = experimental::warning_key(item, chrono::Local::now().date_naive()) {
            let us = &ctx.session.settings;
            if us.get(&key, false).as_deref() != Some("1") {
                us.set(&key, Some("1"), false);
                self.emit(PlaybackEvent::Notice("UnsupportedPlayback"));
            }
        }
        // PLAY-160.
        let option = ctx.session.settings.still_watching_prompt();
        let id = item.id.clone().unwrap_or_default();
        let now = std::time::Instant::now();
        let prompt = self.inner.borrow_mut().still_watching.intercept(
            now,
            &option,
            is_first,
            item.r#type == Some(K::Episode),
            &id,
            ctx.last_input.get().elapsed(),
        );
        if prompt {
            let (answer, answered) = oneshot::channel();
            self.inner.borrow_mut().question = Some(answer);
            self.emit(PlaybackEvent::StillWatching);
            // (No answer: the player was left, or something else was started.)
            let ok = answered.await.unwrap_or(false);
            if !ok {
                return false;
            }
            self.inner.borrow_mut().still_watching.confirmed(std::time::Instant::now(), &id);
        }
        true
    }

    #[cfg(test)]
    pub fn watching_since(&self, at: std::time::Instant) {
        self.inner.borrow_mut().still_watching.began(at);
    }

    /// The answer to [`PlaybackEvent::StillWatching`].
    pub fn still_watching(&self, yes: bool) {
        let question = self.inner.borrow_mut().question.take();
        if let Some(q) = question {
            let _ = q.send(yes);
        }
    }

    /// Negotiate and load the current queue item. The indexes are the user's picks, or the tracks
    /// of a stream that starts again.
    pub(super) async fn start_current(&self, start_ticks: i64, audio_index: Option<i32>, subtitle_index: Option<i32>, first: bool) {
        self.start_after(start_ticks, audio_index, subtitle_index, first, Carried::default()).await;
    }

    /// [`Self::start_current`] with what the item before had on.
    pub(super) async fn start_after(&self, start_ticks: i64, audio_index: Option<i32>, subtitle_index: Option<i32>, first: bool, carried: Carried) {
        let current = self.inner.borrow().queue.current().cloned();
        let (Some(api), Some(qi)) = ((self.deps.api)(), current) else {
            // The player was left before this start began.
            let mut i = self.inner.borrow_mut();
            i.start.on = false;
            i.changing_stream = false;
            i.resetting = false;
            i.stream_change = None;
            drop(i);
            return self.arrived();
        };
        let (generation, intros) = {
            let mut i = self.inner.borrow_mut();
            let intros = i.intros.take();
            i.start.on = true;
            // (A player that was left while a report was under way is there again: a stop of this
            // one ends it like any other.)
            i.start.left = false;
            i.generation += 1;
            i.prefetch = None;
            i.prefetching = false;
            i.question = None;
            // Whatever starts takes the place of a video that failed.
            i.failure = None;
            (i.generation, intros)
        };
        let settings = (self.deps.settings)();
        let item = qi.item.clone();
        // Interceptors run before every new item, auto-advance included (PLAY-024).
        let intercept = self.inner.borrow_mut().intercept.take();
        if let Some(is_first) = intercept {
            let fullscreen = self.inner.borrow().play_options.fullscreen;
            let go_on = self.run_interceptors(&item, is_first, fullscreen).await;
            if self.inner.borrow().generation != generation {
                return;
            }
            if !go_on {
                self.cancel().await;
                return;
            }
        }
        let stream_change = self.inner.borrow_mut().stream_change.take();
        let reset = stream_change.as_ref().and_then(|c| c.reset);
        if reset.is_none() {
            // Another start replaces a reset that is still under way.
            let mut i = self.inner.borrow_mut();
            i.resetting = false;
            i.restart = None;
        }
        if stream_change.is_none() && item.media_type == Some(MediaType::Video) {
            self.emit(PlaybackEvent::Preparing(Box::new(item.clone())));
            self.arrived();
        }
        // Report the previous item stopped while switching (PLAY-026).
        if self.inner.borrow().now.is_some() {
            // (The report of a stop ends a transcode: a server that may only have one needs that
            // before the next.)
            let converted = {
                let mut i = self.inner.borrow_mut();
                i.changing_stream = true;
                i.now.as_ref().is_some_and(|n| n.stream.play_method == PlayMethod::Transcode)
            };
            let told = self.begin_stop(None, stream_change.is_none() || reset.is_some());
            if let Some(told) = told {
                if converted || stream_change.is_some() {
                    told.await;
                    if self.inner.borrow().generation != generation {
                        return;
                    }
                } else {
                    spawn_local(told);
                }
            }
        }
        let ends_player = item.media_type == Some(MediaType::Video) || stream_change.is_some();
        let mut media_source_id = self.inner.borrow().play_options.media_source_id.clone().filter(|_| first);
        // Keep the same version across next/previous (PLAY-048).
        let match_name = self.inner.borrow_mut().match_source_name.take();
        if media_source_id.is_none() && match_name.is_some() {
            let sources = match item.media_sources.clone() {
                Some(s) => s,
                None => {
                    let (api2, id, uid) = (api.clone(), item.id.clone().unwrap_or_default(), api.user_id());
                    bg(async move { api2.get_item(&id, &GetItemParams { user_id: uid }).await.ok() })
                        .await
                        .and_then(|i| i.media_sources)
                        .unwrap_or_default()
                }
            };
            media_source_id = matching_source_id(&sources, match_name.as_deref());
        }
        let live_stream_id = stream_change.as_ref().and_then(|c| c.live_stream_id.clone());
        let (picked_audio, picked_subtitle) = (audio_index, subtitle_index);
        {
            let mut i = self.inner.borrow_mut();
            let before = i.picked_before.take();
            if stream_change.is_none() {
                i.subtitle_picked = before.unwrap_or(picked_subtitle.is_some());
            }
        }
        let (mut audio_index, mut subtitle_index) = (audio_index, subtitle_index);
        // The tracks of a version, named by the item or by the choice of an added file.
        let mut by_version = false;
        let chooses = stream_change.is_none() && item.media_type == Some(MediaType::Video);
        let named = item.media_sources.iter().flatten().any(|s| s.media_streams.as_ref().is_some_and(|v| !v.is_empty()));
        if stream_change.is_none() {
            let (audio, subtitle) = (self.deps.choose)(&item, media_source_id.as_deref(), carried);
            use tracks_logic::Source::{Own, Show};
            by_version = picked_audio.is_none() && audio.from == Show || picked_subtitle.is_none() && matches!(subtitle.from, Own | Show);
            audio_index = audio_index.or(audio.index);
            subtitle_index = subtitle_index.or(subtitle.index);
        }
        let mut asked = FailedPlay { playlist_item_id: qi.playlist_item_id.clone(), at_ticks: start_ticks, audio: audio_index, subtitle: subtitle_index };
        let asked_source = media_source_id.clone();
        let mut neg = self.negotiate(&api, &item, start_ticks, audio_index, subtitle_index, media_source_id.clone(), live_stream_id.clone()).await;
        let intros = match intros {
            Some(asked) => asked.await.unwrap_or_default(),
            None => Vec::new(),
        };
        if self.inner.borrow().generation != generation {
            return Self::give_up_stream(&api, neg, live_stream_id); // superseded
        }
        if !intros.is_empty() {
            self.put_intros(intros);
            Box::pin(self.start_current(0, None, None, true)).await;
            return;
        }
        // Now the tracks are known. The choice was made without them, or for another version than
        // the server gave (an added file belongs to one): once more, for this one.
        let source = neg.as_ref().ok().filter(|_| chooses).map(|n| (n.now.source.clone(), n.now.audio_index, n.now.subtitle_index));
        if let Some((mut source, audio_now, subtitle_now)) = source.filter(|(s, ..)| !named || by_version && s.id.is_some() && s.id != media_source_id) {
            source.media_streams.iter_mut().for_each(|v| v.retain(|s| !s.index.is_some_and(is_own)));
            let version = source.id.clone();
            let known = BaseItemDto { media_sources: Some(vec![source]), ..item.clone() };
            let (audio, subtitle) = (self.deps.choose)(&known, version.as_deref(), carried);
            let (audio, subtitle) = (picked_audio.or(audio.index), picked_subtitle.or(subtitle.index));
            let other = |new: Option<i32>, asked: Option<i32>, now: Option<i32>| new != asked && (new.is_none() || new != now);
            if other(audio, audio_index, audio_now) || other(subtitle, subtitle_index, subtitle_now) {
                {
                    let mut i = self.inner.borrow_mut();
                    i.retry = i.used_retry;
                }
                (asked.audio, asked.subtitle) = (audio, subtitle);
                neg = self.negotiate(&api, &item, start_ticks, audio, subtitle, version, None).await;
                if self.inner.borrow().generation != generation {
                    return Self::give_up_stream(&api, neg, live_stream_id);
                }
            }
        }
        let mut neg = match neg {
            Ok(n) => n,
            Err(key) => {
                self.start_failed(&key, ends_player, asked, asked_source, stream_change);
                return;
            }
        };
        // An alternate version brings its own chapters and trickplay (PLAY-047).
        let source_id = neg.now.source.id.clone();
        if neg.now.has_alternate_versions && source_id.is_some() && source_id != item.id {
            let (api2, sid, uid) = (api.clone(), source_id.clone().unwrap_or_default(), api.user_id());
            if let Some(version) = bg(async move { api2.get_item(&sid, &GetItemParams { user_id: uid }).await.ok() }).await {
                neg.now.item.chapters = version.chapters;
                if let Some(t) = version.trickplay {
                    neg.now.item.trickplay.get_or_insert_with(Default::default).extend(t);
                }
            }
            if self.inner.borrow().generation != generation {
                return Self::give_up_stream(&api, Ok(neg), live_stream_id);
            }
        }
        let is_audio = neg.now.is_audio();
        // (A look at one line begins at that line, not at the keyframe before.)
        let group = self.inner.borrow().play_options.group;
        let exact = stream_change.is_some() || self.is_quiet() || group;
        neg.load.exact_start = exact;
        if let Some(r) = reset {
            neg.now.auto_bitrate = r.auto_bitrate;
        }
        if reset.is_some() || group {
            // Play or pause as mpv has it now: it may have been pressed during the reset. For a
            // group a new item waits until everybody has it.
            let paused = group && stream_change.is_none() || self.player.mpv().get_bool("pause").unwrap_or(false);
            neg.load.autoplay = !paused;
            neg.now.paused = paused;
        }
        self.inner.borrow_mut().last_load = Some((neg.url.clone(), neg.load.clone()));
        if let Err(e) = self.player.load(&neg.url, neg.load) {
            log::warn!("load: {e}");
            self.start_failed("PlaybackError.PLAYER_ERROR", ends_player, asked, asked_source, stream_change);
            return;
        }
        {
            let mut i = self.inner.borrow_mut();
            i.changing_stream = false;
            i.resetting = false;
            i.start.on = false;
            i.play_next_after_ended = true;
            i.throttle.reset();
            i.now = Some(neg.now);
            i.now_quiet = i.queue.is_quiet();
            i.video_check = VideoCheck::default();
            i.start_ticks = start_ticks;
            i.began = false;
            i.sought = None;
            i.last_start_stream_change = stream_change.is_some();
            let seekable = i.now.as_ref().is_some_and(|n| n.can_seek() && n.item.run_time_ticks.unwrap_or(0) > 0);
            i.exact_start = (seekable && start_ticks > 0 && exact).then_some(start_ticks);
            i.start_check = (seekable && start_ticks > 0 && stream_change.is_none()).then_some(StartCheck { target_ticks: start_ticks, reloaded: false });
        }
        // (A reset leaves the volume as it is.)
        if let Some(v) = settings.saved_volume.filter(|_| reset.is_none()) {
            self.player.set_volume(v * 100.0);
        }
        // Playback rate: the show's, the session's chosen rate, else the desktop default (PLAY-086).
        let session_rate = self.inner.borrow().session_rate;
        let rate = match reset {
            Some(r) => r.rate,
            None if is_audio || group => 1.0,
            None => (self.deps.show_speed)(&item).or(session_rate).unwrap_or(settings.default_speed),
        };
        if rate > 0.0 {
            self.player.set_speed(rate);
            // mpv only reports `speed` when it changes: the rate kept from the previous item
            // sends no event, so record it here (the menu check and "Ends at" read it).
            if let Some(n) = self.inner.borrow_mut().now.as_mut() {
                n.rate = rate;
            }
        }
        self.apply_normalization(&api, &item).await;
        self.apply_subtitle_style();
        self.emit(PlaybackEvent::Started);
        self.arrived();
        self.report_start().await;
        self.start_progress_timer();
        self.check_burn_in(&api, settings.always_burn_in, generation).await;
    }

    /// Nobody waits for this start any more. The server may have opened a live stream for it, which
    /// goes on until it is closed; `kept` is the one that was there before. (A conversion only
    /// begins when mpv asks for the file.)
    fn give_up_stream(api: &Client, neg: Result<Negotiated, String>, kept: Option<String>) {
        let Some(id) = neg.ok().and_then(|n| n.now.stream.live_stream_id).filter(|id| Some(id) != kept.as_ref()) else { return };
        let api = api.clone();
        tokio::spawn(async move {
            if let Err(e) = api.close_live_stream(&id).await {
                log::debug!("close live stream: {e}");
            }
        });
    }

    /// How the user wants subtitles to look (PREF-155/176/177), from mpv's own look on. The settings
    /// for subtitles, his `mpv.conf` and "Extra options" stand over that (PLY-486).
    pub fn apply_subtitle_style(&self) {
        let Some(ctx) = self.ctx() else { return };
        let appearance = ctx.session.settings.subtitle_appearance_settings(None);
        let render_pgs = ctx.app().get("subtitlerenderpgs", None).as_deref() == Some("true");
        let own = subtitle_style::mpv_options(&appearance, render_pgs);
        let reset = subtitle_style::subtitle_reset_options();
        // (Each once: a style that goes and comes back has every line drawn anew.)
        let kept = reset.into_iter().filter(|(k, _)| !own.iter().any(|(o, _)| o == k));
        let look: Vec<(&str, &str)> = kept.chain(own.iter().map(|(k, v)| (*k, v.as_str()))).collect();
        self.player.style_subtitles(&|sec, key| ctx.settings.get(sec, key), &look);
    }

    /// Interceptor rejection: tear down and fire `playbackcancelled` (PLAY-024).
    pub(super) async fn cancel(&self) {
        if self.inner.borrow().now.is_some() {
            self.inner.borrow_mut().play_next_after_ended = false;
            self.report_stopped(None).await;
            self.player.stop();
        }
        {
            let mut i = self.inner.borrow_mut();
            i.start.on = false;
            i.queue.clear();
        }
        self.emit(PlaybackEvent::Queue);
        self.arrived();
        self.emit(PlaybackEvent::Cancelled);
    }

    /// Album/track normalization gain through an mpv `volume` filter (PLAY-044).
    pub(super) async fn apply_normalization(&self, api: &Client, item: &BaseItemDto) {
        let _ = self.player.mpv().command(&["af", "remove", normalization::FILTER_LABEL]);
        self.inner.borrow_mut().gain_db = None;
        if item.media_type != Some(MediaType::Audio) {
            return;
        }
        let mode = self.ctx().map_or_else(|| "TrackGain".into(), |c| c.session.settings.select_audio_normalization());
        if mode == "Off" {
            return;
        }
        let track = item.normalization_gain.map(f64::from);
        let mut album = item.album_normalization_gain.map(f64::from);
        if album.is_none()
            && let Some(album_id) = item.album_id.clone()
        {
            let api = api.clone();
            let uid = api.user_id();
            album = bg(async move { api.get_item(&album_id, &GetItemParams { user_id: uid }).await.ok() })
                .await
                .and_then(|a| a.normalization_gain.map(f64::from));
        }
        let Some(db) = normalization::gain_db(&mode, track, album) else { return };
        match self.player.mpv().command(&["af", "add", &normalization::filter(db)]) {
            Ok(()) => self.inner.borrow_mut().gain_db = Some(db),
            Err(e) => log::warn!("normalization filter: {e}"),
        }
    }

    pub(super) fn fail(&self, key: &str) {
        log::warn!("playback failed: {key}");
        self.emit(PlaybackEvent::Error(key.to_string()));
    }

    /// A start failed after the item before it was reported stopped, so nothing plays: the error
    /// shows and mpv lets go of the old file. A video of the server waits to be tried again;
    /// another one (`ends_player`) ends like at a stop.
    pub(super) fn start_failed(&self, key: &str, ends_player: bool, asked: FailedPlay, source_id: Option<String>, change: Option<StreamChange>) {
        let again = {
            let mut i = self.inner.borrow_mut();
            i.changing_stream = false;
            i.resetting = false;
            i.start.on = false;
            let again = i.play_options.fullscreen
                && i.queue.current().is_some_and(|q| q.item.media_type == Some(MediaType::Video) && q.item.id.is_some());
            if again {
                let retry = i.used_retry;
                i.failure = Some(Failure { play: asked, source_id, max_bitrate: None, retry, convert: None, change, picked: i.subtitle_picked });
            }
            again
        };
        self.arrived();
        if again {
            log::warn!("playback failed: {key} (start)");
            self.player.stop();
            self.emit(PlaybackEvent::Failed { reason: key.to_owned(), cause: Cause::Unopened, convertible: false, server: true });
            return;
        }
        self.fail(key);
        self.player.stop();
        if ends_player {
            {
                let mut i = self.inner.borrow_mut();
                i.play_next_after_ended = false;
                i.queue.clear();
            }
            self.emit(PlaybackEvent::Queue);
            self.emit(PlaybackEvent::Stopped { next: false });
        }
    }
}
