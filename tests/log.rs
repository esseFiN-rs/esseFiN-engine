//! In a process of its own: a program has one log.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use essefin_engine::jellyfin::pictures::Pictures;
use essefin_engine::jellyfin::sign_in::{Options, SignIn, SignInState as State};
use essefin_engine::jellyfin::tokens::MemoryTokens;
use essefin_engine::runtime;
use essefin_engine::settings::storage::Storage;
use fake_server::{Answer, Rule, TOKEN};
use jellyfin_api::{Client, DeviceInfo};
use serde_json::json;
use tokio::sync::watch;

static LINES: Mutex<Vec<String>> = Mutex::new(Vec::new());

struct Lines;
impl log::Log for Lines {
    fn enabled(&self, _: &log::Metadata) -> bool {
        true
    }
    fn log(&self, r: &log::Record) {
        LINES.lock().unwrap().push(format!("{} {}: {}", r.level(), r.target(), r.args()));
    }
    fn flush(&self) {}
}

async fn until(watch: &mut watch::Receiver<State>, what: &str, fits: impl Fn(&State) -> bool) -> State {
    tokio::time::timeout(Duration::from_secs(5), watch.wait_for(|s| fits(s))).await.unwrap_or_else(|_| panic!("waited for {what}")).unwrap().clone()
}

/// At "trace" the crate of the web socket writes down all that it sends: no other line may.
#[test]
fn no_token_gets_into_the_log() {
    log::set_logger(&Lines).unwrap();
    log::set_max_level(log::LevelFilter::Debug);
    let other = tokio::runtime::Runtime::new().unwrap();
    let fake = other.block_on(fake_server::start(0));
    let dir = std::env::temp_dir().join(format!("essefin-log-{}", std::process::id()));
    runtime::handle().block_on(async {
        let device = DeviceInfo { client: "esseFiN".into(), device: "test".into(), device_id: "t".into(), version: "0".into() };
        let options = Options { look_for_servers: false, ..Default::default() };
        let s = SignIn::with(Storage::in_memory(), Arc::new(MemoryTokens::default()), device.clone(), options);
        let mut watch = s.watch();
        s.add_server(&fake.addr.to_string());
        until(&mut watch, "the sign-in page", |s| matches!(s, State::Login { busy: false, .. })).await;
        // An answer with a token that cannot be read.
        fake.rule(Rule { path: "/Users/AuthenticateByName".into(), answer: Answer::Json(json!({ "AccessToken": TOKEN, "User": 5 })), times: Some(1), ..Default::default() });
        s.password("demo", "", true);
        until(&mut watch, "a problem", |s| matches!(s, State::Login { problem: Some(_), .. })).await;
        s.password("demo", "", true);
        let State::SignedIn(session) = until(&mut watch, "somebody signed in", |s| matches!(s, State::SignedIn(_))).await else { unreachable!() };
        let pictures = Pictures::new(dir.clone());
        // A client that was given no address yet.
        let nowhere = Client::new(device).unwrap();
        nowhere.set_token(Some(TOKEN.into()));
        let url = nowhere.url_with_token("/Items/1/Images/Primary", &[]);
        assert!(pictures.load(nowhere, url, 100).await.is_none());
        // And one whose server is gone.
        other.shutdown_background();
        let url = session.client.url_with_token("/Items/1/Images/Primary", &[]);
        assert!(url.contains(TOKEN));
        assert!(pictures.load(session.client.clone(), url, 100).await.is_none());
        // The web socket has noticed it too, and has tried again.
        tokio::time::sleep(Duration::from_millis(1500)).await;
    });
    let _ = std::fs::remove_dir_all(&dir);
    let lines = LINES.lock().unwrap();
    for part in ["decode failure", "picture /Items/1/Images/Primary", &format!("picture http://{}/Items/1/Images/Primary", fake.addr), "web socket"] {
        assert!(lines.iter().any(|l| l.contains(part)), "nothing about {part:?} in {lines:#?}");
    }
    let told: Vec<_> = lines.iter().filter(|l| l.contains(TOKEN)).collect();
    assert!(told.is_empty(), "{told:#?}");
}
