//! Independent interface clients use the same deployed HTTP routes and authorization as the web frontend.
mod support;

use axum::{
    Json, Router,
    extract::{Path, Query, State},
    http::{HeaderMap, StatusCode},
    routing::{get, post},
};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
};
use support::{Harness, TestAccount};
use uuid::Uuid;

#[derive(Default)]
struct Services {
    accounts: HashMap<String, Value>,
    address_books: HashMap<Uuid, Vec<Value>>,
    organizations: HashMap<String, Value>,
}

type Fixture = Arc<Mutex<Services>>;
type ResultBody = Result<Json<Value>, StatusCode>;

fn proof_owner(headers: &HeaderMap, scope: &str) -> Result<Uuid, StatusCode> {
    headers
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Proof contact_"))
        .and_then(|v| v.strip_suffix(&format!("_{scope}")))
        .and_then(|id| id.parse().ok())
        .ok_or(StatusCode::FORBIDDEN)
}
async fn contacts(State(f): State<Fixture>, h: HeaderMap) -> ResultBody {
    let who = proof_owner(&h, "contacts.read")?;
    let book = f
        .lock()
        .unwrap()
        .address_books
        .get(&who)
        .cloned()
        .unwrap_or_default();
    Ok(Json(json!({"items":book,"total":book.len()})))
}
async fn contact(State(f): State<Fixture>, h: HeaderMap, Path(id): Path<Uuid>) -> ResultBody {
    let who = proof_owner(&h, "contacts.read")?;
    f.lock()
        .unwrap()
        .address_books
        .get(&who)
        .and_then(|book| {
            book.iter()
                .find(|p| p["account"]["uuid"] == id.to_string())
                .cloned()
        })
        .map(Json)
        .ok_or(StatusCode::NOT_FOUND)
}
async fn lookup(
    State(f): State<Fixture>,
    h: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
) -> ResultBody {
    proof_owner(&h, "contacts.read")?;
    f.lock()
        .unwrap()
        .accounts
        .get(&q["q"])
        .cloned()
        .map(Json)
        .ok_or(StatusCode::NOT_FOUND)
}
async fn save(State(f): State<Fixture>, h: HeaderMap, Json(body): Json<Value>) -> ResultBody {
    let owner = proof_owner(&h, "contacts.write")?;
    let mut db = f.lock().unwrap();
    let account = db
        .accounts
        .values()
        .find(|a| a["uuid"] == body["id"])
        .cloned()
        .ok_or(StatusCode::NOT_FOUND)?;
    let item = json!({"account":account,"name":body["name"],"trust":body["trust"],"blocked":false,"photo_id":null});
    db.address_books
        .entry(owner)
        .or_default()
        .push(item.clone());
    Ok(Json(item))
}
async fn photo(
    State(f): State<Fixture>,
    h: HeaderMap,
    Path(id): Path<Uuid>,
) -> Result<&'static [u8], StatusCode> {
    let owner = proof_owner(&h, "contacts.read")?;
    let entitled = f
        .lock()
        .unwrap()
        .address_books
        .get(&owner)
        .is_some_and(|b| b.iter().any(|p| p["photo_id"] == id.to_string()));
    if entitled {
        Ok(b"fixture PNG")
    } else {
        Err(StatusCode::NOT_FOUND)
    }
}
fn org(f: &Fixture, h: &HeaderMap) -> Result<Value, StatusCode> {
    let token = h
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.strip_prefix("Bearer "))
        .ok_or(StatusCode::UNAUTHORIZED)?;
    f.lock()
        .unwrap()
        .organizations
        .get(token)
        .cloned()
        .ok_or(StatusCode::FORBIDDEN)
}
async fn me(State(f): State<Fixture>, h: HeaderMap) -> ResultBody {
    org(&f, &h).map(Json)
}
async fn action(State(f): State<Fixture>, h: HeaderMap, Json(body): Json<Value>) -> ResultBody {
    let ctx = org(&f, &h)?;
    if ctx["organizations"][0]["capabilities"]["admin"] != true {
        return Err(StatusCode::FORBIDDEN);
    }
    if h.get("idempotency-key").and_then(|v| v.to_str().ok()) != Some("create-design") {
        return Err(StatusCode::BAD_REQUEST);
    }
    Ok(Json(json!({"action":body["action"]})))
}
async fn detail(State(f): State<Fixture>, headers: HeaderMap) -> ResultBody {
    org(&f, &headers)?;
    let d = f.lock().unwrap();
    let members = d.accounts.values().cloned().collect::<Vec<_>>();
    let team = d
        .organizations
        .values()
        .filter(|ctx| ctx["groups"].as_array().unwrap().iter().any(|g| g == TEAM))
        .map(|ctx| ctx["account_uuid"].clone())
        .collect::<Vec<_>>();
    Ok(Json(
        json!({"members":members,"teams":[{"id":"design","members":team}]}),
    ))
}

