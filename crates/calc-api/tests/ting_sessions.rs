mod platform_support;
mod support;

use axum::{
    Router,
    extract::{State, WebSocketUpgrade, ws::Message},
    routing::get,
};
use futures::{SinkExt, StreamExt};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::sync::mpsc;
use uuid::Uuid;

#[derive(Clone, Default)]
struct Ting {
    sessions: Arc<Mutex<HashMap<String, mpsc::UnboundedSender<Value>>>>,
    sent: Arc<Mutex<Vec<Value>>>,
}
async fn socket(State(t): State<Ting>, ws: WebSocketUpgrade) -> axum::response::Response {
    ws.on_upgrade(move |socket| async move {
        let id = format!("session-{}", Uuid::new_v4());
        let (mut output, mut input) = socket.split();
        let (tx, mut rx) = mpsc::unbounded_channel::<Value>();
        output.send(Message::Text(json!({"op":"ready","protocol":"v1","session_id":id,"receiver_id":id}).to_string().into())).await.unwrap();
        loop {
            tokio::select! {
                Some(frame) = rx.recv() => { if output.send(Message::Text(frame.to_string().into())).await.is_err() { break; } },
                frame = input.next() => {
                    let Some(Ok(Message::Text(text))) = frame else { break };
                    let frame: Value = serde_json::from_str(&text).unwrap();
                    let reply = match frame["op"].as_str() {
                        Some("register") => {
                            assert_eq!(frame["app_ids"], json!(["calc"]));
                            assert!(frame.get("session_token").is_none());
                            t.sessions.lock().unwrap().insert(id.clone(), tx.clone());
                            json!({"op":"registered","request_id":frame["request_id"],"session_id":id,"for":null,"app_ids":["calc"]})
                        }
                        Some("send") => {
                            let body: Value = serde_json::from_str(frame["body"].as_str().unwrap()).unwrap();
                            t.sent.lock().unwrap().push(body.clone());
                            let target = body["session_id"].as_str().unwrap();
                            if let Some(receiver) = t.sessions.lock().unwrap().get(target) {
                                let _ = receiver.send(json!({"op":"tings","session_id":target,"tings":[body.clone()]}));
                            }
                            json!({"op":"accepted","request_id":frame["request_id"],"key":body["key"],"id":Uuid::new_v4(),"created_at":"2026-11-10T00:00:00Z","status":"accepted","silent":false})
                        }
                        _ => panic!("unexpected frame"),
                    };
                    if output.send(Message::Text(reply.to_string().into())).await.is_err() { break; }
                }
            }
        }
        t.sessions.lock().unwrap().remove(&id);
    })
}
async fn event(response: &mut reqwest::Response, name: &str) -> Value {
    tokio::time::timeout(Duration::from_secs(10), async {
        let mut text = String::new();
        loop {
            text.push_str(
                std::str::from_utf8(&response.chunk().await.unwrap().expect("open stream"))
                    .unwrap(),
            );
            if let Some((_, after)) = text.split_once(&format!("event: {name}\n")) {
                if let Some((line, _)) = after
                    .strip_prefix("data: ")
                    .and_then(|s| s.split_once("\n\n"))
                {
                    return serde_json::from_str(line).unwrap();
                }
            }
        }
    })
    .await
    .expect("event arrives")
}

