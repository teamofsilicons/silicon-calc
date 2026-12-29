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
    /// The name of this running copy of the service, new at every start.
    pub copy: uuid::Uuid,
    /// Whether this copy is stopping.
    pub stopping: crate::stopping::Stopping,
    /// Sign-ins of the owners of queued imports whose access comes from a team. Never stored: see `imports`.
    pub(crate) import_sessions: Arc<tokio::sync::Mutex<std::collections::HashMap<uuid::Uuid, crate::auth::Caller>>>,
    /// Wakes the import worker of this copy: an import may be ready to run.
    pub(crate) import_ready: Arc<tokio::sync::Notify>,
    /// The open lines (main sheets and copies), each owned by one task. See `lines`.
    pub lines: crate::lines::Registry,
    /// Wakes the notification sender when the outbox gets a row. See `notify`.
    pub notify: crate::notify::Notifier,
}
