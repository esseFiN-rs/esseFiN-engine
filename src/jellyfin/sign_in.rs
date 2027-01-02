//! The sign-in service: which server, and who.
//!
//! Every command returns at once. What it does goes on in the background, and what a window has
//! to show is in [`SignIn::watch`]. A newer command ends what an older one was doing: each has a
//! number, its turn, and nothing is shown or kept for a turn that is over.
//!
//! The keychain may ask the user for a password of its own and take as long as that takes. So
//! tokens are read and written one after the other on a thread for them. Nothing waits for it but a
//! start with a kept token, and that only for a while: then the sign-in page is shown.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use jellyfin_api::models::{AuthenticationResult, PublicSystemInfo, QuickConnectDto, UserDto};
use jellyfin_api::{Client, DeviceInfo, discovery};
use tokio::sync::{mpsc, oneshot, watch};
use tokio::task::AbortHandle;
use tokio::time::{sleep, timeout};

use super::home::copy;
use super::account::Account;
use super::connection::{self, AddError, ConnectionMode, ErrorKind, Origin, Outcome, ServerInfo, SignInError};
use super::last_words::LastWords;
use super::live::Live;
use super::marks::Marks;
use super::queued::Queued;
use super::session::{self, Session, SignedIn};
use super::spoilers::Revealed;
use super::tokens::TokenStore;
use crate::runtime;
use crate::settings::Shared;
use crate::settings::app::AppSettings;
use crate::settings::storage::Storage;
use crate::settings::user::UserSettings;

#[derive(Clone)]
pub struct SignIn(Arc<Inner>);

struct Inner {
    storage: Storage,
    app: AppSettings,
    device: DeviceInfo,
    options: Options,
    tokens: mpsc::UnboundedSender<TokenJob>,
    queued: Arc<Queued>,
    state: watch::Sender<SignInState>,
    now: Shared<Now>,
}

type TokenJob = Box<dyn FnOnce(&dyn TokenStore) + Send>;

/// Held while the state changes, and from the look that a change depends on: a turn cannot end, nor
/// anybody be signed in, in between.
#[derive(Default)]
struct Now {
    turn: u64,
    /// Whether this turn is a Quick Connect request, or the sign-in that came of it.
    quick: bool,
    /// What the turn does, if the next one may stop it.
    asking: Option<AbortHandle>,
    /// Counts how often the server list was opened: only the last search fills it.
    search: u64,
    /// Servers of the local network. They may have been saved since.
    found: Vec<ServerInfo>,
    /// Counts the sign-in pages: only the last one is filled by what the server says late.
    page: u64,
    /// The turn of a session that is not remembered: its token is good for nothing after it.
    not_kept: Option<u64>,
}

/// How long the sign-in page waits for what is on it. Then a password can be typed, and the rest is
/// added when it comes.
const PAGE_WAITS: Duration = Duration::from_secs(1);
/// What was not said by then does not come any more.
const PAGE_TIMEOUT: Duration = Duration::from_secs(30);
const SIGN_OUT_TIMEOUT: Duration = Duration::from_secs(5);
/// Marks that are on their way at a sign-out.
const MARKS_TIMEOUT: Duration = Duration::from_secs(30);
const SEARCH: Duration = Duration::from_secs(1);

/// What a window shows until somebody is signed in. Servers are without their tokens.
#[derive(Clone)]
pub enum SignInState {
    Starting,
    Servers { saved: Vec<ServerInfo>, found: Vec<ServerInfo>, busy: bool, problem: Option<Problem> },
    Login { server: ServerInfo, users: Vec<UserDto>, disclaimer: Option<String>, quick_connect: QuickConnect, busy: bool, problem: Option<Problem> },
    CannotConnect { server: ServerInfo, kind: ErrorKind },
    SignedIn(Arc<Session>),
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub enum QuickConnect {
    /// The server does not offer it.
    Off,
    Offered,
    Waiting { code: String },
}

/// What a server says for its sign-in page.
enum OnPage {
    Users(Vec<UserDto>),
    QuickConnect,
    Disclaimer(String),
}

impl OnPage {
    fn add_to(self, state: &mut SignInState) {
        let SignInState::Login { users, disclaimer, quick_connect, .. } = state else { return };
        match self {
            Self::Users(said) => *users = said,
            Self::QuickConnect if *quick_connect == QuickConnect::Off => *quick_connect = QuickConnect::Offered,
            Self::QuickConnect => {}
            Self::Disclaimer(said) => *disclaimer = Some(said),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Problem {
    WrongPassword,
    NotAllowed,
    NoAnswer,
    TooOld,
    NotAServer,
    QuickConnectEnded,
}

pub struct Options {
    /// How often the server is asked whether a Quick Connect request was approved.
    pub quick_connect_every: Duration,
    /// Ask the local network for servers while the server list is shown.
    pub look_for_servers: bool,
    /// How long a kept sign-in is waited for: the keychain may be asking for a password of its own.
    /// After that the sign-in page is shown.
    pub keychain_limit: Duration,
    /// How long a server may take to let somebody in with a kept sign-in, the keychain included.
    pub connect_limit: Duration,
    /// Where home pages are kept for the next start: they go away with the sign-in.
    pub home_pages: Option<PathBuf>,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            quick_connect_every: Duration::from_secs(5),
            look_for_servers: true,
            keychain_limit: Duration::from_secs(8),
            connect_limit: Duration::from_secs(20),
            home_pages: None,
        }
    }
}

impl SignIn {
    pub fn new(storage: Storage, tokens: Arc<dyn TokenStore>, device: DeviceInfo) -> Self {
        Self::with(storage, tokens, device, Options::default())
    }

