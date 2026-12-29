//! Durable, account-owned imports. No bearer tokens are stored. Upload parts are
//! immutable, retries reuse one job id, and applying data commits its receipt in
//! the same transaction. One copy of the service at a time works on imports; a copy that
//! dies loses its turn, and another one goes on with the saved job.
//!
//! Access that comes from a team or an organization can only be checked with the owner's sign-in.
//! It stays in the memory of the copy that got it, which then does that import. When that copy is
//! gone, the import waits, and the next copy its owner asks about it takes over. It never fails
//! for that reason.
use crate::{
    auth::Caller,
    code::{self, LinePath},
    convert,
    error::{ApiError, ApiResult, JsonBody},
    files, lines,
    passes::Opens,
    sheets,
    state::AppState,
    turns::Turn,
};
use axum::{
    Json, Router,
    body::{Body, to_bytes},
    extract::{OriginalUri, Path, State},
    http::{HeaderMap, StatusCode},
    routing::{get, post},
};
use calc_engine::Workbook;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    sync::{Arc, Mutex},
    time::Duration,
};
use uuid::Uuid;

pub const CHUNK_BYTES: usize = 1024 * 1024;
/// The turn for working on imports.
pub const WORKER: &str = "imports";
/// How long an import waits for the copy that has its owner's sign-in after hearing from it last.
const SIGN_IN_LASTS: f64 = 30.0;
/// The longest the worker sleeps. It is woken when an import is ready, so this only finds what a copy that died left behind.
const CHECK_EVERY: Duration = Duration::from_secs(30);
/// Whether copy `$1` may work on an import now.
const MINE_AND_DUE: &str = "state in ('queued','processing') and next_attempt_at<=now() and (not needs_sign_in or sign_in_at=$1)";

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct ImportRequest {
    pub filename: String,
    pub size: usize,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub folder_id: Option<String>,
    #[serde(default)]
    pub sheet: Option<String>,
    #[serde(default)]
    pub copy: Option<String>,
}
#[derive(sqlx::FromRow)]
struct Job {
    id: Uuid,
    owner: Uuid,
    caller_id: String,
    caller_kind: String,
    request: Value,
    state: String,
    result: Option<Value>,
    error: Option<Value>,
    dismissed: bool,
    attempts: i32,
    updated_at: time::OffsetDateTime,
    needs_sign_in: bool,
}

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/imports", get(list))
        .route("/imports/{id}", get(status).put(create).delete(remove))
        .route("/imports/{id}/chunks/{part}", post(chunk))
        .route("/imports/{id}/chunks/pass", post(pass))
        .route("/imports/{id}/start", post(start))
        .route("/imports/{id}/retry", post(retry))
}
async fn owned(state: &AppState, caller: &Caller, id: Uuid) -> ApiResult<Job> {
    sqlx::query_as("select * from import_jobs where id=$1 and owner=$2")
        .bind(id)
        .bind(caller.uuid)
        .fetch_optional(&state.db)
        .await?
        .ok_or_else(|| ApiError::not_found("This import"))
}
async fn answer(state: &AppState, job: Job) -> ApiResult<Value> {
    let chunks: Vec<(i32, i32)> =
        sqlx::query_as("select part,bytes from import_chunks where job_id=$1 order by part")
            .bind(job.id)
            .fetch_all(&state.db)
            .await?;
    Ok(
        json!({"id":job.id,"request":job.request,"state":job.state,"result":job.result,"error":job.error,
        "updated_at":job.updated_at.unix_timestamp() * 1000,"dismissed":job.dismissed,"chunk_size":CHUNK_BYTES,"chunks":chunks.iter().map(|c|c.0).collect::<Vec<_>>(),
        "uploaded":chunks.iter().map(|c|c.1 as i64).sum::<i64>()}),
    )
}
async fn list(State(state): State<AppState>, caller: Caller) -> ApiResult<Json<Value>> {
    let jobs: Vec<Job> = sqlx::query_as("select * from import_jobs where owner=$1 and not dismissed and state <> 'cancelled' order by created_at")
        .bind(caller.uuid).fetch_all(&state.db).await?;
    let mut result = Vec::with_capacity(jobs.len());
    for job in jobs {
        adopt(&state, &caller, &job).await?;
        result.push(answer(&state, job).await?);
    }
    Ok(Json(json!({"imports":result})))
}
async fn status(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<Uuid>,
) -> ApiResult<Json<Value>> {
    let job = owned(&state, &caller, id).await?;
    adopt(&state, &caller, &job).await?;
    Ok(Json(answer(&state, job).await?))
}
async fn validate_destination(
    state: &AppState,
    caller: &Caller,
    request: &ImportRequest,
) -> ApiResult<()> {
    if let Some(sheet) = &request.sheet {
        code::handle(
            state,
            Some(caller),
            &LinePath {
                sheet: sheet.clone(),
                copy: request.copy.clone(),
            },
            true,
        )
        .await?;
    } else {
        sheets::placement(state, caller, request.folder_id.as_deref()).await?;
    }
    Ok(())
}
async fn create(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<Uuid>,
    JsonBody(request): JsonBody<ImportRequest>,
) -> ApiResult<Json<Value>> {
    if request.filename.is_empty()
        || request.filename.len() > 1024
        || request.filename.chars().any(char::is_control)
    {
        return Err(ApiError::invalid_field(
            "filename",
            "Choose a file with a valid name.",
        ));
    }
    if request.size > state.cfg.max_upload_bytes {
        return Err(ApiError::too_large(
            "The file is larger than the upload limit.",
            "Split it into smaller files.",
        ));
    }
    if request.copy.is_some() && request.sheet.is_none()
        || request.sheet.is_some() && request.folder_id.is_some()
    {
        return Err(ApiError::invalid_field(
            "sheet",
            "Choose either a new sheet or an existing sheet.",
        ));
    }
    sheets::clean_title(request.title.as_deref())?;
    validate_destination(&state, &caller, &request).await?;
    sqlx::query("insert into import_jobs(id,owner,caller_id,caller_kind,request) values($1,$2,$3,$4,$5) on conflict(id) do nothing")
        .bind(id).bind(caller.uuid).bind(&caller.id).bind(&caller.kind).bind(json!(request)).execute(&state.db).await?;
    let job = owned(&state, &caller, id).await?;
    if job.request != json!(request) {
        return Err(ApiError::conflict(
            "This import id already belongs to another file.",
            "Start a new import.",
        ));
    }
    Ok(Json(answer(&state, job).await?))
}
async fn pass(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<Uuid>,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
) -> ApiResult<Json<Value>> {
    owned(&state, &caller, id).await?;
    Ok(Json(
        crate::passes::issue(&state, uri.path(), Opens::Parts, Some(&caller), &headers).await?,
    ))
}
async fn chunk(
    State(state): State<AppState>,
    caller: Caller,
    Path((id, part)): Path<(Uuid, i32)>,
    body: Body,
) -> ApiResult<Json<Value>> {
    let job = owned(&state, &caller, id).await?;
    let request: ImportRequest = serde_json::from_value(job.request).map_err(ApiError::internal)?;
    let offset = usize::try_from(part)
        .ok()
        .and_then(|p| p.checked_mul(CHUNK_BYTES))
        .filter(|n| *n < request.size)
        .ok_or_else(|| ApiError::invalid_field("part", "This chunk is outside the file."))?;
    let bytes = to_bytes(body, CHUNK_BYTES).await.map_err(|_| {
        ApiError::bad_request(
            "The upload chunk was interrupted or too large.",
            "Retry this chunk.",
        )
    })?;
    if bytes.len() != (request.size - offset).min(CHUNK_BYTES) {
        return Err(ApiError::invalid_field(
            "size",
            "The uploaded chunk is incomplete.",
        ));
    }
    let key = state.blobs.put(&bytes).await?;
    let mut tx = state.db.begin().await?;
    let current: String =
        sqlx::query_scalar("select state from import_jobs where id=$1 for update")
            .bind(id)
            .fetch_one(&mut *tx)
            .await?;
    if current != "uploading" {
        return Err(ApiError::conflict(
            "This import is no longer accepting uploads.",
            "Read its current progress.",
        ));
    }
    let inserted = sqlx::query("insert into import_chunks(job_id,part,bytes,blob) values($1,$2,$3,$4) on conflict(job_id,part) do update set blob=excluded.blob where import_chunks.blob=excluded.blob")
        .bind(id).bind(part).bind(bytes.len() as i32).bind(key).execute(&mut *tx).await?;
    if inserted.rows_affected() != 1 {
        return Err(ApiError::conflict(
            "This chunk has different contents from the saved file.",
            "Start a new import for a different file.",
        ));
    }
    sqlx::query("update import_jobs set updated_at=now() where id=$1")
        .bind(id)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(Json(
        answer(&state, owned(&state, &caller, id).await?).await?,
    ))
}
/// Whether access may come from a team or an organization. `validate_destination` has just looked.
fn needs_sign_in(caller: &Caller) -> bool {
    caller
        .organization
        .get()
        .is_some_and(|ctx| !ctx.groups.is_empty())
}
/// Keeps the owner's sign-in in this copy's memory for an import this copy was just given.
async fn remember_sign_in(state: &AppState, id: Uuid, caller: &Caller) {
    if needs_sign_in(caller) {
        state
            .import_sessions
            .lock()
            .await
            .insert(id, caller.fresh());
    }
}
/// The copy that had the sign-in for this import is gone, and here is its owner again.
async fn adopt(state: &AppState, caller: &Caller, job: &Job) -> ApiResult<()> {
    if !job.needs_sign_in
        || !matches!(job.state.as_str(), "queued" | "processing")
        || state.stopping.begun()
    {
        return Ok(());
    }
    let taken = sqlx::query("update import_jobs set sign_in_at=$2,sign_in_until=now()+make_interval(secs=>$3) where id=$1 and needs_sign_in and state in ('queued','processing') and (sign_in_until is null or sign_in_until<now())")
        .bind(job.id).bind(state.copy).bind(SIGN_IN_LASTS).execute(&state.db).await?;
    if taken.rows_affected() == 1 {
        state
            .import_sessions
            .lock()
            .await
            .insert(job.id, caller.fresh());
        state.import_ready.notify_one();
    }
    Ok(())
}
/// Says that this copy still has the sign-ins it took, or gives them up.
async fn renew_sign_ins(state: &AppState, seconds: f64) -> ApiResult<()> {
    if !state.import_sessions.lock().await.is_empty() {
        sqlx::query("update import_jobs set sign_in_until=now()+make_interval(secs=>$2) where sign_in_at=$1 and state in ('queued','processing')")
            .bind(state.copy).bind(seconds).execute(&state.db).await?;
    }
    Ok(())
}
async fn start(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<Uuid>,
) -> ApiResult<Json<Value>> {
    let job = owned(&state, &caller, id).await?;
    let request: ImportRequest = serde_json::from_value(job.request).map_err(ApiError::internal)?;
    validate_destination(&state, &caller, &request).await?;
    let mut tx = state.db.begin().await?;
    let current: String =
        sqlx::query_scalar("select state from import_jobs where id=$1 for update")
            .bind(id)
            .fetch_one(&mut *tx)
            .await?;
    if current == "uploading" {
        let total: i64 = sqlx::query_scalar(
            "select coalesce(sum(bytes),0)::bigint from import_chunks where job_id=$1",
        )
        .bind(id)
        .fetch_one(&mut *tx)
        .await?;
        if total != request.size as i64 {
            return Err(ApiError::conflict(
                "Some of this file has not arrived yet.",
                "Resume the remaining upload chunks.",
            ));
        }
    }
    let here = current == "uploading" || current == "queued";
    if here {
        sqlx::query("update import_jobs set state='queued',updated_at=now(),needs_sign_in=$2,sign_in_at=$3,sign_in_until=now()+make_interval(secs=>$4) where id=$1")
            .bind(id)
            .bind(needs_sign_in(&caller))
            .bind(state.copy)
            .bind(SIGN_IN_LASTS)
            .execute(&mut *tx)
            .await?;
        remember_sign_in(&state, id, &caller).await;
    }
    tx.commit().await?;
    if here {
        crate::live::import_ready(&state).await;
    }
    Ok(Json(
        answer(&state, owned(&state, &caller, id).await?).await?,
    ))
}
async fn retry(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<Uuid>,
) -> ApiResult<Json<Value>> {
    let job = owned(&state, &caller, id).await?;
    let request: ImportRequest = serde_json::from_value(job.request).map_err(ApiError::internal)?;
    validate_destination(&state, &caller, &request).await?;
    let mut tx = state.db.begin().await?;
    let update = sqlx::query("update import_jobs set state='queued',error=null,attempts=0,next_attempt_at=now(),updated_at=now(),needs_sign_in=$2,sign_in_at=$3,sign_in_until=now()+make_interval(secs=>$4) where id=$1 and state='failed'")
        .bind(id).bind(needs_sign_in(&caller)).bind(state.copy).bind(SIGN_IN_LASTS).execute(&mut *tx).await?;
    if update.rows_affected() > 0 {
        remember_sign_in(&state, id, &caller).await;
    }
    tx.commit().await?;
    crate::live::import_ready(&state).await;
    Ok(Json(
        answer(&state, owned(&state, &caller, id).await?).await?,
    ))
}
async fn remove(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<Uuid>,
) -> ApiResult<Json<Value>> {
    owned(&state, &caller, id).await?;
    let changed=sqlx::query("update import_jobs set state=case when state='completed' then state else 'cancelled' end,dismissed=true,updated_at=now() where id=$1 and state <> 'processing'")
        .bind(id).execute(&state.db).await?;
    if changed.rows_affected() == 0 {
        return Err(ApiError::conflict(
            "This import is already being processed.",
            "It will finish in the background.",
        ));
    }
    state.import_sessions.lock().await.remove(&id);
    release_chunks(&state, id).await?;
    Ok(Json(
        answer(&state, owned(&state, &caller, id).await?).await?,
    ))
}
async fn release_chunks(state: &AppState, id: Uuid) -> ApiResult<()> {
    let keys: Vec<String> =
        sqlx::query_scalar("delete from import_chunks where job_id=$1 returning blob")
            .bind(id)
            .fetch_all(&state.db)
            .await?;
    sheets::collect_blobs_later(state.clone(), keys);
    Ok(())
}

