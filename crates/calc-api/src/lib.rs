//! The Silicon Calc service, as a library so tests can run it in-process. `main.rs` only starts it.

pub mod accounts;
pub mod auth;
pub mod blobs;
pub mod config;
pub mod db;
pub mod error;
pub mod ids;
mod integrations;
mod live;
pub mod move_data;
mod organizations;
mod passes;
mod people;
pub mod perms;
pub mod state;
pub mod stopping;
mod tab_scope;
pub mod turns;

// Platform: sheets, folders, sharing, transfers, search.
pub mod folders;
pub mod formatting;
mod javascript;
pub mod search;
pub mod sharing;
pub mod sheets;
pub mod transfers;
pub mod visitors;

// Lines: live editing, history, copies, files, code, comments, notifications.
pub mod code;
pub mod comments;
mod convert;
pub mod files;
pub mod imports;
pub mod lines;
pub mod notify;
pub mod notify_preferences;
pub mod notify_sessions;

use std::{
    collections::BTreeMap,
    future::IntoFuture as _,
    process::Command,
    sync::atomic::{AtomicU64, Ordering},
    sync::{Arc, Mutex, OnceLock},
    time::{Duration, Instant},
};

use axum::{
    Json, Router,
    extract::{MatchedPath, Request},
    middleware::Next,
    response::Response,
    routing::get,
};
use tower_http::{limit::RequestBodyLimitLayer, trace::TraceLayer};

use crate::{accounts::Accounts, blobs::Blobs, config::Config, state::AppState};

struct HealthMetrics {
    started: Instant,
    requests_total: AtomicU64,
    requests_by_endpoint: Mutex<BTreeMap<String, u64>>,
}
static HEALTH_METRICS: OnceLock<HealthMetrics> = OnceLock::new();
fn metrics() -> &'static HealthMetrics {
    HEALTH_METRICS.get_or_init(|| HealthMetrics {
        started: Instant::now(),
        requests_total: AtomicU64::new(0),
        requests_by_endpoint: Mutex::new(BTreeMap::new()),
    })
}
async fn count_requests(req: Request, next: Next) -> Response {
    let path = req.uri().path().to_owned();
    let method = req.method().to_string();
    let endpoint = req
        .extensions()
        .get::<MatchedPath>()
        .map(|route| route.as_str().to_owned())
        .unwrap_or_else(|| path.clone());
    let response = next.run(req).await;
    if path != "/health" && path != "/healthz" && path != "/readyz" {
        let m = metrics();
        m.requests_total.fetch_add(1, Ordering::Relaxed);
        if let Ok(mut counts) = m.requests_by_endpoint.lock() {
            *counts.entry(format!("{method} {endpoint}")).or_default() += 1;
        }
    }
    response
}
fn proc_bytes(file: &str, key: &str) -> Option<u64> {
    std::fs::read_to_string(file)
        .ok()?
        .lines()
        .find_map(|line| {
            let (name, value) = line.split_once(':')?;
            (name.trim() == key)
                .then(|| value.split_whitespace().next()?.parse::<u64>().ok())
                .flatten()
        })
        .map(|v| v * 1024)
}
fn storage() -> (Option<u64>, Option<u64>) {
    let Ok(output) = Command::new("df").args(["-kP", "/"]).output() else {
        return (None, None);
    };
    let Some(line) = String::from_utf8_lossy(&output.stdout)
        .lines()
        .nth(1)
        .map(str::to_owned)
    else {
        return (None, None);
    };
    let fields: Vec<_> = line.split_whitespace().collect();
    if fields.len() < 3 {
        return (None, None);
    }
    (
        fields[2].parse::<u64>().ok().map(|v| v * 1024),
        fields[1].parse::<u64>().ok().map(|v| v * 1024),
    )
}
async fn metrics_health() -> Json<serde_json::Value> {
    let m = metrics();
    let memory_used = proc_bytes("/proc/self/status", "VmRSS");
    let memory_total = proc_bytes("/proc/meminfo", "MemTotal");
    let (storage_used, storage_total) = storage();
    let counts = m
        .requests_by_endpoint
        .lock()
        .map(|v| v.clone())
        .unwrap_or_default();
    Json(
        serde_json::json!({"status":"ok","service":"silicon-calc","uptime_seconds":m.started.elapsed().as_secs(),"memory":{"used_bytes":memory_used,"total_bytes":memory_total},"storage":{"used_bytes":storage_used,"total_bytes":storage_total},"requests_total":m.requests_total.load(Ordering::Relaxed),"requests_by_endpoint":counts,"process":{"pid":std::process::id()}}),
    )
}