    pub fn with(storage: Storage, tokens: Arc<dyn TokenStore>, device: DeviceInfo, options: Options) -> Self {
        let (jobs, mut todo) = mpsc::unbounded_channel::<TokenJob>();
        runtime::handle().spawn_blocking(move || {
            while let Some(job) = todo.blocking_recv() {
                job(&*tokens);
            }
        });
        let app = AppSettings::new(storage.clone());
        let (state, now) = (watch::channel(SignInState::Starting).0, Shared::new(Now::default()));
        Self(Arc::new(Inner { storage, app, device, options, tokens: jobs, queued: Arc::default(), state, now }))
    }

    pub fn watch(&self) -> watch::Receiver<SignInState> {
        self.0.state.subscribe()
    }

    // ------------------------------------------------------------ commands

    /// The server used last, or the server list.
    pub fn start(&self) {
        let Some(server) = self.saved().into_iter().next() else { return self.show_servers() };
        let mut now = self.0.now.lock();
        self.next_turn(&mut now, SignInState::Starting);
        self.ask(&mut now, |s, turn| async move { s.connect(turn, server, Origin::Startup).await });
    }

    /// Also in the middle of a start, which ends there.
    pub fn show_servers(&self) {
        let search = {
            let mut now = self.0.now.lock();
            now.search += 1;
            self.to_servers(&mut now, false);
            now.search
        };
        if self.0.options.look_for_servers {
            self.go(|s| async move {
                let answers = discovery::discover(SEARCH).await.unwrap_or_default();
                s.found(search, answers.into_iter().map(from_the_network).collect());
            });
        }
    }

    pub fn add_server(&self, address: &str) {
        let (mut now, address) = (self.0.now.lock(), address.to_owned());
        self.to_servers(&mut now, true);
        self.ask(&mut now, |s, turn| async move {
            match connection::add_server(&s.0.device, &address).await {
                Ok(server) => {
                    let Some(server) = s.in_turn(turn, |_| session::save_server(&s.0.storage, server)) else { return };
                    if server.user_id.is_some() {
                        s.connect(turn, server, Origin::AddServer).await;
                    } else {
                        s.login(turn, server).await;
                    }
                }
                Err(AddError::NoAnswer) => s.refuse(turn, Problem::NoAnswer),
                Err(AddError::NotAServer) => s.refuse(turn, Problem::NotAServer),
                Err(AddError::TooOld) => s.refuse(turn, Problem::TooOld),
            }
        });
    }

    /// One of the servers in the list, saved or found.
    pub fn choose_server(&self, id: &str) {
        let mut now = self.0.now.lock();
        let Some(server) = self.saved().into_iter().chain(now.found.clone()).find(|s| s.id == id) else { return };
        self.to_servers(&mut now, true);
        self.ask(&mut now, |s, turn| async move { s.connect(turn, server, Origin::SelectServer).await });
    }

    pub fn forget_server(&self, id: &str) {
        // (All with the lock: what is being found out about it would write it back.)
        let mut now = self.0.now.lock();
        session::remove_server(&self.0.storage, id);
        self.forget_token(id);
        self.to_servers(&mut now, false);
    }

    /// The server that could not be reached.
    pub fn try_again(&self) {
        let mut now = self.0.now.lock();
        let SignInState::CannotConnect { server, .. } = self.shown() else { return };
        self.next_turn(&mut now, SignInState::Starting);
        self.ask(&mut now, |s, turn| async move { s.connect(turn, server, Origin::Startup).await });
    }

