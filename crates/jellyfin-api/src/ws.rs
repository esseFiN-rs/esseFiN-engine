//! Server websocket (`/socket`): live notifications (library changes, user data, remote control
//! commands, SyncPlay, session lists, scheduled task progress, activity log, …).
//!
//! [`spawn`] runs a self-reconnecting connection on the tokio runtime and hands back a
//! [`WsHandle`] for sending and a receiver of [`WsEvent`]s.

use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use serde_json::Value;
use tokio::sync::mpsc;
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

/// Start the websocket. Must be called from within a tokio runtime.
pub fn spawn(client: Client) -> (WsHandle, mpsc::UnboundedReceiver<WsEvent>) {
    let (out_tx, mut out_rx) = mpsc::unbounded_channel::<String>();
    let (ev_tx, ev_rx) = mpsc::unbounded_channel::<WsEvent>();
    let task = tokio::spawn(async move {
        let mut backoff = Duration::from_secs(1);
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
            match tokio_tungstenite::connect_async(request).await {
                Ok((stream, _)) => {
                    backoff = Duration::from_secs(1);
                    let _ = ev_tx.send(WsEvent::Connected);
                    let (mut sink, mut source) = stream.split();
                    // Keep-alive interval is dictated by the server's ForceKeepAlive message.
                    let mut keepalive = tokio::time::interval(Duration::from_secs(30));
                    keepalive.tick().await;
                    let reason = loop {
                        tokio::select! {
                            msg = source.next() => match msg {
                                Some(Ok(Message::Text(text))) => {
                                    let raw: Value = match serde_json::from_str(&text) { Ok(v) => v, Err(_) => continue };
                                    let message_type = raw.get("MessageType").and_then(|m| m.as_str()).unwrap_or_default().to_string();
                                    if message_type == "ForceKeepAlive" {
                                        let secs = raw.get("Data").and_then(|d| d.as_f64()).unwrap_or(60.0);
                                        let period = Duration::from_secs_f64((secs / 2.0).max(5.0));
                                        keepalive = tokio::time::interval(period);
                                        keepalive.tick().await;
                                        let _ = sink.send(Message::text(r#"{"MessageType":"KeepAlive"}"#)).await;
                                    }
                                    let message = serde_json::from_value(raw.clone()).unwrap_or(OutboundWebSocketMessage::Unknown);
                                    let _ = ev_tx.send(WsEvent::Message { message, message_type, raw });
                                }
                                Some(Ok(Message::Ping(p))) => { let _ = sink.send(Message::Pong(p)).await; }
                                Some(Ok(Message::Close(c))) => break format!("closed: {c:?}"),
                                Some(Ok(_)) => {}
                                Some(Err(e)) => break e.to_string(),
                                None => break "stream ended".into(),
                            },
                            out = out_rx.recv() => match out {
                                Some(text) => { if let Err(e) = sink.send(Message::text(text)).await { break e.to_string(); } }
                                None => return,
                            },
                            _ = keepalive.tick() => {
                                if let Err(e) = sink.send(Message::text(r#"{"MessageType":"KeepAlive"}"#)).await { break e.to_string(); }
                            }
                        }
                    };
                    let _ = ev_tx.send(WsEvent::Disconnected(client.hide(&reason)));
                }
                Err(e) => {
                    let _ = ev_tx.send(WsEvent::Disconnected(client.hide(&e.to_string())));
                }
            }
            if ev_tx.is_closed() {
                return;
            }
            tokio::time::sleep(backoff).await;
            backoff = (backoff * 2).min(Duration::from_secs(30));
        }
    });
    (WsHandle { tx: out_tx, task }, ev_rx)
}
