//! Server websocket (`/socket`): live notifications (library changes, user data, remote control
//! commands, SyncPlay, session lists, scheduled task progress, activity log, …).
//!
//! [`spawn`] runs a self-reconnecting connection on the tokio runtime and hands back a
//! [`WsHandle`] for sending and a receiver of [`WsEvent`]s.

use std::hash::{BuildHasher, RandomState};
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use serde_json::Value;
use tokio::sync::mpsc;
use tokio::time::{Instant, interval, sleep, sleep_until, timeout};
use tokio_tungstenite::tungstenite::Message;

use crate::Client;
use crate::models::OutboundWebSocketMessage;

#[derive(Debug, Clone)]
pub enum WsEvent {
    Connected,
    /// Why, as it may stand in a log.
    Disconnected(String),
    /// A decoded message plus the raw JSON (for message types the spec does not model in detail).
    Message { message: OutboundWebSocketMessage, message_type: String, raw: Value },
}

/// Handle to a running websocket task. Dropping it closes the connection.
pub struct WsHandle {
    tx: mpsc::UnboundedSender<String>,
    task: tokio::task::JoinHandle<()>,
}

impl WsHandle {
    /// Send `{"MessageType": message_type, "Data": data}` to the server.
    pub fn send(&self, message_type: &str, data: Value) {
        let msg = serde_json::json!({ "MessageType": message_type, "Data": data });
        let _ = self.tx.send(msg.to_string());
    }
}