    /// Another server answers at the address: use that one from now on (AUTH-043).
    pub fn connect_anyway(&self) {
        let mut now = self.0.now.lock();
        let SignInState::CannotConnect { server, kind: ErrorKind::Mismatch } = self.shown() else { return };
        self.next_turn(&mut now, SignInState::Starting);
        self.ask(&mut now, |s, turn| async move {
            let new = connection::update_saved_server_id(&s.0.device, &server).await;
            let new = s.in_turn(turn, |_| {
                let new = session::replace_server(&s.0.storage, &server.id, &new?)?;
                s.forget_token(&server.id);
                s.forget_token(&new.id);
                Some(new)
            });
            match new {
                Some(Some(new)) => s.connect(turn, new, Origin::Startup).await,
                Some(None) => s.show(turn, SignInState::CannotConnect { server, kind: ErrorKind::Unavailable }),
                None => {}
            }
        });
    }

    /// Without `remember` the token goes with the program.
    pub fn password(&self, user: &str, password: &str, remember: bool) {
        let Some((turn, server)) = self.at_login(&mut self.0.now.lock(), true) else { return };
        self.0.app.set_enable_auto_login(remember);
        let (user, password) = (user.to_owned(), password.to_owned());
        self.go(|s| async move {
            let Some(client) = s.client(&server) else { return s.login_says(turn, Problem::NoAnswer) };
            match connection::sign_in(&client, &user, &password).await {
                Ok(auth) => s.authenticated(turn, server, client, auth, remember).await,
                Err(SignInError::InvalidUser) => s.login_says(turn, Problem::WrongPassword),
                Err(SignInError::Unauthorized) => s.login_says(turn, Problem::NotAllowed),
                Err(SignInError::Connection(e)) => {
                    log::warn!("sign-in: {e}");
                    s.login_says(turn, Problem::NoAnswer);
                }
            }
        });
    }

    /// Shows a code, to be approved on a device that is signed in. `remember` as for a
    /// [password](Self::password).
    pub fn quick_connect(&self, remember: bool) {
        let begun = {
            let mut now = self.0.now.lock();
            let begun = self.at_login(&mut now, true);
            now.quick |= begun.is_some();
            begun
        };
        let Some((turn, server)) = begun else { return };
        self.0.app.set_enable_auto_login(remember);
        self.go(|s| async move {
            match s.approved(turn, &server).await {
                Some(Ok((client, auth))) => s.authenticated(turn, server, client, auth, remember).await,
                Some(Err(problem)) => s.login_says(turn, problem),
                None => {}
            }
        });
    }

    /// Also when the approval came first: whoever it signed in is signed out again.
    pub fn cancel_quick_connect(&self) {
        let mut now = self.0.now.lock();
        if now.quick && self.at_login(&mut now, false).is_none() {
            self.leave(&mut now);
        }
    }

    /// The server stays in the list.
    pub fn sign_out(&self) {
        self.leave(&mut self.0.now.lock());
    }

    /// The server takes the token of the session no longer: the device was removed there, or the
    /// password changed. Of many requests that fail the first ends the turn, and with it this.
    fn turned_away(&self, turn: u64) {
        let mut now = self.0.now.lock();
        if now.turn == turn {
            log::info!("the server does not take the sign-in any more");
            self.leave(&mut now);
        }
    }

    fn leave(&self, now: &mut Now) {
        let SignInState::SignedIn(session) = self.shown() else { return };
        session::forget_user(&self.0.storage, &session.server.id);
        super::search::recent::clear(&session);
        self.forget_token(&session.server.id);
        let server = ServerInfo { user_id: None, ..session.server.clone() };
        let page = SignInState::Login {
            server: server.clone(),
            users: Vec::new(),
            disclaimer: None,
            quick_connect: QuickConnect::Off,
            busy: true,
            problem: None,
        };
        now.not_kept = None;
        // (It may be another server than that of the last page, which may still have to say something.)
        now.page += 1;
        self.next_turn(now, page);
        self.give_back(&session.client, Some(&session));
        self.ask(now, |s, turn| async move { s.login(turn, server).await });
    }

    /// For the end of a program: waits until the keychain has what is to be kept or forgotten and
    /// the server knows of a sign-out and of what the user has set, at most so long. A sign-in that
    /// is not remembered ends here. It holds up the thread that calls it, which may be any. False:
    /// something is not done yet.
    pub fn finish(&self, limit: Duration) -> bool {
        if let SignInState::SignedIn(session) = self.shown() {
            // (The end of a session saves what waits with a token of its own.)
            if !self.forget_not_kept(&mut self.0.now.lock()) {
                session.account.hurry();
            }
        }
        self.0.queued.wait(limit)
    }

    // ------------------------------------------------------------ turns

