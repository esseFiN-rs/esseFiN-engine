//! The manager against the pretend server and a real mpv without picture and sound.

mod again;
mod own;
mod show;

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

use fake_server::{Answer, Fake, Rule};
use jellyfin_api::models::{BaseItemDto, BaseItemKind, MediaStream, MediaType};
use media_rules::retry::Cause;
use media_rules::tracks::{OwnChoice, choose_audio, choose_subtitle};
use serde_json::json;

use super::*;
use crate::jellyfin::connection;
use crate::video::show_memory::Book;
use crate::video::show_memory::tests::{File, key_of};
use crate::video::stage::{core, pause};

fn tell(story: impl AsyncFnOnce(&Stage)) {
    crate::video::stage::tell(async || story(&Stage::new().await).await);
}

pub(super) struct Stage {
    pub fake: Fake,
    pub pm: Manager,
    pub events: Rc<RefCell<Vec<PlaybackEvent>>>,
    saved: Rc<RefCell<Vec<f64>>>,
    pub settings: Rc<RefCell<PlaySettings>>,
    pub own: Rc<RefCell<Own>>,
    /// What is remembered for the shows, on the disk.
    pub shows: Rc<RefCell<Book>>,
    shows_file: File,
}

/// The added files, by the number of the item.
#[derive(Default)]
pub(super) struct Own {
    pub streams: Vec<(u32, MediaStream)>,
    /// The item, a version for which it does not hold, what it remembers.
    pub choice: Option<(u32, Option<String>, OwnChoice)>,
}

pub(super) fn item(n: u32, secs: usize) -> BaseItemDto {
    BaseItemDto {
        id: Some(format!("{n:032x}")),
        name: Some(format!("Film {n}")),
        r#type: Some(BaseItemKind::Movie),
        media_type: Some(MediaType::Video),
        run_time_ticks: Some(secs as i64 * 10_000_000),
        ..Default::default()
    }
}

impl Stage {
    async fn new() -> Stage {
        let fake = fake_server::start(0).await;
        let device = jellyfin_api::DeviceInfo { client: "esseFiN".into(), device: "Test".into(), device_id: "essefin-stories".into(), version: "0".into() };
        let api = connection::client_for(&device, &format!("http://{}", fake.addr)).unwrap();
        api.set_token(Some(fake_server::TOKEN.into()));
        api.set_user_id(Some(fake_server::USER_ID.into()));
        let saved = Rc::new(RefCell::new(Vec::new()));
        let sv = saved.clone();
        let settings = PlaySettings { default_speed: 1.0, enable_next_episode_autoplay: true, ..Default::default() };
        let settings = Rc::new(RefCell::new(settings));
        let own: Rc<RefCell<Own>> = Rc::default();
        static STAGES: AtomicU32 = AtomicU32::new(0);
        let shows_file = File::new(&format!("stage-{}", STAGES.fetch_add(1, Ordering::Relaxed)));
        let shows = Rc::new(RefCell::new(Book::open(shows_file.0.clone())));
        let of_show = |b: &Rc<RefCell<Book>>, item: &BaseItemDto| item.series_id.as_ref().and_then(|_| b.borrow().show(&key_of(item)));
        let (b1, b2) = (shows.clone(), shows.clone());
        let (st, o1, o2) = (settings.clone(), own.clone(), own.clone());
        let is = |item: &BaseItemDto, n: u32| item.id == Some(format!("{n:032x}"));
        let deps = Deps {
            api: Box::new(move || Some(api.clone())),
            settings: Box::new(move || st.borrow().clone()),
            save_volume: Box::new(move |v| sv.borrow_mut().push(v)),
            own_streams: Box::new(move |item, source| {
                let own = o1.borrow().streams.iter().filter(|(n, _)| is(item, *n)).map(|(_, s)| s.clone()).collect::<Vec<_>>();
                source.media_streams.get_or_insert_default().extend(own);
            }),
            choose: Box::new(move |item, source, carried| {
                let choice = o2.borrow().choice.clone().filter(|(n, not, _)| is(item, *n) && (not.is_none() || not.as_deref() != source));
                let streams = item.media_sources.as_ref().and_then(|s| s.first()).and_then(|s| s.media_streams.clone()).unwrap_or_default();
                let (mut all, own) = (streams, choice.map_or(OwnChoice::None, |c| c.2));
                if !all.is_empty() {
                    all.extend(o2.borrow().streams.iter().filter(|(n, _)| is(item, *n)).map(|(_, s)| s.clone()));
                }
                let show = of_show(&b1, item).unwrap_or_default();
                (choose_audio(None, show.audio.as_ref(), carried.audio, &all), choose_subtitle(None, own, show.subtitle.as_ref(), carried.subtitle, &all))
            }),
            show_speed: Box::new(move |item| of_show(&b2, item)?.speed),
        };
        let pm = Manager::new(core(), deps);
        let events = Rc::new(RefCell::new(Vec::new()));
        let e = events.clone();
        pm.subscribe(move |ev| {
            if !matches!(ev, PlaybackEvent::TimeUpdate { .. } | PlaybackEvent::Buffered(_) | PlaybackEvent::State(_) | PlaybackEvent::Tracks | PlaybackEvent::Chapters) {
                println!("event {ev:?}");
                e.borrow_mut().push(ev.clone());
            }
        });
        Stage { fake, pm, events, saved, settings, own, shows, shows_file }
    }

