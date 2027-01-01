//! A player in a group. The server's clock is a minute ahead of this computer's, and time only goes
//! on when a test waits.

use std::collections::VecDeque;

use tokio::task::{LocalSet, yield_now};

use super::*;
use crate::video::together::model::{Entry, GroupState as G};
use CommandKind::{Pause, Play, Seek, Stop};

const AHEAD: i64 = 60_000;

/// The server, which writes down what it is asked.
#[derive(Default)]
struct Desk {
    /// Everything that fails now.
    fails: Cell<bool>,
    /// The time is not told; requests get no answer.
    no_time: Cell<bool>,
    stuck: Cell<bool>,
    told: RefCell<Vec<Tell>>,
}

struct Wire(Rc<Desk>, Instant);

impl Server for Wire {
    fn tell(&self, what: Tell) -> Doing<Result<(), String>> {
        let desk = self.0.clone();
        Box::pin(async move {
            let request = !matches!(what, Tell::Ping(_) | Tell::Join(_) | Tell::Leave | Tell::Queue { .. });
            while request && desk.stuck.get() {
                sleep(Duration::from_millis(1)).await;
            }
            if desk.fails.get() {
                return Err("no answer".into());
            }
            desk.told.borrow_mut().push(what);
            Ok(())
        })
    }
    fn groups(&self) -> Doing<Result<Vec<Group>, String>> {
        Box::pin(async { Ok(Vec::new()) })
    }
    fn time(&self) -> Doing<Result<(i64, i64), String>> {
        let (desk, began) = (self.0.clone(), self.1);
        Box::pin(async move {
            while desk.no_time.get() {
                sleep(Duration::from_millis(1)).await;
            }
            let now = began.elapsed().as_millis() as i64 + AHEAD;
            if desk.fails.get() { Err("no answer".into()) } else { Ok((now, now)) }
        })
    }
}

/// Writes down what it is told, and plays in step unless it is told to be behind.
struct Player {
    did: RefCell<Vec<String>>,
    load_ms: Cell<u64>,
    fails: RefCell<VecDeque<NotLoaded>>,
    never_plays: Cell<bool>,
    behind: Cell<i64>,
    from: Cell<i64>,
    /// Since when it moves, by the clock of the test.
    since: Cell<Option<i64>>,
    began: Instant,
}

struct Hand(Rc<Player>);

impl Player {
    fn now(&self) -> i64 {
        self.began.elapsed().as_millis() as i64
    }
    fn did(&self, what: impl Into<String>) {
        self.did.borrow_mut().push(what.into());
    }
    fn place(&self) -> i64 {
        self.from.get() + self.since.get().map_or(0, |since| self.now() - since - self.behind.get())
    }
}

impl Held for Hand {
    fn position_ms(&self) -> i64 {
        self.0.place()
    }
    fn is_playing(&self) -> bool {
        self.0.since.get().is_some()
    }
    fn speed_works(&self) -> bool {
        true
    }
    fn start_delay_ms(&self) -> i64 {
        250
    }
    fn play(&self) {
        self.0.did("play");
        self.0.since.set(Some(self.0.now() + 250));
    }
    fn pause(&self) {
        self.0.did("pause");
        self.0.from.set(self.0.place());
        self.0.since.set(None);
    }
    fn seek_to(&self, ms: i64) {
        self.0.did(format!("seek {ms}"));
        self.0.from.set(ms);
        self.0.since.set(self.0.since.get().map(|_| self.0.now()));
    }
    fn set_speed(&self, factor: f64) {
        self.0.did(format!("speed {factor}"));
    }
    fn load(&self, item: &str, ms: i64) -> Doing<Result<(), NotLoaded>> {
        let player = self.0.clone();
        player.did(format!("load {item} {ms}"));
        Box::pin(async move {
            sleep(Duration::from_millis(player.load_ms.get())).await;
            if player.never_plays.get() {
                return Err(NotLoaded::Unplayable("no decoder".into()));
            }
            if let Some(e) = player.fails.borrow_mut().pop_front() {
                return Err(e);
            }
            player.from.set(ms);
            player.since.set(None);
            Ok(())
        })
    }
    fn release(&self, goes_on: bool) {
        self.0.did(format!("release {goes_on}"));
    }
}

