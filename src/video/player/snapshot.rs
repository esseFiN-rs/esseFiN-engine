//! What an interface has to draw of the player, and what it is told once.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use japanese::shown::Readings;
use jellyfin_api::Client;
use jellyfin_api::generated::api::GetTrickplayTileImageParams;
use jellyfin_api::models::{BaseItemDto, PlayMethod, TrickplayInfoDto};

use super::menus::{DELAY, EARLIER, LATER};
use super::rules;
use crate::jellyfin::route::Route;
use crate::text::format;
use crate::video::queue::{QueueItem, RepeatMode, ShuffleMode};
use crate::video::trickplay;

/// How wide the picture of a chapter is asked for.
pub(super) const CHAPTER_WIDTH: u32 = 400;

/// Everything but the position, which has a channel of its own ([`Position`]).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PlayerState {
    /// Why nothing can be played at all: mpv is not there.
    pub missing: Option<String>,
    /// The video player belongs on the screen: from the click on, until its videos are over.
    pub open: bool,
    /// Something was asked for and has not come for a moment: the id of what was clicked (empty when
    /// it has none), for a sign on it. It goes when the player opens, or when nothing comes.
    pub loading: Option<String>,
    /// What plays, or is on its way.
    pub playing: Option<Arc<Playing>>,
    /// The picture is covered until its first frame is there.
    pub cover: Option<Arc<Cover>>,
    pub paused: bool,
    /// It waits for data, for half a second already.
    pub buffering: bool,
    /// The sound output is lost; it is looked for.
    pub sound_gone: bool,
    pub volume: Volume,
    pub speed: f64,
    /// How bright the video is, in percent, and how much black lies over it for that (0 to 1).
    pub brightness: f64,
    pub dim: f64,
    pub tracks: Arc<Tracks>,
    pub delay: SubtitleDelay,
    /// Which readings show over the kanji. None: no Japanese track is drawn by the program.
    pub furigana: Option<Readings>,
    /// The level "Subtitle timing" under the subtitle tracks.
    pub timing: Arc<Timing>,
    /// The level "Size and height" beside it.
    pub subtitle_size: Arc<SubtitleSize>,
    /// The text of the quality button. None: the quality cannot be changed.
    pub quality: Option<String>,
    pub queue: Queue,
    /// A group of the server has the player: what is pressed is for everybody in it.
    pub group: Option<GroupSigns>,
    /// "Skip intro".
    pub skip: Option<SkipOffer>,
    /// "Skipped intro", for a moment.
    pub skipped: Option<String>,
    pub up_next: Option<Arc<UpNext>>,
    /// "Pausing in 0:30", with what its button says.
    pub sleep: Option<(String, String)>,
    /// Waits for [`Player::answer`](super::Player::answer).
    pub question: Option<Arc<Question>>,
    /// The second time is what is left, else the whole length.
    pub show_remaining: bool,
    /// In seconds, back and on.
    pub skip_lengths: (f64, f64),
    /// Pictures a second of the video: for a screen that changes its rate with it
    /// ([`Player::display`](super::Player::display)).
    pub frame_rate: f64,
    /// The video's width by its height, once it is known: for a small window of its shape.
    pub shape: Option<f64>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Playing {
    pub item: Arc<BaseItemDto>,
    /// Its place in the queue.
    pub queue_id: Option<String>,
    pub video: bool,
    pub live: bool,
    /// For a window's title: "Series - Name", "Film (1999)".
    pub title: String,
    /// The title block: the series or the film, and what belongs under it ("S1:E4", the name, the year).
    pub name: String,
    pub details: Vec<String>,
    /// Its picture, as media controls of the system show it. Only with the session's client it can
    /// be had ([`Pictures::file`](crate::jellyfin::pictures::Pictures::file)).
    pub picture: Option<String>,
    /// In seconds; 0: not known.
    pub length: f64,
    pub can_seek: bool,
    pub can_reset: bool,
    pub can_rate: bool,
    /// It takes subtitle files, found ones and those of this computer.
    pub can_add_subtitles: bool,
    pub favorite: bool,
    /// Which version plays, and how it comes.
    pub version: Option<String>,
    pub method: Option<PlayMethod>,
    pub chapters: Vec<Chapter>,
    /// Intros and the like on the bar, as parts of the length.
    pub segments: Vec<(f32, f32)>,
    pub previews: Previews,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Chapter {
    pub name: String,
    pub start: f64,
    pub picture: Option<String>,
}

/// The small pictures over the bar.
#[derive(Clone, Default)]
pub struct Previews {
    client: Option<Client>,
    item: String,
    source: String,
    widths: HashMap<String, TrickplayInfoDto>,
}

impl PartialEq for Previews {
    fn eq(&self, other: &Self) -> bool {
        (&self.item, &self.source, &self.widths) == (&other.item, &other.source, &other.widths)
    }
}

impl std::fmt::Debug for Previews {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Previews({} widths)", self.widths.len())
    }
}