    fn go<F: Future<Output = ()> + Send + 'static>(&self, work: impl FnOnce(Self) -> F) {
        runtime::handle().spawn(work(self.clone()));
    }

    /// Work of the turn that has just begun. The next turn stops it where it is, so it is not for
    /// what is given a token by the server: that has to give it back.
    fn ask<F: Future<Output = ()> + Send + 'static>(&self, now: &mut Now, work: impl FnOnce(Self, u64) -> F) {
        now.asking = Some(runtime::handle().spawn(work(self.clone(), now.turn)).abort_handle());
    }

    fn shown(&self) -> SignInState {
        self.0.state.borrow().clone()
    }

    /// Ends the turn before this one and shows where the new one begins.
    fn next_turn(&self, now: &mut Now, state: SignInState) -> u64 {
        self.forget_not_kept(now);
        now.turn += 1;
        now.quick = false;
        if let Some(old) = now.asking.take() {
            old.abort();
        }
        self.0.state.send_replace(state);
        now.turn
    }

    /// Nobody can use the token of a session that is not remembered once it is over: the server is
    /// told, once. True: it is told now.
    fn forget_not_kept(&self, now: &mut Now) -> bool {
        if now.not_kept.take() == Some(now.turn)
            && let SignInState::SignedIn(session) = self.shown()
        {
            // (What the pages still ask for is refused from now on. That is no sign-out by the
            // server, which would forget what the user searched for.)
            session.client.on_unauthorized(|| ());
            self.give_back(&session.client, Some(&session));
            return true;
        }
        false
    }

    /// None: a newer command has taken over, and nothing was done.
    fn in_turn<T>(&self, turn: u64, f: impl FnOnce(&watch::Sender<SignInState>) -> T) -> Option<T> {
        let now = self.0.now.lock();
        (now.turn == turn).then(|| f(&self.0.state))
    }

    fn show(&self, turn: u64, state: SignInState) {
        self.in_turn(turn, |s| s.send_replace(state));
    }

    /// A new turn on the sign-in page. None: something else is shown.
    fn at_login(&self, now: &mut Now, busy: bool) -> Option<(u64, ServerInfo)> {
        let SignInState::Login { server, users, disclaimer, quick_connect, .. } = self.shown() else { return None };
        let quick_connect = if quick_connect == QuickConnect::Off { QuickConnect::Off } else { QuickConnect::Offered };
        let page = SignInState::Login { server: server.clone(), users, disclaimer, quick_connect, busy, problem: None };
        Some((self.next_turn(now, page), server))
    }

    fn login_says(&self, turn: u64, what: Problem) {
        self.in_turn(turn, |s| {
            s.send_modify(|s| {
                if let SignInState::Login { quick_connect, busy, problem, .. } = s {
                    if let QuickConnect::Waiting { .. } = quick_connect {
                        *quick_connect = QuickConnect::Offered;
                    }
                    (*busy, *problem) = (false, Some(what));
                }
            });
        });
    }

    // ------------------------------------------------------------ servers

    fn saved(&self) -> Vec<ServerInfo> {
        session::saved_servers(&self.0.storage).sorted()
    }

    /// The saved servers, and those that were found and are not saved.
    fn lists(&self, now: &Now) -> (Vec<ServerInfo>, Vec<ServerInfo>) {
        let saved = self.saved();
        let found = now.found.iter().filter(|f| saved.iter().all(|s| s.id != f.id)).cloned().collect();
        (saved, found)
    }

    fn servers(&self, now: &Now, busy: bool, problem: Option<Problem>) -> SignInState {
        let (saved, found) = self.lists(now);
        SignInState::Servers { saved, found, busy, problem }
    }

    /// A new turn on the server list.
    fn to_servers(&self, now: &mut Now, busy: bool) -> u64 {
        let list = self.servers(now, busy, None);
        self.next_turn(now, list)
    }

    fn refuse(&self, turn: u64, what: Problem) {
        let now = self.0.now.lock();
        if now.turn == turn {
            self.0.state.send_replace(self.servers(&now, false, Some(what)));
        }
    }

    /// Fills the list that is on screen, whatever else goes on in it (AUTH-050…052).
    fn found(&self, search: u64, servers: Vec<ServerInfo>) {
        let mut now = self.0.now.lock();
        if now.search != search {
            return;
        }
        let known = session::saved_servers(&self.0.storage);
        let (old, new): (Vec<_>, Vec<_>) = servers.into_iter().partition(|s| known.get(&s.id).is_some());
        // It may have moved to another address.
        old.into_iter().for_each(|s| drop(session::save_server(&self.0.storage, s)));
        now.found = new;
        self.0.state.send_if_modified(|s| {
            let SignInState::Servers { saved, found, .. } = s else { return false };
            (*saved, *found) = self.lists(&now);
            true
        });
    }

