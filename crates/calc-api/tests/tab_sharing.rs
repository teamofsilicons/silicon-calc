mod platform_support;
mod support;
use futures::StreamExt;
use platform_support::*;
use serde_json::{Value, json};
use support::{Harness, TestAccount};

async fn setup(h: &Harness, owner: &TestAccount) -> (String, String) {
    let id = new_sheet_id(h, owner, "Shared report", None).await;
    let base = format!("/v1/sheets/{id}");
    expect(&h.post(owner,&format!("{base}/edits"),json!({"edits":[
        {"type":"rename_tab","tab":1,"name":"Summary"},
        {"type":"add_tab","name":"Private Payroll"},
        {"type":"add_tab","name":"Forecast"},
        {"type":"set","tab":2,"at":"A1","rows":[["40","SecretStaffToken"],["2"]]},
        {"type":"set","tab":1,"at":"A1","rows":[["='Private Payroll'!A1+2","=SUM('Private Payroll'!A1:A2)","=A1+B1","=Forecast!A1"]]},
        {"type":"set","tab":3,"at":"A1","rows":[["7"]]}
    ]})).await,200);
    (id, base)
}
async fn grant(h: &Harness, owner: &TestAccount, base: &str, recipient: &TestAccount, ids: Value) {
    expect(
        &h.post(
            owner,
            &format!("{base}/sharing"),
            json!({"invite":recipient.id,"role":"editor","notify":false,"tab_ids":ids}),
        )
        .await,
        200,
    );
}
fn no_secret(v: &Value) {
    let s = v.to_string();
    assert!(!s.contains("Private Payroll"), "{s}");
    assert!(!s.contains("SecretStaffToken"), "{s}");
}

#[tokio::test]
async fn carbon_and_silicon_access_is_enforced_everywhere_and_exports_are_values() {
    let h = Harness::start().await;
    let owner = h.carbon("c:owner", "Owner");
    let carbon = h.carbon("c:reader", "Reader");
    let silicon = h.silicon("si:reader", "Reader");
    let (id, base) = setup(&h, &owner).await;
    for who in [&carbon, &silicon] {
        grant(&h, &owner, &base, who, json!([1, 3])).await;
        let sheet = h.get(who, &base).await;
        let sheet = expect(&sheet, 200);
        no_secret(sheet);
        assert_eq!(sheet["tabs"].as_array().unwrap().len(), 2);
        assert_eq!(sheet["tabs"][1]["index"], 1);
        let tabs = h.get(who, &format!("{base}/tabs")).await;
        no_secret(expect(&tabs, 200));
        let cells = h
            .get(who, &format!("{base}/tabs/1/cells?range=A1:D1"))
            .await;
        let cells = expect(&cells, 200);
        no_secret(cells);
        let values = h
            .get(
                who,
                &format!("{base}/tabs/1/cells?range=A1:D1&format=values"),
            )
            .await;
        assert_eq!(expect(&values, 200)["values"], json!([[42., 42., 84., 7.]]));
        for tab in ["2", "Private%20Payroll", "999"] {
            expect(&h.get(who, &format!("{base}/tabs/{tab}/cells")).await, 404);
        }
        no_secret(expect(
            &h.get(who, &format!("{base}/tabs/1/cells/A1")).await,
            200,
        ));
        no_secret(expect(
            &h.get(who, &format!("{base}/tabs/1/cells?version=1")).await,
            200,
        ));
        for suffix in ["copies", "versions", "compare?from=0&to=head", "sharing"] {
            expect(&h.get(who, &format!("{base}/{suffix}")).await, 403);
        }
        let search = h.get(who, "/v1/search?q=SecretStaffToken").await;
        assert_eq!(expect(&search, 200)["results"], json!([]));
        let funcs = h.get(who, &format!("{base}/functions")).await;
        no_secret(expect(&funcs, 200));
        for formula in [
            "='Private Payroll'!A1",
            "+'Private Payroll'!A1",
            "='Unknown tab'!A1",
            "=INDIRECT(\"'Private Payroll'!A1\")",
            "=FORMULATEXT(A1)",
            "=SHEETS()",
        ] {
            expect(
                &h.post(
                    who,
                    &format!("{base}/edits"),
                    json!({"edits":[{"type":"set","tab":1,"at":"E1","rows":[[formula]]}]}),
                )
                .await,
                403,
            );
        }
        expect(
            &h.post(
                who,
                &format!("{base}/edits"),
                json!({"edits":[{"type":"set","tab":2,"at":"A1","rows":[["999"]]}]}),
            )
            .await,
            404,
        );
        expect(
            &h.post(
                who,
                &format!("{base}/edits"),
                json!({"edits":[{"type":"set","tab":1,"at":"E1","rows":[["=C1*2"]]}]}),
            )
            .await,
            200,
        );
        let response = h
            .http
            .get(format!("{}{base}/download?format=xlsx", h.url))
            .bearer_auth(&who.token)
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), 200);
        assert!(response.headers().contains_key("x-calc-export-notice"));
        let bytes = response.bytes().await.unwrap();
        let imported = calc_engine::formats::import(
            calc_engine::formats::Format::Xlsx,
            &bytes,
            &Default::default(),
        )
        .unwrap();
        let mut wb = calc_engine::Workbook::empty();
        wb.apply(
            &imported.plan(&wb, None).op,
            &calc_engine::ops::Actor {
                account: "c:test",
                at: 1,
            },
        )
        .unwrap();
        assert_eq!(wb.tabs.len(), 2);
        assert_eq!(wb.tabs[0].value_at(0, 0), calc_engine::Value::Number(42.));
        assert!(wb.formula_text(wb.tabs[0].id, 0, 0).is_none());
        assert!(wb.formula_text(wb.tabs[0].id, 0, 2).is_some());
    }
    // Calculation uses private sources on every later update, without ever changing the owner's formula.
    expect(
        &h.post(
            &owner,
            &format!("{base}/edits"),
            json!({"edits":[{"type":"set","tab":2,"at":"A1","rows":[["50"]]}]}),
        )
        .await,
        200,
    );
    let values = h
        .get(
            &silicon,
            &format!("{base}/tabs/1/cells?range=A1:C1&format=values"),
        )
        .await;
    assert_eq!(expect(&values, 200)["values"], json!([[52., 52., 104.]]));
    h.state.lines.discard(&main_line(&id)).await;
    no_secret(expect(&h.get(&silicon, &base).await, 200));
}

