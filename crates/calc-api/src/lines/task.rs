//! One open line's task. It owns every change to the line's workbook: changes arrive as commands and are applied,
//! saved (the operation, its inverse and the new head in one transaction) and announced one at a time. Readers go
//! straight to the shared state and never wait for this task.
//!
//! Other copies of this service may have the same line open. So a change first waits for the line's turn, then catches up
//! with what is saved, and only then is it worked out. See `turns` and `store::persist`.
//!
//! Snapshots are made from a copy of the workbook taken under the read lock and encoded on a blocking thread in
//! the background, so a big line keeps taking changes while its snapshot is written.

use std::sync::{Arc, atomic::Ordering};

use calc_engine::{Op, Workbook};
use futures::future::BoxFuture;
use serde_json::{Value, json};
use time::OffsetDateTime;
use tokio::sync::{mpsc, oneshot};
use uuid::Uuid;

use super::{
    ApplyOutcome, ApplyRequest, LineEvent, LineHandle, OpKind,
    apply::{self, Ctx, Done, Mode},
    events,
    registry::{LineState, Shared, Slot},
    store, view,
};
use crate::{
    error::{ApiError, ApiResult},
    state::AppState,
    turns::Turn,
};

/// How long a change waits for the other copies of the service to finish theirs on the same line.
const PATIENCE: std::time::Duration = std::time::Duration::from_secs(20);
/// Further behind than this, a line is loaded again from its latest snapshot.
const CATCH_UP_MOST: i64 = 500;

/// One step of a change: builds an operation from the workbook as the earlier steps left it.
pub(crate) type Stage = Box<dyn FnOnce(&Workbook) -> ApiResult<Option<Op>> + Send>;

/// Runs inside the transaction that saves a change, with its version (notifications, copy bookkeeping).
pub(crate) type TxHook =
    Box<dyn for<'c> FnOnce(&'c mut sqlx::PgConnection, i64) -> BoxFuture<'c, ApiResult<()>> + Send>;

/// A change to apply as one version.
pub(crate) struct Job {
    pub author: Uuid,
    pub kind: OpKind,
    pub summary: Option<String>,
    pub base_version: Option<i64>,
    pub client_id: Option<String>,
    pub stages: Vec<Stage>,
    /// The number of edits in the request this came from (errors then name the failing one), or 0.
    pub edits: usize,
    pub undoes: Option<i64>,
    pub redoes: Option<i64>,
    pub hook: Option<TxHook>,
    /// Apply only if the line is still at this version (the change was worked out from it); 409 otherwise.
    pub expect_version: Option<i64>,
    /// Recheck an edit's access when it reaches the line task, including queued scope changes.
    pub session: Option<crate::auth::Caller>,
    pub expected_scope: Option<Option<Vec<u32>>>,
}

impl Job {
    pub fn new(author: Uuid, kind: OpKind, stages: Vec<Stage>) -> Self {
        Self {
            author,
            kind,
            summary: None,
            base_version: None,
            client_id: None,
            stages,
            edits: 0,
            undoes: None,
            redoes: None,
            hook: None,
            expect_version: None,
            session: None,
            expected_scope: None,
        }
    }

    pub fn from_request(req: ApplyRequest) -> Self {
        let mut job = Self::new(req.author, req.kind, vec![req.build]);
        job.summary = req.summary;
        job.base_version = req.base_version;
        job.client_id = req.client_id;
        job
    }
}

pub(crate) enum Cmd {
    Job(Box<Job>, oneshot::Sender<ApiResult<ApplyOutcome>>),
    Undo {
        author: Uuid,
        redo: bool,
        base_version: Option<i64>,
        client_id: Option<String>,
        reply: oneshot::Sender<ApiResult<ApplyOutcome>>,
    },
    Snapshot(oneshot::Sender<ApiResult<i64>>),
    /// Another copy of the service saved this version.
    CatchUp(i64, Option<oneshot::Sender<ApiResult<()>>>),
    Tick,
    Unload(oneshot::Sender<bool>),
    Stop {
        save: bool,
        reply: Option<oneshot::Sender<()>>,
    },
}