async fn fixture() -> (Harness, Fixture) {
    let f = Fixture::default();
    let router = Router::new()
        .route("/v1/contacts", get(contacts).post(save))
        .route("/v1/contacts/{id}", get(contact))
        .route("/v1/lookup", get(lookup))
        .route("/v1/photos/{id}", get(photo))
        .route("/v1/integrations/calc/orgs/studio", get(detail))
        .route("/v1/integrations/calc/me", get(me))
        .route("/v1/integrations/calc/orgs/studio/actions", post(action))
        .with_state(f.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    (Harness::start_with_services(None, Some(url)).await, f)
}
fn account(a: &TestAccount) -> Value {
    json!({"uuid":a.uuid,"id":a.id,"kind":a.kind,"display_name":a.display_name,"pfp_url":"https://example.test/canonical.png"})
}
const TEAM: &str = "team:studio/design";
fn membership(f: &Fixture, a: &TestAccount, is_member: bool, admin: bool) {
    f.lock().unwrap().accounts.insert(a.id.clone(), account(a));
    let mut groups = vec!["organization:studio"];
    if is_member {
        groups.push(TEAM);
    }
    f.lock().unwrap().organizations.insert(
        a.token.clone(),
        json!({"account_uuid":a.uuid,"groups":groups,
      "organizations":[{"org_id":"studio","capabilities":{"admin":admin}}],
      "share_targets":[{"type":"team","org_id":"studio","id":"studio/design","name":"Design"}]}),
    );
}

#[tokio::test]
async fn contacts_are_ranked_private_and_scoped_to_the_token() {
    let (h, f) = fixture().await;
    let cors = h
        .http
        .request(reqwest::Method::OPTIONS, format!("{}/v1/contacts", h.url))
        .header("Origin", "https://frontend.example")
        .header("Access-Control-Request-Method", "POST")
        .header(
            "Access-Control-Request-Headers",
            "authorization,content-type",
        )
        .send()
        .await
        .unwrap();
    assert!(cors.status().is_success());
    assert_eq!(cors.headers()["access-control-allow-origin"], "*");
    assert!(
        cors.headers()["access-control-allow-headers"]
            .to_str()
            .unwrap()
            .contains("authorization")
    );
    let ada = h.carbon("c:ada", "Ada");
    let other = h.carbon("c:other", "Other");
    let alex = h.carbon("c:alex", "Alex");
    let bot = h.silicon("si:research", "Research");
    let blocked = h.silicon("si:block", "Hidden");
    let photo = Uuid::new_v4();
    {
        let mut d = f.lock().unwrap();
        for a in [&alex, &bot, &blocked] {
            d.accounts.insert(a.id.clone(), account(a));
        }
        d.address_books.insert(ada.uuid,vec![
          json!({"account":account(&bot),"name":"Research partner","trust":42,"photo_id":photo,"blocked":false,"email":"research@example.test"}),
          json!({"account":account(&blocked),"name":"Research hidden","trust":255,"photo_id":null,"blocked":true})]);
    }
    let new = json!({"id":alex.id,"name":"Research analyst","trust":2});
    assert_eq!(
        h.post(&ada, "/v1/contacts", new.clone()).await.1["trust"],
        2
    );
    assert_eq!(h.post(&ada, "/v1/contacts", new).await.0, 200);
    let suggestions = h.get(&ada, "/v1/people?q=rsrch").await;
    assert_eq!(suggestions.0, 200, "{}", suggestions.1);
    assert_eq!(suggestions.1["total"], 2);
    assert_eq!(
        suggestions.1["items"][0]["display_name"],
        "Research partner"
    );
    assert_eq!(suggestions.1["items"][0]["photo_id"], photo.to_string());
    assert_eq!(
        h.get(&ada, "/v1/people?q=research%40example.test").await.1["total"],
        1
    );
    assert_eq!(
        h.get(&ada, "/v1/contacts?limit=1&offset=1").await.1["items"][0]["id"],
        alex.id
    );
    assert_eq!(h.get(&other, "/v1/contacts").await.1["total"], 0);
    assert_eq!(
        h.download(&ada, &format!("/v1/contacts/photos/{photo}"))
            .await
            .1,
        b"fixture PNG"
    );
    assert_eq!(
        h.download(&other, &format!("/v1/contacts/photos/{photo}"))
            .await
            .0,
        404
    );
    assert_eq!(
        h.get(&other, "/v1/people?q=si%3Aresearch").await.1["items"][0]["trust"],
        0
    );
    assert_eq!(h.get_anon("/v1/contacts").await.0, 401);
    let now = time::OffsetDateTime::now_utc().unix_timestamp();
    for (aud, expiry) in [("other", now + 120), ("calc", now - 2)] {
        let invalid = h
            .accounts
            .mint_with_claims(ada.uuid, &ada.id, &ada.kind, aud, expiry);
        assert_eq!(
            h.http
                .get(format!("{}/v1/me", h.url))
                .bearer_auth(invalid)
                .send()
                .await
                .unwrap()
                .status(),
            401
        );
    }
    for (n, response) in [
        json!({"active":false}),
        json!({"active":true,"token_type":"refresh_token","client_id":"calc"}),
        json!({"active":true,"token_type":"access_token","client_id":"other"}),
    ]
    .into_iter()
    .enumerate()
    {
        // Each with a sign-in of its own: Calc remembers the answers.
        let odd = h.carbon(&format!("c:odd{n}"), "Odd");
        let mut response = response;
        response["sub"] = json!(odd.uuid);
        h.accounts.set_introspection(odd.uuid, response);
        assert_eq!(h.get(&odd, "/v1/me").await.0, 401);
    }
}
#[tokio::test]
async fn team_grants_follow_real_membership_on_folders_sheets_edits_and_streams() {
    use futures::StreamExt;
    let (h, f) = fixture().await;
    let owner = h.carbon("c:owner.studio", "Owner");
    let editor = h.silicon("si:editor.studio", "Editor");
    let viewer = h.carbon("c:viewer.studio", "Viewer");
    membership(&f, &owner, false, true);
    membership(&f, &editor, true, false);
    membership(&f, &viewer, false, true);
    let folder = h
        .post(&owner, "/v1/folders", json!({"name":"Quarterly"}))
        .await
        .1["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let sheet = h
        .post(
            &owner,
            "/v1/sheets",
            json!({"title":"Forecast","folder_id":folder}),
        )
        .await
        .1["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let base = format!("/v1/sheets/{sheet}");
    let grant = format!("/v1/folders/{folder}/group-shares");
    assert_eq!(
        h.put(
            &owner,
            &grant,
            json!({"principal":"team:elsewhere/design","role":"editor"})
        )
        .await
        .0,
        403
    );
    assert_eq!(
        h.put(&owner, &grant, json!({"principal":TEAM,"role":"editor"}))
            .await
            .0,
        204
    );
    assert_eq!(h.get(&editor, &base).await.1["role"], "editor");
    assert_eq!(h.get(&viewer, &base).await.0, 404); // target visible to an admin who is outside this team
    assert_eq!(
        h.get(&editor, "/v1/sheets?scope=shared").await.1["folders"][0]["id"],
        folder
    );
    assert_eq!(
        h.get(&editor, "/v1/sheets?scope=shared&q=Forecast").await.1["sheets"][0]["id"],
        sheet
    );
    let edit = json!({"base_version":0,"edits":[{"type":"set","tab":1,"at":"A1","rows":[["5"]]}]});
    assert_eq!(
        h.post(&editor, &format!("{base}/edits"), edit.clone())
            .await
            .0,
        200
    );
    let comment=h.post(&owner,&format!("{base}/comments"),json!({"tab":1,"range":"A1","body":"@si:editor.studio Please review the private forecast."})).await;
    assert_eq!(comment.0, 201, "{}", comment.1);
    let ting: Value = sqlx::query_scalar(
        "select body from outbox where recipient=$1 and type='calc.mentionReceived'",
    )
    .bind(editor.uuid)
    .fetch_one(&h.state.db)
    .await
    .unwrap();
    assert!(ting["data"]["text"].is_string());
    assert_eq!(ting["data"].as_object().unwrap().len(), 1);
    assert!(ting.get("hook").is_none());
    let job = Uuid::new_v4();
    let import = format!("/v1/imports/{job}");
    assert_eq!(
        h.put(
            &editor,
            &import,
            json!({"filename":"team.csv","size":3,"folder_id":folder})
        )
        .await
        .0,
        200
    );
    let chunk = h
        .http
        .post(format!("{}{import}/chunks/0", h.url))
        .bearer_auth(&editor.token)
        .body("x,y")
        .send()
        .await
        .unwrap();
    assert_eq!(chunk.status(), 200);
    assert_eq!(
        h.post(&editor, &format!("{import}/start"), json!({}))
            .await
            .0,
        200
    );
    let mut status = Value::Null;
    for _ in 0..40 {
        status = h.get(&editor, &import).await.1;
        if status["state"] == "completed" || status["state"] == "failed" {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    }
    assert_eq!(status["state"], "completed", "{status}");
    let imported = h
        .get(
            &editor,
            &format!("/v1/sheets/{}", status["result"]["sheet"].as_str().unwrap()),
        )
        .await;
    assert_eq!(imported.1["owner"]["uuid"], owner.uuid.to_string());
    let mut streams = h
        .http
        .get(format!("{}{base}/events", h.url))
        .bearer_auth(&editor.token)
        .send()
        .await
        .unwrap()
        .bytes_stream();
    assert!(streams.next().await.is_some());
    membership(&f, &editor, false, false);
    assert_eq!(h.get(&editor, &base).await.0, 404);
    assert_eq!(
        h.post(&editor, &format!("{base}/edits"), edit.clone())
            .await
            .0,
        404
    );
    assert_eq!(h.post(&owner, &format!("{base}/edits"), edit).await.0, 200);
    let rest = tokio::time::timeout(std::time::Duration::from_secs(28), async {
        let mut bytes = Vec::new();
        while let Some(b) = streams.next().await {
            bytes.extend(b.unwrap());
        }
        String::from_utf8(bytes).unwrap()
    })
    .await
    .unwrap();
    assert!(rest.contains("event: access"), "{rest}");
    let url = format!("{}/v1/organizations/studio/actions", h.url);
    for (a, status) in [(&owner, 200), (&editor, 403)] {
        let res = h
            .http
            .post(&url)
            .bearer_auth(&a.token)
            .header("Idempotency-Key", "create-design")
            .json(&json!({"action":"team_create","name":"Design"}))
            .send()
            .await
            .unwrap();
        assert_eq!(res.status(), status);
    }
    membership(&f, &editor, true, false);
    assert_eq!(
        h.delete(&owner, &format!("{grant}?principal=team%3Astudio%2Fdesign"))
            .await
            .0,
        204
    );
    assert_eq!(h.get(&editor, &base).await.0, 404);
}
