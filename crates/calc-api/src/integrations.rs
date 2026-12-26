//! Bounded, credential-scoped calls to the configured Silicon service origins.
use crate::error::{ApiError, ApiResult};
use axum::http::StatusCode;
use reqwest::{Client, Method, RequestBuilder};
use serde_json::Value;
use std::{sync::LazyLock, time::Duration};

static CLIENT: LazyLock<Result<Client, reqwest::Error>> = LazyLock::new(|| {
    Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(15))
        .build()
});

pub fn unavailable() -> ApiError {
    ApiError::unavailable(
        "The connected Silicon service could not complete the request.",
        "Try again in a moment.",
    )
}

/// `base` is `None` when that service is not connected (config.rs).
pub fn request(base: Option<&str>, method: Method, path: &[&str]) -> ApiResult<RequestBuilder> {
    let mut url = url::Url::parse(base.ok_or_else(unavailable)?).map_err(|_| unavailable())?;
    let loopback = matches!(url.host_str(), Some("localhost" | "127.0.0.1" | "[::1]"));
    if !(url.scheme() == "https" || (loopback && url.scheme() == "http"))
        || url.path() != "/"
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
        || path
            .iter()
            .any(|s| s.is_empty() || matches!(*s, "." | "..") || s.contains('/'))
    {
        return Err(unavailable());
    }
    url.path_segments_mut()
        .map_err(|_| unavailable())?
        .clear()
        .extend(path.iter().copied());
    Ok(CLIENT
        .as_ref()
        .map_err(|_| unavailable())?
        .request(method, url))
}

pub async fn bytes(request: RequestBuilder) -> ApiResult<Vec<u8>> {
    let mut response = request.send().await.map_err(|_| unavailable())?;
    let status = response.status();
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|_| unavailable())? {
        if bytes.len() + chunk.len() > 8 * 1024 * 1024 {
            return Err(unavailable());
        }
        bytes.extend_from_slice(&chunk);
    }
    if !status.is_success() {
        let detail: Value = serde_json::from_slice(&bytes).unwrap_or_default();
        let message = detail["error"]["message"]
            .as_str()
            .unwrap_or("The connected service declined the request.");
        return Err(match status {
            StatusCode::NOT_FOUND => ApiError::not_found("This record"),
            StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => {
                ApiError::not_allowed(message, "Check the selected account and its permissions.")
            }
            StatusCode::CONFLICT => {
                ApiError::conflict(message, "Refresh the record before changing it.")
            }
            StatusCode::BAD_REQUEST | StatusCode::UNPROCESSABLE_ENTITY => {
                ApiError::invalid_field("request", message)
            }
            StatusCode::TOO_MANY_REQUESTS => {
                ApiError::new(status, "slow_down", message, "Wait before retrying.")
            }
            _ => unavailable(),
        });
    }
    Ok(bytes)
}

pub async fn json(request: RequestBuilder) -> ApiResult<Value> {
    serde_json::from_slice(&bytes(request).await?).map_err(|_| unavailable())
}