struct Line {
    app: AppState,
    shared: Arc<Shared>,
    /// The version of the latest snapshot written.
    last_snapshot: i64,
    /// A snapshot being written in the background, and its version.
    writing: Option<(i64, tokio::task::JoinHandle<ApiResult<i64>>)>,
    /// What is in memory is not what is saved, and loading it again failed.
    broken: bool,
}

/// Loads a line and starts its task.
pub(crate) async fn start(app: &AppState, line_id: &str) -> ApiResult<LineHandle> {
    let row: Option<(String, bool)> =
        sqlx::query_as("select sheet_id, is_main from lines where id = $1")
            .bind(line_id)
            .fetch_optional(&app.db)
            .await?;
    let Some((sheet_id, is_main)) = row else {
        return Err(ApiError::not_found(if line_id.starts_with("main:") {
            "This sheet"
        } else {
            "This copy"
        }));
    };
    let loaded = store::load(app, line_id).await?;
    let (tx, rx) = mpsc::unbounded_channel();
    let shared = Arc::new(Shared::new(
        line_id,
        &sheet_id,
        is_main,
        LineState::new(loaded.wb, loaded.version),
        tx,
        app.lines.inner.epoch,
    ));
    let handle = LineHandle {
        line_id: shared.line_id.clone(),
        sheet_id: shared.sheet_id.clone(),
        shared: shared.clone(),
    };
    let line = Line {
        app: app.clone(),
        shared,
        last_snapshot: loaded.snapshot,
        writing: None,
        broken: false,
    };
    tokio::spawn(line.run(rx));
    Ok(handle)
}

/// Runs CPU work on a blocking thread.
pub(crate) async fn blocking<R: Send + 'static>(
    f: impl FnOnce() -> R + Send + 'static,
) -> ApiResult<R> {
    tokio::task::spawn_blocking(f)
        .await
        .map_err(|e| ApiError::internal(format!("a line's work failed: {e}")))
}

/// Drops a big value off the async threads.
fn drop_later<T: Send + 'static>(v: T) {
    tokio::task::spawn_blocking(move || drop(v));
}

impl Line {
    async fn run(mut self, mut rx: mpsc::UnboundedReceiver<Cmd>) {
        while let Some(cmd) = rx.recv().await {
            match cmd {
                Cmd::Job(job, reply) => {
                    let res = self.job(*job).await;
                    let _ = reply.send(res);
                }
                Cmd::Undo {
                    author,
                    redo,
                    base_version,
                    client_id,
                    reply,
                } => {
                    let res = self.undo(author, redo, base_version, client_id).await;
                    let _ = reply.send(res);
                }
                Cmd::Snapshot(reply) => {
                    let res = self.snapshot_now().await;
                    let _ = reply.send(res);
                }
                Cmd::CatchUp(head, reply) => {
                    let res = self.catch_up(head).await;
                    if let Some(reply) = reply {
                        let _ = reply.send(res);
                    }
                }
                Cmd::Tick => {
                    if self.shared.idle_for() >= self.app.cfg.line_idle && self.try_unload().await {
                        break;
                    }
                    self.snapshot_if_due().await;
                }
                Cmd::Unload(reply) => {
                    let done = self.try_unload().await;
                    let _ = reply.send(done);
                    if done {
                        break;
                    }
                }
                Cmd::Stop { save, reply } => {
                    if save {
                        self.save().await;
                    } else if let Some((_, h)) = self.writing.take() {
                        let _ = h.await;
                    }
                    if let Some(r) = reply {
                        let _ = r.send(());
                    }
                    break;
                }
            }
            if self.broken {
                self.leave_registry();
                break;
            }
        }
        // Live streams end now; viewers reconnect to the line as it opens again.
        let _ = self.shared.closed.send(true);
        tracing::debug!(line = %self.shared.line_id, "line closed");
    }