#[tokio::test]
async fn public_links_email_invites_new_tabs_and_scope_changes() {
    let h = Harness::start().await;
    let owner = h.carbon("c:owner", "Owner");
    let recipient = h.carbon("c:recipient", "Recipient");
    let (_, base) = setup(&h, &owner).await;
    expect(
        &h.post(
            &owner,
            &format!("{base}/sharing"),
            json!({"invite":"recipient@example.test","role":"viewer","notify":false,"tab_ids":[1]}),
        )
        .await,
        200,
    );
    assert_eq!(
        expect(&h.get(&recipient, &base).await, 200)["tabs"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    expect(
        &h.put(
            &owner,
            &format!("{base}/public"),
            json!({"enabled":true,"tab_ids":[3]}),
        )
        .await,
        200,
    );
    let anon = h.get_anon(&base).await;
    let anon = expect(&anon, 200);
    assert_eq!(anon["tabs"][0]["name"], "Forecast");
    no_secret(anon);
    expect(&h.get_anon(&format!("{base}/tabs/1/cells")).await, 404);
    // A direct scope remains a ceiling even when a broader link exists.
    expect(
        &h.put(&owner, &format!("{base}/public"), json!({"tab_ids":null}))
            .await,
        200,
    );
    assert_eq!(
        expect(&h.get(&recipient, &base).await, 200)["tabs"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    expect(
        &h.post(
            &owner,
            &format!("{base}/edits"),
            json!({"edits":[{"type":"add_tab","name":"New private tab"}]}),
        )
        .await,
        200,
    );
    assert_eq!(
        expect(&h.get(&recipient, &base).await, 200)["tabs"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    expect(
        &h.patch(
            &owner,
            &format!("{base}/sharing/{}", recipient.uuid),
            json!({"tab_ids":[1,3]}),
        )
        .await,
        200,
    );
    assert_eq!(
        expect(&h.get(&recipient, &base).await, 200)["tabs"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    expect(
        &h.patch(
            &owner,
            &format!("{base}/sharing/{}", recipient.uuid),
            json!({"tab_ids":null}),
        )
        .await,
        200,
    );
    assert_eq!(
        expect(&h.get(&recipient, &base).await, 200)["tabs"]
            .as_array()
            .unwrap()
            .len(),
        4
    );
    for tabs in [json!([]), json!([999])] {
        assert!(
            !h.patch(
                &owner,
                &format!("{base}/sharing/{}", recipient.uuid),
                json!({"tab_ids":tabs})
            )
            .await
            .0
            .is_success()
        );
    }
}

#[tokio::test]
async fn comments_and_live_streams_do_not_disclose_private_tabs_and_revoke_immediately() {
    let h = Harness::start().await;
    let owner = h.carbon("c:owner", "Owner");
    let recipient = h.silicon("si:recipient", "Recipient");
    let (_, base) = setup(&h, &owner).await;
    grant(&h, &owner, &base, &recipient, json!([1])).await;
    let thread = expect(
        &h.post(
            &owner,
            &format!("{base}/comments"),
            json!({"tab":2,"range":"A1","body":"Private Payroll @si:recipient"}),
        )
        .await,
        201,
    )
    .clone();
    let tid = thread["id"].as_str().unwrap();
    expect(
        &h.get(&recipient, &format!("/v1/comments/{tid}")).await,
        404,
    );
    assert_eq!(
        expect(&h.get(&recipient, &format!("{base}/comments")).await, 200)["threads"],
        json!([])
    );
    expect(
        &h.post(
            &recipient,
            &format!("{base}/comments"),
            json!({"tab":2,"range":"A1","body":"No"}),
        )
        .await,
        404,
    );
    expect(
        &h.post(
            &recipient,
            &format!("{base}/comments"),
            json!({"tab":1,"range":"A1","body":"Visible comment"}),
        )
        .await,
        201,
    );
    expect(
        &h.post(
            &owner,
            &format!("{base}/presence"),
            json!({"tab":2,"range":"A1"}),
        )
        .await,
        204,
    );
    let response = h
        .http
        .get(format!("{}{base}/events?since=0", h.url))
        .bearer_auth(&recipient.token)
        .send()
        .await
        .unwrap();
    let mut stream = response.bytes_stream();
    let first = tokio::time::timeout(std::time::Duration::from_secs(5), stream.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let text = String::from_utf8(first.to_vec()).unwrap();
    assert!(!text.contains("Private Payroll"));
    assert!(!text.contains("\"tab\":2"));
    expect(
        &h.patch(
            &owner,
            &format!("{base}/sharing/{}", recipient.uuid),
            json!({"tab_ids":[3]}),
        )
        .await,
        200,
    );
    let mut text = String::new();
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while let Some(chunk) = stream.next().await {
            text.push_str(&String::from_utf8_lossy(&chunk.unwrap()));
            if text.contains("event: access") {
                break;
            }
        }
    })
    .await
    .unwrap();
    assert!(text.contains("event: access"), "{text}");
    expect(
        &h.get(&recipient, &format!("{base}/tabs/1/cells")).await,
        404,
    );
}

#[tokio::test]
async fn every_download_uses_the_same_scope_and_latest_values() {
    let h = Harness::start().await;
    let owner = h.carbon("c:owner", "Owner");
    let reader = h.silicon("si:reader", "Reader");
    let (_, base) = setup(&h, &owner).await;
    grant(&h, &owner, &base, &reader, json!([1])).await;
    expect(
        &h.post(
            &owner,
            &format!("{base}/edits"),
            json!({"edits":[{"type":"set","tab":2,"at":"A1","rows":[["50"]]}]}),
        )
        .await,
        200,
    );
    for format in ["xlsx", "ods", "html", "pdf", "csv", "tsv", "json"] {
        let response = h
            .http
            .get(format!(
                "{}{base}/download?format={format}&formulas=true",
                h.url
            ))
            .bearer_auth(&reader.token)
            .send()
            .await
            .unwrap();
        let status = response.status();
        let bytes = response.bytes().await.unwrap();
        assert_eq!(status, 200, "{format}: {}", String::from_utf8_lossy(&bytes));
        if matches!(format, "xlsx" | "ods") {
            use std::io::Read;
            let mut zip = zip::ZipArchive::new(std::io::Cursor::new(bytes)).unwrap();
            for i in 0..zip.len() {
                let mut file = zip.by_index(i).unwrap();
                let mut text = String::new();
                if file.read_to_string(&mut text).is_ok() {
                    assert!(
                        !text.contains("Private Payroll"),
                        "{format}: {}",
                        file.name()
                    );
                    assert!(!text.contains("SecretStaffToken"));
                    assert!(!text.contains("Forecast"));
                }
            }
        } else if format == "pdf" {
            assert!(bytes.starts_with(b"%PDF-"));
        } else {
            let text = String::from_utf8(bytes.to_vec()).unwrap();
            assert!(!text.contains("Private Payroll"));
            assert!(!text.contains("SecretStaffToken"));
            assert!(!text.contains("Forecast"));
            assert!(text.contains("52"), "{format}: {text}");
        }
    }
}
