//! A preview uses the exact formatter that renders saved cells.
use crate::{
    auth::Caller,
    error::{ApiError, ApiResult, JsonBody},
    state::AppState,
};
use axum::{
    Json, Router,
    extract::{Path, State},
    http::StatusCode,
    routing::{get, post, put},
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use uuid::Uuid;

#[derive(Deserialize)]
struct Preview {
    value: calc_engine::Value,
    code: String,
}

async fn preview(_caller: Caller, Json(body): Json<Preview>) -> ApiResult<Json<serde_json::Value>> {
    if body.code.len() > 512 || body.value.display().len() > 4096 {
        return Err(ApiError::invalid_field(
            "code",
            "Use a format up to 512 characters and a value up to 4,096 characters.",
        ));
    }
    let (text, color) = calc_engine::numfmt::format_value(&body.value, Some(&body.code));
    Ok(Json(json!({"text": text, "color": color})))
}

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/formats/preview", post(preview))
        .route("/me/formats", get(list).post(create))
        .route("/me/formats/{id}", put(update).delete(remove))
        .layer(tower_http::limit::RequestBodyLimitLayer::new(32768))
}

#[derive(Serialize, sqlx::FromRow)]
struct SavedFormat {
    id: Uuid,
    name: String,
    code: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SaveFormat {
    name: String,
    code: String,
}

impl SaveFormat {
    fn validate(mut self) -> ApiResult<Self> {
        self.name = self.name.trim().to_owned();
        if self.name.is_empty()
            || self.name.chars().count() > 80
            || self.name.chars().any(char::is_control)
        {
            return Err(ApiError::invalid_field(
                "name",
                "Use a name from 1 to 80 characters on one line.",
            ));
        }
        if self.code.trim().is_empty()
            || self.code.len() > 512
            || self.code.chars().any(char::is_control)
        {
            return Err(ApiError::invalid_field(
                "code",
                "Use a format from 1 to 512 bytes on one line.",
            ));
        }
        Ok(self)
    }
}

fn save_error(error: sqlx::Error) -> ApiError {
    if error
        .as_database_error()
        .is_some_and(|error| error.is_unique_violation())
    {
        ApiError::new(
            StatusCode::CONFLICT,
            "format_name_exists",
            "You already have a saved format with that name.",
            "Choose another name or edit the existing format.",
        )
    } else {
        error.into()
    }
}

fn format_id(id: &str) -> ApiResult<Uuid> {
    Uuid::parse_str(id).map_err(|_| ApiError::not_found("That saved format"))
}

async fn list(State(state): State<AppState>, caller: Caller) -> ApiResult<Json<serde_json::Value>> {
    let formats: Vec<SavedFormat> = sqlx::query_as(
        "SELECT id, name, code FROM number_formats WHERE account_id=$1 ORDER BY lower(name), id",
    )
    .bind(caller.uuid)
    .fetch_all(&state.db)
    .await?;
    Ok(Json(json!({ "formats": formats })))
}

async fn create(
    State(state): State<AppState>,
    caller: Caller,
    JsonBody(body): JsonBody<SaveFormat>,
) -> ApiResult<(StatusCode, Json<SavedFormat>)> {
    let body = body.validate()?;
    let mut tx = state.db.begin().await?;
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))")
        .bind(format!("number-formats:{}", caller.uuid))
        .execute(&mut *tx)
        .await?;
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM number_formats WHERE account_id=$1")
        .bind(caller.uuid)
        .fetch_one(&mut *tx)
        .await?;
    if count >= 256 {
        return Err(ApiError::invalid_field(
            "name",
            "You can save up to 256 formats. Remove an unused format first.",
        ));
    }
    let saved = sqlx::query_as("INSERT INTO number_formats(id,account_id,name,code) VALUES($1,$2,$3,$4) RETURNING id,name,code")
        .bind(Uuid::now_v7()).bind(caller.uuid).bind(body.name).bind(body.code).fetch_one(&mut *tx).await.map_err(save_error)?;
    tx.commit().await?;
    Ok((StatusCode::CREATED, Json(saved)))
}

async fn update(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
    JsonBody(body): JsonBody<SaveFormat>,
) -> ApiResult<Json<SavedFormat>> {
    let body = body.validate()?;
    let saved = sqlx::query_as("UPDATE number_formats SET name=$3,code=$4,updated_at=now() WHERE id=$1 AND account_id=$2 RETURNING id,name,code")
        .bind(format_id(&id)?).bind(caller.uuid).bind(body.name).bind(body.code).fetch_optional(&state.db).await.map_err(save_error)?
        .ok_or_else(|| ApiError::not_found("That saved format"))?;
    Ok(Json(saved))
}

async fn remove(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
) -> ApiResult<StatusCode> {
    sqlx::query("DELETE FROM number_formats WHERE id=$1 AND account_id=$2")
        .bind(format_id(&id)?)
        .bind(caller.uuid)
        .execute(&state.db)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}