struct Trial {
    session: Session,
    server: Rc<Desk>,
    player: Rc<Player>,
    messages: Rc<RefCell<Vec<Message>>>,
    rejoins: Rc<Cell<bool>>,
    began: Instant,
}

fn trial() -> Trial {
    let (server, began) = (Rc::new(Desk::default()), Instant::now());
    let player = Rc::new(Player {
        did: RefCell::default(),
        load_ms: Cell::default(),
        fails: RefCell::default(),
        never_plays: Cell::default(),
        behind: Cell::default(),
        from: Cell::default(),
        since: Cell::default(),
        began,
    });
    let (messages, rejoins) = (Rc::new(RefCell::new(Vec::new())), Rc::new(Cell::new(true)));
    let (said, wants) = (messages.clone(), rejoins.clone());
    let session = Session::new(Wire(server.clone(), began), move || wants.get(), move |m| {
        // (What the group does is a test of its own.)
        if !matches!(m, Message::Did(_)) {
            said.borrow_mut().push(m);
        }
    });
    Trial { session, server, player, messages, rejoins, began }
}

/// A test on one thread, whose time stands still while anything is to be done.
fn with(story: impl AsyncFnOnce(Trial)) {
    let runtime = tokio::runtime::Builder::new_current_thread().enable_time().start_paused(true).build().unwrap();
    LocalSet::new().block_on(&runtime, async { story(trial()).await });
}

/// The same in the group already, with a player.
fn group(story: impl AsyncFnOnce(Trial)) {
    with(async |t| {
        t.attach();
        t.hears(joined()).await;
        t.server.told.borrow_mut().clear();
        story(t).await;
    });
}

fn the_group() -> Group {
    Group { id: "group".into(), name: "Movie night".into(), state: G::Idle, people: vec!["Ann".into()], updated_ms: 0 }
}

fn joined() -> Event {
    Event::Joined(the_group())
}

fn queue(at: usize, start_ms: i64, updated_ms: i64, new: bool) -> Event {
    let entries = [("first", "1"), ("second", "2")].map(|(item, id)| Entry { item: item.into(), id: id.into() }).to_vec();
    Event::Queue(Queue { entries, at: Some(at), start_ms, updated_ms, new })
}

impl Trial {
    fn attach(&self) {
        self.session.attach(Rc::new(Hand(self.player.clone())));
    }
    async fn settle(&self, ms: u64) {
        if ms > 0 {
            sleep(Duration::from_millis(ms)).await;
        }
        for _ in 0..30 {
            yield_now().await;
        }
    }
    async fn hears(&self, event: Event) {
        self.session.on_event(event);
        self.settle(0).await;
    }
    fn server_now(&self) -> i64 {
        self.began.elapsed().as_millis() as i64 + AHEAD
    }
    fn command(&self, kind: CommandKind, at_ms: i64, position_ms: i64) -> Event {
        Event::Command(Command { kind, at_ms, position_ms, entry: "1".into(), sent_ms: at_ms })
    }
    async fn now(&self, kind: CommandKind, position_ms: i64) {
        self.hears(self.command(kind, self.server_now(), position_ms)).await;
    }
    /// The group has the first one loaded, and nobody asked for anything yet.
    async fn playing(&self) {
        self.hears(queue(0, 0, 1, false)).await;
        self.forgets();
    }
    fn forgets(&self) {
        self.player.did.borrow_mut().clear();
        self.server.told.borrow_mut().clear();
    }
    fn did(&self) -> Vec<String> {
        self.player.did.borrow().clone()
    }
    fn all_told(&self) -> Vec<Tell> {
        self.server.told.borrow().clone()
    }
    /// Without the pings and reports.
    fn requests(&self) -> Vec<Tell> {
        self.all_told().into_iter().filter(|t| !matches!(t, Tell::Ping(_) | Tell::Report(_))).collect()
    }
    fn reports(&self) -> Vec<(bool, i64)> {
        self.all_told().into_iter().filter_map(|t| if let Tell::Report(r) = t { Some((r.ready, r.position_ms)) } else { None }).collect()
    }
    fn pings(&self) -> usize {
        self.all_told().iter().filter(|t| matches!(t, Tell::Ping(_))).count()
    }
    fn messages(&self) -> Vec<Message> {
        self.messages.borrow().clone()
    }
    fn up(&self, up: bool) {
        self.session.on_connection(up);
    }
}

