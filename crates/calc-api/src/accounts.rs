//! Silicon Accounts: verifying access tokens (against its keys here, and once with Accounts, which then says when a
//! sign-in ends), and turning uuids into the ids and names
//! people see (cached, with the app's credentials).

use std::{
    collections::HashMap,
    num::NonZeroUsize,
    sync::Arc,
    time::{Duration, Instant},
};

use serde::{Deserialize, Serialize};
use silicon_accounts_client::{AccountKind, AccountsClient, Jwks, TokenChecker};
use tokio::sync::{Mutex, OnceCell, RwLock};
use uuid::Uuid;

use crate::error::{ApiError, ApiResult};

/// An account as every answer shows it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Account {
    pub uuid: Uuid,
    /// `c:ada`, `si:analyst`. Empty for a deleted account.
    pub id: String,
    /// `carbon` or `silicon`.
    pub kind: String,
    pub display_name: String,
    pub pfp_url: String,
}

impl Account {
    /// What to show for an account Accounts no longer knows.
    pub fn unknown(uuid: Uuid) -> Self {
        Self {
            uuid,
            id: String::new(),
            kind: "carbon".into(),
            display_name: "Deleted account".into(),
            pfp_url: String::new(),
        }
    }
}

const LOOKUP_TTL: Duration = Duration::from_secs(300);
const JWKS_MIN_REFRESH: Duration = Duration::from_secs(30);

struct Jw {
    jwks: Option<Jwks>,
    fetched: Option<Instant>,
}

#[derive(Clone)]
pub struct Accounts {
    client: Arc<AccountsClient>,
    checker: TokenChecker,
    app_id: String,
    app_secret: Arc<str>,
    issuer: Arc<OnceCell<String>>,
    jwks: Arc<RwLock<Jw>>,
    cache: Arc<Mutex<lru::LruCache<Uuid, (Account, Instant)>>>,
    by_id: Arc<Mutex<lru::LruCache<String, (Uuid, Instant)>>>,
}

/// What a verified token says about its account.
#[derive(Clone, Debug)]
pub struct TokenAccount {
    pub uuid: Uuid,
    pub id: String,
    pub kind: String,
}

fn accounts_unreachable() -> ApiError {
    ApiError::unavailable(
        "Silicon Calc can't reach Silicon Accounts to check sign-ins right now.",
        "Try again in a moment.",
    )
}

impl Accounts {
    pub fn new(
        backend_url: &str,
        app_id: &str,
        app_secret: &str,
        allow_http: bool,
    ) -> anyhow::Result<Self> {
        let client = AccountsClient::builder()
            .base_url(backend_url)
            .allow_insecure_http(allow_http)
            .user_agent("silicon-calc")
            .timeout(Duration::from_secs(15))
            .build()?;
        Ok(Self {
            checker: TokenChecker::new(client.clone(), app_id, app_secret),
            client: Arc::new(client),
            app_id: app_id.to_owned(),
            app_secret: Arc::from(app_secret),
            issuer: Arc::default(),
            jwks: Arc::new(RwLock::new(Jw {
                jwks: None,
                fetched: None,
            })),
            cache: Arc::new(Mutex::new(lru::LruCache::new(
                NonZeroUsize::new(20_000).expect("non-zero"),
            ))),
            by_id: Arc::new(Mutex::new(lru::LruCache::new(
                NonZeroUsize::new(20_000).expect("non-zero"),
            ))),
        })
    }

    pub fn client(&self) -> &AccountsClient {
        &self.client
    }

    pub fn app_id(&self) -> &str {
        &self.app_id
    }

    pub fn app_secret(&self) -> &str {
        &self.app_secret
    }

    /// Who the tokens must say they come from (`iss`): a name Accounts gives itself, never made from its address. Read
    /// from its discovery document once; a failure is tried again on the next request.
    async fn issuer(&self) -> ApiResult<&str> {
        let issuer = self
            .issuer
            .get_or_try_init(|| async {
                let found = self.client.oidc_discovery().await.map_err(|e| {
                    tracing::warn!(error = %e, "fetching the Silicon Accounts discovery document failed");
                    accounts_unreachable()
                })?;
                if found.issuer.trim().is_empty() {
                    tracing::warn!("the Silicon Accounts discovery document names no issuer");
                    return Err(accounts_unreachable());
                }
                Ok(found.issuer)
            })
            .await?;
        Ok(issuer)
    }

    async fn jwks(&self, force: bool) -> ApiResult<Jwks> {
        {
            let j = self.jwks.read().await;
            if let (Some(k), false) = (&j.jwks, force) {
                return Ok(k.clone());
            }
            if force
                && j.fetched.is_some_and(|t| t.elapsed() < JWKS_MIN_REFRESH)
                && let Some(k) = &j.jwks
            {
                return Ok(k.clone());
            }
        }
        let fresh = self.client.jwks().await.map_err(|e| {
            tracing::warn!(error = %e, "fetching the Silicon Accounts JWKS failed");
            accounts_unreachable()
        })?;
        let mut j = self.jwks.write().await;
        j.jwks = Some(fresh.clone());
        j.fetched = Some(Instant::now());
        Ok(fresh)
    }

    /// Checks an access token: signature, expiry, audience (`calc`), issuer, and that its sign-in hasn't ended. Accounts is
    /// asked about a token once and says when the sign-in ends, normally within a second and at most 3 minutes later.
    pub async fn verify(&self, token: &str) -> ApiResult<TokenAccount> {
        self.check(token, false).await
    }

    /// The same, but asks Accounts now: for what can't be taken back, and for giving others access.
    pub async fn verify_live(&self, token: &str) -> ApiResult<TokenAccount> {
        self.check(token, true).await
    }

