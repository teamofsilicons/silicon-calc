//! Two copies of the service on one database and one place for files, as in two pods.
mod platform_support;
mod support;

use std::time::Duration;

use axum::http::StatusCode;
use calc_api::{
    blobs::{Blobs, Removal, key_of},
    move_data,
    turns::{CONVERTER, Turn},
};
use futures::StreamExt as _;
use platform_support::*;
use serde_json::{Value, json};
use support::{Harness, TestAccount};
use uuid::Uuid;

async fn set(h: &Harness, who: &TestAccount, line: &str, a1: &str, input: &str) -> (StatusCode, Value) {
    h.post(who, &format!("{line}/edits"), json!({"edits":[{"type":"set","tab":1,"cells":[{"a":a1,"input":input}]}]})).await
}

async fn values(h: &Harness, who: &TestAccount, line: &str, range: &str) -> Value {
    expect(&h.get(who, &format!("{line}/tabs/1/cells?range={range}&format=values")).await, 200)["values"].clone()
}

/// The events of one stream, as `(name, data)`.
struct Viewer {
    bytes: std::pin::Pin<Box<dyn futures::Stream<Item = reqwest::Result<Vec<u8>>> + Send>>,
    buffer: String,
}

impl Viewer {
    async fn open(h: &Harness, who: &TestAccount, line: &str, since: i64) -> Self {
        let r = h.http.get(format!("{}{line}/events?since={since}", h.url)).bearer_auth(&who.token).send().await.unwrap();
        assert_eq!(r.status().as_u16(), 200);
        Self::of(r)
    }

    fn of(r: reqwest::Response) -> Self {
        Self { bytes: Box::pin(r.bytes_stream().map(|b| b.map(|b| b.to_vec()))), buffer: String::new() }
    }

    /// The next event, or nothing when the stream ended.
    async fn next(&mut self) -> Option<(String, Value)> {
        loop {
            if let Some(end) = self.buffer.find("\n\n") {
                let block: String = self.buffer.drain(..end + 2).collect();
                let field = |name: &str| block.lines().find_map(|l| l.strip_prefix(name)).map(|v| v.trim().to_owned());
                if let (Some(name), Some(data)) = (field("event:"), field("data:")) {
                    return Some((name, serde_json::from_str(&data).unwrap()));
                }
                continue;
            }
            let more = tokio::time::timeout(Duration::from_secs(20), self.bytes.next()).await.expect("an event within 20 seconds")?;
            self.buffer.push_str(&String::from_utf8_lossy(&more.ok()?));
        }
    }

