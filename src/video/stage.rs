//! For the tests with a real mpv: a player's thread, and an mpv without picture and sound.

use std::time::{Duration, Instant};

use super::core::Core;

/// Runs a story as the player's thread does. Without libmpv it is not told.
pub fn tell(story: impl AsyncFnOnce()) {
    let _ = crate::runtime::handle();
    if let Err(e) = mpv::Mpv::create() {
        eprintln!("skipped, there is no libmpv: {e}");
        return;
    }
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    tokio::task::LocalSet::new().block_on(&rt, story());
}

/// Never a sound, never a window.
pub fn core() -> Core {
    let silent = [("vo", "null"), ("ao", "null")].map(|(k, v)| (k.to_owned(), v.to_owned()));
    Core::new("test", &silent.to_vec()).unwrap()
}

pub async fn pause(ms: u64) {
    tokio::time::sleep(Duration::from_millis(ms)).await;
}

pub async fn until(what: &str, f: impl Fn() -> bool) {
    let began = Instant::now();
    while !f() {
        assert!(began.elapsed() < Duration::from_secs(25), "{what} did not happen");
        pause(20).await;
    }
}
