//! What the server is still to be told with the token of a session when its user signs out.

use std::sync::Arc;
use std::time::Duration;

use tokio::sync::oneshot;
use tokio::time::timeout;

use crate::settings::Shared;

/// So long a sign-out, and the end of the program, waits for the server to hear where a video stopped.
pub const LIMIT: Duration = Duration::from_secs(3);

/// Ends what goes on; the answer comes when the server knows. None: it has ended long ago.
type End = Box<dyn Fn() -> Option<oneshot::Receiver<()>> + Send>;

/// The players of one session.
#[derive(Clone)]
pub struct LastWords(Arc<Shared<Vec<End>>>);

impl LastWords {
    pub(super) fn new() -> Self {
        Self(Arc::new(Shared::new(Vec::new())))
    }

    pub(crate) fn add(&self, end: impl Fn() -> Option<oneshot::Receiver<()>> + Send + 'static) {
        self.0.lock().push(Box::new(end));
    }

    /// Everything ends now. None: nobody has anything to tell.
    pub(super) fn say(&self) -> Option<impl Future<Output = ()> + Send + use<>> {
        let told: Vec<_> = std::mem::take(&mut *self.0.lock()).iter().filter_map(|end| end()).collect();
        (!told.is_empty()).then_some(async move {
            let all = async {
                for one in told {
                    let _ = one.await;
                }
            };
            if timeout(LIMIT, all).await.is_err() {
                log::warn!("the server did not hear in time where the video stopped");
            }
        })
    }
}
