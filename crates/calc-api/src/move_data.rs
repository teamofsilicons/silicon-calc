//! `calc-api move-data`: copies the files a single server kept in `CALC_BLOB_DIR` to the bucket `CALC_FILES_BUCKET`.
//!
//! It only reads the folder and the database. It can run again at any time: what is there with the right contents stays.
//! Then it checks, and stops with an error at the first difference: every file of the folder is in the bucket with its size
//! and checksum, and every file the database names is in the bucket, with the size the database has for it.

use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

use anyhow::{Context as _, ensure};
use futures::{StreamExt as _, TryStreamExt as _};

use crate::{
    blobs::{self, Blobs, Stored, is_key, key_of},
    config, db,
};

/// Files copied or checked side by side. Each is held in memory while it is copied.
const AT_ONCE: usize = 8;

/// What one run did.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Report {
    /// Files in the folder, and their bytes.
    pub files: usize,
    pub bytes: u64,
    /// Copied by this run; the others were there already.
    pub copied: usize,
    /// Files the database names.
    pub named: usize,
    /// Files in the folder that hold nothing: half-written leftovers under another name.
    pub leftovers: usize,
}

/// The files of the folder by key. A file being removed when the server died (`.gc.<key>.…`) still counts as that key when
/// the key has no other file: whether somebody needs it is not for this command to say.
fn find(dir: &Path) -> anyhow::Result<(BTreeMap<String, PathBuf>, usize)> {
    let mut found = BTreeMap::new();
    let mut aside = Vec::new();
    let mut leftovers = 0;
    for folder in std::fs::read_dir(dir).with_context(|| format!("reading {}", dir.display()))? {
        let folder = folder?;
        if !folder.file_type()?.is_dir() {
            leftovers += 1;
            continue;
        }
        for file in std::fs::read_dir(folder.path())? {
            let file = file?;
            let name = file.file_name().to_string_lossy().into_owned();
            if is_key(&name) && folder.file_name().to_string_lossy() == name[..2] {
                found.insert(name, file.path());
            } else if let Some(key) = name
                .strip_prefix(".gc.")
                .and_then(|n| n.split('.').next())
                .filter(|k| is_key(k))
            {
                aside.push((key.to_owned(), file.path()));
            } else {
                leftovers += 1;
            }
        }
    }
    for (key, path) in aside {
        found.entry(key).or_insert(path);
    }
    Ok((found, leftovers))
}

fn same(key: &str, bytes: u64, stored: Option<&Stored>) -> Result<bool, String> {
    let Some(stored) = stored else {
        return Err("is not in the bucket".into());
    };
    if stored.bytes != bytes {
        return Err(format!(
            "has {} bytes in the bucket instead of {bytes}",
            stored.bytes
        ));
    }
    match &stored.sha256 {
        Some(sum) if sum != key => Err(format!("has the checksum {sum} in the bucket")),
        Some(_) => Ok(true),
        None => Ok(false),
    }
}

/// Checks one file in the bucket: by the checksum the bucket keeps, or by reading it when it keeps none.
async fn check(to: &Blobs, key: &str, bytes: u64) -> anyhow::Result<()> {
    let stored = to
        .describe(key)
        .await
        .map_err(|e| anyhow::anyhow!("looking for {key} in the bucket: {}", e.message))?;
    match same(key, bytes, stored.as_ref()) {
        Ok(true) => Ok(()),
        Ok(false) => {
            let found = to
                .get(key)
                .await
                .map_err(|e| anyhow::anyhow!("reading {key} from the bucket: {}", e.message))?;
            ensure!(
                key_of(&found) == *key,
                "{key} has other contents in the bucket"
            );
            Ok(())
        }
        Err(why) => anyhow::bail!("{key} {why}"),
    }
}

/// Copies and checks. `from` is only read, and so is the database.
pub async fn copy(from: &Path, to: &Blobs, db: &sqlx::PgPool) -> anyhow::Result<Report> {
    let (files, leftovers) = find(from)?;
    let copied: Vec<(u64, bool)> = futures::stream::iter(&files)
        .map(|(key, path)| async move {
            let bytes = tokio::fs::read(path)
                .await
                .with_context(|| format!("reading {}", path.display()))?;
            ensure!(
                key_of(&bytes) == *key,
                "{} is damaged: its contents don't match its name. Nothing was changed",
                path.display()
            );
            let new = to
                .copy_in(key, &bytes)
                .await
                .map_err(|e| anyhow::anyhow!("copying {key}: {}", e.message))?;
            Ok((bytes.len() as u64, new))
        })
        .buffered(AT_ONCE)
        .try_collect()
        .await?;
    let sizes: Vec<(&String, u64)> = files
        .keys()
        .zip(copied.iter().map(|(bytes, _)| *bytes))
        .collect();
    futures::stream::iter(&sizes)
        .map(|(key, bytes)| async move { check(to, key, *bytes).await })
        .buffer_unordered(AT_ONCE)
        .try_collect::<Vec<()>>()
        .await?;

    // What the database names must be there, whoever stored it.
    let mut conn = db.acquire().await?;
    let named = db::all_blob_keys(&mut conn)
        .await
        .map_err(|e| anyhow::anyhow!("reading the keys in the database: {}", e.message))?;
    let known: BTreeMap<String, i64> = sqlx::query_as::<_, (String, i64)>(
        "select blob, bytes::bigint from snapshots union select blob, bytes::bigint from import_chunks",
    )
    .fetch_all(&mut *conn)
    .await?
    .into_iter()
    .collect();
    drop(conn);
    futures::stream::iter(&named)
        .map(|key| {
            let bytes = known.get(key).copied();
            async move {
                ensure!(
                    is_key(key),
                    "the database names a file \"{key}\", which is no file name"
                );
                let stored = to.describe(key).await.map_err(|e| {
                    anyhow::anyhow!("looking for {key} in the bucket: {}", e.message)
                })?;
                let stored = stored.with_context(|| {
                    format!(
                        "the database names {key}, which is neither in the folder nor in the bucket"
                    )
                })?;
                if let Some(bytes) = bytes {
                    ensure!(
                        stored.bytes == bytes as u64,
                        "{key} has {} bytes in the bucket and {bytes} in the database",
                        stored.bytes
                    );
                }
                Ok(())
            }
        })
        .buffer_unordered(AT_ONCE)
        .try_collect::<Vec<()>>()
        .await?;
    Ok(Report {
        files: files.len(),
        bytes: sizes.iter().map(|(_, b)| b).sum(),
        copied: copied.iter().filter(|(_, new)| *new).count(),
        named: named.len(),
        leftovers,
    })
}

pub async fn run(from: &Path) -> anyhow::Result<()> {
    let bucket = std::env::var("CALC_FILES_BUCKET")
        .ok()
        .filter(|b| !b.trim().is_empty())
        .context("CALC_FILES_BUCKET is not set: name the bucket to copy to")?;
    let db = db::connect(&config::database_url()?, 2).await?;
    let to = Blobs::in_bucket(blobs::client().await, bucket, db.clone());
    let done = copy(from, &to, &db).await?;
    println!(
        "Every file is in the bucket. In the folder: {} files, {} bytes. Copied now: {}. Named by the database: {}. Leftovers not copied: {}.",
        done.files, done.bytes, done.copied, done.named, done.leftovers
    );
    Ok(())
}
