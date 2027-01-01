//! This player's place in a group. What the user presses goes to the server; what the group then
//! does comes back as an [`Event`], and the player that is held does it at the moment the server
//! says.
//!
//! All of it is on the player's thread.

use std::cell::{Cell, RefCell};
use std::future::Future;
use std::pin::Pin;
use std::rc::Rc;
use std::time::Duration;

use tokio::sync::{mpsc, oneshot, watch};
use tokio::time::{Instant, sleep, timeout};

use super::model::{Command, CommandKind, Entry, Event, Group, GroupState, Queue};
use super::rules::{Clock, Fix, accepts, fix, position_at};
use crate::video::core::Task;

pub type Doing<T> = Pin<Box<dyn Future<Output = T>>>;

/// What is asked of the server, or told to it. It only asks: what the group does then comes back to
/// every player in it, also to the one that asked.
#[derive(Clone, Debug, PartialEq)]
pub enum Tell {
    /// Makes a group and joins it.
    Create(String),
    Join(String),
    Leave,
    /// Starts these items. The server says nothing when it refuses, as when somebody in the group
    /// may not see one of them.
    Queue { items: Vec<String>, at: usize, position_ms: i64 },
    Play,
    Pause,
    Stop,
    Seek(i64),
    /// The one after this entry; nothing happens when the group is past it already.
    Next(String),
    Previous(String),
    /// Whether the group goes on without waiting for this player.
    IgnoreWait(bool),
    Report(Report),
    /// How long a message takes to here: the server plans its commands with it.
    Ping(i64),
}

/// Whether this player can play on; the group waits for one that cannot.
#[derive(Clone, Debug, PartialEq)]
pub struct Report {
    pub ready: bool,
    /// By the server's clock.
    pub at_ms: i64,
    pub position_ms: i64,
    pub playing: bool,
    pub entry: String,
}

/// The server's side, as [`Session`] needs it.
pub trait Server {
    fn tell(&self, what: Tell) -> Doing<Result<(), String>>;
    fn groups(&self) -> Doing<Result<Vec<Group>, String>>;
    /// When it got the question and when it answered, by its own clock.
    fn time(&self) -> Doing<Result<(i64, i64), String>>;
}

/// Why an item of the group is not there.
#[derive(Clone, Debug, PartialEq)]
pub enum NotLoaded {
    /// The server did not give it. It may later.
    NoAnswer(String),
    /// It does not play here.
    Unplayable(String),
}

/// The player that a group has.
pub trait Held {
    fn position_ms(&self) -> i64;
    fn is_playing(&self) -> bool;
    /// Not while its sound goes out untouched.
    fn speed_works(&self) -> bool;
    /// How long after "play" it moves.
    fn start_delay_ms(&self) -> i64;
    fn play(&self);
    fn pause(&self);
    fn seek_to(&self, ms: i64);
    fn set_speed(&self, factor: f64);
    /// Opens it, paused at this place. It is done when a picture is there.
    fn load(&self, item: &str, ms: i64) -> Doing<Result<(), NotLoaded>>;
    /// The group has it no longer. `goes_on`: what plays is not to stop for that.
    fn release(&self, goes_on: bool);
}

#[derive(Clone, Debug, PartialEq)]
pub struct State {
    pub group: Option<Group>,
    /// The group waits for somebody who is not ready.
    pub waiting: bool,
    /// For so long that going on without them is offered.
    pub can_play_anyway: bool,
    /// Not after the user closed the player: the others play on.
    pub following: bool,
    /// The item the group plays.
    pub playing: Option<String>,
}