#[tokio::test]
async fn import_completion_targets_observers_and_reconnects_with_a_fresh_session() {
    let ting = Ting::default();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let router = Router::new()
        .route("/v1/ws", get(socket))
        .with_state(ting.clone());
    tokio::spawn(async move {
        axum::serve(listener, router).await.unwrap();
    });
    let h = support::Harness::start_with_ting(Some(url)).await;
    let a = h.carbon("c:importer", "Importer");
    let b = h.carbon("c:other", "Other");
    assert_eq!(
        h.get_anon("/v1/imports/events").await.0,
        axum::http::StatusCode::UNAUTHORIZED
    );
    let open = |token: String| {
        h.http
            .get(format!("{}/v1/imports/events", h.url))
            .bearer_auth(token)
            .send()
    };
    let mut first = open(a.token.clone()).await.unwrap();
    let first_id = event(&mut first, "ready").await["session_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let mut other = open(b.token.clone()).await.unwrap();
    let other_id = event(&mut other, "ready").await["session_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let id = Uuid::new_v4();
    h.put(
        &a,
        &format!("/v1/imports/{id}"),
        json!({"filename":"secret.csv","size":4}),
    )
    .await;
    h.upload(
        &a,
        &format!("/v1/imports/{id}/chunks/0"),
        b"a\n1\n".to_vec(),
    )
    .await;
    h.post(&a, &format!("/v1/imports/{id}/start"), json!({}))
        .await;
    assert_eq!(event(&mut first, "import").await, json!({"import_id":id}));
    let sent = ting.sent.lock().unwrap().clone();
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0]["session_id"], first_id);
    assert_ne!(sent[0]["session_id"], other_id);
    assert!(sent[0].get("for").is_none());
    assert!(sent[0].get("from").is_none());
    assert_eq!(sent[0]["data"], json!({"import_id":id}));
    assert!(!sent[0].to_string().contains("secret.csv"));
    assert_eq!(
        h.get(&b, &format!("/v1/imports/{id}")).await.0,
        axum::http::StatusCode::NOT_FOUND
    );
    let failed_id = Uuid::new_v4();
    h.put(
        &a,
        &format!("/v1/imports/{failed_id}"),
        json!({"filename":"broken.xlsx","size":4}),
    )
    .await;
    h.upload(
        &a,
        &format!("/v1/imports/{failed_id}/chunks/0"),
        b"bad!".to_vec(),
    )
    .await;
    h.post(&a, &format!("/v1/imports/{failed_id}/start"), json!({}))
        .await;
    assert_eq!(
        event(&mut first, "import").await,
        json!({"import_id":failed_id})
    );
    assert_eq!(
        h.get(&a, &format!("/v1/imports/{failed_id}")).await.1["state"],
        "failed"
    );
    drop(first);
    let mut second = open(a.token.clone()).await.unwrap();
    let second_id = event(&mut second, "ready").await["session_id"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_ne!(first_id, second_id);
    assert_eq!(
        h.get(&a, &format!("/v1/imports/{id}")).await.1["state"],
        "completed"
    );
    drop(second);
    drop(other);
    for _ in 0..100 {
        let count: i64 = sqlx::query_scalar("select count(*) from ting_import_sessions")
            .fetch_one(&h.state.db)
            .await
            .unwrap();
        if count == 0 {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("disconnect should release the session leases");
}

#[tokio::test]
async fn expired_observers_are_excluded_and_hints_roll_back_with_the_receipt() {
    let h = support::Harness::start().await;
    let a = h.carbon("c:importer", "Importer");
    let id = Uuid::new_v4();
    h.put(
        &a,
        &format!("/v1/imports/{id}"),
        json!({"filename":"private.csv","size":4}),
    )
    .await;
    for (session, seconds) in [("active", 45), ("expired", -1)] {
        sqlx::query("insert into ting_import_sessions values($1,$2,now()+make_interval(secs=>$3))")
            .bind(session)
            .bind(a.uuid)
            .bind(seconds as f64)
            .execute(&h.state.db)
            .await
            .unwrap();
    }
    let mut tx = h.state.db.begin().await.unwrap();
    calc_api::notify_sessions::enqueue_import(&mut tx, id)
        .await
        .unwrap();
    let rows: Vec<Value> = sqlx::query_scalar("select body from outbox")
        .fetch_all(&mut *tx)
        .await
        .unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["session_id"], "active");
    assert_eq!(rows[0]["data"], json!({"import_id":id}));
    tx.rollback().await.unwrap();
    let count: i64 = sqlx::query_scalar("select count(*) from outbox")
        .fetch_one(&h.state.db)
        .await
        .unwrap();
    assert_eq!(count, 0);
}

#[tokio::test]
async fn blocked_receipts_are_terminal_without_a_delivery_timestamp() {
    struct Blocked;
    impl calc_api::notify::TingSender for Blocked {
        fn send<'a>(
            &'a self,
            _: &'a Value,
        ) -> futures::future::BoxFuture<'a, Result<calc_ting::Accepted, calc_ting::Error>> {
            Box::pin(async {
                Ok(calc_ting::Accepted {
                    id: "blocked-1".into(),
                    created_at: "2026-11-10T00:00:00Z".into(),
                    silent: false,
                    blocked: true,
                })
            })
        }
    }
    let h = platform_support::start_with(platform_support::Options {
        background: false,
        ting_url: None,
    })
    .await;
    let a = h.carbon("c:blocked", "Blocked");
    let mut tx = h.state.db.begin().await.unwrap();
    calc_api::notify::enqueue(&mut tx, "calc.sheetShared", a.uuid, "blocked-1", json!({}))
        .await
        .unwrap();
    tx.commit().await.unwrap();
    let round = calc_api::notify::send_due(&h.state, &Blocked, 10)
        .await
        .unwrap();
    assert_eq!(round.blocked, 1);
    assert_eq!(round.sent, 0);
    let row: (String, bool, i32) =
        sqlx::query_as("select status,sent_at is null,attempts from outbox where key='blocked-1'")
            .fetch_one(&h.state.db)
            .await
            .unwrap();
    assert_eq!(row, ("blocked".into(), true, 1));
    assert_eq!(
        calc_api::notify::send_due(&h.state, &Blocked, 10)
            .await
            .unwrap()
            .handled(),
        0
    );
}
