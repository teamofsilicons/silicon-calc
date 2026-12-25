mod support;
use axum::http::StatusCode;
use serde_json::json;
use support::Harness;

#[tokio::test]
async fn formats_are_personal_reusable_and_validated() {
    let h = Harness::start().await;
    let owner = h.carbon("c:owner", "Owner");
    let other = h.silicon("si:other", "Other");
    assert_eq!(h.get_anon("/v1/me/formats").await.0, StatusCode::UNAUTHORIZED);
    let code = "[$-en-IN]₹#,##,##0.00";
    let (status, saved) = h.post(&owner, "/v1/me/formats", json!({"name":" Revenue ","code":code})).await;
    assert_eq!(status, StatusCode::CREATED, "{saved}");
    assert_eq!(saved["name"], "Revenue");
    let path = format!("/v1/me/formats/{}", saved["id"].as_str().unwrap());
    assert_eq!(h.get(&owner, "/v1/me/formats").await.1["formats"], json!([saved]));
    assert_eq!(h.get(&other, "/v1/me/formats").await.1["formats"], json!([]));
    assert_eq!(h.post(&owner, "/v1/me/formats", json!({"name":"revenue","code":"0"})).await.0, StatusCode::CONFLICT);
    assert_eq!(h.post(&other, "/v1/me/formats", json!({"name":"Revenue","code":"0"})).await.0, StatusCode::CREATED);
    assert_eq!(h.put(&other, &path, json!({"name":"Changed","code":"0"})).await.0, StatusCode::NOT_FOUND);
    assert_eq!(h.delete(&other, &path).await.0, StatusCode::NO_CONTENT);
    assert_eq!(h.get(&owner, "/v1/me/formats").await.1["formats"], json!([saved]));
    for body in [json!({"name":" ","code":"0"}), json!({"name":"Name","code":""}), json!({"name":"x".repeat(81),"code":"0"}), json!({"name":"Name","code":"₹".repeat(171)}), json!({"name":"Name\nLine","code":"0"}), json!({"name":"Name","code":"0\n0"})] {
        assert_eq!(h.post(&owner, "/v1/me/formats", body).await.0, StatusCode::UNPROCESSABLE_ENTITY);
    }
    let mut sheets = Vec::new();
    for title in ["One", "Two"] {
        let (status, sheet) = h.post(&owner, "/v1/sheets", json!({"title":title})).await;
        assert_eq!(status, StatusCode::CREATED, "{sheet}");
        let base = format!("/v1/sheets/{}", sheet["id"].as_str().unwrap());
        let (status, body) = h.post(&owner, &format!("{base}/edits"), json!({"edits":[{"type":"set","tab":1,"at":"A1","rows":[["1234567.89"]]},{"type":"style","tab":1,"range":"A1","patch":{"num_fmt":code}}]})).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        sheets.push(base);
    }
    let (status, preview) = h.post(&owner, "/v1/formats/preview", json!({"value":{"t":"number","v":1234567.89},"code":code})).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(preview["text"], "₹12,34,567.89");
    let (status, updated) = h.put(&owner, &path, json!({"name":"Revenue rounded","code":"#,##,##0"})).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(updated["id"], saved["id"]);
    assert_eq!(h.delete(&owner, &path).await.0, StatusCode::NO_CONTENT);
    assert_eq!(h.get(&owner, "/v1/me/formats").await.1["formats"], json!([]));
    for base in sheets {
        let (_, cells) = h.get(&owner, &format!("{base}/tabs/1/cells?range=A1")).await;
        assert_eq!(cells["cells"][0]["t"], preview["text"]);
        assert_eq!(cells["cells"][0]["v"], json!({"t":"number","v":1234567.89}));
    }
}
