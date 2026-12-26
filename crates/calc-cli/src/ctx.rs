//! What every command needs: the URLs, the session, the client, and how to print.
//!
//! A sign-in belongs to the Silicon Calc service and the Silicon Accounts it was made with. A command pointed at
//! other URLs (a flag or an environment variable) doesn't use it, so tokens never travel to another service.

use std::io::{IsTerminal, Write as _};
use std::sync::Arc;

use serde::Serialize;
use silicon_calc_client::{Client, endpoints};

use crate::error::{CliError, CliResult, SIGN_IN_HINT};
use crate::session::{Session, SessionProvider, Store};

pub struct Options {
    pub json: bool,
    pub quiet: bool,
    pub calc_backend_url: Option<String>,
    pub accounts_backend_url: Option<String>,
}

pub struct Ctx {
    pub json: bool,
    pub quiet: bool,
    pub calc_backend_url: String,
    pub accounts_backend_url: String,
    pub store: Store,
    pub provider: Arc<SessionProvider>,
    pub client: Client,
    pub signed_in: bool,
    /// Where each URL came from (`flag or environment`, `sign-in`, `default`).
    pub calc_backend_source: &'static str,
    pub accounts_backend_source: &'static str,
    /// A sign-in stored here for other URLs than this command uses (so it isn't used).
    pub elsewhere: Option<Session>,
    /// Why the stored sign-in couldn't be read, when it couldn't.
    pub session_problem: Option<CliError>,
}

/// The address to use and where it came from: the flag or environment variable, the one saved with the sign-in,
/// then the default.
pub fn pick(name: &str, given: Option<String>, saved: Option<&str>, default: &str) -> CliResult<(String, &'static str)> {
    if let Some(raw) = given.filter(|u| !u.trim().is_empty()) {
        let url = endpoints::address(name, &raw)
            .map_err(|e| CliError::usage(e, format!("Use an address such as {default}.")))?;
        return Ok((url, "flag or environment"));
    }
    // A saved address that isn't allowed any more is not used: its sign-in then counts as made elsewhere.
    match saved.and_then(|s| endpoints::address(name, s).ok()) {
        Some(url) => Ok((url, "sign-in")),
        None => Ok((default.to_owned(), "default")),
    }
}

pub fn pick_calc(given: Option<String>, session: Option<&Session>) -> CliResult<(String, &'static str)> {
    pick("--calc-backend-url", given, session.map(|s| s.calc_backend_url.as_str()), endpoints::CALC_BACKEND.default)
}

pub fn pick_accounts(given: Option<String>, session: Option<&Session>) -> CliResult<(String, &'static str)> {
    let endpoint = endpoints::ACCOUNTS_BACKEND;
    let picked = pick("--accounts-backend-url", given, session.map(|s| s.accounts_backend_url.as_str()), endpoint.default)?;
    if picked.1 == "default" {
        // Stops when only an old name of this setting is set.
        endpoint
            .setting(|name| std::env::var(name).ok())
            .map_err(|e| CliError::usage(e, format!("Set {} or give --accounts-backend-url.", endpoint.env)))?;
    }
    Ok(picked)
}

/// True when a stored sign-in was made with these backends. One that doesn't say where it was made never matches.
pub fn session_matches(s: &Session, calc_backend_url: &str, accounts_backend_url: &str) -> bool {
    endpoints::same(&s.calc_backend_url, calc_backend_url) && endpoints::same(&s.accounts_backend_url, accounts_backend_url)
}

impl Ctx {
    pub fn new(options: Options) -> CliResult<Self> {
        let (dir, _) = crate::session::home()?;
        let store = Store::new(dir);
        let (session, session_problem) = match store.load() {
            Ok(s) => (s, None),
            Err(e) => (None, Some(e)),
        };
        // A flag or environment variable wins, then the URLs the session was made with, then production.
        let (calc_backend_url, calc_backend_source) = pick_calc(options.calc_backend_url, session.as_ref())?;
        let (accounts_backend_url, accounts_backend_source) = pick_accounts(options.accounts_backend_url, session.as_ref())?;
        let (usable, elsewhere) = match session {
            Some(s) if session_matches(&s, &calc_backend_url, &accounts_backend_url) => (Some(s), None),
            Some(s) => (None, Some(s)),
            None => (None, None),
        };
        let signed_in = usable.is_some();
        let provider = Arc::new(SessionProvider::new(store.clone(), usable));
        let client = Client::builder()
            .base_url(&calc_backend_url)
            .user_agent(format!("calc/{}", env!("CARGO_PKG_VERSION")))
            .build()?
            .with_token_source(provider.clone());
        Ok(Self {
            json: options.json,
            quiet: options.quiet,
            calc_backend_url,
            accounts_backend_url,
            store,
            provider,
            client,
            signed_in,
            calc_backend_source,
            accounts_backend_source,
            elsewhere,
            session_problem,
        })
    }

    /// Prints the result: pretty JSON on stdout with `--json`, otherwise the readable text.
    pub fn emit<T: Serialize + ?Sized>(&self, value: &T, readable: impl FnOnce() -> String) {
        let mut out = std::io::stdout().lock();
        if self.json {
            let text = serde_json::to_string_pretty(value).unwrap_or_else(|_| "null".into());
            let _ = writeln!(out, "{text}");
        } else {
            let text = readable();
            if !text.is_empty() {
                let _ = if text.ends_with('\n') { write!(out, "{text}") } else { writeln!(out, "{text}") };
            }
        }
        let _ = out.flush();
    }

