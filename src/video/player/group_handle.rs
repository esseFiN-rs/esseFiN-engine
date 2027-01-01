//! The groups of the server as an interface sees them.

use tokio::sync::watch;

use super::Player;
pub use crate::video::together::model::{Access, Group};
pub use crate::video::together::session::State;

/// "Watch together". With [`PlayerState::group`](super::PlayerState::group) the player says that a
/// group has it. What is played while in a group starts for everybody.
pub struct Together(pub(super) Player);

impl Together {
    /// The group, and what it does.
    pub fn watch(&self) -> watch::Receiver<State> {
        self.0.shared.out.group.subscribe()
    }

    /// Those that can be joined. Every error is a text for the log.
    pub async fn groups(&self) -> Result<Vec<Group>, String> {
        self.ask(|d, answer| {
            let d = d.clone();
            tokio::task::spawn_local(async move {
                if let Some(s) = d.group_session() {
                    let _ = answer.send(s.groups().await);
                }
            });
        })
        .await
    }

    /// Makes one and joins it. What plays alone stays alone.
    pub async fn create(&self, name: String) -> Result<(), String> {
        self.ask(|d, answer| {
            let d = d.clone();
            tokio::task::spawn_local(async move {
                if let Some(s) = d.group_session() {
                    let _ = answer.send(s.create(name).await);
                }
            });
        })
        .await
    }

    /// The player opens when it plays something.
    pub async fn join(&self, id: String) -> Result<(), String> {
        self.ask(|d, answer| {
            let d = d.clone();
            tokio::task::spawn_local(async move {
                if let Some(s) = d.group_session() {
                    let _ = answer.send(s.join(id).await);
                }
            });
        })
        .await
    }

    /// What plays goes on alone.
    pub fn leave(&self) {
        self.0.by_hand(|d| {
            let d = d.clone();
            tokio::task::spawn_local(async move {
                if let Some(s) = d.group_session()
                    && let Err(e) = s.leave().await
                {
                    log::warn!("group: the server did not hear that this player left: {e}");
                }
            });
        });
    }

    /// To what the group watches, after the player was closed.
    pub fn come_back(&self) {
        self.0.plays(|d| d.group_comes_back());
    }

    /// On without those the group waits for.
    pub fn play_anyway(&self) {
        self.0.by_hand(|d| d.play_anyway());
    }

    async fn ask<T: Send + 'static>(
        &self,
        f: impl FnOnce(&std::rc::Rc<super::desk::Desk>, tokio::sync::oneshot::Sender<Result<T, String>>) + Send + 'static,
    ) -> Result<T, String> {
        self.0.asks(f).await.unwrap_or_else(|| Err("no player".into()))
    }
}