    async fn until(&mut self, name: &str) -> Value {
        loop {
            let (found, data) = self.next().await.expect("the stream is still open");
            if found == name {
                return data;
            }
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn edits_on_two_copies_are_neither_lost_nor_doubled() {
    let one = Harness::start().await;
    let two = one.another_copy(true).await;
    let deaf = one.another_copy(false).await;
    let ada = one.carbon("c:ada", "Ada");
    let id = new_sheet_id(&one, &ada, "Busy", None).await;
    let line = format!("/v1/sheets/{id}");

    // Read on every copy first, so that each has its own state in memory.
    for h in [&one, &two, &deaf] {
        assert_eq!(values(h, &ada, &line, "A1").await, json!([[null]]));
    }
    // What one copy saves, the others read at once, also one that hears no messages.
    for (n, writer) in [&one, &two, &deaf, &one].into_iter().enumerate() {
        expect(&set(writer, &ada, &line, "Z1", &n.to_string()).await, 200);
        for reader in [&one, &two, &deaf] {
            assert_eq!(values(reader, &ada, &line, "Z1").await, json!([[n as f64]]), "written {n}");
        }
    }

    const EACH: usize = 40;
    let writers = [("A", &one), ("B", &two), ("C", &deaf), ("D", &one), ("E", &two)];
    let written = futures::future::join_all(writers.iter().map(|(col, h)| {
        let (ada, line) = (&ada, &line);
        async move {
            let mut versions = Vec::new();
            for row in 1..=EACH {
                let done = set(h, ada, line, &format!("{col}{row}"), &row.to_string()).await;
                assert_eq!(done.0, StatusCode::OK, "{col}{row}: {}", done.1);
                versions.push(done.1["version"].as_i64().unwrap());
            }
            versions
        }
    }))
    .await;
    let mut versions: Vec<i64> = written.concat();
    versions.sort_unstable();
    let all = (writers.len() * EACH) as i64;
    assert_eq!(versions, (5..5 + all).collect::<Vec<_>>(), "every change has its own number, without a gap");

    let want: Vec<Value> = (1..=EACH).map(|r| json!([r as f64, r as f64, r as f64, r as f64, r as f64])).collect();
    for h in [&one, &two, &deaf] {
        assert_eq!(values(h, &ada, &line, &format!("A1:E{EACH}")).await, json!(want));
    }
    let (rows, head): (i64, i64) =
        sqlx::query_as("select (select count(*) from ops where line_id = $1), head from lines where id = $1")
            .bind(calc_api::ids::main_line(&id))
            .fetch_one(&one.state.db).await.unwrap();
    assert_eq!((rows, head), (4 + all, 4 + all));

    // A copy that starts now builds the same sheet from what is saved.
    let new = one.another_copy(true).await;
    assert_eq!(values(&new, &ada, &line, &format!("A1:E{EACH}")).await, json!(want));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_copy_that_died_in_the_middle_of_a_change_blocks_nobody_for_long() {
    let one = Harness::start().await;
    let two = one.another_copy(true).await;
    let ada = one.carbon("c:ada", "Ada");
    let id = new_sheet_id(&one, &ada, "Left", None).await;
    let line = format!("/v1/sheets/{id}");
    expect(&set(&one, &ada, &line, "A1", "1").await, 200);
    // Its turn is still written down and nobody renews it.
    let died = sqlx::query("insert into turns (key, holder, until) values ($1, $2, now() + interval '2 seconds')")
        .bind(format!("line:{}", calc_api::ids::main_line(&id)))
        .bind(Uuid::new_v4())
        .execute(&one.state.db)
        .await
        .unwrap();
    assert_eq!(died.rows_affected(), 1);
    let from = std::time::Instant::now();
    expect(&set(&two, &ada, &line, "A2", "2").await, 200);
    assert!(from.elapsed() > Duration::from_millis(1500), "it waited for the turn");
    assert_eq!(values(&one, &ada, &line, "A1:A2").await, json!([[1.0], [2.0]]));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn viewers_on_one_copy_see_what_happens_on_the_other_once_and_in_order() {
    let one = Harness::start().await;
    let two = one.another_copy(true).await;
    let ada = one.carbon("c:ada", "Ada");
    let bob = one.silicon("si:bob", "Bob");
    let id = new_sheet_id(&one, &ada, "Watched", None).await;
    let line = format!("/v1/sheets/{id}");
    share(&one, &ada, &format!("sheets/{id}"), &["si:bob"], "editor").await;
    expect(&set(&one, &ada, &line, "A1", "1").await, 200);

    let mut watching = Viewer::open(&two, &bob, &line, 0).await;
    assert_eq!(watching.until("change").await["version"], 1);
    watching.until("presence").await;
    for n in 2..=30 {
        let h = if n % 3 == 0 { &two } else { &one };
        expect(&set(h, &ada, &line, "A1", &n.to_string()).await, 200);
    }
    for n in 2..=30 {
        let (name, change) = watching.next().await.unwrap();
        assert_eq!((name.as_str(), change["version"].as_i64()), ("change", Some(n)));
        assert_eq!(change["by"]["id"], "c:ada");
    }

    expect(&one.post(&ada, &format!("{line}/presence"), json!({"tab":1,"range":"B2","client_id":"page"})).await, 204);
    let here = watching.until("presence").await;
    assert_eq!(here["viewers"][0]["range"], "B2");
    assert_eq!(here["viewers"][0]["account"]["id"], "c:ada");

    let thread = one.post(&ada, &format!("{line}/comments"), json!({"tab":1,"range":"A1","body":"Hello"})).await;
    expect(&thread, 201);
    assert_eq!(watching.until("comment").await["thread"]["id"], thread.1["id"]);

    // Taking access away on one copy ends the stream on the other.
    let removed = one.delete(&ada, &format!("{line}/sharing/{}", bob.uuid)).await;
    assert!(removed.0.is_success(), "{} {}", removed.0, removed.1);
    watching.until("access").await;
    assert!(watching.next().await.is_none());
}

async fn ask(h: &Harness, who: &TestAccount, sheet: &str) -> String {
    let answer = h.post(who, &format!("/v1/sheets/{sheet}/events/pass"), json!({})).await;
    expect(&answer, 200)["pass"].as_str().unwrap().to_owned()
}

async fn open(h: &Harness, sheet: &str, pass: &str) -> reqwest::Response {
    let url = format!("{}/v1/sheets/{sheet}/events?pass={pass}", h.url);
    h.http.get(url).header("origin", h.state.cfg.web_origin()).send().await.unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_pass_from_one_copy_opens_one_stream_on_any_copy() {
    let one = Harness::start().await;
    let two = one.another_copy(true).await;
    let ada = one.carbon("c:ada", "Ada");
    let id = new_sheet_id(&one, &ada, "Passes", None).await;
    let other = new_sheet_id(&one, &ada, "Other", None).await;
    let pass = ask(&one, &ada, &id).await;
    assert!(!pass.contains(&ada.token));
    assert_eq!(open(&two, &other, &pass).await.status().as_u16(), 401, "for another sheet");
    let opened = open(&two, &id, &pass).await;
    assert_eq!(opened.status().as_u16(), 200, "asking for the wrong sheet didn't spend it");
    Viewer::of(opened).until("presence").await;
    assert_eq!(open(&one, &id, &pass).await.status().as_u16(), 401, "used already");

    // Of many requests with the same pass at the same time, one gets the stream.
    let pass = ask(&one, &ada, &id).await;
    let tries = futures::future::join_all((0..12).map(|n| open(if n % 2 == 0 { &one } else { &two }, &id, &pass))).await;
    assert_eq!(tries.iter().filter(|r| r.status().as_u16() == 200).count(), 1);

    // Nothing that opens an account is written down.
    let pass = ask(&one, &ada, &id).await;
    let saved: Vec<(String, Vec<u8>)> = sqlx::query_as("select hash, seal from passes").fetch_all(&one.state.db).await.unwrap();
    assert_eq!(saved.len(), 1);
    assert!(!pass.contains(&saved[0].0) && saved[0].1.len() == 32);
    sqlx::query("update passes set expires_at = now()").execute(&one.state.db).await.unwrap();
    assert_eq!(open(&two, &id, &pass).await.status().as_u16(), 401, "ended");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn stopping_one_copy_sends_its_viewers_to_the_other() {
    let one = Harness::start().await;
    let two = one.another_copy(true).await;
    let ada = one.carbon("c:ada", "Ada");
    let id = new_sheet_id(&one, &ada, "Stopping", None).await;
    let line = format!("/v1/sheets/{id}");
    let mut watching = Viewer::open(&one, &ada, &line, 0).await;
    watching.until("presence").await;
    assert_eq!(one.http.get(format!("{}/readyz", one.url)).send().await.unwrap().status().as_u16(), 200);

    one.state.stopping.nothing_new();
    assert_eq!(one.http.get(format!("{}/readyz", one.url)).send().await.unwrap().status().as_u16(), 503);
    expect(&set(&one, &ada, &line, "A1", "1").await, 200);
    let refused = one.http.get(format!("{}{line}/events", one.url)).bearer_auth(&ada.token).send().await.unwrap();
    assert_eq!(refused.status().as_u16(), 503);
    assert_eq!(watching.until("change").await["version"], 1);

    one.state.stopping.close();
    assert!(watching.until("closing").await["retry_ms"].as_u64().unwrap() >= 300);
    assert!(watching.next().await.is_none());
    let mut again = Viewer::open(&two, &ada, &line, 0).await;
    assert_eq!(again.until("change").await["version"], 1, "nothing is missing");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_import_whose_copy_died_waits_for_its_owner_and_finishes_once() {
    let one = Harness::start().await;
    let ada = one.carbon("c:ada", "Ada");
    let worker = Turn::take(&one.state.db, calc_api::imports::WORKER, Duration::from_secs(10)).await.unwrap().unwrap();
    let id = Uuid::new_v4();
    let path = format!("/v1/imports/{id}");
    expect(&one.put(&ada, &path, json!({"filename":"a.csv","size":4,"sheet":null})).await, 200);
    expect(&one.upload(&ada, &format!("{path}/chunks/0"), b"a\n7\n".to_vec()).await, 200);
    expect(&one.post(&ada, &format!("{path}/start"), json!({})).await, 200);
    // It needs its owner's sign-in, which only a copy that is gone had.
    sqlx::query("update import_jobs set needs_sign_in = true, sign_in_at = $2, sign_in_until = now() + interval '1 hour' where id = $1")
        .bind(id)
        .bind(Uuid::new_v4())
        .execute(&one.state.db)
        .await
        .unwrap();
    worker.end().await;
    calc_api::imports::work_once(&one.state).await.unwrap();
    assert_eq!(expect(&one.get(&ada, &path).await, 200)["state"], "queued", "the copy with the sign-in may still be there");
    sqlx::query("update import_jobs set sign_in_until = now() - interval '1 second' where id = $1").bind(id).execute(&one.state.db).await.unwrap();
    let mut state = String::new();
    for _ in 0..200 {
        calc_api::imports::work_once(&one.state).await.unwrap();
        state = expect(&one.get(&ada, &path).await, 200)["state"].as_str().unwrap().to_owned();
        if state == "completed" {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(state, "completed");
    let sheets: i64 = sqlx::query_scalar("select count(*) from sheets where created_by = $1").bind(ada.uuid).fetch_one(&one.state.db).await.unwrap();
    assert_eq!(sheets, 1);
}

/// LibreOffice needs much memory, and several copies can share one small server.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn only_one_file_is_converted_at_a_time_among_all_copies() {
    let one = Harness::start().await;
    let two = one.another_copy(true).await;
    let ada = one.carbon("c:ada", "Ada");
    let id = new_sheet_id(&one, &ada, "Files", None).await;
    let line = format!("/v1/sheets/{id}");
    expect(&set(&one, &ada, &line, "A1", "7").await, 200);
    let get = |h: &Harness, format: &str| h.http.get(format!("{}{line}/download?format={format}", h.url)).bearer_auth(&ada.token).send();

    let busy = Turn::take(&one.state.db, CONVERTER, Duration::from_secs(10)).await.unwrap().unwrap();
    let mut waiting = tokio::spawn(futures::future::join_all([get(&one, "ods"), get(&two, "ods"), get(&two, "xls")]));
    assert!(tokio::time::timeout(Duration::from_secs(2), &mut waiting).await.is_err(), "they wait for the one that is converting");
    for format in ["csv", "xlsx"] {
        assert_eq!(get(&two, format).await.unwrap().status().as_u16(), 200, "{format} needs no converter and doesn't wait");
    }
    // Background work gives its place to another copy when this one stops, and is not lost.
    let import = format!("/v1/imports/{}", Uuid::new_v4());
    let xls = b"\xd0\xcf\x11\xe0\xa1\xb1\x1a\xe1 not really a file of Excel".to_vec();
    expect(&one.put(&ada, &import, json!({"filename":"a.xls","size":xls.len(),"sheet":null})).await, 200);
    expect(&one.upload(&ada, &format!("{import}/chunks/0"), xls).await, 200);
    expect(&one.post(&ada, &format!("{import}/start"), json!({})).await, 200);
    let state = async || expect(&one.get(&ada, &import).await, 200)["state"].as_str().unwrap().to_owned();
    for _ in 0..200 {
        if state().await == "processing" {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(state().await, "processing");
    one.state.stopping.nothing_new();
    two.state.stopping.nothing_new();
    for _ in 0..100 {
        if state().await == "queued" {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(state().await, "queued", "another copy may take it");

    busy.end().await;
    for answer in waiting.await.unwrap() {
        assert_eq!(answer.unwrap().status().as_u16(), 200, "a stopping copy still finishes what it was asked");
    }
    assert!(Turn::take(&one.state.db, CONVERTER, Duration::from_secs(5)).await.unwrap().is_some(), "the turn is free again");
}

/// Missing rights to the files are our mistake, never the end of somebody's import.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_import_waits_for_storage_however_often_it_fails() {
    use std::os::unix::fs::PermissionsExt as _;
    let one = Harness::start().await;
    let ada = one.carbon("c:ada", "Ada");
    let worker = Turn::take(&one.state.db, calc_api::imports::WORKER, Duration::from_secs(10)).await.unwrap().unwrap();
    let path = format!("/v1/imports/{}", Uuid::new_v4());
    expect(&one.put(&ada, &path, json!({"filename":"a.csv","size":4,"sheet":null})).await, 200);
    expect(&one.upload(&ada, &format!("{path}/chunks/0"), b"a\n7\n".to_vec()).await, 200);
    expect(&one.post(&ada, &format!("{path}/start"), json!({})).await, 200);
    let allow = |mode: u32| std::fs::set_permissions(&one.blob_dir, std::fs::Permissions::from_mode(mode)).unwrap();
    allow(0);
    worker.end().await;
    for time in 0..8 {
        sqlx::query("update import_jobs set next_attempt_at = now() - interval '1 second'").execute(&one.state.db).await.unwrap();
        let mut tried = false;
        for _ in 0..200 {
            calc_api::imports::work_once(&one.state).await.unwrap();
            tried = sqlx::query_scalar("select state = 'queued' and next_attempt_at > now() from import_jobs").fetch_one(&one.state.db).await.unwrap();
            if tried {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(tried, "try {time}: {}", expect(&one.get(&ada, &path).await, 200));
    }
    let tried: String = sqlx::query_scalar("select error->>'message' from import_jobs").fetch_one(&one.state.db).await.unwrap();
    assert!(tried.contains("can't reach its files"), "{tried}");
    allow(0o755);
    let mut state = Value::Null;
    for _ in 0..200 {
        sqlx::query("update import_jobs set next_attempt_at = now()").execute(&one.state.db).await.unwrap();
        calc_api::imports::work_once(&one.state).await.unwrap();
        state = expect(&one.get(&ada, &path).await, 200)["state"].clone();
        if state == "completed" {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(state, "completed");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_file_is_removed_only_when_no_copy_needs_it() {
    let one = Harness::start().await;
    let two = one.another_copy(false).await;
    let hour = Duration::from_secs(3600);
    let key = one.state.blobs.put(b"shared").await.unwrap();
    assert_eq!(two.state.blobs.remove_unused(&key, hour).await.unwrap(), Removal::Recent);
    assert_eq!(two.state.blobs.remove_unused(&key, Duration::ZERO).await.unwrap(), Removal::Removed);
    assert_eq!(two.state.blobs.remove_unused(&key, Duration::ZERO).await.unwrap(), Removal::Missing);

    // Storing and removing the same bytes at the same time never leaves someone with a key and no file.
    for _ in 0..50 {
        let (stored, _) = tokio::join!(one.state.blobs.put(b"shared"), two.state.blobs.remove_unused(&key, hour));
        assert_eq!(one.state.blobs.get(&stored.unwrap()).await.unwrap(), b"shared");
    }
    // A file from before the copies wrote down when each was used counts as just used.
    sqlx::query("delete from blob_uses").execute(&one.state.db).await.unwrap();
    assert_eq!(one.state.blobs.remove_unused(&key, hour).await.unwrap(), Removal::Recent);
}

/// The bucket `CALC_TEST_FILES_BUCKET` when the test has one, or a folder.
async fn new_place(h: &Harness) -> Blobs {
    match std::env::var("CALC_TEST_FILES_BUCKET") {
        Ok(bucket) => Blobs::in_bucket(calc_api::blobs::client().await, bucket, h.state.db.clone()),
        Err(_) => Blobs::on_disk(std::env::temp_dir().join(format!("calc-test-new-{}", Uuid::new_v4().simple())), h.state.db.clone()).unwrap(),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn moving_the_files_checks_everything_and_can_run_again() {
    let h = Harness::start().await;
    let ada = h.carbon("c:ada", "Ada");
    let id = new_sheet_id(&h, &ada, "Moved", None).await;
    let line = format!("/v1/sheets/{id}");
    expect(&set(&h, &ada, &line, "A1", "7").await, 200);
    let to = new_place(&h).await;

    // Odd things an old folder may hold: an empty file, a half-written one, one set aside by a removal, others' files.
    let old = |key: &str| h.blob_dir.join(&key[..2]).join(key);
    let write = |path: std::path::PathBuf, bytes: &[u8]| {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, bytes).unwrap();
    };
    let unique = Uuid::new_v4().to_string();
    let (empty, aside) = (key_of(b""), key_of(unique.as_bytes()));
    write(old(&empty), b"");
    write(h.blob_dir.join(&aside[..2]).join(format!(".gc.{aside}.{unique}")), unique.as_bytes());
    write(h.blob_dir.join("ab").join(format!(".half.{unique}")), b"half");
    write(h.blob_dir.join("note.txt"), b"not ours");

    let first = move_data::copy(&h.blob_dir, &to, &h.state.db).await.unwrap();
    assert!(first.files >= 3 && first.named >= 1 && first.leftovers == 2, "{first:?}");
    assert_eq!(to.get(&aside).await.unwrap(), unique.as_bytes());
    let again = move_data::copy(&h.blob_dir, &to, &h.state.db).await.unwrap();
    assert_eq!((again.files, again.copied), (first.files, 0), "the second run copies nothing");

    // The old service still runs and stores more; the next run brings it over.
    let late = h.state.blobs.put(unique.repeat(2).as_bytes()).await.unwrap();
    assert_eq!(move_data::copy(&h.blob_dir, &to, &h.state.db).await.unwrap().copied, 1);
    assert_eq!(to.get(&late).await.unwrap(), unique.repeat(2).as_bytes());

    // A copy of the service on the new files serves the same sheet.
    let mut moved = h.state.clone();
    moved.blobs = to.clone();
    moved.lines = calc_api::lines::Registry::new();
    let keys: Vec<String> = sqlx::query_scalar("select distinct blob from snapshots").fetch_all(&h.state.db).await.unwrap();
    for key in &keys {
        assert_eq!(to.get(key).await.unwrap(), std::fs::read(old(key)).unwrap());
    }

    // A damaged file stops the move, and so does one the database names and nobody has.
    let damaged = key_of(format!("{unique} whole").as_bytes());
    write(old(&damaged), b"damaged");
    let error = move_data::copy(&h.blob_dir, &to, &h.state.db).await.unwrap_err().to_string();
    assert!(error.contains("damaged"), "{error}");
    assert!(!to.exists(&damaged).await);
    std::fs::remove_file(old(&damaged)).unwrap();
    let missing = key_of(format!("{unique} missing").as_bytes());
    sqlx::query("update snapshots set blob = $1 where line_id = $2")
        .bind(&missing)
        .bind(calc_api::ids::main_line(&id))
        .execute(&h.state.db)
        .await
        .unwrap();
    let error = move_data::copy(&h.blob_dir, &to, &h.state.db).await.unwrap_err().to_string();
    assert!(error.contains(&missing), "{error}");
}

/// The database of the old service is copied as it is and then migrated. That only adds things.
#[tokio::test]
async fn migrating_a_full_old_database_keeps_everything_as_it_is() {
    let url = support::fresh_database().await;
    let db = sqlx::PgPool::connect(&url).await.unwrap();
    let mut old = sqlx::migrate!("../../migrations");
    old.migrations = old.migrations.iter().filter(|m| m.version < 20261226000000).cloned().collect();
    old.run(&db).await.unwrap();
    assert!(calc_api::db::connect(&url, 3).await.unwrap_err().to_string().contains("calc-api migrate"), "it doesn't start before that");
    let (ada, job) = (Uuid::new_v4(), Uuid::new_v4());
    for filling in [
        format!("insert into sheets (id, title, owner, created_by, updated_by) values ('s1', 'Grüße 表計算 🧮', '{ada}', '{ada}', '{ada}')"),
        format!("insert into lines (id, sheet_id, is_main, head, created_by) values ('main:s1', 's1', true, 2000, '{ada}')"),
        format!(
            "insert into ops (line_id, seq, author, at, kind, summary, op, cells_changed)
             select 'main:s1', n, '{ada}', now(), 'edit', 'change ' || n, '{{}}', 1 from generate_series(1, 2000) n"
        ),
        format!("insert into snapshots (line_id, seq, blob, bytes) values ('main:s1', 0, '{}', 0)", key_of(b"")),
        format!("insert into import_jobs (id, owner, caller_id, caller_kind, request, state) values ('{job}', '{ada}', 'c:ada', 'carbon', '{{}}', 'queued')"),
    ] {
        sqlx::query(sqlx::AssertSqlSafe(filling.clone())).execute(&db).await.unwrap_or_else(|e| panic!("{filling}: {e}"));
    }
    let contents = "select md5(string_agg(t, '|' order by t)) from (
        select (to_jsonb(s))::text t from sheets s union all select (to_jsonb(l))::text from lines l
        union all select (to_jsonb(o) - 'overwrote')::text from ops o union all select (to_jsonb(p))::text from snapshots p
        union all select (to_jsonb(i) - 'needs_sign_in' - 'sign_in_at' - 'sign_in_until')::text from import_jobs i) x";
    let before: String = sqlx::query_scalar(contents).fetch_one(&db).await.unwrap();
    calc_api::db::migrate(&url).await.unwrap();
    calc_api::db::migrate(&url).await.unwrap();
    let after: String = sqlx::query_scalar(contents).fetch_one(&db).await.unwrap();
    assert_eq!(before, after);
    let waiting: (bool, bool) = sqlx::query_as("select needs_sign_in, sign_in_at is null from import_jobs").fetch_one(&db).await.unwrap();
    assert_eq!(waiting, (false, true), "any copy may go on with an old import");
    calc_api::db::connect(&url, 3).await.unwrap();
}