impl Drop for WsHandle {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// Convert the HTTP base URL into the websocket endpoint for this client.
pub fn socket_url(client: &Client) -> Option<String> {
    let mut base = client.base_url()?;
    let scheme = if base.scheme() == "https" { "wss" } else { "ws" };
    base.set_scheme(scheme).ok()?;
    let token = client.token()?;
    let device_id = client.device().device_id;
    Some(format!(
        "{}/socket?ApiKey={}&deviceId={}",
        base.as_str().trim_end_matches('/'),
        token,
        percent_encoding::utf8_percent_encode(&device_id, percent_encoding::NON_ALPHANUMERIC)
    ))
}

/// How long things take on the connection.
#[derive(Clone, Copy)]
struct Pace {
    /// The server has to let us in within this.
    connect: Duration,
    /// Between two signs of life, until the server asks for its own time, and the least of those.
    alive: Duration,
    alive_least: Duration,
    /// Before the first new attempt.
    again: Duration,
}

const PACE: Pace = Pace { connect: Duration::from_secs(15), alive: Duration::from_secs(30), alive_least: Duration::from_secs(5), again: Duration::from_secs(1) };
/// No server asks for more.
const MOST_ALIVE: Duration = Duration::from_secs(3600);
const KEEP_ALIVE: &str = r#"{"MessageType":"KeepAlive"}"#;

/// Connections in a row that were given up because nothing came on them, and no question of ours was
/// ever answered.
#[derive(Default)]
struct Silence(u32);

impl Silence {
    /// Nothing may come for so long. A server that never answers is left less and less often.
    fn limit(&self, alive: Duration) -> Duration {
        alive * 5 / 2 * (1 << self.0.saturating_sub(1).min(6))
    }
}

/// A little more or less, so that the programs of a house do not all come back in the same moment.
fn about(wait: Duration) -> Duration {
    let chance = RandomState::new().hash_one(0) % 512;
    wait.mul_f64(0.75 + chance as f64 / 1024.)
}

/// Start the websocket. Must be called from within a tokio runtime.
pub fn spawn(client: Client) -> (WsHandle, mpsc::UnboundedReceiver<WsEvent>) {
    spawn_with(client, PACE)
}

fn spawn_with(client: Client, pace: Pace) -> (WsHandle, mpsc::UnboundedReceiver<WsEvent>) {
    let (out_tx, mut out_rx) = mpsc::unbounded_channel::<String>();
    let (ev_tx, ev_rx) = mpsc::unbounded_channel::<WsEvent>();
    let task = tokio::spawn(async move {
        let mut backoff = pace.again;
        let mut silence = Silence::default();
        loop {
            let Some(url) = socket_url(&client) else {
                let _ = ev_tx.send(WsEvent::Disconnected("not signed in".into()));
                return;
            };
            // Jellyfin 12.x requires the token in the Authorization header on the handshake.
            let request = {
                use tokio_tungstenite::tungstenite::client::IntoClientRequest;
                let mut r = match url.as_str().into_client_request() {
                    Ok(r) => r,
                    Err(e) => {
                        let _ = ev_tx.send(WsEvent::Disconnected(client.hide(&e.to_string())));
                        return;
                    }
                };
                if let Ok(v) = client.authorization() {
                    r.headers_mut().insert("Authorization", v);
                }
                r
            };
            match timeout(pace.connect, tokio_tungstenite::connect_async(request)).await {
                Ok(Ok((stream, _))) => {
                    backoff = pace.again;
                    let _ = ev_tx.send(WsEvent::Connected);
                    let (mut sink, mut source) = stream.split();
                    // Keep-alive interval is dictated by the server's ForceKeepAlive message.
                    let mut alive = pace.alive;
                    let mut keepalive = interval(alive);
                    keepalive.tick().await;
                    // A computer that slept or changed its network is not told that the connection
                    // is gone: nothing comes any more, and that is all.
                    let mut heard = Instant::now();
                    let reason = loop {
                        tokio::select! {
                            msg = source.next() => { if let Some(Ok(_)) = &msg { heard = Instant::now(); } match msg {
                                Some(Ok(Message::Text(text))) => {
                                    let raw: Value = match serde_json::from_str(&text) { Ok(v) => v, Err(_) => continue };
                                    let message_type = raw.get("MessageType").and_then(|m| m.as_str()).unwrap_or_default().to_string();
                                    if message_type == "ForceKeepAlive" {
                                        let secs = raw.get("Data").and_then(|d| d.as_f64()).unwrap_or(60.0);
                                        alive = Duration::try_from_secs_f64(secs / 2.0).unwrap_or(pace.alive).clamp(pace.alive_least, MOST_ALIVE);
                                        keepalive = interval(alive);
                                        keepalive.tick().await;
                                        let _ = sink.send(Message::text(KEEP_ALIVE)).await;
                                    }
                                    if message_type == "KeepAlive" {
                                        silence.0 = 0;
                                    }
                                    let message = serde_json::from_value(raw.clone()).unwrap_or(OutboundWebSocketMessage::Unknown);
                                    let _ = ev_tx.send(WsEvent::Message { message, message_type, raw });
                                }
                                Some(Ok(Message::Ping(p))) => { let _ = sink.send(Message::Pong(p)).await; }
                                Some(Ok(Message::Pong(_))) => silence.0 = 0,
                                Some(Ok(Message::Close(c))) => break format!("closed: {c:?}"),
                                Some(Ok(_)) => {}
                                Some(Err(e)) => break e.to_string(),
                                None => break "stream ended".into(),
                            } },
                            out = out_rx.recv() => match out {
                                Some(text) => { if let Err(e) = sink.send(Message::text(text)).await { break e.to_string(); } }
                                None => return,
                            },
                            _ = keepalive.tick() => {
                                // (Not every server answers the first; the second is answered by any.)
                                if let Err(e) = sink.send(Message::text(KEEP_ALIVE)).await { break e.to_string(); }
                                if let Err(e) = sink.send(Message::Ping(Default::default())).await { break e.to_string(); }
                            }
                            () = sleep_until(heard + silence.limit(alive)) => {
                                silence.0 += 1;
                                break "nothing came any more".into();
                            }
                        }
                    };
                    let _ = ev_tx.send(WsEvent::Disconnected(client.hide(&reason)));
                }
                Ok(Err(e)) => {
                    let _ = ev_tx.send(WsEvent::Disconnected(client.hide(&e.to_string())));
                }
                Err(_) => {
                    let _ = ev_tx.send(WsEvent::Disconnected("no answer".into()));
                }
            }
            if ev_tx.is_closed() {
                return;
            }
            sleep(about(backoff)).await;
            backoff = (backoff * 2).min(Duration::from_secs(30));
        }
    });
    (WsHandle { tx: out_tx, task }, ev_rx)
}

#[cfg(test)]
mod tests {
    use tokio::net::{TcpListener, TcpStream};
    use tokio_tungstenite::{WebSocketStream, accept_async};

    use super::*;
    use crate::DeviceInfo;