    async fn check(&self, token: &str, now: bool) -> ApiResult<TokenAccount> {
        let mut jwks = self.jwks(false).await?;
        let mut options = silicon_accounts_client::VerifyOptions::for_app(&self.app_id)
            .with_issuer(self.issuer().await?);
        options.leeway_seconds = 0;
        let claims = match silicon_accounts_client::verify_access_token(&jwks, token, &options) {
            Ok(c) => c,
            Err(_) => {
                // A key rotation shows up as an unknown key: fetch the keys once more.
                jwks = self.jwks(true).await?;
                silicon_accounts_client::verify_access_token(&jwks, token, &options)
                    .map_err(|_| ApiError::signed_out())?
            }
        };
        let live = if now {
            self.checker.check_live(token).await
        } else {
            self.checker.check(token).await
        };
        let live = live.map_err(|_| {
            ApiError::unavailable(
                "Silicon Accounts could not check this sign-in.",
                "Retry when Accounts is available.",
            )
        })?;
        if !live.active
            || live.token_type.as_deref() != Some("access_token")
            || live.client_id.as_deref() != Some(self.app_id.as_str())
            || live.sub.as_deref() != Some(claims.sub.as_str())
        {
            return Err(ApiError::signed_out());
        }
        let uuid = Uuid::parse_str(&claims.sub).map_err(|_| ApiError::signed_out())?;
        let kind = match claims.kind {
            Some(AccountKind::Silicon) => "silicon",
            _ => "carbon",
        };
        Ok(TokenAccount {
            uuid,
            id: claims.id.unwrap_or_default(),
            kind: kind.to_owned(),
        })
    }

    /// An account by uuid (cached for five minutes).
    pub async fn get(&self, uuid: Uuid) -> Account {
        if let Some((a, t)) = self.cache.lock().await.get(&uuid).cloned()
            && t.elapsed() < LOOKUP_TTL
        {
            return a;
        }
        let app = self
            .client
            .as_app(self.app_id.clone(), self.app_secret.to_string());
        match app.lookup(&uuid.to_string()).await {
            Ok(s) => {
                let a = Account {
                    uuid,
                    id: s.id,
                    kind: if matches!(s.kind, AccountKind::Silicon) {
                        "silicon".into()
                    } else {
                        "carbon".into()
                    },
                    display_name: s.display_name,
                    pfp_url: s.pfp_url,
                };
                self.remember(&a).await;
                a
            }
            Err(e) => {
                if !e.is_not_found() {
                    tracing::warn!(error = %e, %uuid, "account lookup failed");
                }
                Account::unknown(uuid)
            }
        }
    }

    pub async fn get_many(&self, uuids: impl IntoIterator<Item = Uuid>) -> Vec<Account> {
        let mut out = Vec::new();
        let mut seen = std::collections::HashSet::new();
        for u in uuids {
            if seen.insert(u) {
                out.push(self.get(u).await);
            }
        }
        out
    }

    /// Many accounts by uuid, looked up a few at a time, as a map (each uuid once). The uuids are read before the
    /// lookups start, so the answer's future holds no borrow of them (handlers stay `Send`).
    pub fn get_map(
        &self,
        uuids: impl IntoIterator<Item = Uuid>,
    ) -> impl std::future::Future<Output = HashMap<Uuid, Account>> + Send + '_ {
        use futures::StreamExt as _;
        let unique: Vec<Uuid> = {
            let mut seen = std::collections::HashSet::new();
            uuids.into_iter().filter(|u| seen.insert(*u)).collect()
        };
        async move {
            futures::stream::iter(unique)
                .map(|u| async move { (u, self.get(u).await) })
                .buffer_unordered(8)
                .collect::<HashMap<Uuid, Account>>()
                .await
        }
    }

    /// An account by its `c:`/`si:` id, or None when no account has it.
    pub async fn by_public_id(&self, id: &str) -> ApiResult<Option<Account>> {
        let key = id.trim().to_ascii_lowercase();
        if !(key.starts_with("c:") || key.starts_with("si:")) {
            return Err(ApiError::invalid_field(
                "id",
                format!("{id} is not an account id; ids look like c:ada or si:analyst."),
            ));
        }
        let cached = self.by_id.lock().await.get(&key).copied();
        if let Some((u, t)) = cached
            && t.elapsed() < LOOKUP_TTL
        {
            return Ok(Some(self.get(u).await));
        }
        let app = self
            .client
            .as_app(self.app_id.clone(), self.app_secret.to_string());
        match app.lookup_by_id(&key).await {
            Ok(s) => {
                let Ok(uuid) = Uuid::parse_str(&s.uuid) else {
                    return Ok(None);
                };
                let a = Account {
                    uuid,
                    id: s.id,
                    kind: if matches!(s.kind, AccountKind::Silicon) {
                        "silicon".into()
                    } else {
                        "carbon".into()
                    },
                    display_name: s.display_name,
                    pfp_url: s.pfp_url,
                };
                self.remember(&a).await;
                Ok(Some(a))
            }
            Err(e) if e.is_not_found() => Ok(None),
            Err(e) => {
                tracing::warn!(error = %e, id = %key, "account lookup by id failed");
                Err(ApiError::unavailable(
                    "Silicon Calc can't look accounts up in Silicon Accounts right now.",
                    "Try again in a moment.",
                ))
            }
        }
    }

    async fn remember(&self, a: &Account) {
        self.cache
            .lock()
            .await
            .put(a.uuid, (a.clone(), Instant::now()));
        if !a.id.is_empty() {
            self.by_id
                .lock()
                .await
                .put(a.id.to_ascii_lowercase(), (a.uuid, Instant::now()));
        }
    }
}
