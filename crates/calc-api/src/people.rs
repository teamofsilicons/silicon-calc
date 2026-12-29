//! The address book belongs to Silicon Contacts. Use the caller's scoped proof for each operation.
use crate::{
    accounts::Account,
    auth::Caller,
    error::{ApiError, ApiResult, JsonBody, QueryParams},
    integrations,
    state::AppState,
};
use axum::{
    Json, Router,
    extract::{Path, State},
    http::{StatusCode, header},
    response::IntoResponse,
    routing::get,
};
use reqwest::Method;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use silicon_accounts_client::IssueUserVerification;
use std::collections::{BTreeMap, HashSet};
use uuid::Uuid;

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/people", get(suggest))
        .route("/contacts", get(list).post(save))
        .route("/contacts/photos/{photo}", get(photo))
}

async fn proof(state: &AppState, caller: &Caller, scope: &str) -> ApiResult<String> {
    let app = state
        .accounts
        .client()
        .as_app(state.accounts.app_id(), state.accounts.app_secret());
    let issued = app
        .issue_user_verification(
            &IssueUserVerification {
                receiving_app: "silicon-contacts".into(),
                scopes: vec![scope.into()],
                subject_token: caller.token.to_string(),
                access_ttl_seconds: Some(60),
            },
            Some(&Uuid::new_v4().to_string()),
        )
        .await
        .map_err(|e| {
            if e.status().is_some_and(|s| matches!(s, 401 | 403)) {
                ApiError::not_allowed(
                    "Silicon Contacts access was declined.",
                    "Check the selected account's Contacts permissions.",
                )
            } else {
                integrations::unavailable()
            }
        })?;
    if issued
        .user
        .as_ref()
        .is_none_or(|u| u.uuid != caller.uuid.to_string())
        || issued.receiving_app.as_deref() != Some("silicon-contacts")
        || issued.issuing_app.as_deref() != Some(state.accounts.app_id())
        || !issued.scopes.iter().any(|s| s == scope)
        || issued.proof_token.expose().is_empty()
    {
        return Err(integrations::unavailable());
    }
    Ok(issued.proof_token.expose().to_owned())
}