/// How long a stopping copy of the service has in all: enough for a conversion that waits for its turn first. Without one
/// it ends after a few seconds. `stop_seconds` in deploy/pod.yaml is a little longer.
const STOP_WITHIN: Duration = Duration::from_secs(175);

/// Connects to everything and builds the shared state. `db::migrate` ran before.
pub async fn build_state(cfg: Config) -> anyhow::Result<AppState> {
    let db = db::connect(&cfg.database_url, cfg.database_connections).await?;
    let accounts = Accounts::new(
        &cfg.accounts_backend_url,
        &cfg.app_id,
        &cfg.app_secret,
        cfg.allow_http,
    )?;
    let blobs = match &cfg.files_bucket {
        Some(bucket) => Blobs::in_bucket(blobs::client().await, bucket.clone(), db.clone()),
        None => Blobs::on_disk(cfg.blob_dir.clone(), db.clone())?,
    };
    Ok(AppState {
        cfg: Arc::new(cfg),
        db,
        accounts,
        blobs,
        copy: uuid::Uuid::new_v4(),
        stopping: Default::default(),
        import_sessions: Default::default(),
        lines: lines::Registry::new(),
        notify: notify::Notifier::new(),
    })
}

/// Starts the background tasks (live messages between copies, notification sender, imports, line maintenance). Answers
/// those that finish what they are doing when the service stops.
pub fn start_background(state: &AppState) -> Vec<tokio::task::JoinHandle<()>> {
    live::spawn_listener(state.clone());
    lines::spawn_maintenance(state.clone());
    vec![
        notify::spawn_worker(state.clone()),
        imports::spawn_worker(state.clone()),
    ]
}

/// Runs the service until SIGINT or SIGTERM, then finishes what it is doing, within `STOP_WITHIN`.
pub async fn serve(cfg: Config) -> anyhow::Result<()> {
    let bind = cfg.bind;
    let state = build_state(cfg).await?;
    let working = start_background(&state);
    convert::check(&state.cfg);
    let app = router(state.clone());
    let listener = tokio::net::TcpListener::bind(bind).await?;
    tracing::info!(
        "calc-api listening on http://{bind} (Silicon Accounts: {})",
        state.cfg.accounts_backend_url
    );
    let closing = state.stopping.clone();
    let mut server = tokio::spawn(
        axum::serve(listener, app)
            .with_graceful_shutdown(async move { closing.wait_closing().await })
            .into_future(),
    );
    tokio::select! {
        _ = asked_to_stop() => {}
        ended = &mut server => return Ok(ended??),
    }
    let until = tokio::time::Instant::now() + STOP_WITHIN;
    // Whoever sends requests here stops doing so once `/readyz` says no, a little later. Until then they get their answers.
    state.stopping.nothing_new();
    tracing::info!("shutting down: nothing new, finishing requests");
    tokio::time::sleep(state.cfg.stop_delay).await;
    state.stopping.close();
    if tokio::time::timeout_at(until, &mut server).await.is_err() {
        tracing::warn!("some requests took too long to finish");
        server.abort();
    }
    // Every change is saved already. This only spares the next copy replaying them, and keeps the search text fresh.
    tracing::info!("shutting down: saving open lines");
    let finishing =
        async { tokio::join!(state.lines.shutdown(), futures::future::join_all(working)) };
    if tokio::time::timeout_at(until, finishing).await.is_err() {
        tracing::warn!("some background work was cut short; another copy goes on with it");
    }
    Ok(())
}

