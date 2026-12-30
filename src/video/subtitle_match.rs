//! What the match of subtitles needs to know and decides. It compares the lines with another track
//! or with what is heard in the video: one shift becomes the offset; another speed or cuts become
//! a copy of the file with other times. How it runs beside the video is in `player::matching`.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use jellyfin_api::Client;
use jellyfin_api::generated::api::GetSubtitleParams;
use jellyfin_api::models::{MediaSourceInfo, MediaStream, MediaStreamType, SubtitleDeliveryMethod};
use subtitle_files::align::{Fit, Outcome, Span};
use subtitle_files::names::Kind;
use subtitle_files::open::to_utf8;

use super::listen::Progress;
use super::own_subtitles as own;

/// A match that runs by itself takes the text out of a video up to this size: the server reads
/// all of it for that.
pub const SMALL: i64 = 4 << 30;
/// Seconds that the player must have in store before anything is read beside it.
const IN_STORE: f64 = 20.0;
/// Or so long without a stop.
const CALM: Duration = Duration::from_secs(60);
/// Nobody hears this.
pub const NOTICED: f64 = 0.12;

/// What the lines are compared with.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Against {
    /// A text track inside the video, or its sound when there is none.
    Best,
    Audio,
    /// Another subtitle track, by its index.
    Track(i32),
}

/// Why there is no answer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Why {
    /// By the user, another track, or the end of the video.
    Stopped,
    NoAudio,
    Unclear,
}

pub struct Running {
    pub index: i32,
    /// The track is on. (An added one may wait for the stream to start again.)
    pub on: bool,
    pub percent: Option<u32>,
    pub progress: Option<Arc<Progress>>,
    /// When the player ran dry last, or the match began.
    pub calm_since: Instant,
    pub stops: u32,
}

#[derive(Default)]
struct Match {
    run: u64,
    running: Option<Running>,
    /// Added files of this item whose match had no answer: a text key that says why.
    unchecked: HashMap<i32, &'static str>,
    /// How the last match ended: the track and a text.
    said: Option<(i32, String)>,
    /// The files that a start compared already (item, version, track). One without an answer is
    /// not compared again at every start.
    compared: HashSet<(String, String, i32)>,
}

/// The match of what plays. At most one runs.
#[derive(Default)]
pub struct State(RefCell<Match>);

impl State {
    fn with<R>(&self, f: impl FnOnce(&mut Match) -> R) -> R {
        f(&mut self.0.borrow_mut())
    }

    /// Another one begins, in place of the one that runs. Its number.
    pub fn begin(&self, index: i32, on: bool) -> u64 {
        self.end();
        self.with(|m| {
            m.unchecked.remove(&index);
            m.said = None;
            m.running = Some(Running { index, on, percent: None, progress: None, calm_since: Instant::now(), stops: 0 });
            m.run
        })
    }

    /// Ends the match; nothing is moved. False: none ran.
    pub fn end(&self) -> bool {
        let running = self.with(|m| {
            m.run += 1;
            m.running.take()
        });
        if let Some(p) = running.as_ref().and_then(|r| r.progress.as_ref()) {
            p.stop.store(true, Ordering::Relaxed);
        }
        running.is_some()
    }

    pub fn runs(&self, run: u64) -> bool {
        self.with(|m| m.run == run && m.running.is_some())
    }

    /// The one that runs, if there is one.
    pub fn running<R>(&self, f: impl FnOnce(&mut Running) -> R) -> Option<R> {
        self.with(|m| m.running.as_mut().map(f))
    }

    /// The track whose match runs.
    pub fn checking(&self) -> Option<i32> {
        self.running(|r| r.index)
    }

    /// The match of this added file had no answer: a text key that says why.
    pub fn unchecked(&self, index: i32) -> Option<&'static str> {
        self.with(|m| m.unchecked.get(&index).copied())
    }

    pub fn set_unchecked(&self, index: i32, why: &'static str) {
        self.with(|m| m.unchecked.insert(index, why));
    }

    /// How the last match of this track ended.
    pub fn said(&self, index: i32) -> Option<String> {
        self.with(|m| m.said.as_ref().filter(|s| s.0 == index).map(|s| s.1.clone()))
    }

    pub fn say(&self, said: Option<(i32, String)>) {
        self.with(|m| m.said = said);
    }

    /// True for the first time.
    pub fn compare_once(&self, item: String, version: String, index: i32) -> bool {
        self.with(|m| m.compared.insert((item, version, index)))
    }

    pub fn new_item(&self) {
        self.end();
        self.with(|m| {
            m.unchecked.clear();
            m.said = None;
        });
    }

    /// The user moved the subtitles himself.
    pub fn by_hand(&self) {
        self.end();
        self.say(None);
    }

    /// This track is on now. The match of another one ends.
    pub fn track_is(&self, index: i32) {
        let left = self.running(|r| {
            let left = r.on && r.index != index;
            r.on |= r.index == index;
            left
        });
        if left == Some(true) {
            self.end();
        }
    }
}