    /// The next request loads the line again.
    fn leave_registry(&self) {
        let mut slots = self.app.lines.inner.slots.lock().expect("slots lock");
        if let Some(Slot::Open(h)) = slots.get(&*self.shared.line_id)
            && Arc::ptr_eq(&h.shared, &self.shared)
        {
            slots.remove(&*self.shared.line_id);
        }
    }

    /// Leaves the registry when nothing holds the line, saving a snapshot first.
    async fn try_unload(&mut self) -> bool {
        {
            let mut slots = self.app.lines.inner.slots.lock().expect("slots lock");
            // The registry's handle and this task are the only holders when nobody is using the line.
            if Arc::strong_count(&self.shared) > 2 || self.shared.events.receiver_count() > 0 {
                return false;
            }
            match slots.get(&*self.shared.line_id) {
                Some(Slot::Open(h)) if Arc::ptr_eq(&h.shared, &self.shared) => {
                    slots.remove(&*self.shared.line_id);
                }
                _ => return false,
            }
        }
        self.save().await;
        true
    }

    /// Waits until no other copy of the service is changing this line.
    async fn turn(&self) -> ApiResult<Turn> {
        Turn::take(
            &self.app.db,
            &format!("line:{}", self.shared.line_id),
            PATIENCE,
        )
        .await?
        .ok_or_else(ApiError::changed_elsewhere)
    }

    /// Applies what other copies of the service saved since, up to `head` at least, and tells the viewers here.
    async fn catch_up(&mut self, head: i64) -> ApiResult<()> {
        let from = self.shared.version();
        if head <= from {
            return Ok(());
        }
        if head - from > CATCH_UP_MOST {
            return self.reload().await;
        }
        while self.shared.version() < head {
            let after = self.shared.version();
            let page = store::ops_page(&self.app, &self.shared.line_id, after, None, 100).await?;
            let complete =
                !page.is_empty() && page.iter().zip(after + 1..).all(|(op, seq)| op.seq == seq);
            let last = after + page.len() as i64;
            let applied = if complete {
                let guard = self.shared.state.clone().write_owned().await;
                let replayed = blocking(move || {
                    let mut g = guard;
                    let ok = g.version == after
                        && page.iter().all(|s| {
                            apply::replay(&mut g.wb, &s.op, s.staged, &s.author.to_string(), s.at)
                                .is_ok()
                        });
                    g.version = last;
                    g.used.lock().expect("used lock").clear();
                    ok
                });
                replayed.await.unwrap_or(false)
            } else {
                false
            };
            if !applied {
                tracing::warn!(line = %self.shared.line_id, after, "the next changes don't fit what is in memory; loading the line again");
                return self.reload().await;
            }
            self.shared.version.store(last, Ordering::SeqCst);
        }
        // Whoever starts watching after this reads the new version first, so they miss nothing.
        if self.shared.events.receiver_count() > 0 {
            match events::replay_from_log(&self.app, &self.shared.line_id, from).await {
                Ok(changes) => {
                    let now = self.shared.version();
                    for change in changes
                        .into_iter()
                        .filter(|c| c["version"].as_i64().is_some_and(|v| v <= now))
                    {
                        self.shared.publish(LineEvent::Change(change));
                    }
                }
                Err(e) => {
                    tracing::warn!(line = %self.shared.line_id, error = %e.message, "reading the changes of another copy failed");
                    self.shared.publish(LineEvent::Reset);
                }
            }
        }
        Ok(())
    }

    async fn job(&mut self, job: Job) -> ApiResult<ApplyOutcome> {
        let mut turn = self.turn().await?;
        let res = self.job_in_turn(job, &mut turn).await;
        turn.end().await;
        res
    }

