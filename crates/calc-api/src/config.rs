//! Settings, all from the environment, checked once at start. The addresses, their variables and their defaults are in
//! `silicon_calc_client::endpoints`.

use std::{net::SocketAddr, path::PathBuf, time::Duration};

use anyhow::{Context as _, anyhow};
use silicon_calc_client::endpoints::{
    self, ACCOUNTS_BACKEND, CALC_PAGES, CONTACTS_BACKEND, Endpoint, ORGANIZATIONS_BACKEND,
    TING_BACKEND,
};

#[derive(Clone, Debug)]
pub struct Config {
    /// `CALC_BIND` (default `127.0.0.1:8730`).
    pub bind: SocketAddr,
    /// `CALC_DATABASE_URL`.
    pub database_url: String,
    /// `SILICON_ACCOUNTS_BACKEND_URL`: Silicon Accounts' backend. The issuer of its tokens is read from there.
    pub accounts_backend_url: String,
    /// `CALC_APP_ID` (default `calc`).
    pub app_id: String,
    /// `CALC_APP_SECRET`: the app secret (`sa_app_…`).
    pub app_secret: String,
    /// `SILICON_CALC_URL`: Calc's pages, for links in answers and notifications.
    pub web_url: String,
    /// `CALC_DATABASE_CONNECTIONS` (default 5): the most connections this copy of the service opens.
    pub database_connections: u32,
    /// `CALC_FILES_BUCKET`: the S3 bucket for operation payloads, snapshots and uploaded parts.
    pub files_bucket: Option<String>,
    /// `CALC_BLOB_DIR`: the folder for the same without a bucket (default `.dev/blobs`). Only for one copy of the service.
    pub blob_dir: PathBuf,
    /// `CALC_STOP_DELAY_SECONDS` (default 5): how long a stopping copy still takes requests after `/readyz` says no.
    pub stop_delay: Duration,
    /// `SILICON_TING_BACKEND_URL`. Without it notifications are kept and marked as not sent. This one and the next two
    /// have a default only with the default Accounts: they take tokens and proofs from Accounts, and those of another
    /// Accounts must not be sent to services that don't belong to it.
    pub ting_url: Option<String>,
    /// `SILICON_CONTACTS_BACKEND_URL`.
    pub contacts_url: Option<String>,
    /// `SILICON_ORGANIZATIONS_BACKEND_URL`.
    pub organizations_url: Option<String>,
    /// `CALC_TING_APP_ID` (default `ting`): the receiving app of Calc's proof for Ting.
    pub ting_app_id: String,
    /// `CALC_RUNNER_PYTHON`: Python used by the trusted file converters (default `python3`).
    pub runner_python: String,
    /// Trusted file-converter sandbox. `CALC_CODE_SANDBOX` is retained for environment compatibility:
    /// `auto` (default), `macos`, `bwrap`, `landlock` (containers), or `off` (local development only).
    pub code_sandbox: String,
    /// Trusted file-conversion timeout. Legacy `CALC_CODE_TIMEOUT_SECONDS` (default 100).
    pub code_timeout: Duration,
    /// `CALC_MAX_UPLOAD_BYTES` (default 500 MB).
    pub max_upload_bytes: usize,
    /// `CALC_SNAPSHOT_EVERY` (default 200): operations between snapshots.
    pub snapshot_every: u64,
    /// `CALC_LINE_IDLE_SECONDS` (default 600): an open line with no viewers is unloaded after this.
    pub line_idle: Duration,
    /// Plain http to Accounts and Ting: only when Accounts runs on this machine.
    pub allow_http: bool,
}

fn env(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|v| !v.trim().is_empty())
}

/// `CALC_DATABASE_URL`, for the commands that need no other setting.
pub fn database_url() -> anyhow::Result<String> {
    env("CALC_DATABASE_URL").context("CALC_DATABASE_URL is not set: give the Postgres URL")
}

pub fn blob_dir() -> PathBuf {
    PathBuf::from(env("CALC_BLOB_DIR").unwrap_or_else(|| ".dev/blobs".into()))
}