    /// The app is started again.
    pub fn reopen_shows(&self) {
        *self.shows.borrow_mut() = Book::open(self.shows_file.0.clone());
    }

    /// The server plays item `n` from `url`.
    pub fn film(&self, n: u32, url: &str) {
        let source = json!({
            "Id": format!("{n:032x}"), "Protocol": "Http", "IsRemote": true, "Path": url, "Container": "y4m", "Name": "Film",
            "SupportsDirectPlay": true, "SupportsDirectStream": true, "SupportsTranscoding": true, "RunTimeTicks": 600_000_000,
            "DefaultAudioStreamIndex": 1, "DefaultSubtitleStreamIndex": -1,
            "MediaStreams": [
                { "Index": 0, "Type": "Video", "Codec": "rawvideo" },
                { "Index": 1, "Type": "Audio", "Codec": "aac", "IsDefault": true },
                { "Index": 2, "Type": "Audio", "Codec": "aac" },
                { "Index": 3, "Type": "Subtitle", "Codec": "srt" }
            ]
        });
        self.info(n, Answer::Json(json!({ "MediaSources": [source], "PlaySessionId": "s" })), None);
    }

    pub fn info(&self, n: u32, answer: Answer, times: Option<u32>) {
        self.fake.rule(Rule { path: format!("/Items/{n:032x}/PlaybackInfo"), answer, times, ..Default::default() });
    }

    pub async fn until(&self, what: &str, f: impl Fn(&Stage) -> bool) {
        let began = Instant::now();
        while !f(self) {
            assert!(began.elapsed() < Duration::from_secs(25), "{what} did not happen: {:?}", self.events.borrow());
            pause(20).await;
        }
    }

    pub fn position(&self) -> f64 {
        self.pm.now_playing().map_or(-1.0, |n| n.position)
    }

    pub fn count(&self, f: impl Fn(&PlaybackEvent) -> bool) -> usize {
        self.events.borrow().iter().filter(|e| f(e)).count()
    }

    fn failures(&self) -> Vec<(String, Cause, bool)> {
        self.events
            .borrow()
            .iter()
            .filter_map(|e| match e {
                PlaybackEvent::Failed { reason, cause, convertible, server: true } => Some((reason.clone(), *cause, *convertible)),
                _ => None,
            })
            .collect()
    }

    /// What the server was told about the playback, in order.
    fn told(&self) -> Vec<String> {
        let paths = self.fake.seen().into_iter().filter(|r| r.path.starts_with("/Sessions/Playing") || r.path.contains("ActiveEncodings") || r.path.contains("PlayedItems"));
        paths.map(|r| format!("{} {}", r.method, r.path.trim_start_matches("/Sessions/"))).collect()
    }

    pub fn stopped(&self) -> usize {
        self.count(|e| matches!(e, PlaybackEvent::Stopped { .. }))
    }

    /// (current, length)
    fn queue(&self) -> (Option<usize>, usize) {
        (self.pm.current_index(), self.pm.queue_items().len())
    }
}
