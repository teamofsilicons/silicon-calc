//! Accounts is asked about a sign-in once and says when it ends. What a stream may show is checked when it changes.
mod platform_support;
mod support;

use std::time::Duration;

use futures::StreamExt as _;
use platform_support::*;
use serde_json::{Value, json};
use support::{Harness, TestAccount};

/// The names of a stream's events, as they come.
struct Watching(
    futures::stream::BoxStream<'static, reqwest::Result<Vec<u8>>>,
    String,
);

impl Watching {
    async fn start(h: &Harness, who: &TestAccount, sheet: &str) -> Self {
        let r = h
            .http
            .get(format!("{}/v1/sheets/{sheet}/events", h.url))
            .bearer_auth(&who.token)
            .send()
            .await
            .unwrap();
        assert_eq!(r.status().as_u16(), 200);
        let bytes = r.bytes_stream().map(|b| b.map(|b| b.to_vec())).boxed();
        let mut it = Self(bytes, String::new());
        assert!(it.next(5).await.contains("event: presence"));
        it
    }

    /// The next event, or nothing when the stream ended.
    async fn next(&mut self, seconds: u64) -> String {
        let one = async {
            loop {
                if let Some(end) = self.1.find("\n\n") {
                    return self.1.drain(..end + 2).collect();
                }
                match self.0.next().await {
                    Some(Ok(b)) => self.1.push_str(&String::from_utf8_lossy(&b)),
                    _ => return String::new(),
                }
            }
        };
        tokio::time::timeout(Duration::from_secs(seconds), one)
            .await
            .expect("an event in time")
    }

    /// Everything until an `access` event ended it.
    async fn until_refused(&mut self, seconds: u64) -> (String, String) {
        let mut seen = String::new();
        loop {
            let event = self.next(seconds).await;
            if event.contains("event: access") {
                assert_eq!(self.next(5).await, "", "the stream is over");
                return (seen, event);
            }
            assert!(!event.is_empty(), "ended without a reason: {seen}");
            seen.push_str(&event);
        }
    }
}

fn set(text: &str) -> Value {
    json!({"edits":[{"type":"set","tab":1,"cells":[{"a":"A1","input":text}]}]})
}

#[tokio::test]
async fn accounts_is_asked_once_and_its_word_ends_streams() {
    let h = Harness::start().await;
    let (ada, bob) = (h.carbon("c:ada", "Ada"), h.carbon("c:bob", "Bob"));
    let sheet = new_sheet_id(&h, &ada, "Plan", None).await;
    expect(&h.get(&bob, "/v1/me").await, 200);
    share(&h, &ada, &format!("sheets/{sheet}"), &[&bob.id], "viewer").await;
    h.accounts.heard_by(1).await;
    // Answers from before the feed began count for three minutes, so this holds either way.
    let mut stream = Watching::start(&h, &bob, &sheet).await;
    let asked = h.accounts.questions();
    let edits = format!("/v1/sheets/{sheet}/edits");
    for n in 0..5 {
        expect(&h.post(&ada, &edits, set(&n.to_string())).await, 200);
        assert!(stream.next(5).await.contains("event: change"));
    }
    assert_eq!(h.accounts.questions(), asked, "five edits, one viewer");

    // Accounts is away: who is known goes on, nobody new comes in, and nothing irrevocable happens.
    h.accounts.set_away(true);
    let eve = h.carbon("c:eve", "Eve");
    expect(&h.post(&ada, &edits, set("still")).await, 200);
    assert_eq!(h.get(&eve, "/v1/me").await.0.as_u16(), 503);
    expect(&h.delete(&ada, &format!("/v1/sheets/{sheet}")).await, 204);
    let forever = format!("/v1/sheets/{sheet}/forever?confirm=Plan");
    assert_eq!(h.delete(&ada, &forever).await.0.as_u16(), 503);
    h.accounts.set_away(false);
    expect(
        &h.post(&ada, &format!("/v1/sheets/{sheet}/restore"), json!({}))
            .await,
        200,
    );
}

#[tokio::test]
async fn a_sign_out_ends_an_open_stream() {
    let h = Harness::start().await;
    let ada = h.carbon("c:ada", "Ada");
    let sheet = new_sheet_id(&h, &ada, "Plan", None).await;
    let mut stream = Watching::start(&h, &ada, &sheet).await;
    h.accounts.heard_by(1).await;
    h.accounts.sign_out(ada.uuid);
    // At the next ping, which comes every 20 seconds.
    let (_, end) = stream.until_refused(25).await;
    assert!(end.contains("signed_out"), "{end}");
}

#[tokio::test]
async fn losing_access_ends_a_stream_before_the_next_change() {
    let h = Harness::start().await;
    let (ada, bob) = (h.carbon("c:ada", "Ada"), h.carbon("c:bob", "Bob"));
    expect(&h.get(&bob, "/v1/me").await, 200);
    let made = h.post(&ada, "/v1/folders", json!({"name":"Team"})).await;
    let folder = expect(&made, 201)["id"].as_str().unwrap().to_owned();
    let sheet = new_sheet_id(&h, &ada, "Plan", Some(&folder)).await;
    let member = format!("/v1/folders/{folder}/sharing/{}", bob.uuid);
    let sharing = format!("folders/{folder}");
    let changes: [(&str, String, Value); 4] = [
        ("DELETE", member, Value::Null),
        (
            "PATCH",
            format!("/v1/sheets/{sheet}"),
            json!({"folder_id":null}),
        ),
        ("DELETE", format!("/v1/sheets/{sheet}"), Value::Null),
        ("DELETE", format!("/v1/folders/{folder}"), Value::Null),
    ];
    for (method, path, body) in changes {
        // As it was: in the folder, which Bob may read.
        for restore in [
            format!("/v1/folders/{folder}/restore"),
            format!("/v1/sheets/{sheet}/restore"),
        ] {
            h.post(&ada, &restore, json!({})).await;
        }
        expect(
            &h.patch(
                &ada,
                &format!("/v1/sheets/{sheet}"),
                json!({"folder_id":folder}),
            )
            .await,
            200,
        );
        share(&h, &ada, &sharing, &[&bob.id], "viewer").await;
        let mut stream = Watching::start(&h, &bob, &sheet).await;
        let answer = match method {
            "PATCH" => h.patch(&ada, &path, body).await,
            _ => h.delete(&ada, &path).await,
        };
        assert!(answer.0.is_success(), "{method} {path}: {}", answer.1);
        h.post(&ada, &format!("/v1/sheets/{sheet}/edits"), set("secret"))
            .await;
        let (seen, end) = stream.until_refused(5).await;
        assert!(end.contains("not_found"), "{method} {path}: {end}");
        assert!(!seen.contains("event: change"), "{method} {path}: {seen}");
    }
}
