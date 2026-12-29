//! A conditional format doesn't make every edit reload the tab, and everybody still sees the same colours.
mod platform_support;
mod support;

use std::time::Duration;

use futures::StreamExt as _;
use platform_support::*;
use serde_json::{Value, json};
use support::{Harness, TestAccount};

async fn changes(h: &Harness, who: &TestAccount, sheet: &str, count: usize) -> Vec<Value> {
    let r = h
        .http
        .get(format!("{}/v1/sheets/{sheet}/events?since=0", h.url))
        .bearer_auth(&who.token)
        .send()
        .await
        .unwrap();
    let (mut bytes, mut text) = (r.bytes_stream(), String::new());
    let read = async {
        while text.matches("event: change").count() < count || !text.ends_with("\n\n") {
            text.push_str(&String::from_utf8_lossy(
                &bytes.next().await.unwrap().unwrap(),
            ));
        }
    };
    tokio::time::timeout(Duration::from_secs(5), read)
        .await
        .expect("the changes in time");
    text.split("\n\n")
        .filter(|e| e.contains("event: change"))
        .filter_map(|e| e.lines().find_map(|l| l.strip_prefix("data: ")))
        .map(|d| serde_json::from_str(d).unwrap())
        .collect()
}

#[tokio::test]
async fn a_rule_on_ten_cells_reloads_nothing_elsewhere() {
    let h = Harness::start().await;
    let (ada, bob) = (h.carbon("c:ada", "Ada"), h.carbon("c:bob", "Bob"));
    expect(&h.get(&bob, "/v1/me").await, 200);
    let sheet = new_sheet_id(&h, &ada, "Colours", None).await;
    share(&h, &ada, &format!("sheets/{sheet}"), &[&bob.id], "viewer").await;
    let edits = format!("/v1/sheets/{sheet}/edits");
    let rule = json!({"kind":"condition","condition":"greater","value":"5","second":"","paint":{"fill":"#FF0000"}});
    let set = |a: &str, input: &str| json!({"type":"set","tab":1,"cells":[{"a":a,"input":input}]});
    for edit in [
        json!({"type":"format_rule","tab":1,"range":"A1:A10","rule":rule}),
        set("Z900", "1"),
        set("A2", "9"),
    ] {
        expect(&h.post(&ada, &edits, json!({"edits":[edit]})).await, 200);
    }
    for who in [&ada, &bob] {
        let seen = changes(&h, who, &sheet, 3).await;
        assert_eq!(
            seen[0]["changes"][0]["reload"], true,
            "a new rule: {}",
            seen[0]
        );
        for (n, cell) in [(1, "Z900"), (2, "A2")] {
            assert_eq!(seen[n]["changes"], json!([{"tab":1,"range":cell}]));
        }
        let cells = &seen[2]["cells"];
        assert_eq!(
            (&cells[0]["a"], &cells[0]["cs"]["fill"]),
            (&json!("A2"), &json!("#FF0000")),
            "{}",
            seen[2]
        );
        let path = format!("/v1/sheets/{sheet}/tabs/1/cells?range=A2");
        assert_eq!(h.get(who, &path).await.1["cells"][0]["cs"], cells[0]["cs"]);
    }
}
