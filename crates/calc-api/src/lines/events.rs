//! Live: `GET {line}/events` (server-sent events) and `POST {line}/presence`. See docs/API.md, Live.
//!
//! A viewer subscribes to the line's events before the line's version is read, so nothing published in between is
//! missed; changes since `since` are replayed first (from memory when the line still holds them, else from the
//! operations log, up to 1,000; further behind, a `reset` tells the viewer to reload everything). A `ping` comes
//! every 20 seconds. When the line closes in memory the stream ends and the viewer reconnects with the last version it
//! saw. When this copy of the service stops, a `closing` event says so first.
//!
//! What other copies of the service do to the line arrives through `live`. Who is looking is in `line_presence`.

use std::{convert::Infallible, time::Duration};

use uuid::Uuid;

use axum::{
    Json, Router,
    extract::{OriginalUri, Path, State},
    http::{HeaderMap, StatusCode},
    response::sse::{Event, KeepAlive, Sse},
    routing::{get, post},
};
use futures::Stream;
use serde::Deserialize;
use serde_json::{Value, json};
use time::OffsetDateTime;
use tokio::sync::broadcast::error::RecvError;

use super::{
    LineEvent, LineHandle,
    ctx::{LineCtx, LinePath, both},
    registry::PRESENCE_TTL,
    store, view,
};
use crate::{
    auth::{Caller, MaybeCaller},
    db::rfc3339,
    error::{ApiError, ApiResult, JsonBody, QueryParams},
    passes::Opens,
    state::AppState,
};

/// The most changes replayed to a viewer who reconnects; further behind, it reloads everything.
const REPLAY_MAX: i64 = 1_000;
const PING: Duration = Duration::from_secs(20);

pub(crate) fn router() -> Router<AppState> {
    let r = Router::new();
    let r = both(r, "/events", get(events));
    let r = both(r, "/events/pass", post(pass));
    both(r, "/presence", post(presence))
}

/// Someone looking at a line.
#[derive(sqlx::FromRow)]
struct Viewer {
    account: Uuid,
    tab: Option<i32>,
    range: Option<String>,
    client_id: String,
    seen_at: OffsetDateTime,
}

/// `{"viewers": [{"account", "tab", "range", "client_id", "seen_at"}]}`: who is looking at the line now, on any copy.
async fn presence_event(app: &AppState, line_id: &str) -> ApiResult<Value> {
    let viewers: Vec<Viewer> = sqlx::query_as(
        "select account, tab, range, client_id, seen_at from line_presence
         where line_id = $1 and seen_at > now() - make_interval(secs => $2) order by seen_at, client_id",
    )
    .bind(line_id)
    .bind(PRESENCE_TTL.as_secs_f64())
    .fetch_all(&app.db)
    .await?;
    let accounts = app
        .accounts
        .get_map(viewers.iter().map(|v| v.account))
        .await;
    let list: Vec<Value> = viewers
        .iter()
        .map(|v| {
            json!({
                "account": view::account_json(accounts.get(&v.account), v.account),
                "tab": v.tab, "range": v.range, "client_id": v.client_id, "seen_at": rfc3339(v.seen_at),
            })
        })
        .collect();
    Ok(json!({"viewers": list}))
}

/// Tells the viewers this copy holds who is looking now. Looking accounts up may take a moment, so it runs on its own, one
/// at a time per line: the last one told is the newest.
pub(crate) fn publish_presence(app: AppState, handle: LineHandle) {
    tokio::spawn(async move {
        let _one = handle.shared.telling_presence.lock().await;
        match presence_event(&app, &handle.line_id).await {
            Ok(event) => handle.publish(LineEvent::Presence(event)),
            Err(e) => {
                tracing::warn!(line = %handle.line_id, error = %e.message, "reading who is looking at a line failed")
            }
        }
    });
}

#[derive(Deserialize)]
struct EventsQuery {
    since: Option<i64>,
    /// Read before the route (`passes`), because an EventSource can't send headers; named here so the query reads cleanly.
    #[serde(rename = "pass")]
    _pass: Option<String>,
}

fn sse(name: &str, data: &Value) -> Event {
    Event::default().event(name).data(data.to_string())
}

fn change(data: &Value) -> Event {
    let e = sse("change", data);
    match data.get("version").and_then(Value::as_i64) {
        Some(v) => e.id(v.to_string()),
        None => e,
    }
}

/// The last event before this copy of the service stops: open the stream again, in a moment that differs for everyone.
pub(crate) fn closing() -> Event {
    let pause = rand::random_range(300..1500);
    sse("closing", &json!({"retry_ms": pause})).retry(Duration::from_millis(pause))
}