async fn asked_to_stop() {
    #[cfg(unix)]
    {
        let mut terminate =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
                .expect("install SIGTERM handler");
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {},
            _ = terminate.recv() => {},
        }
    }
    #[cfg(not(unix))]
    let _ = tokio::signal::ctrl_c().await;
}

/// Whether this copy can work: it isn't stopping and its database answers. Nobody else is asked. Exactly 200 when it can,
/// because the load balancer takes any other answer, 204 too, for a copy that is down.
async fn ready(
    axum::extract::State(state): axum::extract::State<AppState>,
) -> axum::http::StatusCode {
    if state.stopping.begun() {
        return axum::http::StatusCode::SERVICE_UNAVAILABLE;
    }
    match tokio::time::timeout(
        Duration::from_secs(3),
        sqlx::query_scalar::<_, i32>("select 1").fetch_one(&state.db),
    )
    .await
    {
        Ok(Ok(1)) => axum::http::StatusCode::OK,
        _ => axum::http::StatusCode::SERVICE_UNAVAILABLE,
    }
}

pub fn router(state: AppState) -> Router {
    let max = state.cfg.max_upload_bytes;
    let v1 = Router::new()
        .merge(organizations::router())
        .merge(people::router())
        .merge(sheets::router())
        .merge(folders::router())
        .merge(formatting::router())
        .merge(sharing::router())
        .merge(visitors::router())
        .merge(transfers::router())
        .merge(search::router())
        .merge(lines::router())
        .merge(files::router())
        .merge(imports::router())
        .merge(code::router())
        .merge(javascript::router())
        .merge(comments::router())
        .merge(notify_preferences::router())
        .merge(notify_sessions::router())
        .layer(axum::extract::DefaultBodyLimit::max(error::MAX_JSON_BODY));
    Router::new()
        .route("/docs/interface-api.md", get(|| async {
            ([(axum::http::header::CONTENT_TYPE, "text/markdown; charset=utf-8")], include_str!("../../../docs/API.md"))
        }))
        .route("/health", get(metrics_health))
        .route("/healthz", get(|| async { "ok" }))
        .route("/readyz", get(ready))
        .merge(v1)
        .layer(RequestBodyLimitLayer::new(max))
        .layer(axum::middleware::map_response(error::in_our_shape))
        .layer(axum::middleware::map_response_with_state(state.clone(), |axum::extract::State(state): axum::extract::State<AppState>, mut response: axum::response::Response| async move {
            response.headers_mut().insert(axum::http::header::CACHE_CONTROL, axum::http::HeaderValue::from_static("private, no-store"));
            if state.stopping.begun() {
                // The next request on this connection would come too late here.
                response.headers_mut().insert(axum::http::header::CONNECTION, axum::http::HeaderValue::from_static("close"));
            }
            response
        }))
        .layer(axum::middleware::from_fn_with_state(state.clone(), passes::redeem))
        .layer(tower_http::cors::CorsLayer::new().allow_origin(tower_http::cors::Any)
            .allow_methods([axum::http::Method::GET, axum::http::Method::HEAD, axum::http::Method::POST,
                axum::http::Method::PUT, axum::http::Method::PATCH, axum::http::Method::DELETE])
            .allow_headers(tower_http::cors::AllowHeaders::mirror_request()).expose_headers(tower_http::cors::Any))
        .layer(axum::middleware::from_fn(count_requests))
        .layer(TraceLayer::new_for_http().make_span_with(|req: &axum::http::Request<axum::body::Body>| {
            tracing::info_span!("http", method=%req.method(), path=%req.uri().path())
        }))
        .with_state(state)
}
