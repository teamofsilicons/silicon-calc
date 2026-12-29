//! What the copies of this service tell each other, over Postgres `LISTEN/NOTIFY`, so that a viewer hears of everything no
//! matter which copy holds the stream.
//!
//! A message only says where to look: the line and its version, the id of a row in `line_events`, or that presence or
//! access changed. What happened is read from Postgres, so nothing depends on a message being long enough, and a copy that
//! missed messages (its connection broke) catches up from there. Messages arrive on every copy in the same order, the
//! sender's own included.

use std::{collections::HashMap, time::Duration};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::postgres::PgListener;

use crate::{
    error::ApiResult,
    lines::{self, LineEvent},
    state::AppState,
};

const CHANNEL: &str = "calc_live";
/// How long a row of `line_events` is kept. It is only on its way.
const EVENTS_KEPT: &str = "10 minutes";

#[derive(Debug, Deserialize, Serialize)]
#[serde(tag = "k", rename_all = "snake_case")]
pub(crate) enum Message {
    /// This line is at this version now.
    Line {
        line: String,
        version: i64,
    },
    /// Row `id` of `line_events`.
    Event {
        line: String,
        id: i64,
    },
    Presence {
        line: String,
    },
    Access {
        sheet: String,
    },
    /// An import may be ready to run.
    Import,
}

/// Tells every copy. Always after the transaction that saved it, never inside: a transaction that notifies makes every other
/// commit of the database wait for its own.
async fn say(state: &AppState, message: Message) {
    let text = serde_json::to_string(&message).expect("a message is JSON");
    if let Err(e) = sqlx::query("select pg_notify($1, $2)")
        .bind(CHANNEL)
        .bind(text)
        .execute(&state.db)
        .await
    {
        tracing::warn!(error = %e, ?message, "telling the other copies failed; their viewers notice at the next check");
    }
}

/// This version of the line is saved. Whoever made the change doesn't wait for the message. When it gets lost, because this
/// copy dies right here, the others notice at their next look at `lines.head`.
pub(crate) fn line_changed(state: &AppState, line: &str, version: i64) {
    let (state, line) = (state.clone(), line.to_owned());
    tokio::spawn(async move { say(&state, Message::Line { line, version }).await });
}

/// Tells everyone watching a line about a comment or a copy.
pub(crate) async fn tell(state: &AppState, line: &str, name: &str, data: Value) {
    let saved: Result<i64, _> = sqlx::query_scalar(
        "insert into line_events (line_id, name, data) values ($1, $2, $3) returning id",
    )
    .bind(line)
    .bind(name)
    .bind(data)
    .fetch_one(&state.db)
    .await;
    match saved {
        Ok(id) => {
            say(
                state,
                Message::Event {
                    line: line.to_owned(),
                    id,
                },
            )
            .await
        }
        Err(e) => tracing::warn!(error = %e, line, name, "telling a line's viewers failed"),
    }
}

/// Someone came to a line, moved in it or left it.
pub(crate) async fn presence_changed(state: &AppState, line: &str) {
    say(
        state,
        Message::Presence {
            line: line.to_owned(),
        },
    )
    .await;
}

/// Every open stream of this sheet checks again whether its viewer may still read it: here at once, on the other copies
/// when the message arrives.
pub(crate) async fn access_changed(state: &AppState, sheet: &str) {
    access_changed_for(state, &[sheet.to_owned()]).await;
}

/// The same for every sheet in a folder, also in the folders inside it.
pub(crate) async fn access_changed_in(state: &AppState, folder: &str) {
    let sheets: Result<Vec<String>, _> = sqlx::query_scalar(
        "with recursive below(id, depth) as (
             select $1::text, 0
             union all
             select f.id, b.depth + 1 from below b join folders f on f.parent_id = b.id where b.depth < 100
         )
         select s.id from sheets s join below b on s.folder_id = b.id where s.deleted_at is null",
    )
    .bind(folder)
    .fetch_all(&state.db)
    .await;
    match sheets {
        Ok(sheets) => access_changed_for(state, &sheets).await,
        Err(e) => {
            tracing::warn!(error = %e, "telling the viewers of a folder's sheets failed; they notice at the next ping")
        }
    }
}