/// Saved changes after `since`, as change events (without cells: viewers reload the ranges they name).
pub(crate) async fn replay_from_log(
    state: &AppState,
    line_id: &str,
    since: i64,
) -> ApiResult<Vec<Value>> {
    let rows = store::changes_since(state, line_id, since, REPLAY_MAX).await?;
    let replaced = |r: &store::ChangeRow| r.overwrote.clone().map(|o| o.0).unwrap_or_default();
    let mut uuids: Vec<Uuid> = rows.iter().map(|r| r.author).collect();
    uuids.extend(rows.iter().flat_map(&replaced).map(|o| o.by));
    let accounts = state.accounts.get_map(uuids).await;
    Ok(rows
        .into_iter()
        .map(|r| {
            let replaced = replaced(&r);
            let mut v = json!({
                "version": r.seq, "by": view::account_json(accounts.get(&r.author), r.author), "at": rfc3339(r.at),
                "kind": r.kind, "summary": r.summary, "changes": r.changes.unwrap_or_else(|| json!([])),
            });
            if !replaced.is_empty() {
                v["overwrote"] = Value::Array(replaced.iter().map(|o| o.json(&accounts)).collect());
            }
            if let Some(c) = r.client_id {
                v["client_id"] = json!(c);
            }
            v
        })
        .collect())
}

async fn check_stream_access(
    state: &AppState,
    caller: Option<&Caller>,
    sheet: &str,
    headers: &HeaderMap,
    original: &crate::perms::SheetAccess,
) -> ApiResult<()> {
    let fresh = caller.map(Caller::fresh);
    if let Some(c) = &fresh {
        state.accounts.verify(&c.token).await?;
    }
    let current = crate::perms::sheet_access(state, fresh.as_ref(), sheet).await?;
    if current.tab_ids != original.tab_ids || current.role != original.role {
        return Err(ApiError::not_allowed(
            "Sharing has changed.",
            "Reload this sheet.",
        ));
    }
    crate::visitors::ensure(state, caller, &current.sheet, headers, false).await
}
fn visible_presence(mut v: Value, scope: &Option<Vec<u32>>) -> Value {
    if let (Some(ids), Some(viewers)) = (scope, v["viewers"].as_array_mut()) {
        viewers.retain(|p| p["tab"].as_u64().is_some_and(|t| ids.contains(&(t as u32))));
    }
    v
}

/// Lets a page of Calc open this line's events itself (`?pass=`).
async fn pass(
    State(state): State<AppState>,
    MaybeCaller(caller): MaybeCaller,
    Path(p): Path<LinePath>,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
) -> ApiResult<Json<Value>> {
    LineCtx::of(&state, caller.as_ref(), &p).await?;
    Ok(Json(
        crate::passes::issue(&state, uri.path(), Opens::Stream, caller.as_ref(), &headers).await?,
    ))
}