    const MS: Duration = Duration::from_millis(1);
    const QUICK: Pace = Pace { connect: Duration::from_millis(200), alive: Duration::from_millis(100), alive_least: Duration::from_millis(100), again: Duration::from_millis(10) };

    async fn somewhere() -> (TcpListener, Client) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let client = Client::new(DeviceInfo { client: "t".into(), device: "t".into(), device_id: "t".into(), version: "0".into() }).unwrap();
        client.set_base_url(format!("http://{}", listener.local_addr().unwrap()).parse().unwrap());
        client.set_token(Some("secret".into()));
        (listener, client)
    }

    async fn next(events: &mut mpsc::UnboundedReceiver<WsEvent>) -> String {
        match timeout(Duration::from_secs(10), events.recv()).await.expect("something happens").unwrap() {
            WsEvent::Connected => "connected".into(),
            WsEvent::Disconnected(why) => why,
            WsEvent::Message { message_type, .. } => message_type,
        }
    }

    async fn comes(listener: &TcpListener) -> WebSocketStream<TcpStream> {
        accept_async(listener.accept().await.unwrap().0).await.unwrap()
    }

    /// Also when it greets: what comes at the start says nothing of later.
    #[tokio::test]
    async fn a_connection_on_which_nothing_comes_any_more_is_made_again() {
        let (listener, client) = somewhere().await;
        let (_handle, mut events) = spawn_with(client, QUICK);
        let mut silent = comes(&listener).await;
        silent.send(Message::text(r#"{"MessageType":"ForceKeepAlive","Data":0.2}"#)).await.unwrap();
        let began = Instant::now();
        assert_eq!((next(&mut events).await, next(&mut events).await), ("connected".into(), "ForceKeepAlive".into()));
        // (It is there, and reads nothing.)
        assert_eq!(next(&mut events).await, "nothing came any more");
        assert!(began.elapsed() >= 240 * MS, "{:?}", began.elapsed());
        let _second = comes(&listener).await;
        assert_eq!(next(&mut events).await, "connected");
    }

    #[tokio::test]
    async fn a_server_that_answers_only_pings_is_kept() {
        let (listener, client) = somewhere().await;
        let (_handle, mut events) = spawn_with(client, QUICK);
        let mut server = comes(&listener).await;
        assert_eq!(next(&mut events).await, "connected");
        // (Reading answers them.)
        let asked = timeout(1000 * MS, async {
            let mut asked = 0;
            while let Some(Ok(m)) = server.next().await {
                asked += u32::from(m.is_ping());
            }
            asked
        });
        assert!(asked.await.is_err(), "it was left");
        assert!(events.try_recv().is_err());
    }

    /// Any sign of life counts, also where no question is ever answered.
    #[tokio::test]
    async fn a_server_that_only_tells_its_news_is_kept() {
        let (listener, client) = somewhere().await;
        let (_handle, mut events) = spawn_with(client, QUICK);
        let mut server = comes(&listener).await;
        assert_eq!(next(&mut events).await, "connected");
        for _ in 0..12 {
            sleep(80 * MS).await;
            server.send(Message::text(r#"{"MessageType":"Sessions"}"#)).await.unwrap();
            assert_eq!(next(&mut events).await, "Sessions");
        }
    }

    #[test]
    fn a_server_that_never_answers_is_left_less_and_less_often() {
        let waits = |losses| Silence(losses).limit(Duration::from_secs(30)).as_secs();
        assert_eq!([0, 1, 2, 3, 4].map(waits), [75, 75, 150, 300, 600]);
        assert_eq!(waits(u32::MAX), 75 * 64);
    }

    #[tokio::test]
    async fn a_server_that_lets_nobody_in_is_not_waited_for() {
        let (listener, client) = somewhere().await;
        let (_handle, mut events) = spawn_with(client, QUICK);
        let _open = listener.accept().await.unwrap();
        assert_eq!(next(&mut events).await, "no answer");
        let _second = comes(&listener).await;
        assert_eq!(next(&mut events).await, "connected");
    }

    #[test]
    fn the_wait_is_about_as_long_as_it_was() {
        let waits: Vec<_> = (0..200).map(|_| about(Duration::from_secs(4))).collect();
        assert!(waits.iter().all(|w| (3.0..5.0).contains(&w.as_secs_f64())));
        assert!(waits.iter().any(|w| *w != waits[0]));
    }
}
