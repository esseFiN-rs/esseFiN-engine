//! What the tests of the browsing services share.
#![allow(dead_code)]

use std::sync::Arc;
use std::time::{Duration, Instant};

use essefin_engine::jellyfin::connection::{ConnectionMode, ServerInfo};
use essefin_engine::jellyfin::session::{Session, save_server};
use essefin_engine::jellyfin::sign_in::{Options, SignIn, SignInState};
use essefin_engine::jellyfin::tokens::{MemoryTokens, TokenStore};
use essefin_engine::runtime;
use essefin_engine::settings::storage::Storage;
use fake_server::{Answer, Fake, Rule, SERVER_ID, TOKEN, USER_ID};
use jellyfin_api::DeviceInfo;
use jellyfin_api::generated::api::GetItemParams;
use jellyfin_api::models::BaseItemDto;
use serde_json::{Value, json};
use tokio::sync::watch;
use tokio::time::sleep;

pub fn run(test: impl Future<Output = ()>) {
    runtime::handle().block_on(test);
}

pub async fn server() -> Fake {
    fake_server::start(0).await
}

pub async fn signed_in(fake: &Fake) -> Arc<Session> {
    signed_in_with(fake, Storage::in_memory()).await
}

/// With settings that are there already.
pub async fn signed_in_with(fake: &Fake, storage: Storage) -> Arc<Session> {
    sign_in_with(fake, storage).await.1
}

/// With what signs out again.
pub async fn signed_in_by(fake: &Fake) -> (SignIn, Arc<Session>) {
    sign_in_with(fake, Storage::in_memory()).await
}

async fn sign_in_with(fake: &Fake, storage: Storage) -> (SignIn, Arc<Session>) {
    let tokens = Arc::new(MemoryTokens::default());
    save_server(&storage, ServerInfo {
        id: SERVER_ID.into(),
        manual_address: Some(format!("http://{}", fake.addr)),
        last_connection_mode: Some(ConnectionMode::Manual),
        user_id: Some(USER_ID.into()),
        access_token: Some(TOKEN.into()),
        ..Default::default()
    });
    tokens.set(SERVER_ID, TOKEN).unwrap();
    let device = DeviceInfo { client: "esseFiN".into(), device: "test".into(), device_id: "t".into(), version: "0".into() };
    let s = SignIn::with(storage, tokens, device, Options { look_for_servers: false, ..Default::default() });
    let mut watch = s.watch();
    s.start();
    let state = tokio::time::timeout(Duration::from_secs(30), watch.wait_for(|s| matches!(s, SignInState::SignedIn(_)))).await.expect("signed in in time").unwrap().clone();
    let SignInState::SignedIn(session) = state else { unreachable!() };
    (s, session)
}

/// The id the pretend server gives to item `n`.
pub fn id(n: u32) -> String {
    format!("{n:032x}")
}

pub async fn item(s: &Session, n: u32) -> BaseItemDto {
    s.client.get_item(&id(n), &GetItemParams { user_id: Some(USER_ID.into()) }).await.unwrap()
}

pub async fn until<T: Clone>(watch: &mut watch::Receiver<T>, what: &str, fits: impl Fn(&T) -> bool) -> T {
    match tokio::time::timeout(Duration::from_secs(30), watch.wait_for(|s| fits(s))).await {
        Ok(s) => s.unwrap().clone(),
        Err(_) => panic!("waited for {what}"),
    }
}

/// Waits for something that is no state, half a minute at most: a busy computer may need long.
pub async fn soon(what: &str, is_so: impl Fn() -> bool) {
    let end = Instant::now() + Duration::from_secs(30);
    while !is_so() {
        assert!(Instant::now() < end, "waited for {what}");
        sleep(Duration::from_millis(5)).await;
    }
}

pub fn fails(path: &str, status: u16) -> Rule {
    Rule { path: path.into(), answer: Answer::Status(status), ..Default::default() }
}

pub fn slow(path: &str, millis: u64) -> Rule {
    Rule { path: path.into(), delay: Duration::from_millis(millis), ..Default::default() }
}

/// The queries of the requests to `path`, in order.
pub fn asked(fake: &Fake, path: &str) -> Vec<String> {
    fake.seen().into_iter().filter(|r| r.path == path).map(|r| r.query).collect()
}

/// The server says that these items have this user data now.
pub fn marks(list: Value) -> Value {
    json!({ "MessageType": "UserDataChanged", "Data": { "UserId": USER_ID, "UserDataList": list } })
}