fn request(
    state: &AppState,
    proof: &str,
    method: Method,
    path: &[&str],
) -> ApiResult<reqwest::RequestBuilder> {
    Ok(
        integrations::request(state.cfg.contacts_url.as_deref(), method, path)?
            .header(header::AUTHORIZATION, format!("Proof {proof}")),
    )
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Person {
    #[serde(flatten)]
    account: Account,
    trust: u8,
    photo_id: Option<Uuid>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    email: Option<String>,
}

#[derive(Deserialize)]
struct Contact {
    account: Account,
    name: String,
    photo_id: Option<Uuid>,
    trust: u8,
    blocked: bool,
    #[serde(default)]
    email: Option<String>,
}
impl From<Contact> for Person {
    fn from(saved: Contact) -> Self {
        let mut account = saved.account;
        if !saved.name.trim().is_empty() {
            account.display_name = saved.name;
        }
        Self {
            account,
            trust: saved.trust,
            photo_id: saved.photo_id,
            email: saved.email.filter(|s| !s.is_empty()),
        }
    }
}
#[derive(Deserialize)]
struct Page {
    items: Vec<Contact>,
    total: usize,
}

#[derive(Deserialize)]
struct Search {
    #[serde(default)]
    q: String,
    limit: Option<usize>,
    #[serde(default)]
    offset: usize,
}

fn matches(query: &str, value: &str) -> bool {
    let text = value.to_lowercase();
    let mut chars = text.chars();
    query
        .chars()
        .filter(|c| !c.is_whitespace())
        .all(|wanted| chars.any(|c| c == wanted))
}

async fn saved(state: &AppState, token: &str) -> ApiResult<(Vec<Person>, HashSet<Uuid>)> {
    let mut people = Vec::new();
    let mut blocked = HashSet::new();
    let mut offset = 0;
    loop {
        let value = integrations::json(
            request(state, token, Method::GET, &["v1", "contacts"])?
                .query(&[("offset", offset), ("limit", 200)]),
        )
        .await?;
        let page: Page = serde_json::from_value(value).map_err(|_| integrations::unavailable())?;
        let count = page.items.len();
        for contact in page.items {
            if contact.blocked {
                blocked.insert(contact.account.uuid);
            } else if !contact.account.id.is_empty() {
                people.push(contact.into());
            }
        }
        offset += count;
        if offset >= page.total || count == 0 {
            break;
        }
    }
    Ok((people, blocked))
}

fn page(mut people: Vec<Person>, search: &Search) -> ApiResult<Value> {
    let limit = search.limit.unwrap_or(25);
    if !(1..=200).contains(&limit) || search.q.len() > 256 {
        return Err(ApiError::invalid_field(
            "query",
            "Use up to 256 bytes of search text and a limit between 1 and 200.",
        ));
    }
    let query = search.q.trim().to_lowercase();
    people.retain(|p| {
        matches(&query, &p.account.id)
            || matches(&query, &p.account.display_name)
            || p.email
                .as_deref()
                .is_some_and(|email| matches(&query, email))
    });
    people.sort_by(|a, b| {
        b.trust
            .cmp(&a.trust)
            .then_with(|| {
                a.account
                    .display_name
                    .to_lowercase()
                    .cmp(&b.account.display_name.to_lowercase())
            })
            .then_with(|| a.account.id.cmp(&b.account.id))
    });
    let total = people.len();
    let items = people
        .into_iter()
        .skip(search.offset)
        .take(limit)
        .collect::<Vec<_>>();
    Ok(json!({"items":items,"total":total,"offset":search.offset,"limit":limit}))
}

async fn list(
    State(state): State<AppState>,
    caller: Caller,
    QueryParams(q): QueryParams<Search>,
) -> ApiResult<Json<Value>> {
    let token = proof(&state, &caller, "contacts.read").await?;
    Ok(Json(page(saved(&state, &token).await?.0, &q)?))
}

async fn suggest(
    State(state): State<AppState>,
    caller: Caller,
    QueryParams(q): QueryParams<Search>,
) -> ApiResult<Json<Value>> {
    let mut people = BTreeMap::new();
    let peers: Vec<Uuid> = sqlx::query_scalar(
        "select account from members where invited_by=$1 union select invited_by from members where account=$1
         union select from_account from transfers where to_account=$1 union select to_account from transfers where from_account=$1")
        .bind(caller.uuid).fetch_all(&state.db).await?;
    for (uuid, account) in state.accounts.get_map(peers).await {
        if !account.id.is_empty() {
            people.insert(
                uuid,
                Person {
                    account,
                    trust: 0,
                    photo_id: None,
                    email: None,
                },
            );
        }
    }
    for account in crate::organizations::colleagues(&state, &caller)
        .await
        .unwrap_or_default()
    {
        people.insert(
            account.uuid,
            Person {
                account,
                trust: 0,
                photo_id: None,
                email: None,
            },
        );
    }
    let exact = q.q.trim().to_ascii_lowercase();
    let is_id = exact
        .strip_prefix("c:")
        .or_else(|| exact.strip_prefix("si:"))
        .is_some_and(|handle| {
            let parts: Vec<_> = handle.split('.').collect();
            parts.len() <= 2
                && parts.iter().all(|p| {
                    (3..=30).contains(&p.len())
                        && p.bytes()
                            .all(|c| c.is_ascii_alphanumeric() || c == b'_' || c == b'-')
                })
        });
    let token = proof(&state, &caller, "contacts.read").await;
    let mut status = "available";
    let mut blocked = HashSet::new();
    if let Ok(ref token) = token {
        match saved(&state, token).await {
            Ok((contacts, excluded)) => {
                blocked = excluded;
                for person in contacts {
                    people.insert(person.account.uuid, person);
                }
            }
            Err(_) => status = "unavailable",
        }
    } else {
        status = "unavailable";
    }
    if is_id
        && !people
            .values()
            .any(|p| p.account.id.eq_ignore_ascii_case(&exact) && p.trust > 0)
    {
        let mut profile = None;
        if let Ok(ref token) = token {
            let req =
                request(&state, token, Method::GET, &["v1", "lookup"])?.query(&[("q", &exact)]);
            if let Ok(body) = integrations::json(req).await {
                profile = serde_json::from_value::<Account>(body).ok();
            }
        }
        let account = match profile {
            Some(a) => Some(a),
            None => state.accounts.by_public_id(&exact).await?,
        };
        if let Some(account) = account {
            people.insert(
                account.uuid,
                Person {
                    account,
                    trust: 0,
                    photo_id: None,
                    email: None,
                },
            );
        }
    }
    people.retain(|id, _| *id != caller.uuid && !blocked.contains(id));
    let mut hits = people.values().filter(|p| {
        p.account.id.eq_ignore_ascii_case(&exact)
            || p.email
                .as_deref()
                .is_some_and(|email| email.eq_ignore_ascii_case(&exact))
    });
    let first = hits.next();
    let resolved = if hits.next().is_none() {
        serde_json::to_value(first).map_err(ApiError::internal)?
    } else {
        Value::Null
    };
    let mut result = page(people.into_values().collect(), &q)?;
    result["resolved"] = resolved;
    result["contacts_status"] = json!(status);
    Ok(Json(result))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NewContact {
    id: String,
    name: String,
    trust: u8,
}

async fn save(
    State(state): State<AppState>,
    caller: Caller,
    JsonBody(input): JsonBody<NewContact>,
) -> ApiResult<Json<Person>> {
    if input.name.trim().is_empty() || input.name.len() > 200 || input.trust == 0 {
        return Err(ApiError::invalid_field(
            "contact",
            "Enter a saved name up to 200 bytes and trust from 1 to 255.",
        ));
    }
    let read = proof(&state, &caller, "contacts.read").await?;
    let peer = integrations::json(
        request(&state, &read, Method::GET, &["v1", "lookup"])?.query(&[("q", input.id.trim())]),
    )
    .await?;
    let uuid: Uuid =
        serde_json::from_value(peer["uuid"].clone()).map_err(|_| integrations::unavailable())?;
    if uuid == caller.uuid {
        return Err(ApiError::invalid_field(
            "id",
            "Choose another Carbon or Silicon.",
        ));
    }
    let peer = uuid.to_string();
    match integrations::json(request(
        &state,
        &read,
        Method::GET,
        &["v1", "contacts", &peer],
    )?)
    .await
    {
        Ok(existing) => {
            let contact: Contact =
                serde_json::from_value(existing).map_err(|_| integrations::unavailable())?;
            if contact.name == input.name.trim() && contact.trust == input.trust {
                return Ok(Json(contact.into()));
            }
            return Err(ApiError::conflict(
                "This account is already saved.",
                "Edit its existing details in Silicon Contacts.",
            ));
        }
        Err(e) if e.status == StatusCode::NOT_FOUND => {}
        Err(e) => return Err(e),
    }
    let write = proof(&state, &caller, "contacts.write").await?;
    let result = integrations::json(
        request(&state, &write, Method::POST, &["v1", "contacts"])?
            .json(&json!({"id":peer,"name":input.name.trim(),"trust":input.trust})),
    )
    .await?;
    Ok(Json(Person::from(
        serde_json::from_value::<Contact>(result).map_err(|_| integrations::unavailable())?,
    )))
}

async fn photo(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<Uuid>,
) -> ApiResult<impl IntoResponse> {
    let token = proof(&state, &caller, "contacts.read").await?;
    let bytes = integrations::bytes(request(
        &state,
        &token,
        Method::GET,
        &["v1", "photos", &id.to_string()],
    )?)
    .await?;
    Ok((
        [
            (header::CONTENT_TYPE, "image/png"),
            (header::CACHE_CONTROL, "private, no-store"),
        ],
        bytes,
    ))
}