    /// Signs in with the kept token, or leads to where somebody can.
    async fn connect(&self, turn: u64, server: ServerInfo, origin: Origin) {
        match timeout(self.0.options.connect_limit, self.reach(turn, server.clone(), origin)).await {
            Ok(Some(server)) => self.login(turn, server).await,
            Ok(None) => {}
            // The token may be good.
            Err(_) => self.unreachable(turn, server, origin),
        }
    }

    /// Some: the server is there, and somebody has to sign in.
    async fn reach(&self, turn: u64, server: ServerInfo, origin: Origin) -> Option<ServerInfo> {
        // A server nobody is signed in to has no token to wait for.
        let token = if server.user_id.is_some() { self.token(&server.id).await } else { None };
        let had = token.is_some();
        let r = connection::connect_to_server(&self.0.device, ServerInfo { access_token: token, ..server }, true).await;
        let setup_done = r.public_info.as_ref().and_then(|i| i.startup_wizard_completed);
        let server = ServerInfo { access_token: None, ..r.server };
        match (connection::decide(&r.state, origin, setup_done), r.client.zip(r.signed)) {
            (Outcome::SignedIn, Some((client, signed))) => {
                self.enter(turn, server, &client, r.public_info, signed, None);
            }
            (Outcome::Login | Outcome::Wizard, _) if had => return self.refused(turn, server),
            (Outcome::Login | Outcome::Wizard, _) => return self.in_turn(turn, |_| session::save_server(&self.0.storage, server)),
            (Outcome::ErrorPage(kind), _) => self.show(turn, SignInState::CannotConnect { server, kind }),
            (Outcome::Alert { github: true, .. }, _) => self.refuse(turn, Problem::TooOld),
            _ => self.refuse(turn, Problem::NoAnswer),
        }
        None
    }

    fn unreachable(&self, turn: u64, server: ServerInfo, origin: Origin) {
        match origin {
            Origin::Startup => self.show(turn, SignInState::CannotConnect { server, kind: ErrorKind::Unavailable }),
            _ => self.refuse(turn, Problem::NoAnswer),
        }
    }

    /// The kept token is good for nothing any more.
    fn refused(&self, turn: u64, server: ServerInfo) -> Option<ServerInfo> {
        self.in_turn(turn, |_| {
            self.forget_token(&server.id);
            let server = session::save_server(&self.0.storage, server);
            session::forget_user(&self.0.storage, &server.id);
            ServerInfo { user_id: None, ..server }
        })
    }

    // ------------------------------------------------------------ signing in

    /// A client of its own for each attempt: one that comes too late cannot leave its token in
    /// another's.
    pub fn client(&self, server: &ServerInfo) -> Option<Client> {
        connection::client_for(&self.0.device, server.address()?).ok()
    }

    async fn login(&self, turn: u64, server: ServerInfo) {
        let mut answers = self.asked_for_page(&server);
        let mut login = SignInState::Login { server, users: Vec::new(), disclaimer: None, quick_connect: QuickConnect::Off, busy: false, problem: None };
        let all = async {
            while let Some(said) = answers.recv().await {
                said.add_to(&mut login);
            }
        };
        let all_there = timeout(PAGE_WAITS, all).await.is_ok();
        let page = {
            let mut now = self.0.now.lock();
            if now.turn != turn {
                return;
            }
            now.page += 1;
            self.0.state.send_replace(login);
            now.page
        };
        if !all_there {
            // (Not in the turn: somebody may have tried a password already.)
            self.go(|s| async move {
                while let Some(said) = answers.recv().await {
                    let now = s.0.now.lock();
                    if now.page != page {
                        return;
                    }
                    s.0.state.send_modify(|state| said.add_to(state));
                }
            });
        }
    }

    /// All at once. It ends when everything was said, or nothing more is waited for.
    fn asked_for_page(&self, server: &ServerInfo) -> mpsc::UnboundedReceiver<OnPage> {
        let (say, answers) = mpsc::unbounded_channel();
        if let Some(c) = self.client(server) {
            self.go(|_| async move {
                let all = async {
                    tokio::join!(
                        async { c.get_public_users().await.ok().map(|users| say.send(OnPage::Users(users))) },
                        async { c.get_quick_connect_enabled().await.ok().filter(|on| *on).map(|_| say.send(OnPage::QuickConnect)) },
                        async {
                            let said = c.get_branding_options().await.ok().and_then(|b| b.login_disclaimer).filter(|d| !d.trim().is_empty());
                            said.map(|text| say.send(OnPage::Disclaimer(text)))
                        },
                    )
                };
                let _ = timeout(PAGE_TIMEOUT, all).await;
            });
        }
        answers
    }

