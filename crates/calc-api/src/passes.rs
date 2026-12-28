//! Short-lived passes. Calc's pages open live streams and upload files straight to this service, but a browser never
//! holds its account's token. The site's own server asks for a pass with that token (`POST <route>/pass`) and hands the
//! browser only the pass, which opens that one route for that one account, briefly, and only from Calc's own pages.
//!
//! Any copy of the service must be able to take a pass, and no token may be stored. So the pass itself carries the caller's
//! token, sealed with a key made for this one pass, and `passes` keeps that key under a hash of the pass. The browser can't
//! read what it carries, the database never sees it, and a pass that was used or ended opens nothing any more: its key is
//! gone.
use std::time::Duration;

use axum::{
    extract::{Request, State},
    http::{HeaderMap, HeaderName, HeaderValue, Method, StatusCode, header},
    middleware::Next,
    response::{IntoResponse, Response},
};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use ring::aead::{Aad, CHACHA20_POLY1305, LessSafeKey, Nonce, UnboundKey};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest as _, Sha256};

use crate::{
    auth::Caller,
    error::{ApiError, ApiResult},
    state::AppState,
};

/// Uploads send their pass here; an EventSource can't send headers, so a stream's pass is `?pass=`.
const PASS: HeaderName = HeaderName::from_static("x-calc-pass");
const VIEW_GRANTS: HeaderName = HeaderName::from_static("x-calc-view-grants");
/// Enough for every open tab many times over; past it, someone is asking for passes in a loop.
const MOST: i64 = 100_000;

#[derive(Clone, Copy, PartialEq)]
pub enum Opens {
    /// This event stream, once.
    Stream,
    /// Every part of this upload.
    Parts,
}
impl Opens {
    fn lasts(self) -> Duration {
        Duration::from_secs(if self == Self::Stream { 60 } else { 600 })
    }

    fn name(self) -> &'static str {
        if self == Self::Stream {
            "stream"
        } else {
            "parts"
        }
    }

    /// What a request asks a pass to open, and the route the pass must be for.
    fn asked<'a>(method: &Method, path: &'a str) -> Option<(Self, &'a str)> {
        if method == Method::GET {
            return Some((Self::Stream, path));
        }
        let (route, part) = path.rsplit_once('/')?;
        (method == Method::POST && !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit()))
            .then_some((Self::Parts, route))
    }
}

/// What a pass carries, sealed. No token: a visitor reading a public sheet.
#[derive(Deserialize, Serialize)]
struct Carried {
    token: Option<String>,
    view_grants: Option<String>,
}

fn cipher(key: &[u8; 32]) -> LessSafeKey {
    LessSafeKey::new(UnboundKey::new(&CHACHA20_POLY1305, key).expect("a key of 32 bytes"))
}

/// Each key seals one pass and nothing else, so the nonce is always the same.
fn nonce() -> Nonce {
    Nonce::assume_unique_for_key([0; 12])
}

fn seal(key: &[u8; 32], route: &str, carried: &Carried) -> ApiResult<Vec<u8>> {
    let mut bytes = serde_json::to_vec(carried).map_err(ApiError::internal)?;
    cipher(key)
        .seal_in_place_append_tag(nonce(), Aad::from(route), &mut bytes)
        .map_err(|_| ApiError::internal("sealing a pass failed"))?;
    Ok(bytes)
}

fn open(key: &[u8], route: &str, mut sealed: Vec<u8>) -> Option<Carried> {
    let bytes = cipher(key.try_into().ok()?)
        .open_in_place(nonce(), Aad::from(route), &mut sealed)
        .ok()?;
    serde_json::from_slice(bytes).ok()
}

fn hash(name: &str) -> String {
    hex::encode(Sha256::digest(name.as_bytes()))
}

/// A pass for the route `asked` names without its `/pass`. The caller's access to it is already checked.
pub(crate) async fn issue(
    state: &AppState,
    asked: &str,
    opens: Opens,
    caller: Option<&Caller>,
    headers: &HeaderMap,
) -> ApiResult<Value> {
    let route = asked
        .strip_suffix("/pass")
        .ok_or_else(|| ApiError::internal("a pass was asked for outside a /pass route"))?;
    let carried = Carried {
        token: caller.map(|c| c.token.to_string()),
        view_grants: headers
            .get(VIEW_GRANTS)
            .and_then(|g| g.to_str().ok())
            .map(str::to_owned),
    };
    let (name, key): ([u8; 32], [u8; 32]) = (rand::random(), rand::random());
    let name = URL_SAFE_NO_PAD.encode(name);
    let sealed = URL_SAFE_NO_PAD.encode(seal(&key, route, &carried)?);
    let saved = sqlx::query(
        "insert into passes (hash, opens, route, seal, expires_at)
         select $1, $2, $3, $4, now() + make_interval(secs => $5) where (select count(*) from passes where expires_at > now()) < $6",
    )
    .bind(hash(&name))
    .bind(opens.name())
    .bind(route)
    .bind(key.as_slice())
    .bind(opens.lasts().as_secs_f64())
    .bind(MOST)
    .execute(&state.db)
    .await?;
    if saved.rows_affected() == 0 {
        return Err(ApiError::unavailable(
            "Too many live connections are being opened.",
            "Try again in a minute.",
        ));
    }
    Ok(json!({"pass": format!("{name}.{sealed}"), "expires_in": opens.lasts().as_secs()}))
}