    /// Prints one JSON line on stdout (streams: `watch`).
    pub fn line<T: Serialize + ?Sized>(&self, value: &T) {
        let mut out = std::io::stdout().lock();
        let _ = writeln!(out, "{}", serde_json::to_string(value).unwrap_or_else(|_| "null".into()));
        let _ = out.flush();
    }

    /// A notice on stderr (not with `--json` or `-q`).
    pub fn note(&self, text: impl AsRef<str>) {
        if !self.json && !self.quiet {
            eprintln!("{}", text.as_ref());
        }
    }

    /// A warning on stderr (shown even with `-q`; with `--json`, as a JSON line on stderr).
    pub fn warn(&self, text: impl AsRef<str>) {
        if self.json {
            eprintln!("{}", serde_json::json!({"warning": text.as_ref()}));
        } else {
            eprintln!("note: {}", text.as_ref());
        }
    }

    /// Why this command has no sign-in to use.
    pub fn signed_out_error(&self) -> CliError {
        if let Some(problem) = &self.session_problem {
            return problem.clone();
        }
        if let Some(s) = &self.elsewhere {
            if !s.knows_its_backends() {
                return CliError::new(
                    "signed_out",
                    format!("The saved sign-in as {} was made before Silicon Calc's addresses changed, so it isn't sent anywhere.", s.account.id),
                    format!("Sign in again; that replaces it. {SIGN_IN_HINT}"),
                );
            }
            let mut e = CliError::new(
                "signed_out",
                format!(
                    "You are signed in to Silicon Calc as {} at {} (Silicon Accounts {}), but this command uses {} (Silicon Accounts {}); a sign-in is never sent to another service.",
                    s.account.id, s.calc_backend_url, s.accounts_backend_url, self.calc_backend_url, self.accounts_backend_url
                ),
                "Sign in here too with calc login --force (that replaces the other sign-in in this CALC_HOME), use another CALC_HOME, or drop --calc-backend-url / --accounts-backend-url.",
            );
            e.details = Some(serde_json::json!({"signed_in_at": {"calc_backend_url": s.calc_backend_url, "accounts_backend_url": s.accounts_backend_url, "id": s.account.id}}));
            return e;
        }
        CliError::new("signed_out", "You are not signed in to Silicon Calc.", SIGN_IN_HINT)
    }

    pub fn require_session(&self) -> CliResult<()> {
        if self.signed_in { Ok(()) } else { Err(self.signed_out_error()) }
    }

    /// True when questions may be asked: stdin and stderr are terminals and `--json` is off.
    pub fn interactive(&self) -> bool {
        !self.json && std::io::stdin().is_terminal() && std::io::stderr().is_terminal()
    }
}

/// Asks for a line of text on stderr.
pub fn ask(question: &str) -> CliResult<String> {
    eprint!("{question} ");
    let _ = std::io::stderr().flush();
    let mut answer = String::new();
    std::io::stdin().read_line(&mut answer).map_err(|e| CliError::file(format!("Can't read the answer: {e}.")))?;
    Ok(answer.trim_end_matches(['\n', '\r']).to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::SessionAccount;

    #[test]
    fn sign_ins_stay_with_their_service() {
        let mut s = Session {
            app_id: "calc".into(),
            access_token: "t".into(),
            refresh_token: None,
            expires_at: 0,
            refresh_expires_at: None,
            account: SessionAccount::default(),
            accounts_backend_url: "https://backend.accounts.example".into(),
            calc_backend_url: "https://backend.calc.example".into(),
            method: "slt".into(),
            signed_in_at: 0,
        };
        assert!(session_matches(&s, "https://backend.calc.example/", "https://backend.accounts.example"));
        assert!(!session_matches(&s, "http://127.0.0.1:8730", "https://backend.accounts.example"));
        assert!(!session_matches(&s, "https://backend.calc.example", "http://127.0.0.1:9989"));
        // A sign-in that doesn't say where it was made is never sent anywhere.
        s.calc_backend_url.clear();
        assert!(!session_matches(&s, "https://backend.calc.example", "https://backend.accounts.example"));
    }

    #[test]
    fn an_address_comes_from_the_flag_then_the_sign_in_then_the_default() {
        let pick = |given: Option<&str>, saved| super::pick("--x", given.map(str::to_owned), saved, "https://default.example");
        let from = |given, saved| pick(given, saved).unwrap();
        assert_eq!(from(Some(" http://127.0.0.1:8730/ "), Some("https://saved.example")), ("http://127.0.0.1:8730".into(), "flag or environment"));
        assert_eq!(from(Some("  "), Some("https://saved.example")), ("https://saved.example".into(), "sign-in"));
        assert_eq!(from(None, Some("")), ("https://default.example".into(), "default"));
        // Plain http leaves this machine for nobody: refused when asked for, ignored when saved.
        assert_eq!(pick(Some("http://calc.example"), None).unwrap_err().exit, 2);
        assert_eq!(from(None, Some("http://calc.example")), ("https://default.example".into(), "default"));
    }
}