#[test]
fn joining_a_group_that_plays_starts_where_it_is_at_its_moment() {
    group(async |t| {
        t.player.load_ms.set(300);
        t.hears(queue(0, 5_000, 1, false)).await;
        t.settle(300).await;
        assert_eq!((t.did(), t.reports()), (vec!["load first 5000".to_owned()], vec![(true, 5_000)]));
        t.hears(t.command(Play, t.server_now() + 500, 5_000)).await;
        t.settle(249).await;
        assert_eq!(t.did().len(), 1, "250 ms is how late this player starts");
        t.settle(1).await;
        assert_eq!(t.did().last().unwrap(), "play");
    });
}

#[test]
fn a_command_that_is_past_plays_from_where_the_group_is_by_now() {
    group(async |t| {
        t.playing().await;
        t.hears(t.command(Play, t.server_now() - 2_000, 5_000)).await;
        assert_eq!(t.did(), ["seek 7250", "play"]);
    });
}

#[test]
fn a_command_and_a_report_wait_for_the_clock() {
    with(async |t| {
        t.server.no_time.set(true);
        t.attach();
        t.hears(joined()).await;
        t.hears(queue(0, 0, 1, false)).await;
        t.now(Play, 0).await;
        assert!(!t.did().contains(&"play".to_owned()) && t.reports().is_empty());
        t.server.no_time.set(false);
        t.settle(5).await;
        assert_eq!((t.did().last().unwrap().as_str(), t.reports()), ("play", vec![(true, 0)]));
    });
}

/// Who joins a group that has nothing is told to stop. By the time the clock is known the group may
/// have started something.
#[test]
fn a_stop_from_before_does_not_end_what_was_started_since() {
    with(async |t| {
        t.server.no_time.set(true);
        t.attach();
        t.hears(joined()).await;
        t.now(Stop, 0).await;
        t.hears(queue(0, 0, AHEAD + 1, true)).await;
        t.server.no_time.set(false);
        t.settle(5).await;
        assert_eq!((t.did(), t.reports()), (vec!["load first 0".to_owned()], vec![(true, 0)]));
        assert_eq!(t.session.state().playing.as_deref(), Some("first"));
        // One that comes after it does.
        t.now(Stop, 0).await;
        assert_eq!(t.session.state().playing, None);
    });
}

#[test]
fn a_pause_is_made_at_once_and_the_rest_is_asked_for() {
    group(async |t| {
        t.playing().await;
        t.session.user_play();
        t.session.user_seek(9_000);
        t.settle(0).await;
        assert!(t.did().is_empty());
        t.session.user_pause();
        assert_eq!(t.did(), ["pause"]);
        t.settle(0).await;
        assert_eq!(t.requests(), [Tell::Play, Tell::Seek(9_000), Tell::Pause]);
    });
}

#[test]
fn the_groups_pause_stops_at_its_place() {
    group(async |t| {
        t.playing().await;
        t.now(Pause, 8_000).await;
        assert_eq!(t.did(), ["pause", "seek 8000"]);
    });
}

#[test]
fn after_a_seek_it_is_ready_when_the_player_is() {
    group(async |t| {
        t.playing().await;
        t.now(Seek, 60_000).await;
        assert_eq!((t.did(), t.reports()), (vec!["pause".to_owned(), "seek 60000".to_owned()], vec![]));
        t.session.on_ready();
        t.settle(0).await;
        assert_eq!(t.reports(), [(true, 60_000)]);
    });
}

#[test]
fn a_short_stall_is_nobodys_business_three_seconds_are() {
    group(async |t| {
        t.playing().await;
        t.session.on_buffering();
        t.settle(2_999).await;
        t.session.on_ready();
        t.settle(5_000).await;
        assert!(t.reports().is_empty());
        t.session.on_buffering();
        t.settle(3_000).await;
        assert_eq!(t.reports(), [(false, 0)]);
        t.session.on_ready();
        t.settle(0).await;
        assert_eq!(t.reports(), [(false, 0), (true, 0)]);
    });
}

