//! Signing in, against the pretend server. Nothing here asks the network for other servers or
//! touches the keychain.

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use essefin_engine::jellyfin::connection::{ConnectionMode, ErrorKind, ServerInfo};
use essefin_engine::jellyfin::home::Home as HomePage;
use essefin_engine::jellyfin::search::recent;
use essefin_engine::jellyfin::session::{Session, save_server, saved_servers};
use essefin_engine::jellyfin::sign_in::{Options, Problem, QuickConnect, SignIn, SignInState as State};
use essefin_engine::jellyfin::tokens::{MemoryTokens, TokenStore};
use essefin_engine::runtime;
use essefin_engine::settings::app::AppSettings;
use essefin_engine::settings::storage::Storage;
use fake_server::{Answer, Fake, Rule, SERVER_ID, TOKEN, USER_ID};
use jellyfin_api::DeviceInfo;
use serde_json::json;
use tokio::sync::watch;
use tokio::time::sleep;

fn run(test: impl Future<Output = ()>) {
    runtime::handle().block_on(test);
}

/// One installation: what is on disk and in the keychain stays when the program is started again.
struct Home {
    storage: Storage,
    tokens: Arc<dyn TokenStore>,
}

impl Home {
    fn new() -> Self {
        Self::with(MemoryTokens::default())
    }
    fn with(tokens: impl TokenStore + 'static) -> Self {
        Self { storage: Storage::in_memory(), tokens: Arc::new(tokens) }
    }
    fn open(&self) -> (SignIn, watch::Receiver<State>) {
        self.open_with(Options::default())
    }
    /// With other limits.
    fn open_with(&self, limits: Options) -> (SignIn, watch::Receiver<State>) {
        let device = DeviceInfo { client: "esseFiN".into(), device: "test".into(), device_id: "t".into(), version: "0".into() };
        let options = Options { quick_connect_every: Duration::from_millis(50), look_for_servers: false, ..limits };
        let s = SignIn::with(self.storage.clone(), self.tokens.clone(), device, options);
        let watch = s.watch();
        (s, watch)
    }
    /// A server signed in to on an earlier day.
    fn signed_in_to(&self, address: &str, id: &str) {
        save_server(&self.storage, ServerInfo {
            id: id.into(),
            name: "Den".into(),
            manual_address: Some(format!("http://{address}")),
            last_connection_mode: Some(ConnectionMode::Manual),
            user_id: Some(USER_ID.into()),
            access_token: Some(TOKEN.into()),
            ..Default::default()
        });
        self.tokens.set(id, TOKEN).unwrap();
    }
    fn token(&self) -> Option<String> {
        self.tokens.get(SERVER_ID)
    }
}

fn say(s: &State) -> String {
    match s {
        State::Starting => "Starting".into(),
        State::Servers { saved, found, busy, problem } => format!("Servers {{ {} saved, {} found, busy: {busy}, {problem:?} }}", saved.len(), found.len()),
        State::Login { server, users, quick_connect, busy, problem, .. } => {
            format!("Login {{ {:?}, {} users, {quick_connect:?}, busy: {busy}, {problem:?} }}", server.name, users.len())
        }
        State::CannotConnect { kind, .. } => format!("CannotConnect {{ {kind:?} }}"),
        State::SignedIn(s) => format!("SignedIn({:?})", s.user().name),
    }
}

/// Waits for a state that fits and returns it.
async fn until(watch: &mut watch::Receiver<State>, what: &str, fits: impl Fn(&State) -> bool) -> State {
    if let Ok(s) = tokio::time::timeout(Duration::from_secs(5), watch.wait_for(|s| fits(s))).await {
        return s.unwrap().clone();
    }
    panic!("waited for {what}, but it is {}", say(&watch.borrow()));
}

async fn until_login(watch: &mut watch::Receiver<State>) -> (ServerInfo, Option<Problem>) {
    match until(watch, "the sign-in page", |s| matches!(s, State::Login { busy: false, .. })).await {
        State::Login { server, problem, .. } => (server, problem),
        _ => unreachable!(),
    }
}

async fn until_signed_in(watch: &mut watch::Receiver<State>) -> Arc<Session> {
    match until(watch, "somebody signed in", |s| matches!(s, State::SignedIn(_))).await {
        State::SignedIn(s) => s,
        _ => unreachable!(),
    }
}

async fn until_problem(watch: &mut watch::Receiver<State>) -> Problem {
    match until(watch, "a problem on the server list", |s| matches!(s, State::Servers { busy: false, problem: Some(_), .. })).await {
        State::Servers { problem: Some(p), .. } => p,
        _ => unreachable!(),
    }
}

/// Waits for something that is no state, five seconds at most.
async fn soon(what: &str, is_so: impl Fn() -> bool) {
    let end = Instant::now() + Duration::from_secs(5);
    while !is_so() {
        assert!(Instant::now() < end, "waited for {what}");
        sleep(Duration::from_millis(5)).await;
    }
}

/// The token is written after the window went on.
async fn until_token(home: &Home, token: Option<&str>) {
    soon(&format!("the token to be {token:?}"), || home.token().as_deref() == token).await;
}

/// On the sign-in page of a new server.
async fn at_the_door(home: &Home) -> (Fake, SignIn, watch::Receiver<State>) {
    let fake = fake_server::start(0).await;
    let (s, mut watch) = home.open();
    s.show_servers();
    s.add_server(&fake.addr.to_string());
    until_login(&mut watch).await;
    (fake, s, watch)
}

async fn code(watch: &mut watch::Receiver<State>) -> String {
    match until(watch, "a code", |s| matches!(s, State::Login { quick_connect: QuickConnect::Waiting { .. }, .. })).await {
        State::Login { quick_connect: QuickConnect::Waiting { code }, .. } => code,
        _ => unreachable!(),
    }
}

