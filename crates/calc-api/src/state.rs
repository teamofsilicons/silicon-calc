//! What every handler shares.

use std::sync::Arc;

use sqlx::PgPool;

use crate::{accounts::Accounts, blobs::Blobs, config::Config};

#[derive(Clone)]
pub struct AppState {
    pub cfg: Arc<Config>,
    pub db: PgPool,
    pub accounts: Accounts,
    pub blobs: Blobs,
    /// In-flight work-account grants for queued imports. A retry supplies fresh credentials after a restart.
    pub(crate) import_sessions: Arc<tokio::sync::Mutex<std::collections::HashMap<uuid::Uuid, crate::auth::Caller>>>,
    /// What lets a browser open one stream or upload without a token. See `passes`.
    pub(crate) passes: crate::passes::Passes,
    /// The open lines (main sheets and copies), each owned by one task. See `lines`.
    pub lines: crate::lines::Registry,
    /// Wakes the notification sender when the outbox gets a row. See `notify`.
    pub notify: crate::notify::Notifier,
}