/// Also when two players get there.
#[test]
fn the_end_of_an_item_asks_for_the_next_once() {
    group(async |t| {
        t.playing().await;
        t.session.on_ended("first");
        t.session.on_ended("first");
        t.settle(0).await;
        assert_eq!(t.requests(), [Tell::Next("1".into())]);
        t.hears(queue(1, 0, 2, false)).await;
        t.session.on_ended("first");
        t.settle(0).await;
        assert_eq!((t.requests().len(), t.did().last().unwrap().as_str()), (1, "load second 0"));
    });
}

#[test]
fn the_end_of_the_last_one_stops_the_group() {
    group(async |t| {
        t.hears(queue(1, 0, 1, false)).await;
        t.session.on_ended("second");
        t.settle(0).await;
        assert_eq!(t.requests(), [Tell::Stop]);
        t.now(Stop, 0).await;
        assert_eq!(t.session.state().playing, None);
        // Nobody closed anything.
        t.session.detach();
        t.settle(0).await;
        assert!(t.session.state().following && t.requests().len() == 1);
    });
}

#[test]
fn a_seek_while_the_item_loads_ends_at_the_newest_place() {
    group(async |t| {
        t.player.load_ms.set(2_000);
        t.hears(queue(0, 5_000, 1, false)).await;
        t.settle(500).await;
        t.now(Seek, 90_000).await;
        t.settle(1_500).await;
        assert_eq!((t.did(), t.reports()), (["load first 5000", "pause", "seek 90000"].map(String::from).to_vec(), vec![]));
        t.session.on_ready();
        t.settle(0).await;
        assert_eq!(t.reports(), [(true, 90_000)]);
    });
}

#[test]
fn an_old_queue_changes_nothing() {
    group(async |t| {
        t.hears(queue(0, 0, 5, false)).await;
        t.hears(queue(1, 0, 4, false)).await;
        assert_eq!(t.session.state().playing.as_deref(), Some("first"));
    });
}

#[test]
fn when_the_group_is_over_the_player_is_the_users_again() {
    for over in [Event::Left, Event::GroupGone] {
        group(async |t| {
            t.playing().await;
            t.hears(over.clone()).await;
            assert_eq!((t.did(), t.session.state()), (vec!["release false".to_owned()], State::default()));
            assert_eq!(t.messages(), if over == Event::GroupGone { vec![Message::GroupGone] } else { vec![] });
            // Nothing is asked any more.
            t.forgets();
            t.settle(60_000).await;
            assert!(t.all_told().is_empty());
        });
    }
}

#[test]
fn after_ten_seconds_of_waiting_somebody_can_play_anyway() {
    group(async |t| {
        t.playing().await;
        t.hears(Event::State(G::Waiting)).await;
        t.settle(9_999).await;
        assert!(t.session.state().waiting && !t.session.state().can_play_anyway);
        t.settle(1).await;
        assert!(t.session.state().can_play_anyway);
        t.hears(Event::State(G::Playing)).await;
        assert!(!t.session.state().waiting && !t.session.state().can_play_anyway);
    });
}

#[test]
fn starting_something_works_when_the_group_gets_the_queue() {
    group(async |t| {
        let start = t.session.start(vec!["first".into()], 0, 0);
        let answer = async {
            t.settle(1_000).await;
            t.hears(queue(0, 0, 1, true)).await;
        };
        let (works, ()) = tokio::join!(start, answer);
        assert_eq!((works, t.messages()), (Ok(true), vec![]));
        assert_eq!(t.requests(), [Tell::Queue { items: vec!["first".into()], at: 0, position_ms: 0 }]);
    });
}

