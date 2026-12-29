//! Large answers are sent as gzip to whoever takes it. Small ones and live streams aren't.
mod platform_support;
mod support;

use std::time::Duration;

use platform_support::*;
use reqwest::header::{ACCEPT_ENCODING, CONTENT_ENCODING};
use serde_json::{Value, json};
use support::Harness;

#[tokio::test]
async fn blocks_are_compressed_and_streams_are_not() {
    let h = Harness::start().await;
    let ada = h.carbon("c:ada", "Ada");
    let sheet = new_sheet_id(&h, &ada, "Large", None).await;
    let rows: Vec<Vec<String>> = (0..128)
        .map(|r| (0..5).map(|c| (r * c).to_string()).collect())
        .collect();
    let edit = json!({"edits":[{"type":"set","tab":1,"at":"A1","rows":rows}]});
    expect(
        &h.post(&ada, &format!("/v1/sheets/{sheet}/edits"), edit)
            .await,
        200,
    );
    let get = async |path: &str, takes: &str| {
        h.http
            .get(format!("{}{path}", h.url))
            .bearer_auth(&ada.token)
            .header(ACCEPT_ENCODING, takes)
            .send()
            .await
            .unwrap()
    };
    let block = format!("/v1/sheets/{sheet}/tabs/1/cells?range=A1:AF128");
    let plain = get(&block, "identity").await;
    assert!(!plain.headers().contains_key(CONTENT_ENCODING));
    let plain = plain.bytes().await.unwrap();
    let packed = get(&block, "gzip").await;
    assert_eq!(packed.headers()[CONTENT_ENCODING], "gzip");
    assert!(
        packed.headers()["vary"]
            .to_str()
            .unwrap()
            .contains("accept-encoding")
    );
    let packed = packed.bytes().await.unwrap();
    println!(
        "a block of 128 rows: {} bytes, {} with gzip",
        plain.len(),
        packed.len()
    );
    assert!(packed.len() * 4 < plain.len());
    let mut opened = Vec::new();
    std::io::copy(&mut flate2::read::GzDecoder::new(&packed[..]), &mut opened).unwrap();
    let read = |b: &[u8]| serde_json::from_slice::<Value>(b).unwrap();
    assert_eq!(read(&opened), read(&plain));

    assert!(
        !get("/v1/me", "gzip")
            .await
            .headers()
            .contains_key(CONTENT_ENCODING)
    );
    let mut stream = get(&format!("/v1/sheets/{sheet}/events"), "gzip").await;
    assert!(!stream.headers().contains_key(CONTENT_ENCODING));
    let first = tokio::time::timeout(Duration::from_secs(3), stream.chunk()).await;
    let first = first.expect("the first event at once").unwrap().unwrap();
    assert!(String::from_utf8_lossy(&first).contains("event: presence"));
}
