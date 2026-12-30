//! Playback info: how the playback is doing, and every technical value of it. There is a small card
//! and a large panel with five tabs; what they show stands ready in [`InfoState`], and the interface
//! draws it. While a video plays, [`watch`] notices what goes wrong from the events that come
//! anyway. Everything else is read only while the panel is open, and only for what shows.
//!
//! `Wants::Statistics` and its two companions ask for [`Info::toggle`], [`Info::toggle_size`] and
//! [`Info::step`].

mod format;
mod graph;
mod official;
mod output;
mod overlay;
mod pages;
mod panel;
mod process;
mod redact;
mod renderer;
mod report;
mod schedule;
mod series;
mod snapshot;
mod source;
mod system;
mod tabs;
mod watch;

use std::sync::Arc;

pub use media_rules::health::Remedy;
use tokio::sync::watch::Receiver;

use super::Player;
pub use self::graph::{BandKind, Graph, GraphId, GraphKind, Path, Step, Style, TickKind};
pub use self::output::{GlContextKind, HdrState, Output, OutputMode, Program, ScreenFacts, Window, WindowShape};
pub use self::pages::{Pair, Row, Section, Table};
pub(super) use self::panel::{Holder, chosen, leave, on_core, output_changes, place_changes, reset, start, takes, tried_again, video_started};
pub(super) use self::output::LinuxSession;
pub(super) use self::renderer::{SniffState, sniff_into};
pub use self::renderer::{Card, OutputDisplay, Tone};
pub use self::tabs::{Fact, StateText, Tab};

/// What there is to draw of it. A copy costs little.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct InfoState {
    pub open: bool,
    /// The large panel, else the small card.
    pub large: bool,
    /// Those of what plays, with their names: music has no picture.
    pub tabs: Arc<Vec<(Tab, String)>>,
    pub tab: Tab,
    /// "Keep open for every video".
    pub pinned: bool,
    /// The picture stands beside the large panel, not under it.
    pub make_room: bool,
    /// There is a picture, and the window is wide enough for that.
    pub can_make_room: bool,
    /// How it is doing; the first is the headline.
    pub states: Arc<Vec<StateText>>,
    /// Under the headline of the small card: how many more states there are, or what happened last.
    pub line: String,
    /// "What happened", the last first: the place in the video, and what it was.
    pub happened: Arc<Vec<(String, String)>>,
    /// The button for all of it ([`Info::show_all`]). Empty: that is all.
    pub happened_more: String,
    /// The rows of the small card.
    pub facts: Arc<Vec<Fact>>,
    /// The tab of the large panel.
    pub sections: Arc<Vec<Section>>,
    /// The graphs of the rows or sections, by their [`Graph::id`].
    pub graphs: Arc<Vec<Graph>>,
}

impl InfoState {
    pub fn graph(&self, id: GraphId) -> Option<&Graph> {
        self.graphs.iter().find(|g| g.id == id)
    }
}

/// The commands. Cloned as the player is.
#[derive(Clone)]
pub struct Info(pub(super) Player);

impl Info {
    pub fn watch(&self) -> Receiver<InfoState> {
        self.0.shared.out.info.subscribe()
    }

    // ------------------------------------------------------------------------------ what the interface tells

    /// Once, at the start.
    pub fn program(&self, program: Program) {
        self.0.with(move |d| panel::with(d, |p| p.program = program));
    }

    /// Whenever something of it changes.
    pub fn window(&self, window: Window) {
        self.0.with(move |d| panel::with(d, |p| p.window = window));
    }

    /// For a program with another way to show the picture than a [`Screen`](super::Screen), or
    /// with HDR: whenever it changes.
    pub fn output(&self, output: Output) {
        self.0.with(move |d| output_changes(d, output));
    }

    /// How the panel lies in the window, whenever that changes. `large`: it is drawn large now (it
    /// can give way for a moment and be the small card). Both widths in the same measure as 1 for a
    /// pixel of a plain screen.
    pub fn layout(&self, large: bool, panel_width: f32, window_width: f32) {
        self.0.with(move |d| panel::layout(d, large, panel_width, window_width));
    }

    // ------------------------------------------------------------------------------ to do

    pub fn toggle(&self) {
        self.0.by_hand(panel::toggle);
    }

    pub fn open(&self) {
        self.0.by_hand(|d| panel::set_open(d, true));
    }

    pub fn close(&self) {
        self.0.by_hand(|d| panel::set_open(d, false));
    }

    /// Small or large; closed, it opens.
    pub fn toggle_size(&self) {
        self.0.by_hand(panel::toggle_size);
    }

    pub fn select(&self, tab: Tab) {
        self.0.by_hand(move |d| panel::select(d, tab, true));
    }

    /// The tab before (-1) or after (1). On the small card, 1 opens the large panel.
    pub fn step(&self, by: i32) {
        self.0.by_hand(move |d| panel::step(d, by));
    }

    /// The large panel at this tab: a row of the small card.
    pub fn open_on(&self, tab: Tab) {
        self.0.by_hand(move |d| panel::open_on(d, tab));
    }

    /// A section that folds ([`Section::collapsible`]), or `graphics-pass-graphs`
    /// ([`Section::graphs_toggle`]).
    pub fn toggle_section(&self, key: &str) {
        let key = key.to_owned();
        self.0.by_hand(move |d| panel::toggle_section(d, &key));
    }

    pub fn toggle_pin(&self) {
        self.0.by_hand(panel::toggle_pin);
    }

    pub fn toggle_make_room(&self) {
        self.0.by_hand(panel::toggle_make_room);
    }

    /// The whole list of "What happened".
    pub fn show_all(&self) {
        self.0.by_hand(panel::show_all);
    }

    /// Everything as plain text in English, without tokens, for the clipboard. It takes up to a
    /// second and a half: what does not show is read first. None: the panel is closed, or one is
    /// being written already.
    pub async fn report(&self) -> Option<String> {
        self.0.asks(panel::copy).await
    }

    /// What a developer looks at while something is wrong: the program, and what mpv says of the
    /// playback (empty while nothing plays). To be asked once a second while it shows.
    pub async fn plain_text(&self) -> (String, String) {
        self.0.asks(panel::plain_text).await.unwrap_or_default()
    }
}