    /// Brings the line to what is saved now, and answers its sheet's owner. Nobody else changes it while the turn lasts.
    async fn catch_up_in_turn(&mut self) -> ApiResult<Uuid> {
        let (open, head, owner): (bool, i64, Uuid) = sqlx::query_as(
            "select l.status = 'open', l.head, s.owner from lines l join sheets s on s.id = l.sheet_id where l.id = $1",
        )
        .bind(&*self.shared.line_id)
        .fetch_optional(&self.app.db)
        .await?
        .ok_or_else(|| ApiError::not_found("This sheet"))?;
        if !open {
            return Err(ApiError::conflict(
                "This copy is closed and cannot be changed.",
                "Make a new copy to keep working.",
            ));
        }
        self.catch_up(head).await?;
        if self.shared.version() != head {
            return Err(ApiError::changed_elsewhere());
        }
        Ok(owner)
    }

    async fn job_in_turn(&mut self, job: Job, turn: &mut Turn) -> ApiResult<ApplyOutcome> {
        let owner = self.catch_up_in_turn().await?;
        let Job {
            author,
            kind,
            summary,
            base_version,
            client_id,
            stages,
            edits,
            undoes,
            redoes,
            hook,
            expect_version,
            session,
            expected_scope,
        } = job;
        if let Some(expected_scope) = expected_scope {
            let sheet = crate::perms::load_sheet(&self.app, &self.shared.sheet_id)
                .await?
                .ok_or_else(|| ApiError::not_found("This sheet"))?;
            let groups = crate::organizations::groups(&self.app, session.as_ref()).await?;
            let roles = crate::perms::sheet_roles(
                &self.app,
                Some(author),
                std::slice::from_ref(&sheet),
                groups,
            )
            .await?;
            let can_edit = roles
                .get(&sheet.id)
                .is_some_and(|(role, trash)| role.can_edit() && !trash);
            let scope = crate::perms::tab_scope(&self.app, Some(author), &sheet, groups).await?;
            if !can_edit || scope != expected_scope {
                return Err(ApiError::not_allowed(
                    "Sharing changed before this edit was saved.",
                    "Reload the sheet and try again.",
                ));
            }
        }
        let before = self.shared.version();
        if let Some(v) = expect_version
            && v != before
        {
            return Err(ApiError::conflict(
                format!(
                    "The sheet changed while this was being worked out (it was at version {v}, now {before})."
                ),
                "Try again; it is worked out afresh from the latest version.",
            ));
        }
        let at = now();
        let ctx = Ctx {
            author: author.to_string(),
            owner: owner.to_string(),
            at: at.unix_timestamp(),
            index_errors: edits > 0,
            summary,
        };
        let Some(done) = self.apply(stages, ctx).await? else {
            if let Some(hook) = hook {
                let mut tx = self.app.db.begin().await?;
                let still: Option<i32> = sqlx::query_scalar("select 1 from lines where id = $1 and head = $2 and status = 'open' for no key update")
                    .bind(&*self.shared.line_id)
                    .bind(before)
                    .fetch_optional(&mut *tx)
                    .await?;
                if still.is_none() {
                    return Err(ApiError::changed_elsewhere());
                }
                hook(&mut tx, before).await?;
                tx.commit().await?;
                self.app.notify.wake();
            }
            return Ok(ApplyOutcome {
                version: before,
                ..Default::default()
            });
        };
        let Done {
            op,
            inverse,
            staged,
            info,
        } = done;
        let seq = before + 1;
        // Cells someone else changed after the version the caller was looking at.
        let overwrites = match base_version {
            Some(b) if b < before && !info.candidates.is_empty() => store::overwrites(
                &self.app,
                &self.shared.line_id,
                b,
                before,
                author,
                &info.candidates,
            )
            .await
            .unwrap_or_else(|e| {
                tracing::warn!(error = %e.message, "finding overwritten cells failed");
                Vec::new()
            }),
            _ => Vec::new(),
        };
        let meta = store::OpMeta {
            seq,
            author,
            at,
            kind,
            client_id: client_id.clone(),
            undoes,
            redoes,
            staged,
            overwrote: overwrites,
        };
        if let Err(e) = store::persist(
            &self.app,
            &self.shared,
            &meta,
            op,
            inverse,
            &info,
            hook,
            turn,
        )
        .await
        {
            // What is in memory is not what is saved. If it can't be loaded again, the line is not usable: it stays behind and
            // the next request tries once more.
            let error = match e {
                store::NotSaved::Behind => {
                    tracing::info!(line = %self.shared.line_id, seq, "another copy changed the line first");
                    ApiError::changed_elsewhere()
                }
                store::NotSaved::Failed(e) => {
                    tracing::error!(line = %self.shared.line_id, error = %e.message, "saving a change failed; rebuilding the line");
                    e
                }
            };
            self.reload().await?;
            // The answer to a commit can get lost on its way. Then the change is there, and saying it failed would invite
            // the caller to make it twice.
            if self.shared.version() < seq
                || !store::is_saved(&self.app, &self.shared.line_id, &meta).await?
            {
                return Err(error);
            }
        }
        let store::OpMeta {
            overwrote: overwrites,
            ..
        } = meta;
        self.shared.version.fetch_max(seq, Ordering::SeqCst);
        crate::live::line_changed(&self.app, &self.shared.line_id, seq);
        self.app.notify.wake();
        let mut uuids: Vec<Uuid> = vec![author];
        uuids.extend(overwrites.iter().map(|o| o.by));
        if let Some(ec) = &info.event_cells {
            uuids.extend(ec.uuids.iter().filter_map(|u| Uuid::parse_str(u).ok()));
        }
        let accounts = self.app.accounts.get_map(uuids).await;
        let account = |u: &Uuid| view::account_json(accounts.get(u), *u);
        let overwrote: Vec<Value> = overwrites.iter().map(|o| o.json(&accounts)).collect();

        let mut event = json!({
            "version": seq, "by": account(&author), "at": crate::db::rfc3339(at),
            "kind": kind.as_str(), "summary": info.summary, "changes": info.changes,
        });
        if let Some(c) = &client_id {
            event["client_id"] = json!(c);
        }
        if !overwrote.is_empty() {
            event["overwrote"] = json!(overwrote);
        }
        if let Some(ec) = &info.event_cells {
            event["cells"] = json!(ec.cells);
            event["styles"] = ec.styles.clone();
            let acc: serde_json::Map<String, Value> = ec
                .uuids
                .iter()
                .filter_map(|u| Uuid::parse_str(u).ok())
                .map(|u| (u.to_string(), account(&u)))
                .collect();
            event["accounts"] = Value::Object(acc);
        }
        self.shared.publish(LineEvent::Change(event));

        self.snapshot_if_due().await;
        Ok(ApplyOutcome {
            version: seq,
            changes: info.changes,
            overwrote,
            skipped: info.skipped,
            tabs_changed: info.tabs_changed,
        })
    }

