//! What the server tells by itself, over its web socket (AUTH-165…171).

use std::sync::Arc;

use jellyfin_api::Client;
use jellyfin_api::ws::{self, WsEvent, WsHandle};
use serde_json::Value;
use tokio::sync::{broadcast, watch};

use crate::runtime;

/// The open connection. It is made again by itself when it breaks, and ends with this.
pub struct Live {
    news: broadcast::Sender<News>,
    connected: watch::Receiver<bool>,
    _socket: WsHandle,
}

#[derive(Clone, Debug)]
pub enum News {
    /// `{"MessageType": …, "Data": …}`.
    Message(Arc<Value>),
    /// The connection was lost and is there again: something may have been missed.
    Back,
    /// The user marked something that belongs in other rows from now on, and the server has it
    /// (`marks.rs`), or stopped watching something: the rows are asked for again at once.
    Marked,
    /// Episodes are hidden or shown in another way than before (`spoilers.rs`): the same items,
    /// drawn anew.
    Look,
    /// The user wants other things on the pages than before, or in another order (`account.rs`),
    /// and the server knows: they are asked for again at once.
    Arranged,
}

impl Live {
    pub fn new(client: Client) -> Self {
        let (socket, mut events) = {
            let _inside = runtime::handle().enter();
            ws::spawn(client)
        };
        let news = broadcast::channel(256).0;
        let out = news.clone();
        let (is_there, connected) = watch::channel(false);
        runtime::handle().spawn(async move {
            let mut lost = false;
            while let Some(event) = events.recv().await {
                match &event {
                    WsEvent::Connected => drop(is_there.send(true)),
                    WsEvent::Disconnected(_) => drop(is_there.send(false)),
                    WsEvent::Message { .. } => {}
                }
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
        Self { news, connected, _socket: socket }
    }

    pub fn listen(&self) -> broadcast::Receiver<News> {
        self.news.subscribe()
    }

    /// Whether the server's messages get here now. What it says between two connections is lost.
    pub fn connected(&self) -> watch::Receiver<bool> {
        self.connected.clone()
    }

    /// For what happens in this program itself: everybody hears it as if the server had said it.
    pub fn teller(&self) -> broadcast::Sender<News> {
        self.news.clone()
    }
}
