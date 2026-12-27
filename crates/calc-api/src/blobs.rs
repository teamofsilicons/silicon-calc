//! Where operation payloads, snapshots and uploaded parts are kept, named by content hash (SHA-256): the S3 bucket
//! `CALC_FILES_BUCKET`, or files under `CALC_BLOB_DIR` for one copy of the service on one machine.
//!
//! Blobs are shared by content: two sheets holding the same bytes hold one file. So a blob is only removed when no
//! row points at it any more, and never while someone may be about to point at it. `blob_uses` keeps when each was last
//! stored or reused; its row is also the lock between storing and removing, for every copy of the service. A blob without
//! a row counts as just used.

use std::{path::PathBuf, time::Duration};

use aws_sdk_s3::{Client, error::SdkError, primitives::ByteStream, types::ChecksumMode};
use base64::Engine as _;
use sha2::{Digest as _, Sha256};
use sqlx::PgPool;

use crate::error::{ApiError, ApiResult};

/// In front of every key in the bucket.
const PREFIX: &str = "blobs/";

#[derive(Clone)]
enum Store {
    Disk(PathBuf),
    Bucket { client: Client, bucket: String },
}

#[derive(Clone)]
pub struct Blobs {
    store: Store,
    db: PgPool,
}

/// What `remove_unused` did with one blob.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Removal {
    Removed,
    /// Some row still points at it.
    InUse,
    /// It was stored or reused less than the grace period ago; try again later.
    Recent,
    /// There was no such file.
    Missing,
}

/// A file as storage describes it. `sha256` (hex) only when storage keeps one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Stored {
    pub bytes: u64,
    pub sha256: Option<String>,
}