    /// Applies a change in memory (atomically): see `apply`.
    async fn apply(&mut self, mut stages: Vec<Stage>, ctx: Ctx) -> ApiResult<Option<Done>> {
        if stages.len() == 1 {
            let stage = stages.pop().expect("one stage");
            let guard = self.shared.state.clone().read_owned().await;
            let c = ctx.clone();
            let planned = blocking(move || -> ApiResult<Option<(Op, Option<Workbook>)>> {
                Ok(match apply::plan(&guard.wb, stage, &c)? {
                    None => None,
                    Some((op, Mode::Light)) => Some((op, None)),
                    Some((op, Mode::Heavy)) => Some((op, Some(guard.wb.clone()))),
                })
            })
            .await??;
            let Some((op, copy)) = planned else {
                return Ok(None);
            };
            match copy {
                None => {
                    let guard = self.shared.state.clone().write_owned().await;
                    let res = blocking(move || {
                        let mut g = guard;
                        apply::in_place(&mut g, op, &ctx)
                    })
                    .await;
                    match res {
                        Ok(Ok(done)) => Ok(Some(done)),
                        Ok(Err(fail)) => {
                            if fail.mutated {
                                self.reload().await?;
                            }
                            Err(fail.error)
                        }
                        Err(e) => {
                            self.reload().await?;
                            Err(e)
                        }
                    }
                }
                Some(mut wb) => {
                    let res = blocking(move || apply::on_copy(&mut wb, op, &ctx).map(|d| (wb, d)))
                        .await??;
                    Ok(Some(self.swap(res).await))
                }
            }
        } else {
            let guard = self.shared.state.clone().read_owned().await;
            let res = blocking(move || -> ApiResult<Option<(Workbook, Done)>> {
                let mut wb = guard.wb.clone();
                drop(guard);
                Ok(apply::staged(&mut wb, stages, &ctx)?.map(|d| (wb, d)))
            })
            .await??;
            match res {
                None => Ok(None),
                Some(r) => Ok(Some(self.swap(r).await)),
            }
        }
    }

