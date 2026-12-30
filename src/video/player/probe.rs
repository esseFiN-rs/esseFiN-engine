//! What a page of statistics asks: any property of mpv by its name, once or for as long as somebody
//! looks, lines of mpv's log, and what the player knows of the play itself.
//!
//! mpv answers when it can. Nobody waits for it on the player's thread or on the interface's.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, VecDeque};
use std::rc::Rc;
use std::time::Instant;

use jellyfin_api::generated::api::GetSessionsParams;
use jellyfin_api::models::SessionInfoDto;
use mpv::{Event, Mpv, Node};
use tokio::sync::{broadcast, oneshot, watch};

use super::desk::Desk;
use super::info::{SniffState, sniff_into};
use crate::settings::Shared;
use crate::video::core::{Core, LogLine, without_tokens};
use crate::video::device_profile::ProfileSettings;
use crate::video::manager::NowPlaying;
use crate::video::stream::Endpoint;
use crate::video::{bitrate, play_settings};

/// Ids from here on are the probe's; those of the core are small.
const FIRST_ID: u64 = 1 << 32;

pub struct Probe {
    mpv: Mpv,
    next: Cell<u64>,
    asked: RefCell<HashMap<u64, oneshot::Sender<Node>>>,
    looked_at: RefCell<HashMap<String, (u64, watch::Sender<Node>)>>,
}

impl Probe {
    pub fn new(core: &Core) -> Rc<Self> {
        Rc::new(Self { mpv: core.mpv().clone(), next: Cell::new(FIRST_ID), asked: Default::default(), looked_at: Default::default() })
    }

    fn id(&self) -> u64 {
        self.next.replace(self.next.get() + 1)
    }

    /// True: the event is an answer to a question of here. (The ids of the panel are above all of
    /// these: it is asked first.)
    pub fn takes(&self, ev: &Event) -> bool {
        match ev {
            Event::GetPropertyReply { reply, error, value, .. } if *reply >= FIRST_ID => {
                if let Some(who) = self.asked.borrow_mut().remove(reply) {
                    let _ = who.send(if *error < 0 { Node::None } else { value.clone() });
                }
                true
            }
            Event::PropertyChange { reply, name, value } if *reply >= FIRST_ID => {
                let mut all = self.looked_at.borrow_mut();
                if let Some((id, tell)) = all.get(name).filter(|(id, _)| id == reply) {
                    // Nobody looks any more.
                    if tell.receiver_count() == 0 {
                        let _ = self.mpv.unobserve_property(*id);
                        all.remove(name);
                    } else {
                        tell.send_replace(value.clone());
                    }
                }
                true
            }
            _ => false,
        }
    }

    /// `Node::None`: there is no such property, or it has no value now.
    pub fn ask(&self, name: &str, answer: oneshot::Sender<Node>) {
        let id = self.id();
        if self.mpv.get_property_async(id, name).is_ok() {
            self.asked.borrow_mut().insert(id, answer);
        }
    }

    pub fn observe(&self, name: &str) -> watch::Receiver<Node> {
        let mut all = self.looked_at.borrow_mut();
        // (Those that are not looked at any more, and do not change.)
        all.retain(|_, (id, tell)| {
            let used = tell.receiver_count() > 0;
            if !used {
                let _ = self.mpv.unobserve_property(*id);
            }
            used
        });
        if let Some((_, tell)) = all.get(name) {
            return tell.subscribe();
        }
        let (id, (tell, seen)) = (self.id(), watch::channel(Node::None));
        if let Err(e) = self.mpv.observe_property(id, name) {
            log::debug!("observe {name}: {e}");
        }
        all.insert(name.to_owned(), (id, tell));
        seen
    }
}

/// Lines of mpv's log: those to come, and the last ones. What mpv says of the output and the
/// decoder it says once, when they start: such lines are kept apart, or the rest would push them out.
pub struct Log {
    lines: broadcast::Sender<LogLine>,
    kept: Shared<(VecDeque<LogLine>, VecDeque<LogLine>)>,
    /// What those of the output said, for the playback info.
    output: Shared<SniffState>,
}

/// So many of each kind are kept.
const KEPT: usize = 200;

impl Default for Log {
    fn default() -> Self {
        Self { lines: broadcast::channel(512).0, kept: Default::default(), output: Default::default() }
    }
}

impl Log {
    /// On the thread that waits for mpv.
    pub fn hear(&self, line: &LogLine) {
        sniff_into(&mut self.output.lock(), &line.prefix, &line.text);
        let of_output = line.prefix.starts_with("vo/") || matches!(line.prefix.as_str(), "libmpv_render" | "vd");
        {
            let mut kept = self.kept.lock();
            let list = if of_output { &mut kept.0 } else { &mut kept.1 };
            if list.len() == KEPT {
                list.pop_front();
            }
            list.push_back(line.clone());
        }
        let _ = self.lines.send(line.clone());
    }

    pub fn of_output<R>(&self, look: impl FnOnce(&SniffState) -> R) -> R {
        look(&self.output.lock())
    }

    pub fn listen(&self) -> broadcast::Receiver<LogLine> {
        self.lines.subscribe()
    }

    /// First those of the output and the decoder.
    pub fn so_far(&self) -> Vec<LogLine> {
        let kept = self.kept.lock();
        kept.0.iter().chain(&kept.1).cloned().collect()
    }
}

