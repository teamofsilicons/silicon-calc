//! Whose turn it is among the copies of this service: a row with an end time, renewed while the work goes on. It holds no
//! database connection while the work runs. A copy that dies loses its turns after `LASTS`.
//!
//! A turn only keeps copies out of each other's way. A copy that was stopped for longer than its turn may still wake up and
//! go on, so whatever is saved under a turn must check for itself that nobody was faster (`lines.head`, `import_jobs.state`).

use std::time::Duration;

use sqlx::PgPool;
use uuid::Uuid;

use crate::error::ApiResult;

/// How long a turn lasts without being renewed.
pub const LASTS: Duration = Duration::from_secs(15);

/// The turn for LibreOffice and Python. One of them may need more than a gigabyte, and several copies of this service can
/// share one small server, so only one runs at a time among all copies.
pub const CONVERTER: &str = "converter";

pub struct Turn {
    db: PgPool,
    key: String,
    holder: Uuid,
    renewing: tokio::task::AbortHandle,
    ended: bool,
}

impl Turn {
    /// Takes the turn if nobody has it.
    pub async fn try_take(db: &PgPool, key: &str) -> ApiResult<Option<Self>> {
        let holder = Uuid::new_v4();
        let taken = sqlx::query(
            "insert into turns (key, holder, until) values ($1, $2, clock_timestamp() + make_interval(secs => $3))
             on conflict (key) do update set holder = excluded.holder, until = excluded.until where turns.until < clock_timestamp()",
        )
        .bind(key)
        .bind(holder)
        .bind(LASTS.as_secs_f64())
        .execute(db)
        .await?;
        if taken.rows_affected() == 0 {
            return Ok(None);
        }
        let (pool, name) = (db.clone(), key.to_owned());
        let renewing = tokio::spawn(async move {
            loop {
                tokio::time::sleep(LASTS / 3).await;
                let renewed = sqlx::query("update turns set until = clock_timestamp() + make_interval(secs => $3) where key = $1 and holder = $2")
                    .bind(&name)
                    .bind(holder)
                    .bind(LASTS.as_secs_f64())
                    .execute(&pool)
                    .await;
                match renewed {
                    Ok(r) if r.rows_affected() == 0 => return,
                    Ok(_) => {}
                    Err(e) => tracing::warn!(turn = %name, error = %e, "renewing a turn failed"),
                }
            }
        })
        .abort_handle();
        Ok(Some(Self {
            db: db.clone(),
            key: key.to_owned(),
            holder,
            renewing,
            ended: false,
        }))
    }

    /// Takes the turn, waiting at most `patience` for whoever has it.
    pub async fn take(db: &PgPool, key: &str, patience: Duration) -> ApiResult<Option<Self>> {
        let until = tokio::time::Instant::now() + patience;
        let mut pause = 8.0;
        loop {
            if let Some(turn) = Self::try_take(db, key).await? {
                return Ok(Some(turn));
            }
            if tokio::time::Instant::now() >= until {
                return Ok(None);
            }
            let this_time = pause * rand::random_range(0.5..1.5);
            tokio::time::sleep(Duration::from_secs_f64(this_time / 1000.0)).await;
            pause = (pause * 1.5).min(150.0);
        }
    }

    /// Ends the turn inside the transaction that saves its work: whoever is next then sees that work.
    pub async fn end_in(&mut self, conn: &mut sqlx::PgConnection) -> Result<(), sqlx::Error> {
        sqlx::query("delete from turns where key = $1 and holder = $2")
            .bind(&self.key)
            .bind(self.holder)
            .execute(conn)
            .await?;
        Ok(())
    }

    /// The transaction given to `end_in` is saved.
    pub fn ended(&mut self) {
        self.ended = true;
        self.renewing.abort();
    }

    pub async fn end(mut self) {
        if !self.ended {
            self.ended();
            give_back(&self.db, &self.key, self.holder).await;
        }
    }
}

async fn give_back(db: &PgPool, key: &str, holder: Uuid) {
    // A turn that can't be given back ends by itself.
    let _ = sqlx::query("delete from turns where key = $1 and holder = $2")
        .bind(key)
        .bind(holder)
        .execute(db)
        .await;
}

impl Drop for Turn {
    fn drop(&mut self) {
        self.renewing.abort();
        if !self.ended
            && let Ok(runtime) = tokio::runtime::Handle::try_current()
        {
            let (db, key, holder) = (self.db.clone(), std::mem::take(&mut self.key), self.holder);
            runtime.spawn(async move { give_back(&db, &key, holder).await });
        }
    }
}