    /// Puts a workbook changed on the side in place of the line's.
    async fn swap(&mut self, (wb, done): (Workbook, Done)) -> Done {
        let old = {
            let mut g = self.shared.state.write().await;
            let old = std::mem::replace(&mut g.wb, wb);
            g.version += 1;
            // Anything may have moved: used areas are worked out again when next asked.
            g.used.lock().expect("used lock").clear();
            old
        };
        drop_later(old);
        done
    }

    /// Rebuilds the line from what is saved (after a change failed half way, or failed to save, or far behind).
    async fn reload(&mut self) -> ApiResult<()> {
        let loaded = match store::load(&self.app, &self.shared.line_id).await {
            Ok(loaded) => loaded,
            Err(e) => {
                // Nobody may read or build on what is in memory now: the line closes, and the next request loads it.
                tracing::error!(line = %self.shared.line_id, error = %e.message, "rebuilding a line failed; closing it");
                self.broken = true;
                return Err(e);
            }
        };
        let old = {
            let mut g = self.shared.state.write().await;
            std::mem::replace(&mut *g, LineState::new(loaded.wb, loaded.version))
        };
        drop_later(old);
        self.shared.version.store(loaded.version, Ordering::SeqCst);
        self.last_snapshot = self.last_snapshot.max(loaded.snapshot);
        self.shared.publish(LineEvent::Reset);
        Ok(())
    }

    async fn undo(
        &mut self,
        author: Uuid,
        redo: bool,
        base_version: Option<i64>,
        client_id: Option<String>,
    ) -> ApiResult<ApplyOutcome> {
        let mut turn = self.turn().await?;
        let res = self
            .undo_in_turn(author, redo, base_version, client_id, &mut turn)
            .await;
        turn.end().await;
        res
    }

    async fn undo_in_turn(
        &mut self,
        author: Uuid,
        redo: bool,
        base_version: Option<i64>,
        client_id: Option<String>,
        turn: &mut Turn,
    ) -> ApiResult<ApplyOutcome> {
        let Some(target) =
            store::undo_target(&self.app, &self.shared.line_id, author, redo).await?
        else {
            return Err(if redo {
                ApiError::conflict(
                    "There is nothing of yours to redo on this sheet.",
                    "Redo brings back a change you undid, until you make a new change.",
                )
            } else {
                ApiError::conflict(
                    "There is nothing of yours to undo on this sheet.",
                    "Undo only takes back your own changes; to go back further or undo someone else's, restore a version.",
                )
            });
        };
        let inverse = target.inverse;
        let summary = format!(
            "{} \"{}\"",
            if redo { "redid" } else { "undid" },
            target.summary
        );
        let mut job = Job::new(
            author,
            if redo { OpKind::Redo } else { OpKind::Undo },
            vec![Box::new(move |_| Ok(Some(inverse)))],
        );
        job.summary = Some(summary);
        job.base_version = base_version;
        job.client_id = client_id;
        if redo {
            job.redoes = Some(target.seq);
        } else {
            job.undoes = Some(target.seq);
        }
        self.job_in_turn(job, turn).await
    }