    /// Asks until somebody approved the code. None: the turn is over.
    async fn approved(&self, turn: u64, server: &ServerInfo) -> Option<Result<(Client, AuthenticationResult), Problem>> {
        let Some(client) = self.client(server) else { return Some(Err(Problem::NoAnswer)) };
        let asked = match client.initiate_quick_connect().await {
            Ok(asked) => asked,
            Err(e) => {
                log::warn!("quick connect: {e}");
                return Some(Err(if e.status().is_some() { Problem::QuickConnectEnded } else { Problem::NoAnswer }));
            }
        };
        let (Some(secret), Some(code)) = (asked.secret, asked.code) else { return Some(Err(Problem::QuickConnectEnded)) };
        self.in_turn(turn, |s| {
            s.send_modify(|s| {
                if let SignInState::Login { quick_connect, .. } = s {
                    *quick_connect = QuickConnect::Waiting { code };
                }
            });
        })?;
        loop {
            sleep(self.0.options.quick_connect_every).await;
            self.in_turn(turn, |_| ())?;
            match client.get_quick_connect_state(&secret).await {
                Ok(now) if now.authenticated == Some(true) => break,
                Ok(_) => {}
                // The server knows nothing of it any more. A question that is only lost is asked again.
                Err(e) if e.status().is_some_and(|s| s.is_client_error()) => return Some(Err(Problem::QuickConnectEnded)),
                Err(e) => log::info!("quick connect: {e}"),
            }
        }
        // (Cancelled during the last question.)
        self.in_turn(turn, |_| ())?;
        let auth = client.authenticate_with_quick_connect(&QuickConnectDto { secret: Some(secret) }).await;
        Some(auth.map(|auth| (client, auth)).map_err(|_| Problem::QuickConnectEnded))
    }

    /// The server gave a token (AUTH-112, AUTH-113).
    async fn authenticated(&self, turn: u64, mut server: ServerInfo, client: Client, auth: AuthenticationResult, remember: bool) {
        connection::apply_auth(&mut server, &client, &auth);
        let (signed, info) = tokio::join!(session::complete_sign_in(&client), client.get_public_system_info());
        match signed {
            Ok(signed) => {
                if !self.enter(turn, server, &client, info.ok(), signed, Some(remember)) {
                    self.give_back(&client, None);
                }
            }
            Err(e) => {
                log::warn!("signed in, but: {e}");
                self.give_back(&client, None);
                self.login_says(turn, Problem::NoAnswer);
            }
        }
    }

    /// Shows the user in, unless the turn is over. `remember` None: signed in with the kept token.
    fn enter(&self, turn: u64, server: ServerInfo, client: &Client, public_info: Option<PublicSystemInfo>, signed: SignedIn, remember: Option<bool>) -> bool {
        let settings = UserSettings::from_dto(self.0.app.clone(), &client.user_id().unwrap_or_default(), &server.id, signed.display_prefs);
        let mut now = self.0.now.lock();
        if now.turn != turn {
            return false;
        }
        now.not_kept = (remember == Some(false)).then_some(turn);
        let id = server.id.clone();
        match (remember, server.access_token.clone()) {
            (Some(true), Some(token)) => self.change_tokens(move |t| {
                if let Err(e) = t.set(&id, &token) {
                    // Signed in all the same, until the program ends.
                    log::warn!("the sign-in could not be kept: {e:#}");
                }
            }),
            (Some(_), _) => self.forget_token(&id),
            (None, _) => {}
        }
        let server = session::save_server(&self.0.storage, server);
        let sign_in = Arc::downgrade(&self.0);
        client.on_unauthorized(move || {
            if let Some(s) = sign_in.upgrade() {
                Self(s).turned_away(turn);
            }
        });
        let live = Live::new(client.clone());
        let marks = Marks::new(client.clone(), client.user_id().unwrap_or_default(), live.teller(), self.0.queued.clone());
        let revealed = Revealed::new(live.teller());
        let account = Account::new(client.clone(), signed.user, settings.clone(), live.teller(), self.0.queued.clone());
        let session = Session { server, client: client.clone(), account, public_info, settings, live, marks, revealed, last_words: LastWords::new() };
        self.0.state.send_replace(SignInState::SignedIn(Arc::new(session)));
        true
    }