/// `CALC_THREADS` (default 2): threads that answer requests.
pub fn threads() -> anyhow::Result<usize> {
    let given = env("CALC_THREADS").unwrap_or_else(|| "2".into());
    given
        .parse()
        .ok()
        .filter(|n| (1..=256).contains(n))
        .with_context(|| format!("CALC_THREADS={given} is not a number from 1 to 256"))
}

/// The most cells one edit request may change (docs/API.md, `/v1/meta` limits).
pub const MAX_CELLS_PER_EDIT: usize = 200_000;

impl Config {
    pub fn from_env() -> anyhow::Result<Self> {
        Self::from_vars(|name| std::env::var(name).ok())
    }

    fn from_vars(get: impl Fn(&str) -> Option<String>) -> anyhow::Result<Self> {
        let var = |name: &str| get(name).filter(|v| !v.trim().is_empty());
        let bind = var("CALC_BIND").unwrap_or_else(|| "127.0.0.1:8730".into());
        let bind: SocketAddr = bind
            .parse()
            .with_context(|| format!("CALC_BIND={bind} is not an address like 127.0.0.1:8730"))?;
        let database_url = var("CALC_DATABASE_URL")
            .context("CALC_DATABASE_URL is not set: give the Postgres URL")?;
        let accounts_backend_url = ACCOUNTS_BACKEND.or_default(var).map_err(|e| anyhow!(e))?;
        let same_family = endpoints::same(&accounts_backend_url, ACCOUNTS_BACKEND.default);
        let connected = |endpoint: Endpoint| -> anyhow::Result<Option<String>> {
            let given = endpoint.setting(var).map_err(|e| anyhow!(e))?;
            Ok(given.or_else(|| same_family.then(|| endpoint.default.to_owned())))
        };
        let app_secret = var("CALC_APP_SECRET")
            .context("CALC_APP_SECRET is not set: give the calc app's secret (sa_app_…)")?;
        // `endpoints::address` lets http through for this machine only.
        let allow_http = accounts_backend_url.starts_with("http://");
        let secs = |name: &str, default: u64| -> anyhow::Result<u64> {
            match var(name) {
                Some(v) => v
                    .parse()
                    .with_context(|| format!("{name}={v} is not a whole number")),
                None => Ok(default),
            }
        };
        Ok(Self {
            bind,
            database_url,
            accounts_backend_url,
            app_id: var("CALC_APP_ID").unwrap_or_else(|| "calc".into()),
            app_secret,
            web_url: CALC_PAGES.or_default(var).map_err(|e| anyhow!(e))?,
            database_connections: u32::try_from(secs("CALC_DATABASE_CONNECTIONS", 5)?)
                .unwrap_or(u32::MAX)
                .max(3),
            files_bucket: var("CALC_FILES_BUCKET"),
            stop_delay: Duration::from_secs(secs("CALC_STOP_DELAY_SECONDS", 5)?.min(15)),
            blob_dir: PathBuf::from(var("CALC_BLOB_DIR").unwrap_or_else(|| ".dev/blobs".into())),
            contacts_url: connected(CONTACTS_BACKEND)?,
            organizations_url: connected(ORGANIZATIONS_BACKEND)?,
            ting_url: connected(TING_BACKEND)?,
            ting_app_id: var("CALC_TING_APP_ID").unwrap_or_else(|| "ting".into()),
            runner_python: var("CALC_RUNNER_PYTHON").unwrap_or_else(|| "python3".into()),
            code_sandbox: var("CALC_CODE_SANDBOX").unwrap_or_else(|| "auto".into()),
            code_timeout: Duration::from_secs(secs("CALC_CODE_TIMEOUT_SECONDS", 100)?),
            max_upload_bytes: var("CALC_MAX_UPLOAD_BYTES")
                .map(|v| v.parse().unwrap_or(500 << 20))
                .unwrap_or(500 << 20),
            snapshot_every: secs("CALC_SNAPSHOT_EVERY", 200)?,
            line_idle: Duration::from_secs(secs("CALC_LINE_IDLE_SECONDS", 600)?),
            allow_http,
        })
    }
}

