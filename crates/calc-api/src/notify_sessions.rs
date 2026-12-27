//! One short-lived Ting receiver per active import observer. It carries only
//! reconciliation hints; Calc authorizes every read of saved job results.
use std::{convert::Infallible, time::Duration};

use axum::{
    Json, Router,
    extract::{OriginalUri, State},
    http::HeaderMap,
    response::sse::{Event, KeepAlive, Sse},
    routing::{get, post},
};
use futures::Stream;
use serde_json::json;
use uuid::Uuid;

use crate::{
    auth::Caller,
    error::{ApiError, ApiResult},
    passes::Opens,
    state::AppState,
};

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/imports/events", get(events))
        .route("/imports/events/pass", post(pass))
}

struct Lease {
    db: sqlx::PgPool,
    session: String,
}
impl Drop for Lease {
    fn drop(&mut self) {
        let db = self.db.clone();
        let session = self.session.clone();
        if let Ok(runtime) = tokio::runtime::Handle::try_current() {
            runtime.spawn(async move {
                let _ = sqlx::query("delete from ting_import_sessions where session_id=$1")
                    .bind(session)
                    .execute(&db)
                    .await;
            });
        }
    }
}

async fn pass(
    State(state): State<AppState>,
    caller: Caller,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
) -> ApiResult<Json<serde_json::Value>> {
    Ok(Json(
        crate::passes::issue(&state, uri.path(), Opens::Stream, Some(&caller), &headers).await?,
    ))
}

async fn events(
    State(state): State<AppState>,
    caller: Caller,
) -> ApiResult<Sse<impl Stream<Item = Result<Event, Infallible>>>> {
    if state.stopping.begun() {
        return Err(ApiError::restarting());
    }
    let url = state.cfg.ting_url.as_deref().ok_or_else(|| {
        ApiError::unavailable(
            "Live import notifications are unavailable.",
            "Read saved import progress instead.",
        )
    })?;
    let mut receiver = calc_ting::Receiver::connect(url, state.cfg.allow_http, &state.cfg.app_id)
        .await
        .map_err(|_| {
            ApiError::unavailable(
                "Silicon Ting could not open an import session.",
                "Read saved import progress and try again shortly.",
            )
        })?;
    let session = receiver.session_id().to_owned();
    let mut tx = state.db.begin().await?;
    // Serialize the per-account limit across service processes.
    sqlx::query("select pg_advisory_xact_lock(hashtextextended($1, 0))")
        .bind(format!("calc-ting:{}", caller.uuid))
        .execute(&mut *tx)
        .await?;
    sqlx::query("delete from ting_import_sessions where expires_at <= now()")
        .execute(&mut *tx)
        .await?;
    let count: i64 = sqlx::query_scalar("select count(*) from ting_import_sessions where owner=$1")
        .bind(caller.uuid)
        .fetch_one(&mut *tx)
        .await?;
    if count >= 8 {
        return Err(ApiError::unavailable(
            "Too many import sessions are open for this account.",
            "Close an unused Calc tab or read saved import progress.",
        ));
    }
    sqlx::query("insert into ting_import_sessions(session_id,owner,expires_at) values($1,$2,now()+interval '45 seconds')")
        .bind(&session).bind(caller.uuid).execute(&mut *tx).await?;
    tx.commit().await?;
    let lease = Lease {
        db: state.db.clone(),
        session: session.clone(),
    };
    let stream = async_stream::stream! {
        let _lease = lease;
        // Register first, then ask the observer to reconcile: no backlog/live gap.
        yield Ok(Event::default().event("ready").data(json!({"session_id":session}).to_string()));
        let mut renew = tokio::time::interval_at(tokio::time::Instant::now() + Duration::from_secs(15), Duration::from_secs(15));
        let stop = state.stopping.clone();
        let stopping = stop.wait_closing();
        tokio::pin!(stopping);
        loop {
            tokio::select! {
                _ = &mut stopping => {
                    yield Ok(crate::lines::closing());
                    break;
                }
                event = receiver.next_import() => {
                    let Ok(id) = event else { break };
                    if state.accounts.verify(&caller.token).await.is_err() { break; }
                    let owned: bool = sqlx::query_scalar("select exists(select 1 from import_jobs where id=$1 and owner=$2)")
                        .bind(id).bind(caller.uuid).fetch_one(&state.db).await.unwrap_or(false);
                    if owned {
                        yield Ok(Event::default().event("import").data(json!({"import_id":id}).to_string()));
                    }
                }
                _ = renew.tick() => {
                    if state.accounts.verify(&caller.token).await.is_err() { break; }
                    let updated = sqlx::query("update ting_import_sessions set expires_at=now()+interval '45 seconds' where session_id=$1 and expires_at>now()")
                        .bind(&session).execute(&state.db).await;
                    if !updated.is_ok_and(|r| r.rows_affected() == 1) { break; }
                    yield Ok(Event::default().event("ping").data("{}"));
                }
            }
        }
    };
    Ok(Sse::new(stream).keep_alive(KeepAlive::new().interval(Duration::from_secs(10))))
}

/// Called inside the transaction recording completion or final failure. One
/// immutable request per active observer; stale sessions are never broadcast.
pub async fn enqueue_import(conn: &mut sqlx::PgConnection, id: Uuid) -> ApiResult<()> {
    let targets: Vec<(String, Uuid)> = sqlx::query_as("select s.session_id,s.owner from ting_import_sessions s join import_jobs j on j.owner=s.owner where j.id=$1 and s.expires_at>now()")
        .bind(id).fetch_all(&mut *conn).await?;
    for (session, owner) in targets {
        let key = format!("import-finished:{}", Uuid::now_v7());
        let body = json!({"type":"calc.importFinished","session_id":session,"key":key,"data":{"import_id":id},"metadata":{}});
        sqlx::query(
            "insert into outbox(type,recipient,key,body) values('calc.importFinished',$1,$2,$3)",
        )
        .bind(owner)
        .bind(key)
        .bind(body)
        .execute(&mut *conn)
        .await?;
    }
    Ok(())
}
