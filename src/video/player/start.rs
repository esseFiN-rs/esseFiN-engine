//! Ways to start that ask the server for something first: an item by its id, a mix, trailers.

use std::rc::Rc;

use jellyfin_api::generated::api::{GetInstantMixFromItemParams, GetItemParams, GetLocalTrailersParams};
use jellyfin_api::models::BaseItemDto;
use media_rules::problem::{LoadProblem, load_problem};

use super::desk::Desk;
use super::snapshot::{PlayerEvent, Wants};
use crate::video::manager::PlayOptions;
use crate::video::trailers;

/// A mix has at most so many songs.
const MIX: i32 = 200;

impl Desk {
    pub fn play(self: &Rc<Self>, items: Vec<BaseItemDto>, options: PlayOptions) {
        self.clicked(items.get(options.start_index).and_then(|i| i.id.as_deref()));
        let asked = self.ctx.playback.ask_to_play(options.fullscreen);
        self.play_asked(asked, items, options);
    }

    /// [`Self::play`] for a wish with the number `asked`. In a group it is for everybody.
    fn play_asked(self: &Rc<Self>, asked: u64, items: Vec<BaseItemDto>, options: PlayOptions) {
        self.end_skips();
        if self.in_group() {
            self.group_starts(asked, items, options);
        } else {
            self.ctx.playback.play_asked(asked, items, options);
        }
    }

    pub fn queue(&self, items: Vec<BaseItemDto>, next: bool) {
        if self.only_alone() {
            return;
        }
        self.clicked(items.first().and_then(|i| i.id.as_deref()));
        self.ctx.playback.queue(items, next);
    }

    /// Plays what the server answers about item `id`, unless something else is asked for before that.
    /// Without anything to play the user hears `failed`, or that the item is gone.
    fn play_answer(
        self: &Rc<Self>,
        id: &str,
        failed: &'static str,
        options: PlayOptions,
        answer: impl Future<Output = jellyfin_api::Result<Vec<BaseItemDto>>> + Send + 'static,
    ) {
        self.clicked(Some(id));
        let (d, asked) = (self.clone(), self.ctx.playback.ask_to_play(options.fullscreen));
        self.looked_up_in_group(asked);
        tokio::task::spawn_local(async move {
            let answer = tokio::spawn(answer).await;
            let pb = &d.ctx.playback;
            if !pb.is_last(asked) {
                return;
            }
            let Ok(answer) = answer else { return pb.nothing_comes() };
            let gone = match answer {
                Ok(items) if !items.is_empty() => return d.play_asked(asked, items, options),
                Ok(_) => false,
                Err(e) => {
                    log::warn!("{failed}: {e}");
                    load_problem(&e) == LoadProblem::Gone
                }
            };
            pb.nothing_comes();
            d.tell(PlayerEvent::Failed(d.tr(if gone { "ItemGone" } else { failed })));
        });
    }

    pub fn play_id(self: &Rc<Self>, id: String, options: PlayOptions) {
        let api = self.ctx.session.client.clone();
        self.play_answer(&id.clone(), "PlaybackErrorNoCompatibleStream", options, async move {
            Ok(vec![api.get_item(&id, &GetItemParams { user_id: api.user_id() }).await?])
        });
    }

    /// Music that goes with an item.
    pub fn play_mix(self: &Rc<Self>, id: String) {
        if self.only_alone() {
            return;
        }
        let api = self.ctx.session.client.clone();
        self.play_answer(&id.clone(), "MixFailed", PlayOptions { fullscreen: true, ..Default::default() }, async move {
            let params = GetInstantMixFromItemParams { user_id: api.user_id(), limit: Some(MIX), ..Default::default() };
            Ok(api.get_instant_mix_from_item(&id, &params).await?.items.unwrap_or_default())
        });
    }

    /// The trailers of the server, else those of the web: YouTube's play here when yt-dlp is there,
    /// others are for the browser.
    pub fn play_trailers(self: &Rc<Self>, item: &BaseItemDto) {
        if self.only_alone() {
            return;
        }
        let options = PlayOptions { fullscreen: true, ..Default::default() };
        if item.local_trailer_count.unwrap_or(0) > 0 {
            let (api, id) = (self.ctx.session.client.clone(), item.id.clone().unwrap_or_default());
            return self.play_answer(&id.clone(), "TrailerFailed", options, async move { api.get_local_trailers(&id, &GetLocalTrailersParams { user_id: api.user_id() }).await });
        }
        let web = item.remote_trailers.as_deref().unwrap_or_default();
        let here: Vec<_> = web
            .iter()
            .filter(|t| t.url.as_deref().is_some_and(trailers::can_play_url))
            .filter_map(|t| trailers::url_item(t, item.name.as_deref()))
            .collect();
        if !here.is_empty() {
            self.play(here, options);
        } else if let Some(url) = web.iter().find_map(|t| t.url.clone()) {
            self.tell(PlayerEvent::Wants(Wants::Browser(url)));
        }
    }
}