pub fn key_of(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

pub fn is_key(key: &str) -> bool {
    key.len() == 64 && key.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// S3 with the SDK's normal sign-in chain and region. `AWS_ENDPOINT_URL_S3` names a stand-in, which then gets the bucket
/// in the path instead of in the host name.
pub async fn client() -> Client {
    // The SDK waits forever for an answer by default.
    let timeouts = aws_config::timeout::TimeoutConfig::builder()
        .read_timeout(Duration::from_secs(60))
        .build();
    let shared = aws_config::defaults(aws_config::BehaviorVersion::latest())
        .timeout_config(timeouts)
        .load()
        .await;
    let stand_in = ["AWS_ENDPOINT_URL_S3", "AWS_ENDPOINT_URL"]
        .iter()
        .any(|v| std::env::var_os(v).is_some());
    Client::from_conf(
        aws_sdk_s3::config::Builder::from(&shared)
            .force_path_style(stand_in)
            .build(),
    )
}

fn failed<E: std::error::Error + 'static, R: std::fmt::Debug + 'static>(
    what: &str,
    key: &str,
    e: SdkError<E, R>,
) -> ApiError {
    ApiError::storage(format!(
        "{what} file {key}: {}",
        aws_sdk_s3::error::DisplayErrorContext(e)
    ))
}

impl Store {
    fn path(root: &std::path::Path, key: &str) -> PathBuf {
        root.join(&key[..2]).join(key)
    }

    fn object(key: &str) -> String {
        format!("{PREFIX}{}/{key}", &key[..2])
    }

    async fn describe(&self, key: &str) -> ApiResult<Option<Stored>> {
        match self {
            Self::Disk(root) => match tokio::fs::metadata(Self::path(root, key)).await {
                Ok(m) => Ok(Some(Stored {
                    bytes: m.len(),
                    sha256: None,
                })),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
                Err(e) => Err(ApiError::storage(format!("looking for blob {key}: {e}"))),
            },
            Self::Bucket { client, bucket } => {
                let found = client
                    .head_object()
                    .bucket(bucket)
                    .key(Self::object(key))
                    .checksum_mode(ChecksumMode::Enabled)
                    .send()
                    .await;
                match found {
                    Ok(o) => Ok(Some(Stored {
                        bytes: o.content_length().unwrap_or(0).max(0) as u64,
                        sha256: o
                            .checksum_sha256()
                            .and_then(|c| base64::engine::general_purpose::STANDARD.decode(c).ok())
                            .filter(|c| c.len() == 32)
                            .map(hex::encode),
                    })),
                    Err(SdkError::ServiceError(e)) if e.err().is_not_found() => Ok(None),
                    Err(e) => Err(failed("looking for", key, e)),
                }
            }
        }
    }

    async fn write(&self, key: &str, bytes: &[u8]) -> ApiResult<()> {
        match self {
            Self::Disk(root) => {
                let path = Self::path(root, key);
                let dir = path.parent().expect("has a parent").to_owned();
                tokio::fs::create_dir_all(&dir)
                    .await
                    .map_err(ApiError::storage)?;
                let tmp = dir.join(format!(".{key}.{}", uuid::Uuid::new_v4()));
                tokio::fs::write(&tmp, bytes)
                    .await
                    .map_err(ApiError::storage)?;
                tokio::fs::rename(&tmp, &path)
                    .await
                    .map_err(ApiError::storage)
            }
            Self::Bucket { client, bucket } => {
                // S3 compares the bytes it got with this checksum, and keeps it.
                let sum = base64::engine::general_purpose::STANDARD
                    .encode(hex::decode(key).map_err(ApiError::internal)?);
                client
                    .put_object()
                    .bucket(bucket)
                    .key(Self::object(key))
                    .checksum_sha256(sum)
                    .content_type("application/octet-stream")
                    .body(ByteStream::from(bytes.to_vec()))
                    .send()
                    .await
                    .map(drop)
                    .map_err(|e| failed("storing", key, e))
            }
        }
    }

    async fn read(&self, key: &str) -> ApiResult<Vec<u8>> {
        match self {
            Self::Disk(root) => {
                tokio::fs::read(Self::path(root, key))
                    .await
                    .map_err(|e| match e.kind() {
                        std::io::ErrorKind::NotFound => {
                            ApiError::internal(format!("blob {key} is missing"))
                        }
                        _ => ApiError::storage(format!("reading blob {key}: {e}")),
                    })
            }
            Self::Bucket { client, bucket } => {
                let found = client
                    .get_object()
                    .bucket(bucket)
                    .key(Self::object(key))
                    .send()
                    .await
                    .map_err(|e| match &e {
                        SdkError::ServiceError(s) if s.err().is_no_such_key() => {
                            ApiError::internal(format!("file {key} is missing"))
                        }
                        _ => failed("reading", key, e),
                    })?;
                let body = found
                    .body
                    .collect()
                    .await
                    .map_err(|e| ApiError::storage(format!("reading file {key}: {e}")))?;
                Ok(body.to_vec())
            }
        }
    }

    async fn delete(&self, key: &str) -> ApiResult<()> {
        match self {
            Self::Disk(root) => match tokio::fs::remove_file(Self::path(root, key)).await {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(ApiError::storage(e)),
                _ => Ok(()),
            },
            Self::Bucket { client, bucket } => client
                .delete_object()
                .bucket(bucket)
                .key(Self::object(key))
                .send()
                .await
                .map(drop)
                .map_err(|e| failed("removing", key, e)),
        }
    }
}

impl Blobs {
    pub fn on_disk(root: PathBuf, db: PgPool) -> anyhow::Result<Self> {
        std::fs::create_dir_all(&root)?;
        Ok(Self {
            store: Store::Disk(root),
            db,
        })
    }

    pub fn in_bucket(client: Client, bucket: String, db: PgPool) -> Self {
        Self {
            store: Store::Bucket { client, bucket },
            db,
        }
    }

    fn check(key: &str) -> ApiResult<()> {
        if is_key(key) {
            Ok(())
        } else {
            Err(ApiError::internal(format!("bad blob key {key}")))
        }
    }

    /// Stores bytes and returns their key (the SHA-256, hex). Storing the same bytes twice is one file; storing bytes
    /// that are already there marks the file as just used.
    pub async fn put(&self, bytes: &[u8]) -> ApiResult<String> {
        let key = key_of(bytes);
        // First the mark, which waits for a removal of the same file under way, then the look at what is there.
        sqlx::query("insert into blob_uses (key) values ($1) on conflict (key) do update set used_at = clock_timestamp()")
            .bind(&key)
            .execute(&self.db)
            .await?;
        self.copy_in(&key, bytes).await?;
        Ok(key)
    }

    /// Stores bytes under their key, unless they are there. Answers whether it stored them.
    pub(crate) async fn copy_in(&self, key: &str, bytes: &[u8]) -> ApiResult<bool> {
        Self::check(key)?;
        if self
            .store
            .describe(key)
            .await?
            .is_some_and(|s| s.bytes == bytes.len() as u64 && s.sha256.is_none_or(|sum| sum == key))
        {
            return Ok(false);
        }
        self.store.write(key, bytes).await?;
        Ok(true)
    }

    pub async fn get(&self, key: &str) -> ApiResult<Vec<u8>> {
        Self::check(key)?;
        self.store.read(key).await
    }

    pub async fn describe(&self, key: &str) -> ApiResult<Option<Stored>> {
        Self::check(key)?;
        self.store.describe(key).await
    }

    /// Whether a blob is stored.
    pub async fn exists(&self, key: &str) -> bool {
        matches!(self.describe(key).await, Ok(Some(_)))
    }

    /// Removes a blob nothing points at, unless it was stored or reused within `grace` (whoever did is about to point at
    /// it). The lock on its `blob_uses` row makes a `put` of the same bytes wait: it then finds the file gone and stores it
    /// again, or came first and shows up here as a recent use.
    pub async fn remove_unused(&self, key: &str, grace: Duration) -> ApiResult<Removal> {
        Self::check(key)?;
        let mut tx = self.db.begin().await?;
        sqlx::query("insert into blob_uses (key) values ($1) on conflict (key) do nothing")
            .bind(key)
            .execute(&mut *tx)
            .await?;
        let old: bool = sqlx::query_scalar("select used_at <= clock_timestamp() - make_interval(secs => $2) from blob_uses where key = $1 for update")
            .bind(key)
            .bind(grace.as_secs_f64())
            .fetch_one(&mut *tx)
            .await?;
        let used =
            crate::db::blob_keys_in_use(&mut tx, std::slice::from_ref(&key.to_owned())).await?;
        if used.contains(key) || !old {
            tx.commit().await?;
            return Ok(if used.contains(key) {
                Removal::InUse
            } else {
                Removal::Recent
            });
        }
        let there = self.store.describe(key).await?.is_some();
        if there {
            self.store.delete(key).await?;
        }
        sqlx::query("delete from blob_uses where key = $1")
            .bind(key)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(if there {
            Removal::Removed
        } else {
            Removal::Missing
        })
    }
}