    /// Tells the server that this token is not used any more, and takes it from the client. What
    /// plays is stopped and reported before, and what the user has just set or marked is saved.
    fn give_back(&self, client: &Client, session: Option<&Session>) {
        fn no_token(client: &Client) {
            client.set_token(None);
            client.set_user_id(None);
        }
        // A client of its own for the request: this one has no token from now on.
        let own = client.base_url().and_then(|u| connection::client_for(&self.0.device, u.as_str()).ok());
        let token = client.token();
        // Marks on their way and the report of what plays are the only ones that still need it.
        let marks = session.map(|s| s.marks.clone()).filter(Marks::is_busy);
        let last_words = session.and_then(|s| s.last_words.say());
        let waits = marks.is_some() || last_words.is_some();
        if !waits || token.is_none() || own.is_none() {
            no_token(client);
        }
        if let Some(own) = own.filter(|_| token.is_some()) {
            own.set_token(token);
            let piece = self.0.queued.piece();
            let (client, account) = (client.clone(), session.map(|s| s.account.clone()));
            runtime::handle().spawn(async move {
                if let Some(last_words) = last_words {
                    last_words.await;
                }
                if let Some(marks) = marks
                    && timeout(MARKS_TIMEOUT, marks.close()).await.is_err()
                {
                    log::warn!("not every mark was sent before the sign-out");
                }
                if waits {
                    no_token(&client);
                }
                if let Some(account) = account {
                    account.close(&own).await;
                }
                let _ = timeout(SIGN_OUT_TIMEOUT, own.report_session_ended()).await;
                drop(piece);
            });
        }
    }

    // ------------------------------------------------------------ tokens

    /// In the order asked for.
    fn with_tokens(&self, job: impl FnOnce(&dyn TokenStore) + Send + 'static) {
        let _ = self.0.tokens.send(Box::new(job));
    }

    /// As [`with_tokens`](Self::with_tokens), for what [`finish`](Self::finish) waits for.
    fn change_tokens(&self, job: impl FnOnce(&dyn TokenStore) + Send + 'static) {
        let piece = self.0.queued.piece();
        self.with_tokens(move |t| {
            job(t);
            drop(piece);
        });
    }

    fn forget_token(&self, server_id: &str) {
        let (id, pages) = (server_id.to_owned(), self.0.options.home_pages.clone());
        self.change_tokens(move |t| {
            // (First, because the keychain may take its time.)
            if let Some(folder) = pages {
                copy::forget_server(&folder, &id);
            }
            t.remove(&id);
        });
    }

    /// None also when the keychain takes too long. What it says later is not used: the page would go
    /// away under somebody who types.
    async fn token(&self, server_id: &str) -> Option<String> {
        let ((tell, told), id) = (oneshot::channel(), server_id.to_owned());
        self.with_tokens(move |t| {
            // (It may have waited in line for longer than anybody waits for it.)
            if !tell.is_closed() {
                let _ = tell.send(t.get(&id));
            }
        });
        let told = timeout(self.0.options.keychain_limit, told).await.inspect_err(|_| log::warn!("the keychain does not answer: no kept sign-in is used"));
        told.ok()?.ok()?.filter(|t| !t.is_empty())
    }
}

/// A server as the local network knows it (AUTH-052).
fn from_the_network(s: discovery::DiscoveredServer) -> ServerInfo {
    ServerInfo {
        local_address: Some(connection::discovered_local_address(&s.address, s.endpoint_address.as_deref())),
        last_connection_mode: Some(ConnectionMode::Local),
        id: s.id,
        name: s.name,
        ..Default::default()
    }
}

#[cfg(test)]
mod tests {
    use super::super::tokens::MemoryTokens;
    use super::*;

    fn quiet() -> SignIn {
        let device = DeviceInfo { client: "esseFiN".into(), device: "test".into(), device_id: "t".into(), version: "0".into() };
        let options = Options { look_for_servers: false, ..Default::default() };
        SignIn::with(Storage::in_memory(), Arc::new(MemoryTokens::default()), device, options)
    }

    fn answer(id: &str, from: &str) -> ServerInfo {
        from_the_network(discovery::DiscoveredServer { id: id.into(), name: id.into(), address: "http://172.17.0.2:8096".into(), endpoint_address: Some(from.into()) })
    }

    /// Somebody at "den", whose server answers nothing.
    fn signed_in(s: &SignIn) -> SignInState {
        let server = ServerInfo { id: "den".into(), manual_address: Some("http://127.0.0.1:9".into()), ..Default::default() };
        let client = s.client(&server).unwrap();
        let settings = UserSettings::from_dto(s.0.app.clone(), "u", "den", Some(Default::default()));
        let live = Live::new(client.clone());
        let (marks, revealed) = (Marks::new(client.clone(), "u".into(), live.teller(), s.0.queued.clone()), Revealed::new(live.teller()));
        let user = UserDto { id: Some("u".into()), ..Default::default() };
        let account = Account::new(client.clone(), user, settings.clone(), live.teller(), s.0.queued.clone());
        SignInState::SignedIn(Arc::new(Session { server, client, account, public_info: None, settings, live, marks, revealed, last_words: LastWords::new() }))
    }