/// What the pass carries, when it covers this request. A stream's pass is spent by it: of two requests with the same pass,
/// on whichever copies, one gets the row.
async fn take(
    state: &AppState,
    pass: &str,
    method: &Method,
    path: &str,
) -> ApiResult<Option<Carried>> {
    let Some((name, sealed)) = pass.split_once('.') else {
        return Ok(None);
    };
    let Ok(sealed) = URL_SAFE_NO_PAD.decode(sealed) else {
        return Ok(None);
    };
    let Some((opens, route)) = Opens::asked(method, path) else {
        return Ok(None);
    };
    let key: Option<Vec<u8>> = sqlx::query_scalar(match opens {
        Opens::Stream => "delete from passes where hash = $1 and opens = $2 and route = $3 and expires_at > now() returning seal",
        Opens::Parts => "select seal from passes where hash = $1 and opens = $2 and route = $3 and expires_at > now()",
    })
    .bind(hash(name))
    .bind(opens.name())
    .bind(route)
    .fetch_optional(&state.db)
    .await?;
    Ok(key.and_then(|key| open(&key, route, sealed)))
}

fn presented(req: &Request) -> Option<String> {
    if let Some(pass) = req.headers().get(PASS) {
        return Some(pass.to_str().unwrap_or_default().to_owned());
    }
    if !req.uri().path().ends_with("/events") {
        return None;
    }
    req.uri()
        .query()?
        .split('&')
        .find_map(|kv| kv.strip_prefix("pass="))
        .map(str::to_owned)
}

/// Turns a pass into the account it speaks for, before the route's own checks. Requests without one go on unchanged.
pub async fn redeem(State(state): State<AppState>, mut req: Request, next: Next) -> Response {
    let Some(pass) = presented(&req) else {
        return next.run(req).await;
    };
    let own_page = req
        .headers()
        .get(header::ORIGIN)
        .and_then(|o| o.to_str().ok())
        .is_some_and(|o| o == state.cfg.web_origin());
    if !own_page {
        return ApiError::not_allowed(
            "A pass works only from Calc's own pages.",
            "Send an access token instead.",
        )
        .into_response();
    }
    // The page opens the stream again on another copy; its pass stays good for that.
    if state.stopping.begun() && req.uri().path().ends_with("/events") {
        return ApiError::restarting().into_response();
    }
    let carried = match take(&state, &pass, req.method(), req.uri().path()).await {
        Ok(Some(carried)) => carried,
        Ok(None) => {
            return ApiError::new(
                StatusCode::UNAUTHORIZED,
                "pass_ended",
                "This pass has ended, was used, or is for something else.",
                "Ask for a new one.",
            )
            .into_response();
        }
        Err(e) => return e.into_response(),
    };
    // The pass alone says who is asking.
    req.headers_mut().remove(header::AUTHORIZATION);
    req.headers_mut().remove(VIEW_GRANTS);
    if let Some(grants) = carried
        .view_grants
        .and_then(|g| HeaderValue::from_str(&g).ok())
    {
        req.headers_mut().insert(VIEW_GRANTS, grants);
    }
    if let Some(token) = carried.token {
        // Signing out or revoking the sign-in ends its passes too.
        match state.accounts.verify(&token).await {
            Ok(account) => {
                req.extensions_mut().insert(Caller::new(account, &token));
            }
            Err(e) => return e.into_response(),
        }
    }
    next.run(req).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_request_asks_for_a_stream_or_a_part() {
        let asked = |method: Method, path: &str| {
            Opens::asked(&method, path).map(|(o, route)| (o.name(), route.to_owned()))
        };
        assert_eq!(
            asked(Method::GET, "/v1/sheets/a/events"),
            Some(("stream", "/v1/sheets/a/events".into()))
        );
        assert_eq!(
            asked(Method::POST, "/v1/imports/a/chunks/12"),
            Some(("parts", "/v1/imports/a/chunks".into()))
        );
        for path in [
            "/v1/imports/a/chunks/",
            "/v1/imports/a/chunks/pass",
            "/v1/imports/a/chunks/1/x",
            "/v1/imports/a/start",
        ] {
            assert_eq!(asked(Method::POST, path), None, "{path}");
        }
        assert_eq!(asked(Method::DELETE, "/v1/imports/a/chunks/1"), None);
    }

    #[test]
    fn what_a_pass_carries_opens_only_with_its_key_for_its_route() {
        let (key, route) = ([7u8; 32], "/v1/sheets/a/events");
        let carried = Carried {
            token: Some("a.b.c".into()),
            view_grants: None,
        };
        let sealed = seal(&key, route, &carried).unwrap();
        assert!(!String::from_utf8_lossy(&sealed).contains("a.b.c"));
        assert_eq!(
            open(&key, route, sealed.clone()).unwrap().token.as_deref(),
            Some("a.b.c")
        );
        assert!(
            open(&[8u8; 32], route, sealed.clone()).is_none(),
            "another key"
        );
        assert!(
            open(&key, "/v1/sheets/b/events", sealed.clone()).is_none(),
            "another route"
        );
        let mut changed = sealed;
        changed[0] ^= 1;
        assert!(open(&key, route, changed).is_none(), "changed on the way");
    }
}