#[test]
fn starting_after_closing_the_player_goes_to_it_not_to_what_played_before() {
    group(async |t| {
        t.playing().await;
        t.session.detach();
        t.settle(0).await;
        assert_eq!(t.requests(), [Tell::IgnoreWait(true)]);
        let mut states = t.session.watch();
        let seen = Rc::new(RefCell::new(Vec::new()));
        let sees = seen.clone();
        let _watches = Task::new(async move {
            while states.changed().await.is_ok() {
                sees.borrow_mut().push(states.borrow_and_update().clone());
            }
        });
        let answer = async {
            t.settle(1_000).await;
            t.hears(queue(1, 0, 2, true)).await;
        };
        let (works, ()) = tokio::join!(t.session.start(vec!["second".into()], 0, 0), answer);
        t.settle(0).await;
        assert_eq!(works, Ok(true));
        let followed: Vec<_> = seen.borrow().iter().filter(|s| s.following).map(|s| s.playing.clone()).collect();
        assert_eq!(followed, [Some("second".to_owned())]);
        assert_eq!((t.requests().last().unwrap(), t.messages()), (&Tell::IgnoreWait(false), vec![]));
    });
}

/// As with a double click.
#[test]
fn a_start_right_after_another_one_is_no_refusal() {
    group(async |t| {
        let second = async {
            t.settle(100).await;
            t.session.start(vec!["first".into()], 0, 0).await
        };
        let answer = async {
            t.settle(1_000).await;
            t.hears(queue(0, 0, 1, true)).await;
        };
        let (_, works, ()) = tokio::join!(t.session.start(vec!["first".into()], 0, 0), second, answer);
        assert_eq!((works, t.messages()), (Ok(true), vec![]));
    });
}

/// Also not by what somebody else starts later.
#[test]
fn a_start_the_server_refuses_without_a_word_says_so() {
    group(async |t| {
        t.playing().await;
        t.session.detach();
        assert_eq!(t.session.start(vec!["second".into()], 0, 0).await, Ok(false));
        assert_eq!(t.messages(), [Message::NoAccess]);
        t.hears(queue(1, 0, 2, true)).await;
        assert!(!t.session.state().following);
        assert_eq!(t.messages().last().unwrap(), &Message::Started("second".into()));
    });
}

#[test]
fn a_little_behind_is_made_up_with_speed_and_a_command_ends_that() {
    group(async |t| {
        t.playing().await;
        t.now(Play, 0).await;
        t.player.did.borrow_mut().clear();
        t.player.behind.set(500);
        t.settle(1_000).await;
        assert_eq!(t.did(), ["speed 1.05"]);
        t.now(Pause, 1_000).await;
        assert_eq!(t.did(), ["speed 1.05", "speed 1", "pause", "seek 1000"]);
        t.settle(20_000).await;
        assert_eq!(t.did().len(), 4);
    });
}

#[test]
fn whoever_leaves_in_a_change_of_speed_gets_the_normal_one_back() {
    group(async |t| {
        t.playing().await;
        t.now(Play, 0).await;
        t.player.did.borrow_mut().clear();
        t.player.behind.set(500);
        t.settle(1_000).await;
        t.session.leave().await.unwrap();
        assert_eq!(t.did(), ["speed 1.05", "speed 1", "release true"]);
    });
}

#[test]
fn play_on_a_player_that_paused_on_its_own_catches_up() {
    group(async |t| {
        t.playing().await;
        let play = t.command(Play, t.server_now(), 0);
        t.hears(play.clone()).await;
        t.settle(1_000).await;
        Hand(t.player.clone()).pause();
        t.settle(5_000).await;
        t.player.did.borrow_mut().clear();
        // The group plays already, so the server only says again what it said last.
        t.hears(play.clone()).await;
        assert_eq!(t.did(), ["seek 6250", "play"]);
        t.hears(play).await;
        assert_eq!(t.did().len(), 2, "it plays already");
    });
}

#[test]
fn closing_the_player_leaves_the_others_playing_and_it_can_come_back() {
    group(async |t| {
        t.playing().await;
        t.session.detach();
        t.hears(queue(1, 0, 2, true)).await;
        assert_eq!((t.requests(), t.messages()), (vec![Tell::IgnoreWait(true)], vec![Message::Started("second".into())]));
        t.attach();
        t.settle(0).await;
        assert_eq!((t.requests().last().unwrap(), t.did().last().unwrap().as_str()), (&Tell::IgnoreWait(false), "load second 0"));
    });
}