impl Default for State {
    fn default() -> Self {
        Self { group: None, waiting: false, can_play_anyway: false, following: true, playing: None }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Message {
    PersonJoined(String),
    PersonLeft(String),
    /// Somebody started this while this player does not follow.
    Started(String),
    /// The group did this at this moment.
    Did(Command),
    GroupGone,
    /// Somebody in the group may not see it, as far as the server says.
    NoAccess,
    /// This account may not see what the group plays, so it cannot be in it.
    NoAccessToGroup,
    /// This item does not play here.
    CannotPlay,
    /// The connection broke, and the user does not want to be brought back.
    Lost,
}

const QUEUE: Duration = Duration::from_secs(5);
const STALL: Duration = Duration::from_secs(3);
const PLAY_ANYWAY: Duration = Duration::from_secs(10);
const CHECK: Duration = Duration::from_secs(1);
const SEEK_FROM: i64 = 400;
const QUICK: u32 = 3;
const CLOCK_QUICK: Duration = Duration::from_secs(1);
const CLOCK: Duration = Duration::from_secs(15);
const CLOCK_AGAIN: Duration = Duration::from_secs(2);
const LOST_AFTER: u32 = 2;
const REJOIN: Duration = Duration::from_secs(3);
const LOAD_TRIES: u32 = 3;
const LOAD_AGAIN: Duration = Duration::from_secs(3);

/// Work that is there once: a new one takes the place of the old one.
#[derive(Default)]
struct Job(RefCell<Option<Task>>);

impl Job {
    fn set(&self, work: impl Future<Output = ()> + 'static) {
        self.stop();
        *self.0.borrow_mut() = Some(Task::new(work));
    }

    fn stop(&self) {
        // (Nothing of it is run before the next time it waits.)
        let old = self.0.borrow_mut().take();
        drop(old);
    }

    fn runs(&self) -> bool {
        self.0.borrow().as_ref().is_some_and(|t| !t.is_over())
    }
}

#[derive(Default)]
struct Jobs {
    sends: Job,
    clock: Job,
    rejoin: Job,
    /// Says that this player is gone, until the server has heard it.
    leaves: Job,
    load: Job,
    command: Job,
    speed: Job,
    buffering: Job,
    waiting: Job,
}

/// What is known of the group's playback.
#[derive(Default)]
struct Known {
    joined_at: i64,
    clock: Clock,
    queue: Option<Queue>,
    last: Option<Command>,
    /// The last command from before the clock was ready.
    early: Option<Command>,
    /// The entry whose end was told: it is told once.
    ended: Option<String>,
    /// Waits for the clock, with a moment of this computer's.
    reports: Vec<Report>,
}

impl Known {
    fn current(&self) -> Option<&Entry> {
        self.queue.as_ref()?.current()
    }
}

struct Inner {
    server: Box<dyn Server>,
    /// Whether the user wants to be brought back after a lost connection.
    rejoins: Box<dyn Fn() -> bool>,
    say: Box<dyn Fn(Message)>,
    state: watch::Sender<State>,
    began: Instant,
    held: RefCell<Option<Rc<dyn Held>>>,
    known: RefCell<Known>,
    /// Told by the next queue, for [`Session::start`].
    arrived: RefCell<Option<oneshot::Sender<()>>>,
    /// One after the other: a seek must not get there before the pause in front of it.
    out: mpsc::UnboundedSender<(u32, Tell)>,
    /// Goes up when what still waits to be sent is not to be sent any more.
    generation: Cell<u32>,
    /// Whether the server's messages get here.
    connected: Cell<bool>,
    /// Asked to be back in the group, and not told yet that this player is.
    rejoining: Cell<bool>,
    /// The group that was left last: a join on its way may still be answered.
    left: RefCell<Option<String>>,
    clock_failures: Cell<u32>,
    /// The group sought, and waits to hear that this player is there.
    seeking: Cell<bool>,
    told_stall: Cell<bool>,
    last_seek: Cell<Option<Instant>>,
    jobs: Jobs,
}

/// It ends with this.
pub struct Session(Rc<Inner>);

impl Drop for Session {
    fn drop(&mut self) {
        let jobs = &self.0.jobs;
        for job in [&jobs.sends, &jobs.clock, &jobs.rejoin, &jobs.leaves, &jobs.load, &jobs.command, &jobs.speed, &jobs.buffering, &jobs.waiting] {
            job.stop();
        }
    }
}

impl Session {
    pub fn new(server: impl Server + 'static, rejoins: impl Fn() -> bool + 'static, say: impl Fn(Message) + 'static) -> Self {
        let (out, mut waits) = mpsc::unbounded_channel::<(u32, Tell)>();
        let inner = Rc::new(Inner {
            server: Box::new(server),
            rejoins: Box::new(rejoins),
            say: Box::new(say),
            state: watch::Sender::new(State::default()),
            began: Instant::now(),
            held: RefCell::default(),
            known: RefCell::default(),
            arrived: RefCell::default(),
            out,
            generation: Cell::default(),
            connected: Cell::new(true),
            rejoining: Cell::default(),
            left: RefCell::default(),
            clock_failures: Cell::default(),
            seeking: Cell::default(),
            told_stall: Cell::default(),
            last_seek: Cell::default(),
            jobs: Jobs::default(),
        });
        let this = inner.clone();
        inner.jobs.sends.set(async move {
            while let Some((generation, what)) = waits.recv().await {
                if generation == this.generation.get()
                    && let Err(e) = this.server.tell(what).await
                {
                    log::warn!("group: the server did not take a request: {e}");
                }
            }
        });
        Self(inner)
    }

    pub fn watch(&self) -> watch::Receiver<State> {
        self.0.state.subscribe()
    }

    pub fn state(&self) -> State {
        self.0.state.borrow().clone()
    }

    // ------------------------------------------------------------------ the group

    pub async fn groups(&self) -> Result<Vec<Group>, String> {
        self.0.server.groups().await
    }

    pub async fn create(&self, name: String) -> Result<(), String> {
        self.0.jobs.leaves.stop();
        self.0.server.tell(Tell::Create(name)).await
    }

    pub async fn join(&self, id: String) -> Result<(), String> {
        *self.0.left.borrow_mut() = None;
        self.0.jobs.leaves.stop();
        self.0.server.tell(Tell::Join(id)).await
    }

    /// At once here, whether or not the server can be told.
    pub async fn leave(&self) -> Result<(), String> {
        self.0.end(true);
        self.0.server.tell(Tell::Leave).await
    }

    /// Starts these for everybody. False when the group did not get them: the server refuses without
    /// a word when somebody may not see one of them. A player that did not follow does from the new
    /// queue on, and not before: until then the group plays what this user closed.
    pub async fn start(&self, items: Vec<String>, at: usize, position_ms: i64) -> Result<bool, String> {
        if self.0.state.borrow().group.is_none() {
            return Ok(false);
        }
        let (told, arrived) = oneshot::channel();
        *self.0.arrived.borrow_mut() = Some(told);
        let asked = self.0.server.tell(Tell::Queue { items, at, position_ms }).await;
        if asked.is_err() {
            *self.0.arrived.borrow_mut() = None;
        }
        asked?;
        match timeout(QUEUE, arrived).await {
            Ok(Ok(())) => Ok(true),
            // Another start took its place, and says itself how that went.
            Ok(Err(_)) => Ok(false),
            Err(_) => {
                self.0.arrived.borrow_mut().take();
                (self.0.say)(Message::NoAccess);
                Ok(false)
            }
        }
    }

    /// Whether the server's messages get here. It drops a player whose connection breaks, and what
    /// it said meanwhile is lost: each new connection starts over in the group. Asked once for each,
    /// as every join stops the others for a moment.
    pub fn on_connection(&self, up: bool) {
        self.0.connected.set(up);
        if !(self.0.rejoins)() {
            // (Also when only the new connection was heard of.)
            self.0.lost();
        } else if up {
            self.0.rejoin();
        } else {
            self.0.drop_waiting();
        }
    }

    /// Some of the server's messages did not get here, on a connection that stands: everything is
    /// asked for again.
    pub fn on_missed(&self) {
        self.0.rejoin();
    }

    // ------------------------------------------------------------------ what the user presses

    pub fn user_play(&self) {
        self.0.send(Tell::Play);
    }

    /// Also here at once: the group's pause then puts everybody at one place.
    pub fn user_pause(&self) {
        if let Some(held) = self.0.held() {
            held.pause();
        }
        self.0.send(Tell::Pause);
    }

    pub fn user_seek(&self, ms: i64) {
        self.0.send(Tell::Seek(ms));
    }

    pub fn user_next(&self) {
        if let Some(entry) = self.0.current() {
            self.0.send(Tell::Next(entry.id));
        }
    }

    pub fn user_previous(&self) {
        if let Some(entry) = self.0.current() {
            self.0.send(Tell::Previous(entry.id));
        }
    }

    /// Stops it for everybody.
    pub fn user_stop(&self) {
        self.0.send(Tell::Stop);
    }

    // ------------------------------------------------------------------ the player

    /// The player is there: it follows the group from here on.
    pub fn attach(&self, held: Rc<dyn Held>) {
        *self.0.held.borrow_mut() = Some(held);
        if self.0.state.borrow().group.is_none() {
            return;
        }
        let playing = self.0.state.borrow().playing.clone();
        let plays = playing.is_some();
        self.0.follow(playing);
        if plays {
            self.0.load();
        }
    }

    /// The player is gone. The others play on, unless the group stopped anyway.
    pub fn detach(&self) {
        self.0.stop_commands();
        *self.0.held.borrow_mut() = None;
        let goes_on = self.0.state.borrow().group.is_some() && self.0.state.borrow().playing.is_some();
        if goes_on {
            self.0.stop_following();
        }
    }

    /// The item of the group breaks off here again and again: the others play on.
    pub fn give_up(&self) {
        self.0.stop_commands();
        self.0.stop_following();
        (self.0.say)(Message::CannotPlay);
    }

    pub fn is_held(&self) -> bool {
        self.0.held.borrow().is_some()
    }

    /// What the group plays is on its way here.
    pub fn is_loading(&self) -> bool {
        self.0.jobs.load.runs()
    }

    /// The queue of the group, and which of it plays.
    pub fn queue(&self) -> Option<Queue> {
        self.0.known.borrow().queue.clone()
    }

    /// The player waits for data.
    pub fn on_buffering(&self) {
        let this = self.0.clone();
        if this.state.borrow().group.is_none() || this.jobs.load.runs() || this.seeking.get() || this.told_stall.get() {
            return;
        }
        self.0.jobs.buffering.set(async move {
            sleep(STALL).await;
            this.told_stall.set(true);
            this.report(false);
        });
    }

    /// It has data, or is where a seek led.
    pub fn on_ready(&self) {
        self.0.jobs.buffering.stop();
        if self.0.state.borrow().group.is_none() || self.0.jobs.load.runs() {
            return;
        }
        // (Both are over.)
        if self.0.seeking.take() | self.0.told_stall.take() {
            self.0.report(true);
        }
    }

    /// The player has the same item anew, as with another quality: it does again what the group
    /// does.
    pub fn again(&self) {
        let last = self.0.known.borrow().last.clone();
        if self.0.jobs.load.runs() || !self.is_held() {
            return;
        }
        match last {
            Some(last) => self.0.run(last, false),
            None => self.0.report(true),
        }
    }

    /// Every player gets to the end, and the server goes on for the first that says so.
    pub fn on_ended(&self, item: &str) {
        let told = {
            let mut known = self.0.known.borrow_mut();
            let Some(entry) = known.current().filter(|e| e.item == item && known.ended.as_ref() != Some(&e.id)).cloned() else { return };
            let last = known.queue.as_ref().is_some_and(|q| q.at == q.entries.len().checked_sub(1));
            known.ended = Some(entry.id.clone());
            if last { Tell::Stop } else { Tell::Next(entry.id) }
        };
        self.0.send(told);
    }

    // ------------------------------------------------------------------ what the server says

    pub fn on_event(&self, event: Event) {
        let this = &self.0;
        let of_the_group = matches!(event, Event::Queue(_) | Event::Command(_) | Event::State(_) | Event::PersonJoined(_) | Event::PersonLeft(_));
        if of_the_group && this.state.borrow().group.is_none() {
            return;
        }
        match event {
            Event::Joined(group) => this.joined(group),
            Event::Queue(queue) => this.queue(queue),
            Event::Command(command) => this.command(command),
            Event::State(state) => this.group_is(state),
            Event::PersonJoined(name) => {
                this.change_group(|g| {
                    if !g.people.contains(&name) {
                        g.people.push(name.clone());
                    }
                });
                (this.say)(Message::PersonJoined(name));
            }
            Event::PersonLeft(name) => {
                this.change_group(|g| {
                    if let Some(at) = g.people.iter().position(|n| *n == name) {
                        g.people.remove(at);
                    }
                });
                (this.say)(Message::PersonLeft(name));
            }
            // The answer to a join, unless this player is in the group: then to a queue.
            Event::NoAccess if this.state.borrow().group.is_some() && !this.rejoining.get() => (this.say)(Message::NoAccess),
            Event::NoAccess => {
                this.end(false);
                (this.say)(Message::NoAccessToGroup);
            }
            Event::Left => this.end(false),
            // Dropped when the connection broke. When the group is over, joining it says so.
            Event::NotInGroup if this.rejoining.get() => {}
            Event::NotInGroup if (this.rejoins)() => this.rejoin(),
            Event::NotInGroup => this.lost(),
            Event::GroupGone => {
                this.end(false);
                (this.say)(Message::GroupGone);
            }
        }
    }
}

impl Inner {
    fn now(&self) -> i64 {
        self.began.elapsed().as_millis() as i64
    }

    fn server_now(&self) -> i64 {
        self.known.borrow().clock.to_server(self.now())
    }

    fn held(&self) -> Option<Rc<dyn Held>> {
        self.held.borrow().clone()
    }

    fn current(&self) -> Option<Entry> {
        self.known.borrow().current().cloned()
    }

    fn change(&self, f: impl FnOnce(&mut State)) {
        self.state.send_if_modified(|state| {
            let before = state.clone();
            f(state);
            *state != before
        });
    }

    fn change_group(&self, f: impl FnOnce(&mut Group)) {
        self.change(|state| {
            if let Some(group) = &mut state.group {
                f(group);
            }
        });
    }

    // ------------------------------------------------------------------ in the group, and back in it

    fn rejoin(self: &Rc<Self>) {
        let Some(id) = self.state.borrow().group.as_ref().map(|g| g.id.clone()) else { return };
        self.drop_waiting();
        self.rejoining.set(true);
        let this = self.clone();
        self.jobs.rejoin.set(async move {
            while let Err(e) = this.server.tell(Tell::Join(id.clone())).await {
                log::warn!("group: could not ask to be back in it: {e}");
                sleep(REJOIN).await;
            }
        });
    }

    /// Without it from here on, as the user wants it. The server may not have noticed that this
    /// player is gone, and the others would wait for it at every seek: it is told once it can be.
    fn lost(self: &Rc<Self>) {
        if self.state.borrow().group.is_none() {
            return;
        }
        self.end(true);
        (self.say)(Message::Lost);
        let this = self.clone();
        self.jobs.leaves.set(async move {
            while let Err(e) = this.server.tell(Tell::Leave).await {
                log::warn!("group: could not say that this player is gone: {e}");
                sleep(REJOIN).await;
            }
        });
    }

    /// Also after a lost connection: the server then says the queue and the rest again.
    fn joined(self: &Rc<Self>, group: Group) {
        if self.left.borrow().as_ref() == Some(&group.id) {
            return self.send(Tell::Leave);
        }
        let again = self.state.borrow().group.as_ref().is_some_and(|g| g.id == group.id);
        self.forget();
        self.known.borrow_mut().joined_at = group.updated_ms;
        let state = group.state;
        // Back in the same group the player stays open for what the server is about to say.
        self.change(|s| {
            s.group = Some(group);
            s.playing.take_if(|_| !again);
        });
        self.jobs.clock.set(self.clone().keep_clock());
        // The server waits for whoever joins, also again.
        if !self.state.borrow().following {
            self.send(Tell::IgnoreWait(true));
        }
        self.group_is(state);
    }

    fn group_is(self: &Rc<Self>, state: GroupState) {
        self.change_group(|g| g.state = state);
        self.jobs.waiting.stop();
        self.change(|s| (s.waiting, s.can_play_anyway) = (state == GroupState::Waiting, false));
        if state == GroupState::Waiting {
            let this = self.clone();
            self.jobs.waiting.set(async move {
                sleep(PLAY_ANYWAY).await;
                this.change(|s| s.can_play_anyway = true);
            });
        }
    }

    fn queue(self: &Rc<Self>, new: Queue) {
        let (entry, is_new, fresh) = {
            let mut known = self.known.borrow_mut();
            if known.queue.as_ref().is_some_and(|q| new.updated_ms <= q.updated_ms) {
                return;
            }
            let before = known.current().cloned();
            let fresh = new.new;
            known.queue = Some(new);
            let entry = known.current().cloned();
            let is_new = entry.is_some() && (entry != before || fresh);
            if is_new {
                known.ended = None;
                // One that waits for the clock was for what the group had before.
                known.early.take_if(|command| command.kind == CommandKind::Stop);
            }
            (entry, is_new, fresh)
        };
        let started_here = self.arrived.borrow_mut().take().is_some_and(|a| a.send(()).is_ok());
        let playing = entry.map(|e| e.item);
        // A player that is there and does not follow has an item that does not play here. The next
        // one may.
        if started_here || (is_new && self.held.borrow().is_some()) {
            self.follow(playing.clone());
        } else {
            self.change(|s| s.playing = playing.clone());
        }
        let Some(item) = playing.filter(|_| is_new) else { return };
        if self.state.borrow().following {
            self.load();
        } else if fresh {
            (self.say)(Message::Started(item));
        }
    }

    fn command(self: &Rc<Self>, command: Command) {
        let (runs, same) = {
            let mut known = self.known.borrow_mut();
            if !known.clock.is_ready() {
                known.early = Some(command);
                return;
            }
            let runs = accepts(&command, known.last.as_ref(), known.joined_at, known.current().map(|e| e.id.as_str()));
            let same = known.last.as_ref().is_some_and(|last| last.is_same(&command));
            if runs {
                known.last = Some(command.clone());
            }
            (runs, same)
        };
        let loads = self.jobs.load.runs();
        if !runs {
            // Asked to play while the group plays, the server says its last command again. A player
            // that something else paused has to catch up then.
            let paused = !loads && self.held().is_some_and(|held| !held.is_playing());
            if same && paused && command.kind == CommandKind::Play && command.at_ms <= self.server_now() {
                self.run(command, false);
            }
        } else if command.kind == CommandKind::Stop {
            self.stop_commands();
            if let Some(held) = self.held() {
                held.pause();
            }
            self.known.borrow_mut().queue = None;
            self.change(|s| s.playing = None);
        } else if !loads {
            // (While the item loads, that ends with the newest command.)
            self.run(command, true);
        }
    }

    // ------------------------------------------------------------------ following it

    fn load(self: &Rc<Self>) {
        let (Some(held), Some(entry)) = (self.held(), self.current()) else { return };
        self.stop_commands();
        let (before, position) = {
            let known = self.known.borrow();
            let now = known.clock.to_server(self.now());
            let there = known.last.as_ref().filter(|last| last.entry == entry.id && known.clock.is_ready()).map(|last| position_at(last, now));
            (known.last.clone(), there.or(known.queue.as_ref().map(|q| q.start_ms)).unwrap_or(0))
        };
        let this = self.clone();
        self.jobs.load.set(async move {
            let mut tries = 0;
            while let Err(e) = held.load(&entry.item, position).await {
                tries += 1;
                let online = this.connected.get() && this.clock_failures.get() == 0;
                if online && (matches!(e, NotLoaded::Unplayable(_)) || tries >= LOAD_TRIES) {
                    log::warn!("group: its item does not play here: {e:?}");
                    this.stop_following();
                    return (this.say)(Message::CannotPlay);
                }
                log::warn!("group: could not get its item, trying again: {e:?}");
                sleep(LOAD_AGAIN).await;
            }
            this.jobs.load.stop();
            let last = this.known.borrow().last.clone();
            match last.filter(|last| before.as_ref() != Some(last)) {
                Some(meanwhile) => this.run(meanwhile, false),
                None => this.report(true),
            }
        });
    }

    /// Does what the group does, at its moment. `tell`: somebody did it just now.
    fn run(self: &Rc<Self>, command: Command, tell: bool) {
        let Some(held) = self.held() else { return };
        self.end_speed();
        self.jobs.buffering.stop();
        self.seeking.set(false);
        let this = self.clone();
        self.jobs.command.set(async move {
            let wait = this.known.borrow().clock.to_local(command.at_ms) - this.now();
            let until = |ms: i64| sleep(Duration::from_millis(ms.max(0) as u64));
            let did = || {
                if tell {
                    (this.say)(Message::Did(command.clone()));
                }
            };
            match command.kind {
                CommandKind::Play => {
                    let wait = wait - held.start_delay_ms();
                    if wait >= 0 {
                        if (held.position_ms() - command.position_ms).abs() > SEEK_FROM {
                            this.seek(&*held, command.position_ms);
                        }
                        until(wait).await;
                    } else {
                        this.seek(&*held, position_at(&command, this.server_now() + held.start_delay_ms()));
                    }
                    held.play();
                    did();
                    this.keep_in_step(held, command).await;
                }
                CommandKind::Seek => {
                    until(wait).await;
                    held.pause();
                    this.seeking.set(true);
                    this.seek(&*held, command.position_ms);
                    did();
                }
                CommandKind::Pause | CommandKind::Stop => {
                    until(wait).await;
                    // (At a start the server tells everybody to, who is ready before the others.)
                    let played = held.is_playing();
                    held.pause();
                    this.seek(&*held, command.position_ms);
                    if played {
                        did();
                    }
                }
            }
        });
    }

    async fn keep_in_step(self: Rc<Self>, held: Rc<dyn Held>, command: Command) {
        loop {
            sleep(CHECK).await;
            // Not while it stalls or its speed is changed already: both change how far it is off.
            if !held.is_playing() || self.told_stall.get() || self.jobs.speed.runs() || self.jobs.buffering.runs() {
                continue;
            }
            let (expected, actual) = (position_at(&command, self.server_now()), held.position_ms());
            log::debug!("group: {} ms behind it", expected - actual);
            let ago = self.last_seek.get().map_or(Duration::MAX, |at| at.elapsed());
            match fix(expected, actual, ago, held.speed_works()) {
                Fix::None => {}
                Fix::Seek { to_ms } => self.seek(&*held, to_ms),
                Fix::Speed { factor, for_ms } => {
                    held.set_speed(factor);
                    let held = held.clone();
                    self.jobs.speed.set(async move {
                        sleep(Duration::from_millis(for_ms)).await;
                        held.set_speed(1.);
                    });
                }
            }
        }
    }

    fn seek(&self, held: &dyn Held, ms: i64) {
        self.last_seek.set(Some(Instant::now()));
        held.seek_to(ms);
    }

    fn end_speed(&self) {
        if self.jobs.speed.runs()
            && let Some(held) = self.held()
        {
            held.set_speed(1.);
        }
        self.jobs.speed.stop();
    }

    // ------------------------------------------------------------------ the server's clock

    async fn keep_clock(self: Rc<Self>) {
        let mut measured = 0;
        self.clock_failures.set(0);
        loop {
            let sent = self.now();
            match self.server.time().await {
                Ok((received, answered)) => {
                    let (ready, ping) = {
                        let mut known = self.known.borrow_mut();
                        let ready = !known.clock.is_ready();
                        known.clock.add(sent, received, answered, self.now());
                        (ready, known.clock.ping_ms())
                    };
                    measured += 1;
                    if ready {
                        self.clock_ready();
                    }
                    self.send(Tell::Ping(ping));
                    let was_lost = self.clock_failures.replace(0) >= LOST_AFTER;
                    // Without a connection the answer would be lost: the next one asks.
                    if was_lost && self.connected.get() && !self.rejoining.get() {
                        self.rejoin();
                    }
                }
                Err(e) => {
                    log::warn!("group: no answer about the server's time: {e}");
                    self.clock_failures.set(self.clock_failures.get() + 1);
                    // Commands get lost as well by now: rather stand still than play on alone.
                    if self.clock_failures.get() == LOST_AFTER {
                        if !(self.rejoins)() {
                            return self.lost();
                        }
                        if let Some(held) = self.held() {
                            held.pause();
                        }
                        self.drop_waiting();
                    }
                }
            }
            sleep(match self.clock_failures.get() {
                0 if measured < QUICK => CLOCK_QUICK,
                0 => CLOCK,
                _ => CLOCK_AGAIN,
            })
            .await;
        }
    }

    fn clock_ready(self: &Rc<Self>) {
        let (early, reports) = {
            let mut known = self.known.borrow_mut();
            (known.early.take(), std::mem::take(&mut known.reports))
        };
        reports.into_iter().for_each(|report| self.send_report(report));
        if let Some(early) = early {
            self.command(early);
        }
    }

    // ------------------------------------------------------------------ telling the server

    fn send(&self, what: Tell) {
        // (It ends only with the session.)
        let _ = self.out.send((self.generation.get(), what));
    }

    /// What was asked of a group on a lost connection must not move the others later.
    fn drop_waiting(&self) {
        self.generation.set(self.generation.get() + 1);
    }

    /// With the place and the moment of now, sent once the server's clock is known.
    fn report(&self, ready: bool) {
        let (Some(held), Some(entry)) = (self.held(), self.current()) else { return };
        let report = Report { ready, at_ms: self.now(), position_ms: held.position_ms(), playing: held.is_playing(), entry: entry.id };
        if self.known.borrow().clock.is_ready() {
            self.send_report(report);
        } else {
            self.known.borrow_mut().reports.push(report);
        }
    }

    fn send_report(&self, report: Report) {
        let at_ms = self.known.borrow().clock.to_server(report.at_ms);
        self.send(Tell::Report(Report { at_ms, ..report }));
    }

    /// In one step with what plays: who watches the state never sees the old item followed.
    fn follow(&self, playing: Option<String>) {
        let before = self.state.borrow().following;
        self.change(|s| (s.following, s.playing) = (true, playing));
        if !before {
            self.send(Tell::IgnoreWait(false));
        }
    }

    fn stop_following(&self) {
        if self.state.borrow().following {
            self.change(|s| s.following = false);
            self.send(Tell::IgnoreWait(true));
        }
    }

    // ------------------------------------------------------------------ the end of it

    fn stop_commands(&self) {
        self.end_speed();
        self.jobs.load.stop();
        self.jobs.command.stop();
        self.jobs.buffering.stop();
        self.seeking.set(false);
        self.told_stall.set(false);
    }

    /// Drops what is known of the group's playback.
    fn forget(&self) {
        self.stop_commands();
        self.jobs.clock.stop();
        self.jobs.rejoin.stop();
        self.jobs.waiting.stop();
        self.rejoining.set(false);
        *self.known.borrow_mut() = Known::default();
    }

    /// The group is over here. `goes_on`: what plays is not to stop for that.
    fn end(&self, goes_on: bool) {
        let Some(id) = self.state.borrow().group.as_ref().map(|g| g.id.clone()) else { return };
        *self.left.borrow_mut() = Some(id);
        self.forget();
        self.drop_waiting();
        let held = self.held.borrow_mut().take();
        self.state.send_replace(State::default());
        if let Some(held) = held {
            held.release(goes_on);
        }
    }
}

#[cfg(test)]
#[path = "session_tests.rs"]
mod tests;
