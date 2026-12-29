mod support;
use axum::http::StatusCode;
use serde_json::{Value, json};
use support::Harness;

#[tokio::test]
async fn email_gate_covers_public_content_and_owner_only_history() {
    let h = Harness::start().await;
    let owner = h.carbon("c:owner", "Owner");
    let reader = h.carbon("c:reader", "Reader");
    let no_email = h.silicon("si:reader", "Silicon reader");
    let (_, sheet) = h
        .post(&owner, "/v1/sheets", json!({"title":"Gated content"}))
        .await;
    let id = sheet["id"].as_str().unwrap();
    let base = format!("/v1/sheets/{id}");
    let (_, copy) = h
        .post(&owner, &format!("{base}/copies"), json!({"name":"Draft"}))
        .await;
    let copy_id = copy["id"].as_str().unwrap();
    assert_eq!(
        h.put(
            &owner,
            &format!("{base}/public"),
            json!({"enabled":true,"access":"edit","require_email":true})
        )
        .await
        .0,
        StatusCode::OK
    );
    for suffix in [
        "".to_string(),
        "/tabs".into(),
        "/tabs/1/cells?range=A1".into(),
        "/download?format=csv".into(),
        "/versions".into(),
        "/comments".into(),
        "/events".into(),
        format!("/copies/{copy_id}/tabs"),
    ] {
        let (status, error) = h.get_anon(&format!("{base}{suffix}")).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{suffix}: {error}");
        assert_eq!(error["error"]["code"], "email_required");
    }
    let encoded = format!("/v1/sheets/%{:02x}{}", id.as_bytes()[0], &id[1..]);
    assert_eq!(
        h.get_anon(&encoded).await.0,
        StatusCode::UNPROCESSABLE_ENTITY
    );
    assert_eq!(
        h.get(&no_email, &base).await.1["error"]["code"],
        "email_required"
    );
    let invalid = h
        .http
        .post(format!("{}{base}/visits", h.url))
        .json(&json!({"email":"nope"}))
        .send()
        .await
        .unwrap();
    assert_eq!(invalid.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let guest = h
        .http
        .post(format!("{}{base}/visits", h.url))
        .json(&json!({"email":" Guest@Example.com "}))
        .send()
        .await
        .unwrap();
    assert_eq!(guest.status(), StatusCode::OK);
    let body: Value = guest.json().await.unwrap();
    let grant = body["view_grant"].as_str().unwrap();
    let open = h
        .http
        .get(format!("{}{base}", h.url))
        .header("x-calc-view-grants", grant)
        .send()
        .await
        .unwrap();
    assert_eq!(open.status(), StatusCode::OK);
    // A receipt cannot sign in, edit, reveal viewers, or open a private file.
    let edit = h
        .http
        .post(format!("{}{base}/edits", h.url))
        .header("x-calc-view-grants", grant)
        .json(&json!({"edits":[]}))
        .send()
        .await
        .unwrap();
    assert_eq!(edit.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(
        h.get_anon(&format!("{base}/viewers")).await.0,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(h.get(&reader, &base).await.0, StatusCode::OK);
    assert_eq!(
        h.get(&reader, &format!("{base}/viewers")).await.0,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        h.put(
            &reader,
            &format!("{base}/public"),
            json!({"require_email":false})
        )
        .await
        .0,
        StatusCode::FORBIDDEN
    );
    let (_, history) = h.get(&owner, &format!("{base}/viewers")).await;
    assert_eq!(history["total"], 2);
    assert!(
        history["viewers"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v["email"] == "guest@example.com" && v["email_source"] == "entered")
    );
    assert!(
        history["viewers"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v["email"] == "reader@example.test" && v["email_source"] == "account")
    );
    // Repeated reads coalesce; owners aren't added, and pagination is bounded.
    h.get(&reader, &base).await;
    h.get(&owner, &base).await;
    assert_eq!(
        h.get(&owner, &format!("{base}/viewers")).await.1["total"],
        2
    );
    assert_eq!(
        h.get(&owner, &format!("{base}/viewers?offset=50")).await.1["viewers"],
        json!([])
    );
    h.put(
        &owner,
        &format!("{base}/public"),
        json!({"require_email":false}),
    )
    .await;
    assert_eq!(h.get_anon(&base).await.0, StatusCode::OK);
    h.put(
        &owner,
        &format!("{base}/public"),
        json!({"require_email":true}),
    )
    .await;
    assert_eq!(
        h.http
            .get(format!("{}{base}", h.url))
            .header("x-calc-view-grants", grant)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::FORBIDDEN
    );
    h.put(&owner, &format!("{base}/public"), json!({"enabled":false}))
        .await;
    assert_eq!(
        h.http
            .get(format!("{}{base}", h.url))
            .header("x-calc-view-grants", grant)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        h.get(&owner, &format!("{base}/viewers")).await.1["total"],
        2
    );
}

#[tokio::test]
async fn enabling_email_requirement_closes_existing_public_streams() {
    let h = Harness::start().await;
    let owner = h.carbon("c:owner", "Owner");
    let (_, sheet) = h
        .post(&owner, "/v1/sheets", json!({"title":"Live gate"}))
        .await;
    let base = format!("/v1/sheets/{}", sheet["id"].as_str().unwrap());
    h.put(&owner, &format!("{base}/public"), json!({"enabled":true}))
        .await;
    let mut stream = h
        .http
        .get(format!("{}{base}/events", h.url))
        .send()
        .await
        .unwrap();
    assert_eq!(stream.status(), StatusCode::OK);
    stream.chunk().await.unwrap().unwrap();
    h.put(
        &owner,
        &format!("{base}/public"),
        json!({"require_email":true}),
    )
    .await;
    let text = tokio::time::timeout(std::time::Duration::from_secs(3), stream.text())
        .await
        .unwrap()
        .unwrap();
    assert!(text.contains("event: access"), "{text}");
    assert!(text.contains("email_required"), "{text}");
}

const PAGES: &str = "http://127.0.0.1:8731";

#[tokio::test]
async fn a_pass_opens_one_live_stream_for_who_asked_and_only_from_our_pages() {
    let h = Harness::start().await;
    let owner = h.carbon("c:owner", "Owner");
    let stranger = h.carbon("c:stranger", "Stranger");
    let (_, sheet) = h
        .post(&owner, "/v1/sheets", json!({"title":"Passes"}))
        .await;
    let base = format!("/v1/sheets/{}", sheet["id"].as_str().unwrap());
    let ask = async |who: &support::TestAccount| {
        let (status, body) = h.post(who, &format!("{base}/events/pass"), json!({})).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        body["pass"].as_str().unwrap().to_owned()
    };
    let open = |route: &str, pass: &str, origin: Option<&str>| {
        let mut r = h.http.get(format!("{}{route}?pass={pass}", h.url));
        if let Some(o) = origin {
            r = r.header("origin", o);
        }
        r.send()
    };
    let events = format!("{base}/events");
    assert_eq!(
        h.post(&stranger, &format!("{base}/events/pass"), json!({}))
            .await
            .0,
        StatusCode::NOT_FOUND
    );
    let anonymous = h
        .http
        .post(format!("{}{base}/events/pass", h.url))
        .send()
        .await
        .unwrap();
    assert_eq!(anonymous.status(), StatusCode::UNAUTHORIZED);

    let pass = ask(&owner).await;
    assert_eq!(
        open(&events, &pass, None).await.unwrap().status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        open(&events, &pass, Some("https://evil.example"))
            .await
            .unwrap()
            .status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        open(&base, &pass, Some(PAGES)).await.unwrap().status(),
        StatusCode::UNAUTHORIZED,
        "a stream's pass reads nothing else"
    );
    let mut live = open(&events, &pass, Some(PAGES)).await.unwrap();
    assert_eq!(live.status(), StatusCode::OK);
    assert!(
        String::from_utf8_lossy(&live.chunk().await.unwrap().unwrap()).contains("event: presence")
    );
    let again = open(&events, &pass, Some(PAGES)).await.unwrap();
    assert_eq!(again.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(
        again.json::<Value>().await.unwrap()["error"]["code"],
        "pass_ended"
    );

    // A visitor who gave an email passes that on; the page itself never sees the receipt.
    h.put(
        &owner,
        &format!("{base}/public"),
        json!({"enabled":true,"require_email":true}),
    )
    .await;
    assert_eq!(
        h.http
            .post(format!("{}{base}/events/pass", h.url))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::FORBIDDEN
    );
    let visit: Value = h
        .http
        .post(format!("{}{base}/visits", h.url))
        .json(&json!({"email":"guest@example.com"}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let visitor: Value = h
        .http
        .post(format!("{}{base}/events/pass", h.url))
        .header("x-calc-view-grants", visit["view_grant"].as_str().unwrap())
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(
        open(&events, visitor["pass"].as_str().unwrap(), Some(PAGES))
            .await
            .unwrap()
            .status(),
        StatusCode::OK
    );

    let last = ask(&owner).await;
    h.accounts.heard_by(1).await;
    h.accounts.sign_out(owner.uuid);
    // Calc hears of it, normally within a second.
    for _ in 0..100 {
        if h.get(&owner, "/v1/me").await.0 == StatusCode::UNAUTHORIZED {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    assert_eq!(
        open(&events, &last, Some(PAGES)).await.unwrap().status(),
        StatusCode::UNAUTHORIZED,
        "signing out ends its passes"
    );
}