#[test]
fn back_in_the_group_without_its_player_nobody_waits_for_it() {
    group(async |t| {
        t.playing().await;
        t.session.detach();
        t.settle(0).await;
        t.forgets();
        t.hears(joined()).await;
        assert_eq!(t.requests(), [Tell::IgnoreWait(true)]);
    });
}

#[test]
fn an_item_that_does_not_play_here_leaves_the_others_alone() {
    group(async |t| {
        t.player.never_plays.set(true);
        t.hears(queue(0, 0, 1, false)).await;
        assert_eq!((t.messages(), t.requests(), t.session.state().following), (vec![Message::CannotPlay], vec![Tell::IgnoreWait(true)], false));
        // The next one may.
        t.player.never_plays.set(false);
        t.hears(queue(1, 0, 2, true)).await;
        assert_eq!(t.did().last().unwrap(), "load second 0");
        assert!(t.session.state().following && t.messages().len() == 1);
    });
}

#[test]
fn an_item_the_server_fails_to_give_is_asked_for_three_times() {
    group(async |t| {
        let no = || NotLoaded::NoAnswer("busy".into());
        t.player.fails.borrow_mut().extend([no()]);
        t.hears(queue(0, 0, 1, false)).await;
        t.settle(3_000).await;
        assert_eq!((t.did(), t.messages()), (vec!["load first 0".to_owned(); 2], vec![]));
        t.player.fails.borrow_mut().extend([no(), no(), no()]);
        t.hears(queue(1, 0, 2, false)).await;
        t.settle(10_000).await;
        assert_eq!((t.did().len(), t.messages()), (5, vec![Message::CannotPlay]));
    });
}

#[test]
fn an_item_that_cannot_be_had_without_a_connection_is_had_with_one() {
    group(async |t| {
        t.up(false);
        t.player.fails.borrow_mut().extend((0..5).map(|_| NotLoaded::NoAnswer("no line".into())));
        t.hears(queue(0, 0, 1, false)).await;
        t.settle(12_000).await;
        assert!(t.session.state().following && t.messages().is_empty());
        t.settle(3_000).await;
        assert_eq!((t.did().len(), t.reports(), t.requests()), (6, vec![(true, 0)], vec![]));
    });
}

#[test]
fn people_come_and_go_by_name_and_are_there_once() {
    group(async |t| {
        for event in [Event::PersonJoined("Sam".into()), Event::PersonJoined("Sam".into()), Event::PersonLeft("Ann".into())] {
            t.hears(event).await;
        }
        assert_eq!(t.session.state().group.unwrap().people, ["Sam"]);
        assert_eq!(t.messages()[1..], [Message::PersonJoined("Sam".into()), Message::PersonLeft("Ann".into())]);
    });
}

#[test]
fn the_clock_is_read_three_times_at_once_and_then_every_quarter_of_a_minute() {
    with(async |t| {
        t.hears(joined()).await;
        t.settle(2_500).await;
        assert_eq!(t.pings(), 3);
        t.settle(15_000).await;
        assert_eq!(t.pings(), 4);
    });
}

#[test]
fn a_lost_connection_pauses_and_once_back_the_group_is_joined_again() {
    group(async |t| {
        t.playing().await;
        t.now(Play, 0).await;
        t.settle(3_000).await;
        t.forgets();
        t.server.fails.set(true);
        t.settle(15_000).await;
        assert!(!t.did().contains(&"pause".to_owned()), "one failure can be anything");
        t.settle(2_000).await;
        assert_eq!(t.did().last().unwrap(), "pause");
        t.settle(10_000).await;
        assert_eq!(t.did().iter().filter(|d| *d == "pause").count(), 1);
        t.server.fails.set(false);
        t.settle(8_000).await;
        assert_eq!(t.requests(), [Tell::Join("group".into())], "every join stops the others for a moment");
        t.hears(joined()).await;
        t.hears(queue(0, 40_000, 2, false)).await;
        assert_eq!(t.did().last().unwrap(), "load first 40000");
        t.settle(10_000).await;
        assert_eq!(t.requests().len(), 1);
    });
}