pub fn spawn_worker(state: AppState) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        while !state.stopping.begun() {
            let wait = match work_once(&state).await {
                // There may be more, or another copy is at it.
                Ok(true) => Duration::from_secs(1),
                Ok(false) => next_look_in(&state).await,
                Err(error) => {
                    tracing::warn!(error=%error.message,"import worker will retry");
                    Duration::from_secs(1)
                }
            };
            tokio::select! {
                _ = state.import_ready.notified() => {}
                _ = state.stopping.sleep(wait) => {}
            }
        }
        // Whoever is asked next about a waiting import can take it at once.
        let _ = renew_sign_ins(&state, 0.0).await;
    })
}

/// How long the worker may sleep when nothing is ready: until the next try of an import that failed, and never so long that
/// this copy seems to have lost the sign-ins it holds.
async fn next_look_in(state: &AppState) -> Duration {
    let most = if state.import_sessions.lock().await.is_empty() {
        CHECK_EVERY
    } else {
        CHECK_EVERY / 3
    };
    let due: Result<Option<f64>, _> =
        sqlx::query_scalar("select extract(epoch from (min(next_attempt_at) - now()))::float8 from import_jobs where state in ('queued','processing') and next_attempt_at > now()")
            .fetch_one(&state.db)
            .await;
    match due {
        Ok(Some(seconds)) => Duration::from_secs_f64(seconds.max(0.1)).min(most),
        _ => most,
    }
}