pub(crate) async fn access_changed_for(state: &AppState, sheets: &[String]) {
    if sheets.is_empty() {
        return;
    }
    for sheet in sheets {
        state.lines.access_changed(sheet);
    }
    let messages: Vec<String> = sheets
        .iter()
        .map(|sheet| {
            let message = Message::Access {
                sheet: sheet.clone(),
            };
            serde_json::to_string(&message).expect("a message is JSON")
        })
        .collect();
    if let Err(e) = sqlx::query("select pg_notify($1, m) from unnest($2::text[]) m")
        .bind(CHANNEL)
        .bind(messages)
        .execute(&state.db)
        .await
    {
        tracing::warn!(error = %e, "telling the other copies failed; their viewers notice at the next ping");
    }
}

/// An import waits to be run, on whichever copy has time first.
pub(crate) async fn import_ready(state: &AppState) {
    say(state, Message::Import).await;
}

async fn handle(state: &AppState, message: Message) -> ApiResult<()> {
    match message {
        Message::Line { line, version } => lines::catch_up_watched(state, &line, version),
        Message::Event { line, id } => {
            if let Some(handle) = lines::watched(state, &line) {
                let row: Option<(String, Value)> =
                    sqlx::query_as("select name, data from line_events where id = $1")
                        .bind(id)
                        .fetch_optional(&state.db)
                        .await?;
                match row {
                    Some((name, data)) if name == "comment" => {
                        handle.publish(LineEvent::Comment(data))
                    }
                    Some((name, data)) if name == "copy" => handle.publish(LineEvent::Copy(data)),
                    Some((name, _)) => tracing::debug!(name, "an event this version doesn't know"),
                    None => handle.publish(LineEvent::Reset),
                }
            }
        }
        Message::Presence { line } => {
            if let Some(handle) = lines::watched(state, &line) {
                lines::publish_presence(state.clone(), handle);
            }
        }
        Message::Access { sheet } => state.lines.access_changed(&sheet),
        Message::Import => state.import_ready.notify_one(),
    }
    Ok(())
}

/// After a gap in the messages: every watched line catches up, and its viewers read everything again (comments, copies and
/// access may have changed too).
async fn resync(state: &AppState) {
    state.import_ready.notify_one();
    for id in state.lines.open_lines() {
        if let Some(handle) = lines::watched(state, &id) {
            if let Err(e) = state.lines.open(state, &id).await {
                tracing::warn!(line = %id, error = %e.message, "catching a line up failed");
            }
            handle.publish(LineEvent::Reset);
            lines::publish_presence(state.clone(), handle);
        }
    }
}

async fn listen(state: &AppState) -> Result<(), sqlx::Error> {
    let mut listener = PgListener::connect_with(&state.db).await?;
    listener.listen(CHANNEL).await?;
    resync(state).await;
    loop {
        // None: the connection broke and is there again; messages in between are gone.
        let Some(message) = listener.try_recv().await? else {
            tracing::warn!("the connection for live messages broke; catching up");
            resync(state).await;
            continue;
        };
        match serde_json::from_str::<Message>(message.payload()) {
            Ok(m) => {
                if let Err(e) = handle(state, m).await {
                    tracing::warn!(error = %e.message, "passing on a live message failed; catching up");
                    resync(state).await;
                }
            }
            Err(e) => tracing::debug!(error = %e, "a live message this version doesn't know"),
        }
    }
}

/// Listens until the process ends.
pub(crate) fn spawn_listener(state: AppState) {
    tokio::spawn(async move {
        loop {
            if let Err(e) = listen(&state).await {
                tracing::warn!(error = %e, "listening for live messages failed; trying again");
            }
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
    });
}

/// Removes what is over: presence nobody renewed (its viewers are told), passes, events that arrived long ago, and turns of
/// copies that died. Any copy does it; each row goes once.
pub(crate) async fn clean_up(state: &AppState) -> ApiResult<()> {
    let left: Vec<String> = sqlx::query_scalar("delete from line_presence where seen_at < now() - make_interval(secs => $1) returning line_id")
        .bind(lines::PRESENCE_TTL.as_secs_f64())
        .fetch_all(&state.db)
        .await?;
    let lines: HashMap<String, ()> = left.into_iter().map(|l| (l, ())).collect();
    for line in lines.into_keys() {
        presence_changed(state, &line).await;
    }
    for old in [
        "delete from passes where expires_at < now()".to_owned(),
        format!("delete from line_events where at < now() - interval '{EVENTS_KEPT}'"),
        "delete from turns where until < now() - interval '1 hour'".to_owned(),
    ] {
        sqlx::query(sqlx::AssertSqlSafe(old))
            .execute(&state.db)
            .await?;
    }
    Ok(())
}