#[test]
fn a_player_the_server_dropped_joins_again() {
    group(async |t| {
        t.playing().await;
        t.hears(Event::NotInGroup).await;
        t.hears(Event::NotInGroup).await;
        assert_eq!((t.requests(), t.did()), (vec![Tell::Join("group".into())], vec![]));
        assert_eq!(t.session.state().group.unwrap().name, "Movie night");
    });
}

#[test]
fn a_new_connection_asks_once_to_be_back() {
    group(async |t| {
        t.playing().await;
        t.up(false);
        t.up(true);
        t.settle(20_000).await;
        assert_eq!(t.requests(), [Tell::Join("group".into())]);
    });
}

/// It breaks again before the server answered: what was asked on the old one is lost.
#[test]
fn a_connection_that_breaks_twice_asks_on_each() {
    group(async |t| {
        t.playing().await;
        for _ in 0..2 {
            t.up(false);
            t.up(true);
            t.settle(10).await;
        }
        assert_eq!(t.requests().len(), 2);
        t.hears(joined()).await;
        t.hears(queue(0, 7_000, 2, false)).await;
        t.settle(20_000).await;
        assert_eq!((t.did(), t.requests().len()), (vec!["load first 7000".to_owned()], 2));
    });
}

#[test]
fn a_join_the_server_does_not_take_is_asked_again() {
    group(async |t| {
        t.playing().await;
        t.server.fails.set(true);
        t.up(true);
        t.settle(1_000).await;
        t.server.fails.set(false);
        t.settle(3_000).await;
        assert_eq!(t.requests(), [Tell::Join("group".into())]);
    });
}

#[test]
fn without_a_connection_there_is_nobody_to_answer_a_join() {
    group(async |t| {
        t.playing().await;
        t.up(false);
        t.server.fails.set(true);
        t.settle(20_000).await;
        t.server.fails.set(false);
        t.settle(20_000).await;
        assert!(t.requests().is_empty());
        t.up(true);
        t.settle(0).await;
        assert_eq!(t.requests(), [Tell::Join("group".into())]);
    });
}

#[test]
fn what_was_pressed_on_a_lost_connection_does_not_move_the_group_later() {
    group(async |t| {
        t.playing().await;
        t.server.stuck.set(true);
        t.session.user_play();
        t.settle(0).await;
        t.session.user_seek(9_000);
        t.up(false);
        t.server.stuck.set(false);
        t.settle(5).await;
        assert_eq!(t.requests(), [Tell::Play]);
    });
}

/// The user does not want to be brought back: what plays goes on alone.
#[test]
fn without_rejoining_a_lost_connection_is_the_end() {
    type Loses = fn(&Trial);
    let ways: [(Loses, u64); 3] = [(|t| t.up(false), 0), (|t| t.session.on_event(Event::NotInGroup), 0), (|t| t.server.fails.set(true), 20_000)];
    for (loses, after) in ways {
        group(async |t| {
            t.rejoins.set(false);
            t.playing().await;
            t.now(Play, 0).await;
            t.player.did.borrow_mut().clear();
            loses(&t);
            t.settle(after).await;
            assert_eq!((t.did(), t.messages()), (vec!["release true".to_owned()], vec![Message::Lost]));
            assert_eq!(t.session.state(), State::default());
            t.player.did.borrow_mut().clear();
            t.server.fails.set(false);
            t.up(true);
            t.settle(20_000).await;
            // The server may not have noticed, and the others would wait for this player for ever.
            assert_eq!((t.requests(), t.did()), (vec![Tell::Leave], vec![]));
        });
    }
}

#[test]
fn who_comes_back_by_hand_after_a_lost_connection_stays() {
    group(async |t| {
        t.rejoins.set(false);
        t.playing().await;
        t.server.fails.set(true);
        t.up(false);
        t.settle(10_000).await;
        t.forgets();
        t.server.fails.set(false);
        t.up(true);
        t.session.join("group".into()).await.unwrap();
        t.hears(joined()).await;
        t.settle(20_000).await;
        assert_eq!(t.requests(), [Tell::Join("group".into())]);
        assert!(t.session.state().group.is_some());
    });
}

