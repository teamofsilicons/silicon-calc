//! Stopping in two steps, because whoever sends requests here learns of it a little later. First `/readyz` says no and
//! nothing new is started, while requests still get their answers. Then live streams end, no connection is taken any more,
//! and what still runs is finished.

use std::sync::Arc;

use tokio::sync::watch;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Step {
    Running,
    NothingNew,
    Closing,
}

#[derive(Clone)]
pub struct Stopping(Arc<watch::Sender<Step>>);

impl Default for Stopping {
    fn default() -> Self {
        Self(Arc::new(watch::channel(Step::Running).0))
    }
}

impl Stopping {
    pub fn nothing_new(&self) {
        self.0.send_replace(Step::NothingNew);
    }

    pub fn close(&self) {
        self.0.send_replace(Step::Closing);
    }

    /// Nothing new should start.
    pub fn begun(&self) -> bool {
        *self.0.borrow() > Step::Running
    }

    pub async fn wait_begun(&self) {
        let _ = self.0.subscribe().wait_for(|s| *s > Step::Running).await;
    }

    /// Live streams end now.
    pub async fn wait_closing(&self) {
        let _ = self.0.subscribe().wait_for(|s| *s == Step::Closing).await;
    }

    /// Sleeps, or until nothing new should start. Answers whether to go on.
    pub async fn sleep(&self, time: std::time::Duration) -> bool {
        tokio::select! {
            _ = self.wait_begun() => false,
            _ = tokio::time::sleep(time) => !self.begun(),
        }
    }
}