/// What the player knows of itself and of the play. There are no tokens in any address.
#[derive(Clone, Debug, Default)]
pub struct Facts {
    /// With the version, the stream, its method and address, the indexes and the bitrates.
    pub now: Option<NowPlaying>,
    /// Where the server is, as it was told for this play.
    pub endpoint: Option<Endpoint>,
    pub server: String,
    pub server_name: String,
    pub server_version: Option<String>,
    /// What the server is told this program can play.
    pub profile: ProfileSettings,
    /// The highest bitrate by the settings; none: as measured.
    pub quality_cap: Option<i64>,
    /// The last measurement in bits a second, and when it was made.
    pub measured: Option<(f64, Instant)>,
    /// The loudness is changed by so many dB.
    pub normalization_db: Option<f64>,
    /// In milliseconds: by the settings (with the rate of the screen), and by hand.
    pub audio_delay_ms: (f64, f64),
    /// Options of the user's own `mpv.conf`.
    pub user_options: usize,
    /// "2.5": the version of mpv's interface.
    pub mpv_api: Option<String>,
}

fn without_token(mut now: NowPlaying) -> NowPlaying {
    now.stream.url = without_tokens(&now.stream.url);
    let clean = |s: &mut jellyfin_api::models::MediaSourceInfo| {
        let streams = s.media_streams.iter_mut().flatten().map(|m| &mut m.delivery_url);
        for url in streams.chain([&mut s.transcoding_url, &mut s.path]).flatten() {
            *url = without_tokens(url);
        }
        // (Headers of a live stream can carry a password.)
        s.required_http_headers = None;
    };
    clean(&mut now.source);
    now.item.media_sources.iter_mut().flatten().for_each(clean);
    now
}

impl Desk {
    pub fn facts(&self) -> Facts {
        let (ctx, pb) = (&self.ctx, &self.ctx.playback);
        let session = &ctx.session;
        let settings = play_settings::read(ctx);
        let endpoint = pb.known_endpoint();
        let near = endpoint.is_some_and(|e| e.is_in_network);
        let now = self.now();
        Facts {
            endpoint,
            server: session.client.base_url().map(|u| u.to_string()).unwrap_or_default(),
            server_name: session.server.name.clone(),
            server_version: session.public_info.as_ref().and_then(|i| i.version.clone()),
            profile: settings.profile,
            quality_cap: Some(ctx.app().max_streaming_bitrate(near, "Video")).filter(|b| *b > 0),
            measured: bitrate::last_measurement(),
            normalization_db: pb.gain_db(),
            audio_delay_ms: (ctx.core.fixed_audio_delay_ms(), ctx.core.user_audio_delay_ms()),
            user_options: self.own.option_count(),
            mpv_api: Mpv::client_api_version().ok().map(|(a, b)| format!("{a}.{b}")),
            now: now.map(without_token),
        }
    }

    /// What the server says of this play: how and why it converts, how fast.
    pub fn session_info(&self, answer: oneshot::Sender<Result<Option<SessionInfoDto>, String>>) {
        let api = self.ctx.session.client.clone();
        tokio::spawn(async move {
            let params = GetSessionsParams { device_id: Some(api.device().device_id), ..Default::default() };
            let got = api.get_sessions(&params).await;
            let _ = answer.send(got.map(|list| list.into_iter().next()).map_err(|e| e.to_string()));
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::video::core::LoadOptions;
    use crate::video::stage::{core, tell, until};
    use fake_server::film::Film;

    #[test]
    fn mpv_answers_by_name_once_and_while_somebody_looks() {
        tell(async || {
            let core = core();
            let probe = Probe::new(&core);
            let first = probe.clone();
            core.set_first(move |ev| first.takes(ev));
            let ask = |name: &str| {
                let (send, answer) = oneshot::channel();
                probe.ask(name, send);
                answer
            };
            assert!(ask("mpv-version").await.unwrap().as_str().is_some_and(|v| v.starts_with("mpv")));
            assert_eq!(ask("no-such-property").await.unwrap(), Node::None);

            let (time, idle) = (probe.observe("time-pos"), probe.observe("idle-active"));
            until("a first value", || *idle.borrow() == Node::Flag(true)).await;
            let film = Film::new(2);
            core.load(&film.url, LoadOptions { autoplay: true, ..Default::default() }).unwrap();
            until("a time", || time.borrow().as_f64().is_some_and(|t| t > 0.1)).await;
            assert_eq!(*idle.borrow(), Node::Flag(false));
            // Two who look at the same are one question to mpv.
            let second = probe.observe("time-pos");
            assert_eq!((probe.looked_at.borrow().len(), second.borrow().is_none()), (2, false));
            // It ends with the last one.
            drop((time, second));
            until("the end of it", || !probe.looked_at.borrow().contains_key("time-pos")).await;
        });
    }

    #[test]
    fn what_mpv_says_once_is_not_pushed_out() {
        let log = Log::default();
        let line = |prefix: &str, text: &str| LogLine { prefix: prefix.into(), level: "v".into(), text: text.into() };
        let mut heard = log.listen();
        log.hear(&line("vo/libmpv", "the output"));
        (0..500).for_each(|i| log.hear(&line("cplayer", &i.to_string())));
        assert_eq!(heard.blocking_recv().unwrap().text, "the output");
        let kept = log.so_far();
        assert_eq!((kept.len(), kept[0].text.as_str(), kept.last().unwrap().text.as_str()), (KEPT + 1, "the output", "499"));
    }
}