/// How clear the answer must be: pieces that agree, and the quality of `by_all`.
pub fn limits(by_hand: bool) -> (usize, f64) {
    if by_hand { (5, 0.55) } else { (6, 0.65) }
}

/// Whether something may be read beside the video that plays. `store`: seconds it has read ahead;
/// `full`: it reads no further.
pub fn is_calm(dry: bool, local: bool, store: Option<f64>, full: bool, calm_for: Duration) -> bool {
    !dry && (local || full || store.is_some_and(|s| s >= IN_STORE) || calm_for >= CALM)
}

// --------------------------------------------------------------------------------- The tracks

/// What the server gives as text.
const TEXT_CODECS: [&str; 8] = ["subrip", "srt", "webvtt", "vtt", "mov_text", "text", "ass", "ssa"];
/// Words that mark a track as something other than the whole dialogue.
const PARTIAL: [&str; 7] = ["sign", "signs", "song", "songs", "commentary", "commentaries", "forced"];

pub fn is_text(s: &MediaStream) -> bool {
    TEXT_CODECS.contains(&s.codec.as_deref().unwrap_or_default().to_ascii_lowercase().as_str())
}

/// Text of the whole dialogue: not forced, and by its name not only signs, songs or a commentary.
fn is_dialogue(s: &MediaStream) -> bool {
    let title = s.title.as_deref().unwrap_or_default().to_lowercase();
    is_text(s) && s.is_forced != Some(true) && !title.split(|c: char| !c.is_alphanumeric()).any(|w| PARTIAL.contains(&w))
}