#[test]
fn leaving_is_not_undone_by_a_join_on_its_way() {
    group(async |t| {
        t.playing().await;
        assert_eq!(t.session.leave().await, Ok(()));
        assert_eq!(t.did(), ["release true"]);
        t.hears(joined()).await;
        t.hears(queue(0, 0, 2, false)).await;
        assert_eq!((t.session.state(), t.requests()), (State::default(), vec![Tell::Leave; 2]), "the server has to know");
        t.session.join("group".into()).await.unwrap();
        t.hears(joined()).await;
        assert_eq!(t.session.state().group.unwrap().name, "Movie night");
    });
}

#[test]
fn a_group_that_went_on_to_something_this_user_may_not_see_is_over_here() {
    group(async |t| {
        t.playing().await;
        t.hears(Event::NoAccess).await;
        assert_eq!(t.messages(), [Message::NoAccess]);
        t.up(true);
        t.hears(Event::NoAccess).await;
        t.settle(10_000).await;
        assert_eq!((t.session.state(), t.messages()), (State::default(), vec![Message::NoAccess, Message::NoAccessToGroup]));
    });
}

#[test]
fn who_joins_a_group_that_waits_sees_that() {
    with(async |t| {
        t.hears(Event::Joined(Group { state: G::Waiting, ..the_group() })).await;
        assert!(t.session.state().waiting);
        t.settle(10_000).await;
        assert!(t.session.state().can_play_anyway);
    });
}

#[test]
fn joining_the_same_group_again_keeps_the_player_open() {
    group(async |t| {
        t.playing().await;
        t.hears(joined()).await;
        assert_eq!(t.session.state().playing.as_deref(), Some("first"));
        t.hears(Event::Joined(Group { id: "other".into(), ..the_group() })).await;
        assert_eq!(t.session.state().playing, None);
    });
}

#[test]
fn a_request_without_an_answer_does_not_stop_the_next() {
    group(async |t| {
        t.server.fails.set(true);
        t.session.user_play();
        t.settle(0).await;
        t.server.fails.set(false);
        t.session.user_pause();
        t.settle(0).await;
        assert_eq!(t.requests(), [Tell::Pause]);
    });
}

/// Another quality, or another version: the same item from the start.
#[test]
fn a_player_that_has_its_item_anew_does_what_the_group_does() {
    group(async |t| {
        t.playing().await;
        t.session.again();
        t.settle(0).await;
        assert_eq!(t.reports(), [(true, 0)]);
        t.now(Play, 0).await;
        t.settle(4_000).await;
        t.player.did.borrow_mut().clear();
        t.session.again();
        t.settle(0).await;
        assert_eq!(t.did(), ["seek 4250", "play"]);
        t.now(Pause, 4_100).await;
        t.player.did.borrow_mut().clear();
        t.session.again();
        t.settle(0).await;
        assert_eq!(t.did(), ["pause", "seek 4100"]);
    });
}

#[test]
fn what_the_group_does_is_told_at_its_moment_but_not_what_is_only_caught_up() {
    let did = Rc::new(RefCell::new(Vec::new()));
    with(async |t| {
        let said = did.clone();
        let session = Session::new(Wire(t.server.clone(), t.began), || true, move |m| {
            if let Message::Did(c) = m {
                said.borrow_mut().push(c.kind);
            }
        });
        let t = Trial { session, ..t };
        t.attach();
        t.hears(joined()).await;
        t.player.load_ms.set(1_000);
        t.hears(queue(0, 0, 1, false)).await;
        t.now(Play, 0).await;
        t.settle(1_000).await;
        assert!(did.borrow().is_empty() && t.did().contains(&"play".to_owned()));
        t.hears(t.command(Pause, t.server_now() + 400, 3_000)).await;
        t.settle(399).await;
        assert!(did.borrow().is_empty());
        t.settle(1).await;
        t.now(Seek, 9_000).await;
        assert_eq!(*did.borrow(), [Pause, Seek]);
        // Whoever is ready before the others is told to pause, and stands still already.
        t.now(Pause, 9_000).await;
        assert_eq!(*did.borrow(), [Pause, Seek]);
    });
}