fn answer(fake: &Fake, path: &str, answer: Answer) {
    fake.rule(Rule { path: path.into(), answer, ..Default::default() });
}

#[test]
fn a_typed_address_leads_to_the_sign_in_page() {
    run(async {
        let home = Home::new();
        let (_fake, _s, mut watch) = at_the_door(&home).await;
        let State::Login { server, users, disclaimer, quick_connect, problem, .. } = watch.borrow_and_update().clone() else { panic!() };
        assert_eq!((server.name.as_str(), users.len(), quick_connect, problem), ("Fake Jellyfin", 1, QuickConnect::Offered, None));
        assert!(disclaimer.unwrap().contains("fake server"));
        assert_eq!(saved_servers(&home.storage).servers.len(), 1);
    });
}

#[test]
fn an_address_with_nothing_behind_it_says_so() {
    run(async {
        let (s, mut watch) = Home::new().open();
        s.show_servers();
        for nothing in ["127.0.0.1:9", "", "not an address"] {
            s.add_server(nothing);
            assert_eq!(until_problem(&mut watch).await, Problem::NoAnswer, "{nothing:?}");
            s.show_servers();
            until(&mut watch, "a clean list", |s| matches!(s, State::Servers { problem: None, .. })).await;
        }
    });
}

#[test]
fn an_address_with_something_else_behind_it_says_so() {
    run(async {
        for other in [Answer::Status(404), Answer::Json(json!({ "hello": "there" })), Answer::Json(json!([1, 2]))] {
            let fake = fake_server::start(0).await;
            answer(&fake, "/System/Info/Public", other.clone());
            let (s, mut watch) = Home::new().open();
            s.add_server(&fake.addr.to_string());
            assert_eq!(until_problem(&mut watch).await, Problem::NotAServer, "{other:?}");
        }
    });
}

#[test]
fn a_server_that_is_too_old_says_so() {
    run(async {
        let fake = fake_server::start(0).await;
        answer(&fake, "/System/Info/Public", Answer::Json(json!({ "Id": SERVER_ID, "ServerName": "Old", "Version": "10.8.13" })));
        let home = Home::new();
        let (s, mut watch) = home.open();
        s.add_server(&fake.addr.to_string());
        assert_eq!(until_problem(&mut watch).await, Problem::TooOld);
        assert!(saved_servers(&home.storage).servers.is_empty());
    });
}

#[test]
fn the_right_password_signs_in_and_is_remembered() {
    run(async {
        let home = Home::new();
        let (_fake, s, mut watch) = at_the_door(&home).await;
        s.password("demo", "", true);
        let session = until_signed_in(&mut watch).await;
        assert_eq!((session.user().name.as_deref(), session.user_id().as_str()), (Some("demo"), USER_ID));
        assert_eq!((session.client.token().as_deref(), session.server.access_token.as_deref()), (Some(TOKEN), None));
        assert_eq!(session.server_version(), Some((10, 11, 0)));
        until_token(&home, Some(TOKEN)).await;

        let (again, mut watch) = home.open();
        again.start();
        assert_eq!(until_signed_in(&mut watch).await.server.name, "Fake Jellyfin");
    });
}

#[test]
fn an_address_typed_again_needs_no_second_password() {
    run(async {
        let home = Home::new();
        let fake = fake_server::start(0).await;
        home.signed_in_to(&fake.addr.to_string(), SERVER_ID);
        let (s, mut watch) = home.open();
        s.show_servers();
        s.add_server(&fake.addr.to_string());
        until_signed_in(&mut watch).await;
    });
}

#[test]
fn not_remembered_means_no_token_is_kept() {
    run(async {
        let home = Home::new();
        // Not even the one of another day.
        home.tokens.set(SERVER_ID, "old").unwrap();
        let (_fake, s, mut watch) = at_the_door(&home).await;
        s.password("demo", "", false);
        until_signed_in(&mut watch).await;
        until_token(&home, None).await;

        let (again, mut watch) = home.open();
        again.start();
        assert_eq!(until_login(&mut watch).await.0.id, SERVER_ID);
        assert_eq!(home.token(), None);
    });
}

#[test]
fn a_wrong_password_says_so() {
    run(async {
        let home = Home::new();
        let (fake, s, mut watch) = at_the_door(&home).await;
        for (status, problem) in [(401, Problem::WrongPassword), (403, Problem::NotAllowed), (500, Problem::NoAnswer)] {
            answer(&fake, "/Users/AuthenticateByName", Answer::Status(status));
            s.password("demo", "wrong", true);
            until(&mut watch, "an attempt", |s| matches!(s, State::Login { problem: Some(p), .. } if *p == problem)).await;
            let (server, _) = until_login(&mut watch).await;
            assert_eq!(server.name, "Fake Jellyfin");
        }
        assert_eq!(home.token(), None);
        fake.clear();
        s.password("demo", "", true);
        until_signed_in(&mut watch).await;
    });
}

#[test]
fn a_kept_sign_in_asks_for_everything_at_once() {
    run(async {
        let home = Home::new();
        let (fake, s, mut watch) = at_the_door(&home).await;
        s.password("demo", "", true);
        until_signed_in(&mut watch).await;
        until_token(&home, Some(TOKEN)).await;
        let slow = Duration::from_millis(700);
        for path in ["/System/Info", "/Users/Me", "/DisplayPreferences/usersettings", "/Sessions/Capabilities/Full"] {
            fake.rule(Rule { path: path.into(), delay: slow, ..Default::default() });
        }
        let (again, mut watch) = home.open();
        let start = Instant::now();
        again.start();
        until_signed_in(&mut watch).await;
        // (Two: the first one finds out which address answers.)
        assert!(start.elapsed() < slow * 5 / 2, "{:?}", start.elapsed());
    });
}