pub fn stream_of(source: &MediaSourceInfo, index: i32) -> Option<&MediaStream> {
    source.media_streams.iter().flatten().find(|s| s.index == Some(index) && s.r#type == Some(MediaStreamType::Subtitle))
}

/// The track to compare with. `by_hand`: one beside the video too, that can be off itself.
pub fn reference(streams: &[MediaStream], current: i32, by_hand: bool) -> Option<i32> {
    let inside = |s: &MediaStream| s.is_external != Some(true);
    streams
        .iter()
        .filter(|s| s.r#type == Some(MediaStreamType::Subtitle) && is_dialogue(s) && (by_hand || inside(s)))
        .filter_map(|s| s.index.map(|i| (i, s)))
        .filter(|(i, _)| *i != current && !own::is_own(*i))
        .min_by_key(|(i, s)| (!inside(s), s.is_default != Some(true), *i))
        .map(|(i, _)| i)
}

/// Lines of a track with an offset, where the video has them.
pub fn moved(lines: &mut [Span], secs: f64) {
    for l in lines {
        l.start += secs;
        l.end += secs;
    }
}

/// The file of this computer that plays. (mpv plays other addresses than those of the web too.)
pub fn file_of(url: &str) -> Option<PathBuf> {
    let path = PathBuf::from(url);
    (!url.contains("://") && path.is_file()).then_some(path)
}

/// The whole text of a subtitle track of an item and what kind it is now: the server turns every
/// other text into SubRip. An added file as it came, without the correction of its times.
pub async fn text_of(client: Client, item: String, version: String, s: MediaStream) -> Result<(Kind, String), String> {
    if !is_text(&s) {
        return Err(format!("no text: {:?}", s.codec));
    }
    let (kind, format) = match s.codec.as_deref().unwrap_or_default().to_ascii_lowercase().as_str() {
        "ass" | "ssa" => (Kind::Ass, "ass"),
        "webvtt" | "vtt" => (Kind::Vtt, "vtt"),
        _ => (Kind::Srt, "srt"),
    };
    let file = async |path: &str| tokio::fs::read(path).await.map(|data| to_utf8(&data, true)).map_err(|e| e.to_string());
    if let (Some(path), true) = (s.path.as_deref(), s.index.is_some_and(own::is_own)) {
        return Ok((kind, file(path).await?));
    }
    let text = match (s.index, s.delivery_url.as_deref().filter(|u| !u.is_empty())) {
        (Some(index), _) if s.delivery_method != Some(SubtitleDeliveryMethod::External) => {
            let got = client.get_subtitle(&item, &version, &index, format, &GetSubtitleParams::default()).await;
            got.map(|b| String::from_utf8_lossy(&b).into_owned()).map_err(|e| e.to_string())
        }
        (_, Some(url)) if url.contains("://") => get(&client, url).await.map_err(|e| e.to_string()),
        (_, Some(path)) => file(path).await,
        _ => Err("nowhere to be had".into()),
    };
    Ok((kind, text?))
}

/// The sign-in goes along to the server only.
async fn get(client: &Client, url: &str) -> anyhow::Result<String> {
    let origin = |u: url::Url| u.origin();
    let ours = client.base_url().map(origin).is_some_and(|o| url::Url::parse(url).map(origin) == Ok(o));
    let request = client.http().get(url);
    let request = if ours { request.header("Authorization", client.auth_header()) } else { request };
    Ok(request.send().await?.error_for_status()?.text().await?)
}

// ------------------------------------------------------------------------------ What follows

#[derive(Clone, Debug, PartialEq)]
pub enum Act {
    Nothing,
    /// A text key.
    Say(&'static str),
    Move { to: f64, by: f64 },
    Rewrite(Fit),
}

/// `now`: the offset in effect; `fitted`: with a corrected copy of the file.
pub fn act(answer: Result<&Outcome, Why>, now: f64, fitted: bool, by_hand: bool) -> Act {
    let say = |key| if by_hand { Act::Say(key) } else { Act::Nothing };
    let to = match answer {
        Ok(Outcome::InTime) => 0.0,
        Ok(Outcome::Fit(f)) => match f.single() {
            Some(to) => to,
            None => return Act::Rewrite(f.clone()),
        },
        Ok(Outcome::Unsure | Outcome::ListenToAll) | Err(Why::Unclear) => return say("SubUnsure"),
        Err(Why::NoAudio) => return say("SubNoAudio"),
        Err(Why::Stopped) => return Act::Nothing,
    };
    let by = if fitted { to } else { to - now };
    if !fitted && by.abs() < NOTICED { say("SubInTime") } else { Act::Move { to, by } }
}

/// Seconds as the message has them: "2.4".
pub fn amount(secs: f64) -> String {
    format!("{:.2}", secs.abs()).trim_end_matches('0').trim_end_matches('.').to_owned()
}

#[cfg(test)]
mod tests {
    use subtitle_files::align::{by_all, from_lines};

    use super::*;

    #[test]
    fn what_follows_from_an_answer() {
        let one = |s| Outcome::Fit(Fit { ratio: 1.0, parts: vec![(0.0, s)] });
        let is = |o: &Outcome, now, fitted, by_hand| act(Ok(o), now, fitted, by_hand);
        assert_eq!(is(&one(2.4), 0.0, false, false), Act::Move { to: 2.4, by: 2.4 });
        // The user moved it by 2 s before: the whole offset is found, the message has the rest.
        assert!(matches!(is(&one(2.4), 2.0, false, true), Act::Move { to: 2.4, by } if (by - 0.4).abs() < 1e-9));
        assert_eq!(is(&one(2.4), 2.35, false, true), Act::Say("SubInTime"));
        assert_eq!(is(&Outcome::InTime, 0.0, false, false), Act::Nothing, "by itself it says nothing");
        assert_eq!(is(&Outcome::InTime, -3.0, false, true), Act::Move { to: 0.0, by: 3.0 });
        assert_eq!(is(&one(2.4), 0.0, true, true), Act::Move { to: 2.4, by: 2.4 }, "instead of the corrected copy");
        let cut = Fit { ratio: 1.0, parts: vec![(0.0, 0.0), (300.0, -12.0)] };
        assert_eq!(is(&Outcome::Fit(cut.clone()), 1.0, false, false), Act::Rewrite(cut));
        for (answer, key) in [(Ok(&Outcome::Unsure), "SubUnsure"), (Err(Why::Unclear), "SubUnsure"), (Err(Why::NoAudio), "SubNoAudio")] {
            assert_eq!(act(answer, 0.0, false, true), Act::Say(key));
            assert_eq!(act(answer, 0.0, false, false), Act::Nothing);
        }
        assert_eq!(act(Err(Why::Stopped), 0.0, false, true), Act::Nothing);
        assert_eq!([2.4, -0.15, 12.0].map(amount), ["2.4", "0.15", "12"]);
    }

    #[test]
    fn only_a_file_of_this_computer_is_read_here() {
        let here = std::env::current_exe().unwrap();
        assert_eq!(file_of(&here.to_string_lossy()), Some(here));
        for other in ["http://host/Videos/1/stream", "av://lavfi:testsrc2", "C:/not there.mkv", ""] {
            assert_eq!(file_of(other), None, "{other}");
        }
    }

    #[test]
    fn by_itself_it_is_stricter() {
        assert_eq!((limits(true), limits(false)), ((5, 0.55), (6, 0.65)));
    }

    #[test]
    fn the_track_to_compare_with() {
        let sub = |index: i32, codec: &str, title: &str, external: bool| MediaStream {
            index: Some(index),
            r#type: Some(MediaStreamType::Subtitle),
            codec: Some(codec.into()),
            title: Some(title.into()),
            is_external: Some(external),
            ..Default::default()
        };
        let own = own::BASE + 1;
        let all = vec![
            sub(0, "subrip", "", true),
            sub(3, "ass", "Signs & Songs", false),
            sub(4, "PGSSUB", "", false),
            MediaStream { is_forced: Some(true), ..sub(5, "ass", "", false) },
            sub(6, "ass", "Full", false),
            MediaStream { is_default: Some(true), ..sub(7, "subrip", "", false) },
            sub(own, "subrip", "", true),
            sub(own + 1, "subrip", "", true),
        ];
        assert_eq!(reference(&all, own, false), Some(7));
        assert_eq!(reference(&all, 7, false), Some(6));
        assert_eq!(reference(&all[..4], own, false), None, "the one beside the video can be off too");
        assert_eq!(reference(&all[..4], own, true), Some(0));
        assert_eq!(reference(&all[6..], own, true), None, "another added file is no measure");
    }

    #[test]
    fn when_something_may_be_read_beside_the_video() {
        let s = Duration::from_secs;
        assert!(is_calm(false, false, Some(21.0), false, s(0)));
        assert!(!is_calm(false, false, Some(8.0), false, s(59)));
        assert!(is_calm(false, false, Some(8.0), false, s(60)), "it never reads further ahead");
        assert!(is_calm(false, false, Some(3.0), true, s(0)), "the end is read");
        assert!(is_calm(false, true, None, false, s(0)), "a file of this computer");
        assert!(!is_calm(true, true, Some(30.0), true, s(90)));
    }

    /// "Match to English" while the English track is moved by 2 s.
    #[test]
    fn another_track_counts_as_it_is_seen() {
        let mut there: Vec<Span> = (0..40).map(|i| i as f64 * 7.3).map(|s| Span { start: s, end: s + 2.0 }).collect();
        let lines = there.clone();
        moved(&mut there, 2.0);
        let Outcome::Fit(f) = by_all(&lines, &from_lines(&there), limits(true).1) else { panic!("no answer") };
        assert!((f.single().unwrap() - 2.0).abs() < 0.15, "{f:?}");
        moved(&mut there, -2.0);
        assert_eq!(by_all(&lines, &from_lines(&there), limits(true).1), Outcome::InTime);
    }

    #[test]
    fn the_match_ends_with_its_track() {
        let s = State::default();
        let run = s.begin(5, false);
        s.track_is(3);
        assert!(s.runs(run), "the track was not on yet");
        s.track_is(5);
        assert!(s.runs(run) && s.checking() == Some(5));
        let progress = Arc::new(Progress::default());
        s.running(|r| r.progress = Some(progress.clone()));
        s.track_is(3);
        assert!(!s.runs(run) && s.checking().is_none() && progress.stop.load(Ordering::Relaxed));
        s.say(Some((3, "x".into())));
        assert_eq!((s.said(3).as_deref(), s.said(5)), (Some("x"), None));
        let run = s.begin(3, true);
        assert_eq!(s.said(3), None);
        s.set_unchecked(4, "SubNoMatch");
        s.new_item();
        assert!(!s.runs(run) && s.unchecked(4).is_none());
        assert!(s.compare_once("a".into(), "v".into(), 5) && !s.compare_once("a".into(), "v".into(), 5));
    }

    #[test]
    fn the_sign_in_goes_to_the_server_only() {
        crate::runtime::handle().block_on(async {
            let (ours, other) = (fake_server::start(0).await, fake_server::start(0).await);
            let device = jellyfin_api::DeviceInfo { client: "t".into(), device: "t".into(), device_id: "t".into(), version: "0".into() };
            let client = crate::jellyfin::connection::client_for(&device, &format!("http://{}", ours.addr)).unwrap();
            client.set_token(Some(fake_server::TOKEN.into()));
            for fake in [&ours, &other] {
                let _ = get(&client, &format!("http://{}/a.srt", fake.addr)).await;
            }
            let sent = |f: &fake_server::Fake| f.seen().iter().map(|r| r.auth.is_some()).collect::<Vec<_>>();
            assert_eq!((sent(&ours), sent(&other)), (vec![true], vec![false]));
        });
    }
}