impl Config {
    /// The web app's address as a browser names it in `Origin`.
    pub fn web_origin(&self) -> String {
        url::Url::parse(&self.web_url)
            .map(|u| u.origin().ascii_serialization())
            .unwrap_or_default()
    }

    /// The web app's link to a sheet.
    pub fn sheet_url(&self, sheet_id: &str) -> String {
        format!("{}/s/{sheet_id}", self.web_url)
    }

    /// The web app's link to a folder.
    pub fn folder_url(&self, folder_id: &str) -> String {
        format!("{}/folders/{folder_id}", self.web_url)
    }

    /// The web app's link to one place in a sheet: a copy, a tab, a range, a comment thread (each optional).
    pub fn sheet_place_url(
        &self,
        sheet_id: &str,
        copy_id: Option<&str>,
        tab: Option<u32>,
        range: Option<&str>,
        thread: Option<&str>,
    ) -> String {
        let mut q = url::form_urlencoded::Serializer::new(String::new());
        if let Some(c) = copy_id {
            q.append_pair("copy", c);
        }
        if let Some(t) = tab {
            q.append_pair("tab", &t.to_string());
        }
        if let Some(r) = range {
            q.append_pair("range", r);
        }
        if let Some(t) = thread {
            q.append_pair("thread", t);
        }
        let q = q.finish();
        if q.is_empty() {
            self.sheet_url(sheet_id)
        } else {
            format!("{}?{q}", self.sheet_url(sheet_id))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config(vars: &[(&str, &str)]) -> anyhow::Result<Config> {
        let base = [
            ("CALC_DATABASE_URL", "postgres://x"),
            ("CALC_APP_SECRET", "sa_app_x"),
        ];
        let all: std::collections::HashMap<String, String> = base
            .iter()
            .chain(vars)
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect();
        Config::from_vars(|name| all.get(name).cloned())
    }

    #[test]
    fn every_address_has_a_default() {
        let c = config(&[]).unwrap();
        assert_eq!(
            c.accounts_backend_url,
            "https://backend.accounts.teamofsilicons.com"
        );
        assert_eq!(c.web_url, "https://calc.teamofsilicons.com");
        assert_eq!(
            c.ting_url.as_deref(),
            Some("https://backend.ting.teamofsilicons.com")
        );
        assert_eq!(
            c.contacts_url.as_deref(),
            Some("https://backend.contacts.teamofsilicons.com")
        );
        assert_eq!(
            c.organizations_url.as_deref(),
            Some("https://backend.organizations.teamofsilicons.com")
        );
        assert!(!c.allow_http);
    }

    #[test]
    fn another_accounts_is_never_mixed_with_our_other_services() {
        let c = config(&[(
            "SILICON_ACCOUNTS_BACKEND_URL",
            "https://backend.accounts.example/",
        )])
        .unwrap();
        assert_eq!(c.accounts_backend_url, "https://backend.accounts.example");
        assert_eq!(
            (c.ting_url, c.contacts_url, c.organizations_url),
            (None, None, None)
        );
        let c = config(&[
            ("SILICON_ACCOUNTS_BACKEND_URL", "http://127.0.0.1:9989"),
            ("SILICON_TING_BACKEND_URL", "http://127.0.0.1:9995"),
        ])
        .unwrap();
        assert_eq!(c.ting_url.as_deref(), Some("http://127.0.0.1:9995"));
        assert!(c.allow_http);
    }

    #[test]
    fn plain_http_is_for_this_machine_only() {
        for name in [
            "SILICON_ACCOUNTS_BACKEND_URL",
            "SILICON_TING_BACKEND_URL",
            "SILICON_CALC_URL",
        ] {
            let e = config(&[(name, "http://backend.example.com")])
                .unwrap_err()
                .to_string();
            assert!(e.starts_with(name) && e.contains("https://"), "{e}");
        }
    }
}