#[test]
fn a_refused_token_leads_to_the_sign_in_page() {
    run(async {
        let home = Home::new();
        let fake = fake_server::start(0).await;
        home.signed_in_to(&fake.addr.to_string(), SERVER_ID);
        fake.revoke_tokens();
        let (s, mut watch) = home.open();
        s.start();
        assert_eq!(until_login(&mut watch).await, (saved_servers(&home.storage).sorted()[0].clone(), None));
        until_token(&home, None).await;
    });
}

/// What somebody has on their server is theirs: only who is let in sees it.
#[test]
fn a_kept_home_page_goes_with_the_sign_in() {
    run(async {
        let folder = std::env::temp_dir().join(format!("essefin-pages-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        std::fs::create_dir_all(&folder).unwrap();
        let file = |server: &str| folder.join(format!("{server}-{USER_ID}.json"));
        let keep = || ["off", SERVER_ID].map(|server| std::fs::write(file(server), "{}").unwrap());
        let home = Home::new();
        let fake = fake_server::start(0).await;
        home.signed_in_to("127.0.0.1:9", "off");
        home.signed_in_to(&fake.addr.to_string(), SERVER_ID);
        let limits = || Options { home_pages: Some(folder.clone()), ..Options::default() };
        // Taken away.
        keep();
        let (s, mut watch) = home.open_with(limits());
        s.show_servers();
        s.forget_server("off");
        soon("the page to go", || !file("off").exists()).await;
        assert!(file(SERVER_ID).exists(), "the other one's stays");
        // Refused.
        fake.revoke_tokens();
        s.choose_server(SERVER_ID);
        until_login(&mut watch).await;
        soon("the page to go", || !file(SERVER_ID).exists()).await;
        let _ = std::fs::remove_dir_all(&folder);
    });
}

/// Asking for the password again would not help, and the token may be good.
#[test]
fn a_server_in_trouble_does_not_cost_the_sign_in() {
    run(async {
        let home = Home::new();
        let fake = fake_server::start(0).await;
        home.signed_in_to(&fake.addr.to_string(), SERVER_ID);
        answer(&fake, "/System/Info", Answer::Status(503));
        answer(&fake, "/System/Info/Public", Answer::Normal);
        let (s, mut watch) = home.open();
        s.start();
        until(&mut watch, "the error page", |s| matches!(s, State::CannotConnect { kind: ErrorKind::Unavailable, .. })).await;
        assert_eq!(home.token().as_deref(), Some(TOKEN));
        fake.clear();
        s.try_again();
        until_signed_in(&mut watch).await;
    });
}

#[test]
fn a_server_that_is_off_can_be_tried_again() {
    let other = tokio::runtime::Runtime::new().unwrap();
    let addr = other.block_on(fake_server::spawn(0));
    other.shutdown_timeout(Duration::from_secs(2));
    run(async {
        let home = Home::new();
        home.signed_in_to(&addr.to_string(), SERVER_ID);
        let (s, mut watch) = home.open();
        s.start();
        let state = until(&mut watch, "the error page", |s| matches!(s, State::CannotConnect { .. })).await;
        let State::CannotConnect { server, kind } = state else { unreachable!() };
        assert_eq!((server.name.as_str(), kind), ("Den", ErrorKind::Unavailable));
        fake_server::start(addr.port()).await;
        s.try_again();
        until_signed_in(&mut watch).await;
    });
}

#[test]
fn another_server_at_the_address_can_be_used_anyway() {
    run(async {
        let home = Home::new();
        let fake = fake_server::start(0).await;
        home.signed_in_to(&fake.addr.to_string(), "another");
        let (s, mut watch) = home.open();
        s.start();
        until(&mut watch, "the error page", |s| matches!(s, State::CannotConnect { kind: ErrorKind::Mismatch, .. })).await;
        assert!(fake.seen().iter().all(|r| !r.auth.as_deref().unwrap_or_default().contains(TOKEN)), "the token is not for this server");
        s.connect_anyway();
        assert_eq!(until_login(&mut watch).await.0.id, SERVER_ID);
        assert_eq!(saved_servers(&home.storage).servers.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(), [SERVER_ID]);
        assert_eq!(home.tokens.get("another"), None);
    });
}

#[test]
fn quick_connect_signs_in_when_approved() {
    run(async {
        let home = Home::new();
        let (fake, s, mut watch) = at_the_door(&home).await;
        s.quick_connect(true);
        let code = code(&mut watch).await;
        assert!(fake.approve_quick_connect(&code));
        assert_eq!(until_signed_in(&mut watch).await.user().name.as_deref(), Some("demo"));
        until_token(&home, Some(TOKEN)).await;
    });
}

/// As with a password: the tick is on the same page.
#[test]
fn quick_connect_that_is_not_remembered_keeps_no_token() {
    run(async {
        let home = Home::new();
        let (fake, s, mut watch) = at_the_door(&home).await;
        for remember in [false, true, false] {
            s.quick_connect(remember);
            let code = code(&mut watch).await;
            fake.approve_quick_connect(&code);
            until_signed_in(&mut watch).await;
            until_token(&home, remember.then_some(TOKEN)).await;
            assert_eq!(AppSettings::new(home.storage.clone()).enable_auto_login(), remember, "the tick is as it was left");
            s.sign_out();
            until_login(&mut watch).await;
            // One of another day.
            home.tokens.set(SERVER_ID, "old").unwrap();
        }
    });
}

#[test]
fn quick_connect_cancelled_stays_signed_out() {
    run(async {
        let home = Home::new();
        let (fake, s, mut watch) = at_the_door(&home).await;
        s.quick_connect(true);
        let code = code(&mut watch).await;
        s.cancel_quick_connect();
        assert!(fake.approve_quick_connect(&code));
        sleep(Duration::from_secs(1)).await;
        assert_eq!(say(&watch.borrow_and_update()), r#"Login { "Fake Jellyfin", 1 users, Offered, busy: false, None }"#);
        assert_eq!(home.token(), None);
    });
}

/// Closed while the server is already handing out the token: it is given back.
#[test]
fn quick_connect_cancelled_at_the_last_moment_stays_signed_out() {
    run(async {
        let home = Home::new();
        let (fake, s, mut watch) = at_the_door(&home).await;
        fake.rule(Rule { path: "/Users/AuthenticateWithQuickConnect".into(), delay: Duration::from_millis(400), ..Default::default() });
        s.quick_connect(true);
        let code = code(&mut watch).await;
        fake.approve_quick_connect(&code);
        let asked = |path: &str| fake.seen().iter().any(|r| r.path == path);
        soon("the last request", || asked("/Users/AuthenticateWithQuickConnect")).await;
        s.cancel_quick_connect();
        sleep(Duration::from_secs(1)).await;
        assert!(matches!(&*watch.borrow_and_update(), State::Login { quick_connect: QuickConnect::Offered, busy: false, .. }));
        assert_eq!(home.token(), None);
        assert!(asked("/Sessions/Logout"));
    });
}

/// The click came before the window showed who is signed in.
#[test]
fn quick_connect_cancelled_just_after_it_signed_in_signs_out_again() {
    run(async {
        let home = Home::new();
        let (fake, s, mut watch) = at_the_door(&home).await;
        s.quick_connect(true);
        let code = code(&mut watch).await;
        fake.approve_quick_connect(&code);
        let session = until_signed_in(&mut watch).await;
        s.cancel_quick_connect();
        assert!(matches!(&*watch.borrow_and_update(), State::Login { server, .. } if server.name == "Fake Jellyfin"), "{}", say(&watch.borrow()));
        until_login(&mut watch).await;
        until_token(&home, None).await;
        assert_eq!((saved_servers(&home.storage).servers[0].user_id.as_deref(), session.client.token()), (None, None));
        let given_back = || fake.seen().iter().any(|r| r.path == "/Sessions/Logout" && r.auth.as_deref().unwrap_or_default().contains(TOKEN));
        soon("the token to be given back", given_back).await;

        // Whoever came in with a password did not come by Quick Connect.
        s.password("demo", "", true);
        until_signed_in(&mut watch).await;
        s.cancel_quick_connect();
        assert!(matches!(&*watch.borrow_and_update(), State::SignedIn(_)));
    });
}

#[test]
fn quick_connect_that_ran_out_says_so() {
    run(async {
        let (fake, s, mut watch) = at_the_door(&Home::new()).await;
        s.quick_connect(true);
        code(&mut watch).await;
        answer(&fake, "/QuickConnect/Connect", Answer::Status(404));
        let ended = |s: &State| matches!(s, State::Login { quick_connect: QuickConnect::Offered, problem: Some(Problem::QuickConnectEnded), busy: false, .. });
        until(&mut watch, "the end of it", ended).await;
        fake.clear();
        s.quick_connect(true);
        let code = code(&mut watch).await;
        fake.approve_quick_connect(&code);
        until_signed_in(&mut watch).await;
    });
}

/// One question that is lost is no end: the server is in trouble, or something in front of it
/// answers in its place.
#[test]
fn quick_connect_asks_again_when_a_question_is_lost() {
    run(async {
        let (fake, s, mut watch) = at_the_door(&Home::new()).await;
        for lost in [Answer::Status(503), Answer::Json(json!("Just a moment"))] {
            fake.clear();
            fake.rule(Rule { path: "/QuickConnect/Connect".into(), answer: lost.clone(), times: Some(2), ..Default::default() });
            s.quick_connect(true);
            let code = code(&mut watch).await;
            soon("another question", || count(&fake, "/QuickConnect/Connect") > 2).await;
            assert!(matches!(&*watch.borrow_and_update(), State::Login { quick_connect: QuickConnect::Waiting { .. }, problem: None, .. }), "{lost:?}");
            fake.approve_quick_connect(&code);
            until_signed_in(&mut watch).await;
            s.sign_out();
            until_login(&mut watch).await;
        }
    });
}

/// A keychain that waits for its own password.
struct Slow;
impl TokenStore for Slow {
    fn get(&self, _: &str) -> Option<String> {
        std::thread::sleep(Duration::from_secs(2));
        Some(TOKEN.into())
    }
    fn set(&self, _: &str, _: &str) -> anyhow::Result<()> {
        std::thread::sleep(Duration::from_secs(2));
        Ok(())
    }
    fn remove(&self, _: &str) {
        std::thread::sleep(Duration::from_secs(2));
    }
}

#[test]
fn a_slow_keychain_does_not_hold_the_caller() {
    run(async {
        let home = Home::with(Slow);
        let fake = fake_server::start(0).await;
        home.signed_in_to(&fake.addr.to_string(), SERVER_ID);
        let (s, mut watch) = home.open();
        let began = Instant::now();
        s.start();
        assert!(began.elapsed() < Duration::from_millis(50), "{:?}", began.elapsed());
        // Nor the rest of the window.
        s.show_servers();
        until(&mut watch, "the server list", |s| matches!(s, State::Servers { saved, .. } if saved.len() == 1)).await;
        assert!(began.elapsed() < Duration::from_millis(500), "{:?}", began.elapsed());
    });
}

/// A keychain whose prompt nobody answers until the test does. What it keeps is there to be seen.
#[derive(Clone, Default)]
struct Asking {
    kept: Arc<MemoryTokens>,
    answered: Arc<(Mutex<bool>, Condvar)>,
    asked: Arc<AtomicU32>,
}
impl Asking {
    fn answer(&self) {
        *self.answered.0.lock().unwrap() = true;
        self.answered.1.notify_all();
    }
}
impl TokenStore for Asking {
    fn get(&self, id: &str) -> Option<String> {
        self.asked.fetch_add(1, Ordering::SeqCst);
        drop(self.answered.1.wait_while(self.answered.0.lock().unwrap(), |answered| !*answered).unwrap());
        self.kept.get(id)
    }
    fn set(&self, id: &str, token: &str) -> anyhow::Result<()> {
        self.kept.set(id, token)
    }
    fn remove(&self, id: &str) {
        self.kept.remove(id);
    }
}

const SHORT: Duration = Duration::from_millis(300);

fn short_wait() -> Options {
    Options { keychain_limit: SHORT, ..Default::default() }
}

#[test]
fn a_keychain_that_waits_for_an_answer_leads_to_the_sign_in_page() {
    run(async {
        let keychain = Asking::default();
        let home = Home::with(keychain.clone());
        let fake = fake_server::start(0).await;
        home.signed_in_to(&fake.addr.to_string(), SERVER_ID);
        let (s, mut watch) = home.open_with(short_wait());
        s.start();
        let (server, problem) = until_login(&mut watch).await;
        assert_eq!((server.name.as_str(), server.user_id.as_deref(), problem), ("Fake Jellyfin", Some(USER_ID), None), "it is asked again next time");
        // Nobody has to wait for it to sign in with a password.
        s.password("demo", "", true);
        until_signed_in(&mut watch).await;
        s.sign_out();
        until_login(&mut watch).await;
        // The answer comes in the end: what was to be kept or forgotten is done in its order, and
        // the page stays as it is.
        assert_eq!(keychain.kept.get(SERVER_ID).as_deref(), Some(TOKEN));
        keychain.answer();
        until_token(&home, None).await;
        assert!(matches!(&*watch.borrow_and_update(), State::Login { busy: false, .. }));
    });
}

#[test]
fn a_keychain_that_waits_for_an_answer_leaves_the_server_list_free() {
    run(async {
        let keychain = Asking::default();
        let home = Home::with(keychain.clone());
        let fake = fake_server::start(0).await;
        home.signed_in_to(&fake.addr.to_string(), SERVER_ID);
        let (s, mut watch) = home.open_with(short_wait());
        let lists = |s: &State| matches!(s, State::Servers { saved, busy: false, problem: None, .. } if saved.len() == 1);
        s.start();
        assert!(matches!(&*watch.borrow_and_update(), State::Starting));
        s.show_servers();
        assert!(lists(&watch.borrow_and_update()), "from the start");
        s.choose_server(SERVER_ID);
        assert!(matches!(&*watch.borrow_and_update(), State::Servers { busy: true, .. }));
        s.show_servers();
        assert!(lists(&watch.borrow_and_update()), "from a list that is busy");
        // The prompt is still there, and the address leads to the sign-in page all the same.
        s.add_server(&fake.addr.to_string());
        until_login(&mut watch).await;
        // Once it is answered the server can be chosen again. Of the questions in between, which
        // nobody waits for any more, none is asked.
        keychain.answer();
        s.show_servers();
        s.choose_server(SERVER_ID);
        until_signed_in(&mut watch).await;
        assert_eq!(keychain.asked.load(Ordering::SeqCst), 2);
    });
}

/// It takes the connection, and then says nothing: at once, or later.
#[test]
fn a_server_that_hangs_holds_a_start_only_so_long() {
    run(async {
        for silent in ["/System/Info/Public", "/System/Info", "/Users/Me"] {
            let home = Home::new();
            let fake = fake_server::start(0).await;
            home.signed_in_to(&fake.addr.to_string(), SERVER_ID);
            answer(&fake, silent, Answer::Never);
            if silent == "/System/Info" {
                answer(&fake, "/System/Info/Public", Answer::Normal);
            }
            let (s, mut watch) = home.open_with(Options { connect_limit: SHORT, ..Default::default() });
            s.start();
            until(&mut watch, "the error page", |s| matches!(s, State::CannotConnect { kind: ErrorKind::Unavailable, .. })).await;
            assert_eq!(home.token().as_deref(), Some(TOKEN), "{silent}: it may be good");
            fake.clear();
            s.try_again();
            until_signed_in(&mut watch).await;
        }
    });
}

#[test]
fn opening_the_server_list_stops_a_start() {
    run(async {
        let home = Home::new();
        let fake = fake_server::start(0).await;
        home.signed_in_to(&fake.addr.to_string(), SERVER_ID);
        fake.rule(Rule { path: "/System/Info/Public".into(), delay: Duration::from_millis(200), ..Default::default() });
        let (s, mut watch) = home.open();
        s.start();
        soon("the first question", || !fake.seen().is_empty()).await;
        s.show_servers();
        sleep(Duration::from_millis(500)).await;
        assert_eq!(fake.seen().iter().map(|r| r.path.as_str()).collect::<Vec<_>>(), ["/System/Info/Public"], "nothing more is asked");
        assert!(matches!(&*watch.borrow_and_update(), State::Servers { busy: false, .. }));
    });
}

/// As a program does when it ends, on a thread that knows no runtime.
#[test]
fn what_is_queued_can_be_waited_for() {
    const SLOW: Duration = Duration::from_millis(200);
    #[derive(Clone, Default)]
    struct Slowly(Arc<MemoryTokens>);
    impl TokenStore for Slowly {
        fn get(&self, id: &str) -> Option<String> {
            self.0.get(id)
        }
        fn set(&self, id: &str, token: &str) -> anyhow::Result<()> {
            std::thread::sleep(SLOW);
            self.0.set(id, token)
        }
        fn remove(&self, id: &str) {
            std::thread::sleep(SLOW);
            self.0.remove(id);
        }
    }
    let home = Home::with(Slowly::default());
    let wait = |s: &SignIn, limit: Duration| {
        let began = Instant::now();
        (s.finish(limit), began.elapsed())
    };
    let sign_in = |s: &SignIn, watch: &mut watch::Receiver<State>| {
        s.password("demo", "", true);
        run(async { drop(until_signed_in(watch).await) });
    };
    let (fake, s, mut watch) = runtime::handle().block_on(at_the_door(&home));
    sign_in(&s, &mut watch);
    assert!(wait(&s, Duration::from_secs(5)).0);
    assert_eq!(home.token().as_deref(), Some(TOKEN));
    assert!(wait(&s, Duration::from_secs(5)).1 < SLOW, "nothing is left to do");

    fake.rule(Rule { path: "/Sessions/Logout".into(), delay: 2 * SLOW, ..Default::default() });
    // (From before it: the server may be asked before anybody waits.)
    let began = Instant::now();
    s.sign_out();
    let (done, _) = wait(&s, Duration::from_secs(5));
    assert!(done && began.elapsed() >= 2 * SLOW, "the server was told, too: {:?}", began.elapsed());
    assert_eq!((home.token(), count(&fake, "/Sessions/Logout")), (None, 1));

    // Not for ever.
    answer(&fake, "/Sessions/Logout", Answer::Never);
    sign_in(&s, &mut watch);
    s.sign_out();
    let (done, took) = wait(&s, SLOW);
    assert!(!done && took < 5 * SLOW, "{took:?}");
}

/// Nobody can use its token again: the server forgets it too.
#[test]
fn a_sign_in_that_is_not_remembered_ends_with_the_program() {
    let end = Duration::from_secs(5);
    for remember in [false, true] {
        let home = Home::new();
        let (fake, s, mut watch) = runtime::handle().block_on(at_the_door(&home));
        s.password("demo", "", remember);
        run(async { drop(until_signed_in(&mut watch).await) });
        assert!(s.finish(end) && s.finish(end));
        let told: Vec<_> = fake.seen().into_iter().filter(|r| r.path == "/Sessions/Logout").collect();
        assert_eq!(told.len(), usize::from(!remember), "once, and only if it is not remembered");
        assert!(told.iter().all(|r| r.auth.as_deref().unwrap_or_default().contains(TOKEN)));
    }
}

/// What is asked for after that is refused, which does not count as a sign-out by the server: what
/// the user searched for and set stays.
#[test]
fn the_end_of_a_sign_in_that_is_not_remembered_takes_nothing_else_away() {
    let home = Home::new();
    let (fake, s, mut watch) = runtime::handle().block_on(at_the_door(&home));
    s.password("demo", "", false);
    let session = runtime::handle().block_on(until_signed_in(&mut watch));
    recent::add(&session, "aurora");
    session.account.change("t", |c| c.hide_played_in_latest = Some(false));
    assert!(s.finish(Duration::from_secs(5)));
    let saved = fake.seen().into_iter().filter(|r| r.method == "POST" && r.path == "/Users/Configuration").count();
    assert_eq!((saved, count(&fake, "/Sessions/Logout")), (1, 1));
    answer(&fake, "/Items", Answer::Status(401));
    assert!(runtime::handle().block_on(session.client.get_items(&Default::default())).unwrap_err().is_unauthorized());
    assert!(matches!(*watch.borrow(), State::SignedIn(_)));
    assert_eq!(recent::list(&session), ["aurora"]);
}

#[test]
fn a_sign_in_that_is_not_remembered_ends_when_another_server_is_chosen() {
    run(async {
        let (fake, s, mut watch) = at_the_door(&Home::new()).await;
        s.password("demo", "", false);
        let session = until_signed_in(&mut watch).await;
        s.show_servers();
        soon("the sign-out", || count(&fake, "/Sessions/Logout") == 1).await;
        assert_eq!(session.client.token(), None);
        // Signing out tells it once as well.
        s.choose_server(SERVER_ID);
        until_login(&mut watch).await;
        s.password("demo", "", false);
        until_signed_in(&mut watch).await;
        s.sign_out();
        until_login(&mut watch).await;
        assert!(tokio::task::block_in_place(|| s.finish(Duration::from_secs(5))));
        assert_eq!(count(&fake, "/Sessions/Logout"), 2);
    });
}

fn slowly(fake: &Fake, path: &str, seconds: u64) {
    fake.rule(Rule { path: path.into(), delay: Duration::from_secs(seconds), ..Default::default() });
}

/// The users are added when they come, and change nothing else on the page.
#[test]
fn a_password_can_be_typed_before_the_users_are_there() {
    run(async {
        let fake = fake_server::start(0).await;
        slowly(&fake, "/Users/Public", 3);
        slowly(&fake, "/QuickConnect/Enabled", 3);
        let (s, mut watch) = Home::new().open();
        let began = Instant::now();
        s.add_server(&fake.addr.to_string());
        until_login(&mut watch).await;
        assert!(began.elapsed() < Duration::from_millis(2800), "{:?}", began.elapsed());
        assert_eq!(say(&watch.borrow()), r#"Login { "Fake Jellyfin", 0 users, Off, busy: false, None }"#);
        answer(&fake, "/Users/AuthenticateByName", Answer::Status(401));
        s.password("demo", "wrong", true);
        let all = r#"Login { "Fake Jellyfin", 1 users, Offered, busy: false, Some(WrongPassword) }"#;
        until(&mut watch, "the rest of the page", |s| say(s) == all).await;
    });
}

#[test]
fn a_slow_server_does_not_hold_the_page_after_a_sign_out() {
    run(async {
        let (fake, s, mut watch) = at_the_door(&Home::new()).await;
        s.password("demo", "", true);
        until_signed_in(&mut watch).await;
        ["/Users/Public", "/QuickConnect/Enabled", "/Branding/"].into_iter().for_each(|path| answer(&fake, path, Answer::Never));
        s.sign_out();
        let began = Instant::now();
        until_login(&mut watch).await;
        assert!(began.elapsed() < Duration::from_secs(3), "{:?}", began.elapsed());
        s.password("demo", "", true);
        until_signed_in(&mut watch).await;
    });
}

#[test]
fn what_one_server_says_late_is_not_shown_for_another() {
    run(async {
        let (slow, quick) = (fake_server::start(0).await, fake_server::start(0).await);
        let users = Answer::Json(json!([{ "Name": "a" }, { "Name": "b" }]));
        slow.rule(Rule { path: "/Users/Public".into(), delay: Duration::from_secs(2), answer: users, ..Default::default() });
        let (s, mut watch) = Home::new().open();
        s.add_server(&slow.addr.to_string());
        until_login(&mut watch).await;
        s.show_servers();
        s.add_server(&quick.addr.to_string());
        until_login(&mut watch).await;
        sleep(Duration::from_millis(1500)).await;
        assert_eq!(say(&watch.borrow()), r#"Login { "Fake Jellyfin", 1 users, Offered, busy: false, None }"#);
    });
}

/// The page after a sign-out is there at once, and is filled by its own server only.
#[test]
fn what_one_server_says_late_is_not_shown_after_a_sign_out_from_another() {
    run(async {
        let (slow, mine) = (fake_server::start(0).await, fake_server::start(0).await);
        answer(&slow, "/System/Info/Public", Answer::Json(json!({ "Id": "other", "ServerName": "Other", "Version": "10.11.0" })));
        answer(&slow, "/Users/Public", Answer::Held);
        answer(&mine, "/Users/Public", Answer::Never);
        let home = Home::new();
        home.signed_in_to(&mine.addr.to_string(), SERVER_ID);
        let (s, mut watch) = home.open();
        s.add_server(&slow.addr.to_string());
        until_login(&mut watch).await;
        s.choose_server(SERVER_ID);
        until_signed_in(&mut watch).await;
        s.sign_out();
        slow.let_go();
        let shown = until(&mut watch, "the page of the server", |s| matches!(s, State::Login { users, busy, .. } if !busy || !users.is_empty())).await;
        assert!(matches!(shown, State::Login { users, .. } if users.is_empty()), "the users of the other one");
    });
}

#[test]
fn a_keychain_that_refuses_does_not_undo_the_sign_in() {
    struct Refuses;
    impl TokenStore for Refuses {
        fn get(&self, _: &str) -> Option<String> {
            None
        }
        fn set(&self, _: &str, _: &str) -> anyhow::Result<()> {
            anyhow::bail!("locked")
        }
        fn remove(&self, _: &str) {}
    }
    run(async {
        let (_fake, s, mut watch) = at_the_door(&Home::with(Refuses)).await;
        s.password("demo", "", true);
        until_signed_in(&mut watch).await;
        sleep(Duration::from_millis(200)).await;
        assert!(matches!(&*watch.borrow_and_update(), State::SignedIn(_)));
    });
}

#[test]
fn signing_out_keeps_the_server() {
    run(async {
        let home = Home::new();
        let (fake, s, mut watch) = at_the_door(&home).await;
        s.password("demo", "", true);
        let session = until_signed_in(&mut watch).await;
        until_token(&home, Some(TOKEN)).await;
        recent::add(&session, "aurora");
        s.sign_out();
        assert!(recent::list(&session).is_empty(), "nor what was searched for");
        // At once: nothing of the user is shown any longer.
        assert!(matches!(&*watch.borrow_and_update(), State::Login { server, .. } if server.name == "Fake Jellyfin"));
        until_login(&mut watch).await;
        until_token(&home, None).await;
        let saved = saved_servers(&home.storage).servers;
        assert_eq!((saved.len(), saved[0].user_id.as_deref()), (1, None));
        assert!(fake.seen().iter().any(|r| r.path == "/Sessions/Logout" && r.auth.as_deref().unwrap_or_default().contains(TOKEN)));
        assert_eq!(session.client.token(), None, "nobody can go on with it");
        s.password("demo", "", true);
        until_signed_in(&mut watch).await;
    });
}

fn count(fake: &Fake, path: &str) -> usize {
    fake.seen().iter().filter(|r| r.path == path).count()
}

/// The device was removed in the dashboard, or the password changed.
#[test]
fn a_token_refused_while_the_app_is_open_leads_to_the_sign_in_page() {
    run(async {
        let home = Home::new();
        let (fake, s, mut watch) = at_the_door(&home).await;
        s.password("demo", "", true);
        let session = until_signed_in(&mut watch).await;
        until_token(&home, Some(TOKEN)).await;
        let page = HomePage::new(session.clone());
        page.watch().wait_for(|s| !s.loading).await.unwrap();
        fake.clear();
        fake.revoke_tokens();
        // Many requests at once, and all of them fail.
        page.refresh();
        let (server, problem) = until_login(&mut watch).await;
        assert_eq!((server.id.as_str(), server.user_id, problem), (SERVER_ID, None, None));
        until_token(&home, None).await;
        assert_eq!(saved_servers(&home.storage).servers.iter().map(|s| (s.id.as_str(), s.user_id.as_deref())).collect::<Vec<_>>(), [(SERVER_ID, None)]);
        assert_eq!(session.client.token(), None, "nobody can go on with it");
        page.watch().wait_for(|s| !s.loading).await.unwrap();
        sleep(Duration::from_millis(100)).await;
        assert_eq!(count(&fake, "/Users/Public"), 1, "one sign-in page for all of them");
        s.password("demo", "", true);
        until_signed_in(&mut watch).await;
    });
}

/// Whatever is asked, not only by the home page.
#[test]
fn every_request_notices_a_refused_token() {
    run(async {
        let (fake, s, mut watch) = at_the_door(&Home::new()).await;
        for what in ["an answer", "no answer", "a picture", "a download"] {
            s.password("demo", "", true);
            let client = until_signed_in(&mut watch).await.client.clone();
            fake.revoke_tokens();
            let failed = match what {
                "an answer" => client.get_current_user().await.is_err(),
                "no answer" => client.report_session_ended().await.is_err(),
                "a picture" => client.get_bytes(&client.url_with_token("/Items/1/Images/Primary", &[])).await.is_err(),
                _ => client.open_download(&client.original_url("1"), 0, None).await.is_err(),
            };
            assert!(failed && !matches!(&*watch.borrow_and_update(), State::SignedIn(_)), "{what}");
            until_login(&mut watch).await;
        }
    });
}

#[test]
fn a_refusal_of_something_else_does_not_sign_out() {
    run(async {
        let home = Home::new();
        let (fake, s, mut watch) = at_the_door(&home).await;
        // The web socket tries again by itself, and may be refused for reasons of its own.
        answer(&fake, "/socket", Answer::Status(401));
        s.password("demo", "", true);
        let old = until_signed_in(&mut watch).await;
        until_token(&home, Some(TOKEN)).await;
        soon("the web socket", || count(&fake, "/socket") > 0).await;
        for status in [403, 404, 500] {
            answer(&fake, "/UserViews", Answer::Status(status));
            assert!(old.client.get_user_views(&Default::default()).await.is_err());
        }
        let elsewhere = fake_server::start(0).await;
        answer(&elsewhere, "/", Answer::Status(401));
        assert!(old.client.get_bytes(&format!("http://{}/a.jpg", elsewhere.addr)).await.is_err());
        assert!(matches!(&*watch.borrow_and_update(), State::SignedIn(s) if Arc::ptr_eq(s, &old)));

        // What is left of a session that was closed says nothing about the one that is open.
        answer(&fake, "/UserViews", Answer::Status(401));
        s.show_servers();
        assert!(old.client.get_user_views(&Default::default()).await.is_err());
        assert!(matches!(&*watch.borrow_and_update(), State::Servers { busy: false, .. }));
        s.choose_server(SERVER_ID);
        let new = until_signed_in(&mut watch).await;
        assert!(old.client.get_user_views(&Default::default()).await.is_err());
        assert!(matches!(&*watch.borrow_and_update(), State::SignedIn(s) if Arc::ptr_eq(s, &new)));
        assert_eq!(home.token().as_deref(), Some(TOKEN));
    });
}

#[test]
fn a_newer_command_wins() {
    run(async {
        let home = Home::new();
        let (fake, s, mut watch) = at_the_door(&home).await;
        fake.rule(Rule { path: "/Users/AuthenticateByName".into(), delay: Duration::from_millis(400), ..Default::default() });
        s.password("demo", "", true);
        s.show_servers();
        sleep(Duration::from_secs(1)).await;
        assert_eq!(say(&watch.borrow_and_update()), "Servers { 1 saved, 0 found, busy: false, None }");
        assert_eq!(home.token(), None);
    });
}

#[test]
fn a_server_can_be_chosen_and_forgotten() {
    run(async {
        let home = Home::new();
        let fake = fake_server::start(0).await;
        home.signed_in_to("127.0.0.1:9", "off");
        home.signed_in_to(&fake.addr.to_string(), SERVER_ID);
        let (s, mut watch) = home.open();
        s.show_servers();
        s.choose_server("off");
        assert_eq!(until_problem(&mut watch).await, Problem::NoAnswer);
        s.choose_server("nobody knows");
        s.choose_server(SERVER_ID);
        until_signed_in(&mut watch).await;
        s.show_servers();
        s.forget_server(SERVER_ID);
        until(&mut watch, "a shorter list", |s| matches!(s, State::Servers { saved, .. } if saved.len() == 1 && saved[0].id == "off")).await;
        until_token(&home, None).await;
    });
}

#[test]
fn without_a_server_it_starts_with_the_list() {
    run(async {
        let (s, mut watch) = Home::new().open();
        s.start();
        until(&mut watch, "the server list", |s| matches!(s, State::Servers { saved, busy: false, problem: None, .. } if saved.is_empty())).await;
    });
}

/// Changes wait a moment, and nobody waits for that before leaving.
#[test]
fn what_was_just_set_is_saved_at_the_end() {
    run(async {
        let home = Home::new();
        let (fake, s, mut watch) = at_the_door(&home).await;
        for (n, leave) in [(5000, true), (15000, false)] {
            s.password("demo", "", true);
            let session = until_signed_in(&mut watch).await;
            session.settings.set_skip_back_length(n);
            session.account.change("next", move |c| c.enable_next_episode_auto_play = Some(!leave));
            if leave {
                s.sign_out();
            }
            let all = s.clone();
            // Less than a change waits for others.
            assert!(tokio::task::spawn_blocking(move || all.finish(Duration::from_millis(700))).await.unwrap(), "leave: {leave}");
            assert_eq!(fake.state().preferences(USER_ID)["CustomPrefs"]["skipBackLength"], json!(n.to_string()), "leave: {leave}");
            assert_eq!(fake.state().configuration(USER_ID)["EnableNextEpisodeAutoPlay"], json!(!leave), "leave: {leave}");
            if leave {
                let seen = fake.seen();
                let at = |path: &str| seen.iter().position(|r| r.method == "POST" && r.path == path);
                assert!(at("/Users/Configuration") < at("/Sessions/Logout"), "the token still counts");
                until_login(&mut watch).await;
            }
        }
    });
}

#[test]
fn what_a_user_sets_is_saved_on_the_server() {
    run(async {
        let home = Home::new();
        let (fake, s, mut watch) = at_the_door(&home).await;
        s.password("demo", "", true);
        let session = until_signed_in(&mut watch).await;
        session.settings.set("homesection0", Some("nextup"), true);
        session.settings.set("homesection1", Some("none"), true);
        sleep(Duration::from_millis(500)).await;
        let kept = fake.state().preferences(USER_ID);
        assert_eq!((&kept["CustomPrefs"]["homesection0"], &kept["CustomPrefs"]["homesection1"]), (&json!("nextup"), &json!("none")));
        let sent = fake.seen().iter().filter(|r| r.method == "POST" && r.path.starts_with("/DisplayPreferences/")).count();
        assert_eq!(sent, 1, "changes that come together are sent together");
    });
}
