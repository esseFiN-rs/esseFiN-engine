//! `cargo run -p fake-server -- [port]` (default 8097). Sign in as `demo` with an empty password.
//! `FAKE_MORE=1`: with the long season, the playlist and Live TV. `FAKE_MANY=<n>`: with a library
//! of so many films. `FAKE_FILE=<path>`: the video that
//! is sent for a download. Rules for single requests: `POST /fake/rule` (`control.rs`).

#[tokio::main]
async fn main() {
    let port: u16 = std::env::args().nth(1).and_then(|p| p.parse().ok()).unwrap_or(8097);
    let fake = fake_server::start(port).await;
    if std::env::var_os("FAKE_MORE").is_some_and(|v| v != "0") {
        fake.more(200);
        fake.live_tv();
    }
    if let Some(n) = std::env::var("FAKE_MANY").ok().and_then(|n| n.parse().ok()) {
        fake.many(n);
    }
    if let Some(path) = std::env::var_os("FAKE_FILE") {
        fake.file(path);
    }
    eprintln!("fake Jellyfin server on http://{} (user: demo, no password)", fake.addr);
    std::future::pending::<()>().await;
}
