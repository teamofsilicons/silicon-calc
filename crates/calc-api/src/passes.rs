//! Short-lived passes. Calc's pages open live streams and upload files straight to this service, but a browser never
//! holds its account's token. The site's own server asks for a pass with that token (`POST <route>/pass`) and hands the
//! browser only the pass, which opens that one route for that one account, briefly, and only from Calc's own pages.
//!
//! Passes live in memory: a restart ends them, and the page asks for another.
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use axum::{
    extract::{Request, State},
    http::{HeaderMap, HeaderName, HeaderValue, Method, StatusCode, header},
    middleware::Next,
    response::{IntoResponse, Response},
};
use serde_json::{Value, json};

use crate::{
    auth::Caller,
    error::{ApiError, ApiResult},
    state::AppState,
};

/// Uploads send their pass here; an EventSource can't send headers, so a stream's pass is `?pass=`.
const PASS: HeaderName = HeaderName::from_static("x-calc-pass");
const VIEW_GRANTS: HeaderName = HeaderName::from_static("x-calc-view-grants");
/// Enough for every open tab many times over; past it, someone is asking for passes in a loop.
const MOST: usize = 100_000;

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
}

struct Pass {
    route: String,
    opens: Opens,
    /// None: a visitor reading a public sheet.
    caller: Option<Caller>,
    view_grants: Option<HeaderValue>,
    until: Instant,
}
impl Pass {
    fn covers(&self, method: &Method, path: &str) -> bool {
        match self.opens {
            Opens::Stream => method == Method::GET && path == self.route,
            Opens::Parts => {
                let part = path.strip_prefix(self.route.as_str()).and_then(|p| p.strip_prefix('/'));
                method == Method::POST && part.is_some_and(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()))
            }
        }
    }
}

#[derive(Clone, Default)]
pub struct Passes(Arc<Mutex<HashMap<String, Pass>>>);

impl Passes {
    /// A pass for the route `asked` names without its `/pass`. The caller's access to it is already checked.
    pub(crate) fn issue(&self, asked: &str, opens: Opens, caller: Option<Caller>, headers: &HeaderMap) -> ApiResult<Value> {
        let route = asked.strip_suffix("/pass").ok_or_else(|| ApiError::internal("a pass was asked for outside a /pass route"))?;
        let secret = format!("{}{}", uuid::Uuid::new_v4().simple(), uuid::Uuid::new_v4().simple());
        let now = Instant::now();
        let mut passes = self.0.lock().expect("passes lock");
        passes.retain(|_, p| p.until > now);
        if passes.len() >= MOST {
            return Err(ApiError::unavailable("Too many live connections are being opened.", "Try again in a minute."));
        }
        passes.insert(
            secret.clone(),
            Pass { route: route.to_owned(), opens, caller, view_grants: headers.get(VIEW_GRANTS).cloned(), until: now + opens.lasts() },
        );
        Ok(json!({"pass": secret, "expires_in": opens.lasts().as_secs()}))
    }

    /// Who the pass speaks for, when it covers this request. A stream's pass is spent by it.
    fn redeem(&self, secret: &str, method: &Method, path: &str) -> Option<(Option<Caller>, Option<HeaderValue>)> {
        let mut passes = self.0.lock().expect("passes lock");
        let pass = passes.get(secret).filter(|p| p.until > Instant::now() && p.covers(method, path))?;
        let found = (pass.caller.clone(), pass.view_grants.clone());
        if pass.opens == Opens::Stream {
            passes.remove(secret);
        }
        Some(found)
    }
}

fn presented(req: &Request) -> Option<String> {
    if let Some(pass) = req.headers().get(PASS) {
        return Some(pass.to_str().unwrap_or_default().to_owned());
    }
    if !req.uri().path().ends_with("/events") {
        return None;
    }
    req.uri().query()?.split('&').find_map(|kv| kv.strip_prefix("pass=")).map(str::to_owned)
}

/// Turns a pass into the account it speaks for, before the route's own checks. Requests without one go on unchanged.
pub async fn redeem(State(state): State<AppState>, mut req: Request, next: Next) -> Response {
    let Some(secret) = presented(&req) else { return next.run(req).await };
    let own_page = req.headers().get(header::ORIGIN).and_then(|o| o.to_str().ok()).is_some_and(|o| o == state.cfg.web_origin());
    if !own_page {
        return ApiError::not_allowed("A pass works only from Calc's own pages.", "Send an access token instead.").into_response();
    }
    let Some((caller, grants)) = state.passes.redeem(&secret, req.method(), req.uri().path()) else {
        return ApiError::new(StatusCode::UNAUTHORIZED, "pass_ended", "This pass has ended, was used, or is for something else.", "Ask for a new one.").into_response();
    };
    // The pass alone says who is asking.
    req.headers_mut().remove(header::AUTHORIZATION);
    req.headers_mut().remove(VIEW_GRANTS);
    if let Some(grants) = grants {
        req.headers_mut().insert(VIEW_GRANTS, grants);
    }
    if let Some(caller) = caller {
        // Signing out or revoking the sign-in ends its passes too.
        if let Err(e) = state.accounts.verify(&caller.token).await {
            return e.into_response();
        }
        req.extensions_mut().insert(caller.fresh());
    }
    next.run(req).await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pass(passes: &Passes, asked: &str, opens: Opens) -> String {
        passes.issue(asked, opens, None, &HeaderMap::new()).unwrap()["pass"].as_str().unwrap().to_owned()
    }

    #[test]
    fn a_stream_pass_opens_its_stream_once() {
        let passes = Passes::default();
        let secret = pass(&passes, "/v1/sheets/a/events/pass", Opens::Stream);
        for (method, path) in [(Method::GET, "/v1/sheets/b/events"), (Method::POST, "/v1/sheets/a/events"), (Method::GET, "/v1/sheets/a"), (Method::GET, "/v1/sheets/a/events/pass")] {
            assert!(passes.redeem(&secret, &method, path).is_none(), "{method} {path}");
        }
        assert!(passes.redeem(&secret, &Method::GET, "/v1/sheets/a/events").is_some());
        assert!(passes.redeem(&secret, &Method::GET, "/v1/sheets/a/events").is_none(), "spent");
    }

    #[test]
    fn an_upload_pass_opens_the_parts_of_its_import() {
        let passes = Passes::default();
        let secret = pass(&passes, "/v1/imports/a/chunks/pass", Opens::Parts);
        for path in ["/v1/imports/a/chunks/0", "/v1/imports/a/chunks/12"] {
            assert!(passes.redeem(&secret, &Method::POST, path).is_some());
        }
        for path in ["/v1/imports/a/chunks/", "/v1/imports/a/chunks/pass", "/v1/imports/a/chunks/1/x", "/v1/imports/a/start", "/v1/imports/b/chunks/0"] {
            assert!(passes.redeem(&secret, &Method::POST, path).is_none(), "{path}");
        }
        passes.0.lock().unwrap().get_mut(&secret).unwrap().until = Instant::now();
        assert!(passes.redeem(&secret, &Method::POST, "/v1/imports/a/chunks/0").is_none(), "ended");
    }
}