    fn login_page() -> SignInState {
        SignInState::Login { server: ServerInfo::default(), users: Vec::new(), disclaimer: None, quick_connect: QuickConnect::Off, busy: false, problem: None }
    }

    /// Runs `command` as if it came while the state is being changed: it has begun, and `change`
    /// comes first.
    fn meanwhile(s: &SignIn, command: impl FnOnce(&SignIn) + Send + 'static, change: impl FnOnce()) {
        let now = s.0.now.lock();
        let (waiting, s) = (std::sync::Barrier::new(2), s.clone());
        std::thread::scope(|threads| {
            threads.spawn(|| {
                waiting.wait();
                command(&s);
            });
            waiting.wait();
            std::thread::sleep(Duration::from_millis(50));
            change();
            drop(now);
        });
    }

    /// Or the page would say that nobody is, with the token still kept.
    #[test]
    fn a_command_on_the_sign_in_page_is_too_late_when_somebody_is_signed_in() {
        for command in [|s: &SignIn| s.password("demo", "", true), |s: &SignIn| s.quick_connect(true), |s: &SignIn| s.cancel_quick_connect()] {
            let s = quiet();
            s.next_turn(&mut s.0.now.lock(), login_page());
            meanwhile(&s, command, || drop(s.0.state.send_replace(signed_in(&s))));
            assert!(matches!(s.shown(), SignInState::SignedIn(_)));
        }
    }

    fn lists(s: &SignIn) -> (Vec<String>, Vec<String>, bool) {
        let SignInState::Servers { saved, found, busy, .. } = s.shown() else { panic!("no server list") };
        let addresses = |l: Vec<ServerInfo>| l.iter().map(|s| s.address().unwrap_or_default().to_owned()).collect();
        (addresses(saved), addresses(found), busy)
    }

    #[test]
    fn servers_of_the_network_fill_the_list_that_is_on_screen() {
        let s = quiet();
        session::save_server(&s.0.storage, ServerInfo { id: "den".into(), local_address: Some("http://10.0.0.9:8096".into()), user_id: Some("u".into()), ..Default::default() });
        s.show_servers();
        // Also while a server is being tried.
        s.to_servers(&mut s.0.now.lock(), true);
        s.found(1, vec![answer("den", "10.0.0.5:0"), answer("attic", "10.0.0.6:0")]);
        assert_eq!(lists(&s), (vec!["http://10.0.0.5:8096".into()], vec!["http://10.0.0.6:8096".into()], true));
        assert_eq!(s.saved()[0].user_id.as_deref(), Some("u"));
        assert!(session::saved_servers(&s.0.storage).get("attic").is_none(), "only found, not chosen");
    }

    #[test]
    fn a_found_server_that_is_saved_is_in_the_list_once() {
        let s = quiet();
        s.show_servers();
        let attic = || answer("attic", "10.0.0.6:0");
        s.found(1, vec![attic()]);
        // Chosen, and back from its sign-in page.
        session::save_server(&s.0.storage, attic());
        let address = || vec!["http://10.0.0.6:8096".to_owned()];
        s.show_servers();
        assert_eq!(lists(&s), (address(), vec![], false));
        s.to_servers(&mut s.0.now.lock(), true);
        assert_eq!(lists(&s), (address(), vec![], true));
        // Forgotten it is one of those that are there.
        s.forget_server("attic");
        assert_eq!(lists(&s), (vec![], address(), false));
    }

    /// What is known of a server is written down with the lock held, by a search or a sign-in.
    #[test]
    fn a_forgotten_server_does_not_come_back() {
        let s = quiet();
        let den = || session::save_server(&s.0.storage, ServerInfo { id: "den".into(), ..Default::default() });
        den();
        meanwhile(&s, |s| s.forget_server("den"), || drop(den()));
        assert_eq!(s.saved(), []);
    }

    #[test]
    fn a_search_that_is_over_changes_nothing() {
        let s = quiet();
        s.show_servers();
        s.show_servers();
        s.found(1, vec![answer("attic", "10.0.0.6:0")]);
        assert_eq!(lists(&s).1, Vec::<String>::new());
        s.start();
        s.found(3, vec![answer("attic", "10.0.0.6:0")]);
        assert_eq!(lists(&s).1.len(), 1, "without a saved server a start opens the list");
    }
}
