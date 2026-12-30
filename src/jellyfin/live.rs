//! What the server tells by itself, over its web socket (AUTH-165…171).

use std::sync::Arc;

use jellyfin_api::Client;
use jellyfin_api::ws::{self, WsEvent, WsHandle};
use serde_json::Value;
use tokio::sync::broadcast;

use crate::runtime;

/// The open connection. It is made again by itself when it breaks, and ends with this.
pub struct Live {
    news: broadcast::Sender<News>,
    _socket: WsHandle,
}

#[derive(Clone, Debug)]
pub enum News {
    /// `{"MessageType": …, "Data": …}`.
    Message(Arc<Value>),
    /// The connection was lost and is there again: something may have been missed.
    Back,
}

impl Live {
    pub fn new(client: Client) -> Self {
        let (socket, mut events) = {
            let _inside = runtime::handle().enter();
            ws::spawn(client)
        };
        let news = broadcast::channel(256).0;
        let out = news.clone();
        runtime::handle().spawn(async move {
            let mut lost = false;
            while let Some(event) = events.recv().await {
                let news = match event {
                    WsEvent::Message { raw, .. } => News::Message(Arc::new(raw)),
                    WsEvent::Connected if std::mem::take(&mut lost) => News::Back,
                    WsEvent::Connected => continue,
                    WsEvent::Disconnected(why) => {
                        log::info!("web socket: {why}");
                        lost = true;
                        continue;
                    }
                };
                // An error only says that nobody listens.
                let _ = out.send(news);
            }
        });
        Self { news, _socket: socket }
    }

    pub fn listen(&self) -> broadcast::Receiver<News> {
        self.news.subscribe()
    }
}