/// One job at a time among all copies of the service, including unfinished work of a copy that is gone.
/// Answers whether anything was ready.
pub async fn work_once(state: &AppState) -> ApiResult<bool> {
    renew_sign_ins(state, SIGN_IN_LASTS).await?;
    let waiting: bool = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        "select exists(select 1 from import_jobs where {MINE_AND_DUE})
             or exists(select 1 from import_chunks c join import_jobs j on j.id=c.job_id where j.state in ('completed','cancelled'))"
    )))
    .bind(state.copy)
    .fetch_one(&state.db)
    .await?;
    if !waiting {
        return Ok(false);
    }
    let Some(turn) = Turn::try_take(&state.db, WORKER).await? else {
        return Ok(true);
    };
    let res = work_in_turn(state).await;
    turn.end().await;
    res.map(|()| true)
}
async fn work_in_turn(state: &AppState) -> ApiResult<()> {
    let job:Option<Job>=sqlx::query_as(sqlx::AssertSqlSafe(format!("update import_jobs set state='processing',attempts=attempts+1,updated_at=now() where id=(select id from import_jobs where {MINE_AND_DUE} order by created_at limit 1 for update skip locked) returning *")))
        .bind(state.copy).fetch_optional(&state.db).await?;
    if let Some(job) = job {
        match process(state, &job).await {
            Ok(()) => {
                state.import_sessions.lock().await.remove(&job.id);
                release_chunks(state, job.id).await?;
            }
            Err(error) => {
                // Storage or another service that doesn't answer now, or a busy sheet: the import waits, however long it takes.
                let waits = error.status == StatusCode::SERVICE_UNAVAILABLE
                    || error.code == "changed_elsewhere";
                let again = waits || (error.status.is_server_error() && job.attempts < 5);
                let mut tx = state.db.begin().await?;
                let updated = sqlx::query("update import_jobs set state=$2,error=$3,attempts=attempts-$4,next_attempt_at=now()+interval '10 seconds',updated_at=now() where id=$1 and state='processing'")
                    .bind(job.id).bind(if again {"queued"}else{"failed"}).bind(json!({"message":error.message,"hint":error.hint})).bind(i32::from(waits)).execute(&mut *tx).await?;
                if !again && updated.rows_affected() == 1 {
                    crate::notify_sessions::enqueue_import(&mut tx, job.id).await?;
                }
                tx.commit().await?;
                if !again {
                    state.import_sessions.lock().await.remove(&job.id);
                }
            }
        }
    }
    state.notify.wake();
    // Recover cleanup after a crash between committing the receipt and releasing source data.
    let done:Vec<Uuid>=sqlx::query_scalar("select distinct j.id from import_jobs j join import_chunks c on c.job_id=j.id where j.state in ('completed','cancelled')")
        .fetch_all(&state.db).await?;
    for id in done {
        release_chunks(state, id).await?;
    }
    Ok(())
}
async fn complete(conn: &mut sqlx::PgConnection, id: Uuid, result: Value) -> ApiResult<()> {
    let changed=sqlx::query("update import_jobs set state='completed',result=$2,error=null,updated_at=now() where id=$1 and state='processing'")
        .bind(id).bind(result).execute(&mut *conn).await?;
    if changed.rows_affected() != 1 {
        return Err(ApiError::conflict(
            "This import has already finished.",
            "Open its existing result.",
        ));
    }
    crate::notify_sessions::enqueue_import(conn, id).await?;
    Ok(())
}
async fn process(state: &AppState, job: &Job) -> ApiResult<()> {
    let request: ImportRequest =
        serde_json::from_value(job.request.clone()).map_err(ApiError::internal)?;
    let session = state.import_sessions.lock().await.get(&job.id).cloned();
    if let Some(ref caller) = session {
        state.accounts.verify(&caller.token).await?;
    }
    let caller = session.unwrap_or_else(|| Caller {
        uuid: job.owner,
        id: job.caller_id.clone(),
        kind: job.caller_kind.clone(),
        directory: Default::default(),
        organization: Default::default(),
        access: Default::default(),
        token: Arc::from(""),
    });
    validate_destination(state, &caller, &request).await?;
    let keys: Vec<String> =
        sqlx::query_scalar("select blob from import_chunks where job_id=$1 order by part")
            .bind(job.id)
            .fetch_all(&state.db)
            .await?;
    let mut bytes = Vec::with_capacity(request.size);
    for key in keys {
        bytes.extend_from_slice(&state.blobs.get(&key).await?);
    }
    if bytes.len() != request.size {
        return Err(ApiError::internal(
            "durable import has missing source chunks",
        ));
    }
    let imported = convert::open(state, bytes, request.filename.clone(), true).await?;
    let caller = caller.fresh();
    validate_destination(state, &caller, &request).await?;
    let warnings = imported.warnings.clone();
    let notes = imported.notes.clone();
    let id = job.id;
    if let Some(sheet) = request.sheet {
        let line = code::handle(
            state,
            Some(&caller),
            &LinePath {
                sheet: sheet.clone(),
                copy: request.copy.clone(),
            },
            true,
        )
        .await?;
        let capture = Arc::new(Mutex::new((Vec::new(), Vec::new())));
        let ids = capture.clone();
        let placed = capture.clone();
        let mut change = lines::task::Job::new(
            job.owner,
            lines::OpKind::Import,
            vec![
                Box::new(move |wb| {
                    let plan = imported.plan(wb, None);
                    ids.lock().unwrap().0 = plan.tabs;
                    Ok(Some(plan.op))
                }),
                Box::new(move |wb| {
                    let mut capture = placed.lock().unwrap();
                    capture.1 = files::place_notes(wb, notes, &capture.0);
                    Ok(None)
                }),
            ],
        );
        change.expected_scope = Some(None);
        change.session = Some(caller.fresh());
        change.summary = Some(format!("imported {}", request.filename));
        let line_id = line.line_id.to_string();
        let author = job.owner;
        change.hook = Some(Box::new(move |conn, version| {
            Box::pin(async move {
                let (tabs, notes) = std::mem::take(&mut *capture.lock().unwrap());
                files::insert_notes(conn, &sheet, &line_id, author, notes).await?;
                complete(conn,id,json!({"sheet":sheet,"copy":request.copy,"tabs":tabs,"version":version,"warnings":warnings})).await
            })
        }));
        line.shared.run(change).await?;
        // Receipt is already committed. A failed index refresh must never replay the import.
        if let Err(error) = line.shared.snapshot().await {
            tracing::warn!(error=%error.message,"import search index will refresh later");
        }
    } else {
        let owner = job.owner;
        let (wb, tabs, placed) = tokio::task::spawn_blocking(move || -> ApiResult<_> {
            let mut wb = Workbook::empty();
            let plan = imported.plan(&wb, None);
            wb.apply(
                &plan.op,
                &calc_engine::ops::Actor {
                    account: &owner.to_string(),
                    at: time::OffsetDateTime::now_utc().unix_timestamp(),
                },
            )
            .map_err(ApiError::internal)?;
            let placed = files::place_notes(&wb, notes, &plan.tabs);
            Ok((wb, plan.tabs, placed))
        })
        .await
        .map_err(ApiError::internal)??;
        let default_title = std::path::Path::new(&request.filename)
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("Imported sheet");
        let title = sheets::clean_title(Some(request.title.as_deref().unwrap_or(default_title)))?;
        let (folder, owner) =
            sheets::placement(state, &caller, request.folder_id.as_deref()).await?;
        let sheet = crate::ids::sheet();
        let search = crate::search::search_text_of(&wb);
        let first = lines::store_first_snapshot(state, &wb).await?;
        let mut tx = state.db.begin().await?;
        sqlx::query("insert into sheets(id,title,folder_id,owner,created_by,updated_by,search_text) values($1,$2,$3,$4,$5,$5,$6)")
            .bind(&sheet).bind(title).bind(folder).bind(owner).bind(job.owner).bind(search).execute(&mut *tx).await?;
        lines::create_main_line(&mut tx, &sheet, job.owner, &first).await?;
        files::insert_notes(
            &mut tx,
            &sheet,
            &crate::ids::main_line(&sheet),
            job.owner,
            placed,
        )
        .await?;
        complete(
            &mut tx,
            id,
            json!({"sheet":sheet,"copy":null,"tabs":tabs,"version":0,"warnings":warnings}),
        )
        .await?;
        tx.commit().await?;
    }
    Ok(())
}