    /// Notes a background snapshot that finished.
    async fn collect(&mut self, wait: bool) {
        let finished = match &self.writing {
            Some((_, h)) => wait || h.is_finished(),
            None => false,
        };
        if !finished {
            return;
        }
        let (v, h) = self.writing.take().expect("checked");
        match h.await {
            Ok(Ok(written)) => self.last_snapshot = self.last_snapshot.max(written),
            Ok(Err(e)) => {
                tracing::warn!(line = %self.shared.line_id, version = v, error = %e.message, "writing a snapshot failed")
            }
            Err(e) => {
                tracing::warn!(line = %self.shared.line_id, version = v, error = %e, "writing a snapshot failed")
            }
        }
    }

    /// Starts writing a snapshot of the line as it is now, in the background.
    async fn start_snapshot(&mut self) -> ApiResult<()> {
        let guard = self.shared.state.clone().read_owned().await;
        let (wb, version) = blocking(move || (guard.wb.clone(), guard.version)).await?;
        let (app, line, sheet, main) = (
            self.app.clone(),
            self.shared.line_id.to_string(),
            self.shared.sheet_id.to_string(),
            self.shared.is_main,
        );
        let h = tokio::spawn(async move {
            store::write_snapshot(&app, &line, &sheet, main, wb, version).await
        });
        self.writing = Some((version, h));
        Ok(())
    }

    /// Writes a snapshot now (when the line moved on since the last one) and waits for it.
    async fn snapshot_now(&mut self) -> ApiResult<i64> {
        self.collect(true).await;
        self.see_snapshots().await?;
        if self.shared.version() > self.last_snapshot {
            self.start_snapshot().await?;
            let (_, h) = self.writing.take().expect("just started");
            let v = h
                .await
                .map_err(|e| ApiError::internal(format!("writing a snapshot failed: {e}")))??;
            self.last_snapshot = self.last_snapshot.max(v);
        }
        Ok(self.last_snapshot)
    }

    async fn snapshot_if_due(&mut self) {
        self.collect(false).await;
        if self.writing.is_some() {
            return;
        }
        let every = self.app.cfg.snapshot_every.max(1) as i64;
        if self.shared.version() - self.last_snapshot < every {
            return;
        }
        let started = match self.see_snapshots().await {
            Ok(()) if self.shared.version() - self.last_snapshot < every => return,
            Ok(()) => self.start_snapshot().await,
            Err(e) => Err(e),
        };
        if let Err(e) = started {
            tracing::warn!(line = %self.shared.line_id, error = %e.message, "starting a snapshot failed");
        }
    }

    /// Another copy of the service may have written a newer snapshot of this line.
    async fn see_snapshots(&mut self) -> ApiResult<()> {
        if self.shared.version() > self.last_snapshot {
            let newest = store::snapshot_version_at_most(
                &self.app,
                &self.shared.line_id,
                self.shared.version(),
            )
            .await?;
            self.last_snapshot = self.last_snapshot.max(newest.unwrap_or(0));
        }
        Ok(())
    }

    /// Saves everything before the line closes.
    async fn save(&mut self) {
        if let Err(e) = self.snapshot_now().await {
            tracing::warn!(line = %self.shared.line_id, error = %e.message, "writing a snapshot failed");
        }
    }
}

/// Now, to the microsecond (what Postgres keeps), so the time saved is the time used.
pub(crate) fn now() -> OffsetDateTime {
    let t = OffsetDateTime::now_utc();
    t.replace_nanosecond(t.nanosecond() / 1_000 * 1_000)
        .unwrap_or(t)
}
