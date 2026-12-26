//! Resolve group grants against the work account selected in Silicon Accounts.
use crate::{
    auth::Caller,
    error::{ApiError, ApiResult, JsonBody},
    integrations,
    state::AppState,
};
use axum::{
    Json, Router,
    extract::{Path, State},
    http::HeaderMap,
    routing::{get, post},
};
use reqwest::Method;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Context {
    pub account_uuid: Uuid,
    pub organizations: Vec<Value>,
    pub groups: Vec<String>,
    pub share_targets: Vec<Target>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Target {
    #[serde(rename = "type")]
    pub kind: String,
    pub id: String,
    pub org_id: String,
    pub name: String,
}

impl Target {
    pub fn principal(&self) -> String {
        format!("{}:{}", self.kind, self.id)
    }
}

fn request(
    state: &AppState,
    caller: &Caller,
    method: Method,
    tail: &[&str],
) -> ApiResult<reqwest::RequestBuilder> {
    let mut path = vec!["v1", "integrations", state.cfg.app_id.as_str()];
    path.extend_from_slice(tail);
    Ok(
        integrations::request(state.cfg.organizations_url.as_deref(), method, &path)?
            .bearer_auth(&*caller.token),
    )
}

pub async fn context<'a>(state: &AppState, caller: &'a Caller) -> ApiResult<&'a Context> {
    caller
        .organization
        .get_or_try_init(|| async {
            let body = integrations::json(request(state, caller, Method::GET, &["me"])?).await?;
            let ctx: Context =
                serde_json::from_value(body).map_err(|_| integrations::unavailable())?;
            if ctx.account_uuid != caller.uuid {
                return Err(integrations::unavailable());
            }
            Ok(ctx)
        })
        .await
}

pub async fn groups<'a>(state: &AppState, caller: Option<&'a Caller>) -> ApiResult<&'a [String]> {
    let Some(caller) = caller.filter(|c| !c.token.is_empty()) else {
        return Ok(&[]);
    };
    if let Some(ctx) = caller.organization.get() {
        return Ok(&ctx.groups);
    }
    // Personal-only installations run independently of Organizations.
    let grants: bool = sqlx::query_scalar("select exists(select 1 from group_shares)")
        .fetch_one(&state.db)
        .await?;
    if !grants {
        return Ok(&[]);
    }
    // Direct grants and public access still work when group membership cannot be confirmed.
    match context(state, caller).await {
        Ok(ctx) => Ok(&ctx.groups),
        Err(error) => {
            tracing::warn!(code=%error.code, "Organization membership unavailable");
            Ok(&[])
        }
    }
}

/// The authority filters this directory to the caller's visible teams and members.
async fn work_directory<'a>(
    state: &AppState,
    caller: &'a Caller,
) -> ApiResult<Option<(&'a str, &'a Value)>> {
    let Some((_, org)) = caller.id.split_once('.') else {
        return Ok(None);
    };
    let detail = caller
        .directory
        .get_or_try_init(|| async {
            integrations::json(request(state, caller, Method::GET, &["orgs", org])?).await
        })
        .await?;
    Ok(Some((org, detail)))
}

/// Use current membership only for a content-free Ting. The recipient's own Calc session authorizes their read.
pub async fn visible_recipient_groups(
    state: &AppState,
    caller: &Caller,
    recipient: Uuid,
) -> Vec<String> {
    let Ok(Some((org, detail))) = work_directory(state, caller).await else {
        return Vec::new();
    };
    let uuid = recipient.to_string();
    let active = detail["members"].as_array().is_some_and(|members| {
        members
            .iter()
            .any(|m| m["uuid"] == uuid && m["removed_at"].is_null())
    });
    if !active {
        return Vec::new();
    }
    let mut groups = vec![format!("organization:{org}")];
    if let Some(teams) = detail["teams"].as_array() {
        for team in teams {
            if team["members"]
                .as_array()
                .is_some_and(|members| members.iter().any(|member| member == &uuid))
                && let Some(id) = team["id"].as_str()
            {
                groups.push(format!("team:{org}/{id}"));
            }
        }
    }
    groups
}

pub async fn colleagues(
    state: &AppState,
    caller: &Caller,
) -> ApiResult<Vec<crate::accounts::Account>> {
    let Some((_, detail)) = work_directory(state, caller).await? else {
        return Ok(Vec::new());
    };
    let members = detail["members"]
        .as_array()
        .ok_or_else(integrations::unavailable)?;
    Ok(members
        .iter()
        .filter(|m| m["removed_at"].is_null())
        .filter_map(|m| serde_json::from_value(m.clone()).ok())
        .collect())
}

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/organizations", get(me))
        .route("/organizations/{org}", get(detail))
        .route("/organizations/{org}/actions", post(action))
}

async fn me(State(state): State<AppState>, caller: Caller) -> ApiResult<Json<Context>> {
    Ok(Json(context(&state, &caller).await?.clone()))
}
async fn detail(
    State(state): State<AppState>,
    caller: Caller,
    Path(org): Path<String>,
) -> ApiResult<Json<Value>> {
    Ok(Json(
        integrations::json(request(&state, &caller, Method::GET, &["orgs", &org])?).await?,
    ))
}
async fn action(
    State(state): State<AppState>,
    caller: Caller,
    Path(org): Path<String>,
    headers: HeaderMap,
    JsonBody(body): JsonBody<Value>,
) -> ApiResult<Json<Value>> {
    let key = headers.get("idempotency-key").ok_or_else(|| {
        ApiError::invalid_field(
            "Idempotency-Key",
            "Give this organization action a unique key and reuse it on retry.",
        )
    })?;
    let req = request(&state, &caller, Method::POST, &["orgs", &org, "actions"])?
        .header("Idempotency-Key", key)
        .json(&body);
    Ok(Json(integrations::json(req).await?))
}
