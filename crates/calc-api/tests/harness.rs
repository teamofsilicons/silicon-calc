//! The harness itself works: a token from the stand-in Accounts is accepted.

mod support;

#[test]
fn native_peer_database_url_parses() {
    let options: sqlx::postgres::PgConnectOptions =
        "postgresql:///silicon_calc?host=/var/run/postgresql&user=calc".parse().unwrap();
    assert_eq!(options.get_username(), "calc");
    assert_eq!(options.get_database(), Some("silicon_calc"));
    assert_eq!(options.get_socket().unwrap().to_str(), Some("/var/run/postgresql"));
}

#[tokio::test]
async fn health_and_sign_in() {
    let h = support::Harness::start().await;
    let r = h.http.get(format!("{}/healthz", h.url)).send().await.expect("request");
    assert_eq!(r.status().as_u16(), 200);
    let r = h.http.get(format!("{}/readyz", h.url)).send().await.expect("readiness request");
    assert_eq!(r.status().as_u16(), 200);
    let ada = h.carbon("c:ada", "Ada");
    let token = h.state.accounts.verify(&ada.token).await.expect("token verifies");
    assert_eq!(token.uuid, ada.uuid);
    assert_eq!(token.kind, "carbon");
    let looked_up = h.state.accounts.by_public_id("c:ada").await.expect("lookup").expect("found");
    assert_eq!(looked_up.display_name, "Ada");
    h.state.db.close().await;
    let r = h.http.get(format!("{}/readyz", h.url)).send().await.expect("unready request");
    assert_eq!(r.status().as_u16(), 503);
}

#[tokio::test]
async fn sizes_and_errors_are_the_same_everywhere() {
    let h = support::Harness::start().await;
    let ada = h.carbon("c:ada", "Ada");
    let (status, sheet) = h.post(&ada, "/v1/sheets", serde_json::json!({"title":"Sizes"})).await;
    assert!(status.is_success(), "{status} {sheet}");
    let sheet = sheet["id"].as_str().expect("id").to_owned();
    let rows = vec![vec!["x".repeat(60); 500]; 100];
    let (status, answer) =
        h.post(&ada, &format!("/v1/sheets/{sheet}/edits"), serde_json::json!({"edits":[{"type":"values","tab":1,"at":"A1","rows":rows}]})).await;
    assert_eq!(status.as_u16(), 200, "an edit of 3 MB: {answer}");
    let send = |method: reqwest::Method, path: String, body: String| {
        h.http.request(method, format!("{}{path}", h.url)).bearer_auth(&ada.token).header("content-type", "application/json").body(body).send()
    };
    use reqwest::Method;
    for (method, path, body, status, code) in [
        (Method::POST, format!("/v1/sheets/{sheet}/visits"), format!("{{\"email\":\"{}\"}}", "x".repeat(2000)), 413, "too_large"),
        (Method::POST, format!("/v1/sheets/{sheet}/edits"), " ".repeat((16 << 20) + 1), 413, "too_large"),
        (Method::POST, "/v1/formats/preview".into(), "{\"a\": ".into(), 400, "invalid_request"),
        (Method::POST, "/v1/formats/preview".into(), "\"words\"".into(), 422, "invalid_field"),
        (Method::GET, "/v1/imports/not-an-id".into(), String::new(), 400, "invalid_request"),
        (Method::GET, format!("/v1/sheets/{sheet}/viewers?offset=abc"), String::new(), 400, "invalid_request"),
        (Method::GET, "/v1/nothing-here".into(), String::new(), 404, "not_found"),
        (Method::DELETE, "/v1/formats/preview".into(), String::new(), 405, "method_not_allowed"),
    ] {
        let r = send(method.clone(), path.clone(), body).await.expect("request");
        assert_eq!(r.status().as_u16(), status, "{method} {path}");
        let answer: serde_json::Value = r.json().await.expect("Calc's error shape");
        assert_eq!(answer["error"]["code"], code, "{method} {path}: {answer}");
        assert!(answer["error"]["message"].as_str().is_some_and(|m| !m.is_empty()), "{answer}");
    }
}

#[cfg(unix)]
#[tokio::test]
async fn service_drains_on_sigterm() {
    use std::{process::Stdio, time::Duration};
    let h = support::Harness::start().await;
    let port = {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.local_addr().unwrap().port()
    };
    let cfg = &h.state.cfg;
    let mut child = tokio::process::Command::new(env!("CARGO_BIN_EXE_calc-api"))
        .env("CALC_BIND", format!("127.0.0.1:{port}"))
        .env("CALC_DATABASE_URL", &cfg.database_url)
        .env("SILICON_ACCOUNTS_BACKEND_URL", &cfg.accounts_backend_url)
        .env("CALC_APP_SECRET", &cfg.app_secret)
        .env("CALC_STOP_DELAY_SECONDS", "0")
        .env("CALC_BLOB_DIR", cfg.blob_dir.join("signal-probe"))
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn().expect("spawn service");
    let url = format!("http://127.0.0.1:{port}/readyz");
    let mut ready = false;
    for _ in 0..100 {
        if h.http.get(&url).send().await.is_ok_and(|r| r.status().as_u16() == 200) {
            ready = true;
            break;
        }
        assert!(child.try_wait().unwrap().is_none(), "service exited before readiness");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(ready, "service did not become ready");
    let pid = child.id().expect("owned child pid").to_string();
    let sent = tokio::process::Command::new("kill").args(["-TERM", &pid]).status().await.unwrap();
    assert!(sent.success());
    let output = tokio::time::timeout(Duration::from_secs(5), child.wait_with_output()).await
        .expect("service did not drain").unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    assert!(String::from_utf8_lossy(&output.stdout).contains("shutting down: saving open lines"));
}