async fn events(
    State(state): State<AppState>,
    MaybeCaller(caller): MaybeCaller,
    Path(p): Path<LinePath>,
    headers: HeaderMap,
    QueryParams(q): QueryParams<EventsQuery>,
) -> ApiResult<Sse<impl Stream<Item = Result<Event, Infallible>>>> {
    if state.stopping.begun() {
        return Err(ApiError::restarting());
    }
    let ctx = LineCtx::of(&state, caller.as_ref(), &p).await?;
    let handle = ctx.handle(&state).await?;
    let since = match q.since {
        Some(s) if s < 0 => {
            return Err(ApiError::invalid_field(
                "since",
                "since is a version number: 0 or more.",
            ));
        }
        Some(s) => Some(s),
        // An EventSource reconnecting on its own sends the last id it saw.
        None => headers
            .get("last-event-id")
            .and_then(|h| h.to_str().ok())
            .and_then(|s| s.trim().parse::<i64>().ok()),
    };
    let shared = handle.shared.clone();
    // Subscribe first, then read the version: whatever is published in between comes twice and is dropped once.
    let mut rx = shared.events.subscribe();
    let mut closed = shared.closed.subscribe();
    // From here on this copy is told what the others save. What they saved a moment before is caught up with now.
    ctx.handle(&state).await?;
    let head = shared.version();
    let mut first: Vec<Event> = Vec::new();
    let mut last = head;
    if let Some(s) = since {
        if ctx.access.tab_ids.is_some() || s > head || head - s > REPLAY_MAX {
            first.push(sse("reset", &json!({"version": head})));
        } else if s < head {
            let replay: Vec<Value> = match shared.recent_since(s, head) {
                Some(kept) => kept.iter().map(|e| (**e).clone()).collect(),
                None => replay_from_log(&state, &ctx.line.id, s).await?,
            };
            if replay.len() as i64 != head - s {
                first.push(sse("reset", &json!({"version": head})));
            } else {
                first.extend(replay.iter().map(change));
            }
        }
    }
    first.push(sse(
        "presence",
        &visible_presence(
            presence_event(&state, &ctx.line.id).await?,
            &ctx.access.tab_ids,
        ),
    ));
    let stream = async_stream::stream! {
        // The handle keeps the line open while someone watches.
        let _handle = handle;
        if let Err(error) = check_stream_access(&state, caller.as_ref(), &p.sheet, &headers, &ctx.access).await {
                yield Ok(sse("access", &json!({"code": error.code})));
            return;
        }
        for e in first {
            yield Ok(e);
        }
        if *closed.borrow() {
            return;
        }
        let mut ping = tokio::time::interval_at(tokio::time::Instant::now() + PING, PING);
        let stop = state.stopping.clone();
        let stopping = stop.wait_closing();
        tokio::pin!(stopping);
        loop {
            tokio::select! {
                ev = rx.recv() => {
                    // Otherwise access is what it was at the last ping: whoever changes it says so.
                    let ask = matches!(ev, Ok(LineEvent::AccessChanged | LineEvent::Reset) | Err(RecvError::Lagged(_)));
                    if ask && let Err(error) = check_stream_access(&state, caller.as_ref(), &p.sheet, &headers, &ctx.access).await {
                        yield Ok(sse("access", &json!({"code": error.code})));
                        break;
                    }
                    match ev {
                    Ok(LineEvent::AccessChanged) => {},
                    Ok(LineEvent::Change(v)) => {
                        let version = v.get("version").and_then(Value::as_i64).unwrap_or(0);
                        if version <= last {
                            continue;
                        }
                        last = version;
                        if ctx.access.tab_ids.is_some() { yield Ok(sse("reset", &json!({"version": version}))); }
                        else { yield Ok(change(&v)); }
                    }
                    Ok(LineEvent::Presence(v)) => yield Ok(sse("presence", &visible_presence(v, &ctx.access.tab_ids))),
                    Ok(LineEvent::Comment(v)) => {
                        if ctx.access.tab_ids.is_none() || v["thread"]["tab"].as_u64().is_some_and(|t| ctx.access.allows_tab(t as u32)) {
                            yield Ok(sse("comment", &v));
                        }
                    },
                    Ok(LineEvent::Copy(v)) => { if ctx.access.tab_ids.is_none() { yield Ok(sse("copy", &v)); } },
                    Ok(LineEvent::Reset) => {
                        last = shared.version();
                        yield Ok(sse("reset", &json!({"version": last})));
                    }
                    Err(RecvError::Lagged(_)) => {
                        // Too far behind to catch up event by event.
                        last = shared.version();
                        yield Ok(sse("reset", &json!({"version": last})));
                    }
                    Err(RecvError::Closed) => break,
                    }
                },
                _ = ping.tick() => {
                    if let Err(error) = check_stream_access(&state, caller.as_ref(), &p.sheet, &headers, &ctx.access).await {
                        yield Ok(sse("access", &json!({"code": error.code})));
                        break;
                    }
                    yield Ok(sse("ping", &json!({"at": rfc3339(OffsetDateTime::now_utc())})));
                },
                changed = closed.changed() => {
                    if changed.is_err() || *closed.borrow() {
                        break;
                    }
                }
                _ = &mut stopping => {
                    yield Ok(closing());
                    break;
                }
            }
        }
    };
    Ok(Sse::new(stream).keep_alive(KeepAlive::new().interval(Duration::from_secs(60))))
}

#[derive(Deserialize)]
struct PresenceBody {
    tab: Option<view::TabRef>,
    range: Option<String>,
    client_id: Option<String>,
}

async fn presence(
    State(state): State<AppState>,
    caller: Caller,
    Path(p): Path<LinePath>,
    JsonBody(body): JsonBody<PresenceBody>,
) -> ApiResult<StatusCode> {
    let ctx = LineCtx::of(&state, Some(&caller), &p).await?;
    let handle = ctx.handle(&state).await?;
    let client_id: String = body
        .client_id
        .as_deref()
        .map(str::trim)
        .unwrap_or("")
        .chars()
        .take(200)
        .collect();
    let client_id = if client_id.is_empty() {
        caller.uuid.to_string()
    } else {
        client_id
    };
    let range = match body
        .range
        .as_deref()
        .map(str::trim)
        .filter(|r| !r.is_empty())
    {
        Some(r) => {
            view::parse_range(r, "range")?;
            Some(r.to_ascii_uppercase())
        }
        None => None,
    };
    let tab = match body.tab {
        Some(t) => Some(
            handle
                .read(move |wb, _| view::find_tab(wb, &t).map(|t| t.id))
                .await??,
        ),
        None => None,
    };
    if tab.is_some_and(|t| !ctx.access.allows_tab(t)) {
        return Err(ApiError::not_found("This tab"));
    }
    let changed: bool = sqlx::query_scalar(
        "with old as (select tab, range from line_presence where line_id = $1 and key = $2 and seen_at > now() - make_interval(secs => $7)),
              now_here as (insert into line_presence (line_id, key, account, tab, range, client_id) values ($1, $2, $3, $4, $5, $6)
                           on conflict (line_id, key) do update set tab = excluded.tab, range = excluded.range, seen_at = now())
         select not exists (select 1 from old where tab is not distinct from $4 and range is not distinct from $5)",
    )
    .bind(&ctx.line.id)
    .bind(format!("{}:{client_id}", caller.uuid))
    .bind(caller.uuid)
    .bind(tab.map(|t| t as i32))
    .bind(&range)
    .bind(&client_id)
    .bind(PRESENCE_TTL.as_secs_f64())
    .fetch_one(&state.db)
    .await?;
    if changed {
        crate::live::presence_changed(&state, &ctx.line.id).await;
    }
    Ok(StatusCode::NO_CONTENT)
}