impl Previews {
    pub(super) fn of(client: &Client, item: &BaseItemDto, source: Option<&str>) -> Self {
        let source = source.unwrap_or_default();
        let widths = item.trickplay.as_ref().and_then(|t| t.get(source)).cloned().unwrap_or_default();
        Self { client: Some(client.clone()), item: item.id.clone().unwrap_or_default(), source: source.to_owned(), widths }
    }

    fn at(&self, secs: f64, screen: f64) -> Option<Preview> {
        let info = trickplay::choose(&self.widths, screen)?;
        let tile = trickplay::tile_at(info, secs * 1000.0)?;
        let params = GetTrickplayTileImageParams { media_source_id: Some(self.source.clone()) };
        let url = self.client.as_ref()?.get_trickplay_tile_image_url(&self.item, &info.width.unwrap_or(0), &tile.sheet, &params);
        let width = (info.tile_width.unwrap_or(1) * tile.w) as u32;
        Some(Preview { url, width, part: Some((tile.x, tile.y, tile.w, tile.h)) })
    }
}

/// A picture of a moment: of `url`, asked for `width` pixels wide, all of it or this part
/// (x, y, width, height).
#[derive(Clone, Debug, PartialEq)]
pub struct Preview {
    pub url: String,
    pub width: u32,
    pub part: Option<(i32, i32, i32, i32)>,
}

/// What the bar says about a place on it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Bubble {
    pub secs: f64,
    pub time: String,
    /// "-1:22"
    pub remaining: String,
    pub chapter: String,
    pub preview: Option<Preview>,
}

impl Playing {
    /// The bar at `part` (0 to 1) of its length. `screen`: how wide the screen is, in pixels.
    pub fn bubble(&self, part: f64, screen: f64, locale: &str) -> Bubble {
        if self.length <= 0.0 {
            return Bubble { time: "--:--".into(), ..Default::default() };
        }
        let secs = self.length * part.clamp(0.0, 1.0);
        let chapter = self.chapters.iter().rfind(|c| c.start <= secs);
        let small = || chapter?.picture.clone().map(|url| Preview { url, width: CHAPTER_WIDTH, part: None });
        Bubble {
            secs,
            time: time(secs, locale),
            remaining: format!("-{}", time(rules::remaining_secs(secs, self.length), locale)),
            chapter: chapter.map(|c| c.name.clone()).unwrap_or_default(),
            preview: self.previews.at(secs, screen).or_else(small),
        }
    }
}

pub(super) fn time(secs: f64, locale: &str) -> String {
    format::display_running_time((secs * 1e7) as i64, locale)
}

/// The item's picture in front of a video that is not there yet.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Cover {
    /// Whose it is: the next item's, while the one before still ends.
    pub item: Option<String>,
    pub backdrop: Option<String>,
    pub blurhash: Option<String>,
    /// Said when it takes long.
    pub text: Option<String>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Volume {
    /// In percent; `max` may be more than 100.
    pub percent: f64,
    pub max: f64,
    pub muted: bool,
    /// Its place on a slider, and the place of 100 (-1: the end is 100).
    pub slider: f32,
    pub mark: f32,
}

/// The lists of the audio and subtitle panel.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Tracks {
    pub audio: Vec<Track>,
    /// The first is "Off", when there is anything.
    pub subtitles: Vec<Track>,
    /// Empty: a second line is not possible.
    pub second: Vec<Track>,
    /// Said while a subtitle is on its way.
    pub fetching: Option<String>,
}

impl Tracks {
    pub fn subtitles_on(&self) -> bool {
        self.subtitles.iter().any(|t| t.chosen && t.index >= 0)
    }

    /// There is something to choose.
    pub fn any(&self) -> bool {
        self.audio.len() > 1 || self.subtitles.len() > 1
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Track {
    /// The number the server has for it; -1: off.
    pub index: i32,
    pub name: String,
    pub detail: String,
    pub chosen: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct SubtitleDelay {
    pub secs: f64,
    /// "+2.4 s"
    pub text: String,
    /// The ends of a slider for it.
    pub limit: f64,
    /// The subtitle that is on can be moved.
    pub possible: bool,
    /// Its bar is open.
    pub open: bool,
}

/// Moving the subtitle that is on, by hand or by comparing it with the video. Without rows it
/// cannot be moved.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Timing {
    /// For the row that opens it: "+0.5 s", "Checking…", "Fitted".
    pub value: String,
    /// For [`Player::timing_chosen`](super::Player::timing_chosen).
    pub rows: Vec<Row>,
    /// Under the rows: "Checking the timing…", or how it ended.
    pub note: String,
    /// "12 %", while it checks.
    pub percent: String,
}

/// How large and how high subtitles stand, for every video. Without rows there is nothing to change.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SubtitleSize {
    /// For the row that opens it: "120 %, 4 % higher", "Normal".
    pub value: String,
    /// For [`Player::subtitle_size_chosen`](super::Player::subtitle_size_chosen). They are pressed
    /// several times in a row, so the level stays open.
    pub rows: Vec<Row>,
    /// Under the rows: why some of them do nothing for the subtitle that is on.
    pub note: String,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Queue {
    pub items: Arc<Vec<QueueItem>>,
    pub current: Option<usize>,
    pub next: bool,
    pub previous: bool,
    pub repeat: RepeatMode,
    pub shuffle: ShuffleMode,
    /// "Stop after this".
    pub stops_after: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct SkipOffer {
    pub text: String,
    /// Another number: another offer, or the same once more.
    pub serial: u64,
    /// It goes by itself after this time; none: with the controls, or with its segment.
    pub for_time: Option<Duration>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct UpNext {
    pub item: Arc<BaseItemDto>,
    /// "Next episode playing in 20 seconds"
    pub heading: String,
    pub title: String,
    pub info: String,
    pub picture: Option<String>,
    /// None: it does not start by itself.
    pub seconds: Option<i64>,
    /// 0 to 1
    pub progress: f32,
    pub can_stop: bool,
    /// "Stop after this" was chosen: only "Undo" is left.
    pub stopping: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Asks {
    /// "Are you still watching?" The start waits.
    StillWatching,
    /// Try again, or leave.
    TryAgain,
    /// Let the server convert the file?
    Convert,
    /// The server is away: it goes on by itself when it is back.
    ServerAway,
    /// Only to be read; whatever is answered closes it.
    Nothing,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Question {
    pub id: u64,
    pub asks: Asks,
    pub title: Option<String>,
    pub text: String,
    pub yes: String,
    pub no: Option<String>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct GroupSigns {
    /// It waits for somebody who is not ready.
    pub waiting: bool,
    /// For so long that going on without them is offered
    /// ([`Together::play_anyway`](super::Together::play_anyway)).
    pub can_play_anyway: bool,
}

/// Where it plays. Changes up to five times a second.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Position {
    /// In seconds. While a seek is under way, where it goes.
    pub at: f64,
    pub seeking: bool,
    pub length: f64,
    pub time: String,
    pub whole: String,
    /// "-1:22"
    pub remaining: String,
    /// As wide as the times ever get, in zeros.
    pub widest: String,
    pub chapter: String,
    /// "Ends at 21:40"; empty when that is not known.
    pub ends_at: String,
    /// What is there already, as parts of the length.
    pub buffered: Vec<(f32, f32)>,
}

/// What happens once. (Icons have the names of the Material icons.)
#[derive(Clone, Debug, PartialEq)]
pub enum PlayerEvent {
    /// An item starts.
    Started { item: Arc<BaseItemDto> },
    /// The video player goes from the screen. It showed these items, and the page of the last one is
    /// where to go.
    Closed { played: Vec<String>, last: Option<Route> },
    /// It is over, and the server knows how far it went: what shows these items is out of date.
    Stopped { stale: Vec<String> },
    /// Something could not be played.
    Failed(String),
    /// A short message.
    Say(String),
    /// The choices for a show were forgotten; [`Player::remember_show_again`](super::Player::remember_show_again)
    /// brings them back.
    Forgotten { text: String, undo: String, for_time: Duration },
    /// The subtitles were compared with the video and moved;
    /// [`Player::undo_match`](super::Player::undo_match) takes that back.
    SubtitlesMoved { text: String, undo: String, for_time: Duration },
    /// A sign in the middle of the picture.
    Flash { icon: &'static str, text: String, for_time: Duration },
    /// The volume or the brightness was changed.
    Level(Level),
    /// Skipped by key or button: how many seconds since the first press of this run.
    Skipped { back: bool, secs: i64, for_time: Duration },
    /// Subtitle files were added to this item on its details page, or taken away, or another one is
    /// on at its next start.
    SubtitlesChanged { item: String },
    /// The group plays something while this user does not watch it:
    /// [`Together::come_back`](super::Together::come_back) does.
    GroupStarted { text: String },
    /// A frame was saved here.
    FrameSaved { text: String, file: PathBuf },
    /// Text to say and a frame for the clipboard: pixels, or a file.
    FrameCopied { text: String, frame: Frame },
    /// A key or a row of the menu wants something of the interface.
    Wants(Wants),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Level {
    pub icon: &'static str,
    pub percent: f64,
    pub slider: f32,
    pub mark: f32,
    /// Muted.
    pub dimmed: bool,
}

#[derive(Clone, PartialEq)]
pub enum Frame {
    Pixels { width: u32, height: u32, rgba: Arc<Vec<u8>> },
    File(PathBuf),
}

impl std::fmt::Debug for Frame {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Frame::Pixels { width, height, .. } => write!(f, "Pixels({width}x{height})"),
            Frame::File(p) => write!(f, "File({})", p.display()),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Wants {
    /// A step back: what is open closes, else the player.
    Back,
    /// The controls show.
    Controls,
    Fullscreen,
    LockTouch,
    MiniPlayer,
    FindSubtitles,
    Shortcuts,
    /// Playback info, its size, or its next (1) or previous (-1) page.
    Statistics,
    StatisticsSize,
    StatisticsPage(i32),
    /// This address in the browser.
    Browser(String),
    /// This folder in the file manager.
    Folder(PathBuf),
}

/// A row of a menu ([`Player::menu`](super::Player::menu)).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Row {
    /// For [`Player::choose`](super::Player::choose).
    pub id: String,
    pub name: String,
    /// Under or beside the name: a key, the value that is set.
    pub aside: String,
    pub icon: &'static str,
    pub chosen: bool,
    pub disabled: bool,
    /// The id of the row that opens it; empty: the first level.
    pub parent: String,
    pub opens: bool,
}

impl Row {
    /// Somebody chooses it several times in a row: the menu stays open after it, and shows the rows
    /// of [`Player::menu`](super::Player::menu) as they are then.
    pub fn stays_open(&self) -> bool {
        self.id.split_once('/').is_some_and(|(group, value)| group == DELAY && (value == EARLIER || value == LATER))
    }

    /// It opens the rows whose parent it is.
    pub(super) fn group(id: &str, name: String, icon: &'static str, aside: String) -> Self {
        Self { id: id.into(), name, icon, aside, opens: true, ..Default::default() }
    }

    /// It does something at once. `key`: which key does the same.
    pub(super) fn action(id: &str, name: String, icon: &'static str, key: &str) -> Self {
        Self { id: id.into(), name, icon, aside: key.into(), ..Default::default() }
    }

    /// One value of a group.
    pub(super) fn choice(group: &str, value: &str, name: String, chosen: bool) -> Self {
        Self { id: format!("{group}/{value}"), name, chosen, parent: group.into(), ..Default::default() }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn film() -> Playing {
        let chapter = |name: &str, start: f64, picture: Option<&str>| Chapter { name: name.into(), start, picture: picture.map(str::to_owned) };
        Playing { length: 120.0, chapters: vec![chapter("One", 0.0, None), chapter("Two", 60.0, Some("two.jpg"))], ..Default::default() }
    }

    #[test]
    fn a_bubble_has_time_chapter_and_picture() {
        let b = film().bubble(0.5, 1920.0, "en-US");
        assert_eq!((b.time.as_str(), b.remaining.as_str(), b.chapter.as_str()), ("1:00", "-1:00", "Two"));
        assert_eq!(b.preview, Some(Preview { url: "two.jpg".into(), width: 400, part: None }));
        assert_eq!(film().bubble(0.1, 1920.0, "en-US").preview, None);
        assert_eq!(Playing::default().bubble(0.5, 1920.0, "en-US").time, "--:--");
    }

    #[test]
    fn trickplay_comes_before_the_chapters_picture() {
        let device = jellyfin_api::DeviceInfo { client: "t".into(), device: "t".into(), device_id: "t".into(), version: "0".into() };
        let client = crate::jellyfin::connection::client_for(&device, "http://server").unwrap();
        let info = TrickplayInfoDto {
            width: Some(320),
            height: Some(180),
            tile_width: Some(10),
            tile_height: Some(10),
            thumbnail_count: Some(12),
            interval: Some(10_000),
            ..Default::default()
        };
        let widths = HashMap::from([("320".to_owned(), info)]);
        let film = Playing { previews: Previews { client: Some(client), item: "i".into(), source: "s".into(), widths }, ..film() };
        let p = film.bubble(0.5, 1920.0, "en-US").preview.unwrap();
        assert_eq!((p.width, p.part), (3200, Some((1920, 0, 320, 180))));
        assert!(p.url.contains("/Trickplay/320/0.jpg"), "{}", p.url);
    }

    #[test]
    fn there_is_something_to_choose() {
        let t = |index: i32, chosen: bool| Track { index, chosen, ..Default::default() };
        let one = Tracks { audio: vec![t(1, true)], subtitles: vec![t(-1, true)], ..Default::default() };
        assert!(!one.any() && !one.subtitles_on());
        let more = Tracks { subtitles: vec![t(-1, false), t(2, true)], ..one };
        assert!(more.any() && more.subtitles_on());
    }
}
