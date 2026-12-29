//! Every Silicon address Calc's Rust code uses, and the one place that spells them out.
//!
//! Pages are at `<app>.teamofsilicons.com`; backends, which programs call, are at `backend.<app>.teamofsilicons.com`.
//! Each address can be changed without a new build. The order is: command-line flag, environment variable, the
//! address saved with the sign-in, then the default here.

use url::{Host, Url};

/// One address: its default, and the environment variable that replaces it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Endpoint {
    /// Used when nothing else names one.
    pub default: &'static str,
    /// The environment variable.
    pub env: &'static str,
}

/// Calc's own backend: the `/v1` API.
pub const CALC_BACKEND: Endpoint =
    Endpoint { default: "https://backend.calc.teamofsilicons.com", env: "SILICON_CALC_BACKEND_URL" };
/// Calc's pages, for links a person opens.
pub const CALC_PAGES: Endpoint = Endpoint { default: "https://calc.teamofsilicons.com", env: "SILICON_CALC_URL" };
/// Silicon Accounts' backend. Its issuer and sign-in page are read from its `/.well-known/openid-configuration`.
pub const ACCOUNTS_BACKEND: Endpoint =
    Endpoint { default: "https://backend.accounts.teamofsilicons.com", env: "SILICON_ACCOUNTS_BACKEND_URL" };
/// Silicon Ting's backend.
pub const TING_BACKEND: Endpoint =
    Endpoint { default: "https://backend.ting.teamofsilicons.com", env: "SILICON_TING_BACKEND_URL" };
/// Silicon Contacts' backend.
pub const CONTACTS_BACKEND: Endpoint =
    Endpoint { default: "https://backend.contacts.teamofsilicons.com", env: "SILICON_CONTACTS_BACKEND_URL" };
/// Silicon Organizations' backend.
pub const ORGANIZATIONS_BACKEND: Endpoint =
    Endpoint { default: "https://backend.organizations.teamofsilicons.com", env: "SILICON_ORGANIZATIONS_BACKEND_URL" };

/// Names the Accounts setting had before; their values are not used. A program that finds only one of these stops, since
/// carrying on would send the secrets of a company's own Accounts to the default one.
const OLD_ACCOUNTS_SETTINGS: [&str; 2] = ["CALC_ACCOUNTS_URL", "CALC_ACCOUNTS_API_URL"];

impl Endpoint {
    /// This endpoint's own setting, checked. `None` when it is unset or blank. `get` reads one variable.
    pub fn setting(&self, get: impl Fn(&str) -> Option<String>) -> Result<Option<String>, String> {
        let given = |name: &str| get(name).filter(|raw| !raw.trim().is_empty());
        if let Some(raw) = given(self.env) {
            return address(self.env, &raw).map(Some);
        }
        match OLD_ACCOUNTS_SETTINGS.iter().find(|old| *self == ACCOUNTS_BACKEND && given(old).is_some()) {
            Some(old) => Err(format!("{old} is now {}, which takes the address of the Accounts backend. Rename it.", self.env)),
            None => Ok(None),
        }
    }

    /// The setting, else the default.
    pub fn or_default(&self, get: impl Fn(&str) -> Option<String>) -> Result<String, String> {
        Ok(self.setting(get)?.unwrap_or_else(|| self.default.to_owned()))
    }
}

/// True for this machine: `localhost`, `*.localhost`, `127.0.0.0/8` and `::1`.
pub fn is_loopback(url: &Url) -> bool {
    match url.host() {
        Some(Host::Domain(d)) => d.eq_ignore_ascii_case("localhost") || d.to_ascii_lowercase().ends_with(".localhost"),
        Some(Host::Ipv4(ip)) => ip.is_loopback(),
        Some(Host::Ipv6(ip)) => ip.is_loopback(),
        None => false,
    }
}

/// Checks an address and drops its trailing slash. Only `https`, except on this machine; no credentials, query or
/// fragment. `name` is the flag or variable it came from, for the message.
pub fn address(name: &str, raw: &str) -> Result<String, String> {
    let trimmed = raw.trim().trim_end_matches('/');
    let url = Url::parse(trimmed).map_err(|e| format!("{name} is `{trimmed}`, which is not a full address ({e})."))?;
    if !url.username().is_empty() || url.password().is_some() || url.query().is_some() || url.fragment().is_some() {
        // The value is left out: it may hold a password.
        return Err(format!("{name} must be an address alone, without a user name, password, query or #fragment."));
    }
    match url.scheme() {
        "https" => Ok(trimmed.to_owned()),
        "http" if is_loopback(&url) => Ok(trimmed.to_owned()),
        "http" => Err(format!("{name} is `{trimmed}`; it must start with https:// (plain http is only for this machine).")),
        other => Err(format!("{name} is `{trimmed}`; it uses `{other}`, but must start with https://.")),
    }
}

/// True when two addresses are the same place.
pub fn same(a: &str, b: &str) -> bool {
    a.trim_end_matches('/').eq_ignore_ascii_case(b.trim_end_matches('/'))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pages_and_backends_follow_the_naming_rule() {
        for (app, endpoint) in [
            ("calc", CALC_BACKEND),
            ("accounts", ACCOUNTS_BACKEND),
            ("ting", TING_BACKEND),
            ("contacts", CONTACTS_BACKEND),
            ("organizations", ORGANIZATIONS_BACKEND),
        ] {
            assert_eq!(endpoint.default, format!("https://backend.{app}.teamofsilicons.com"));
            assert_eq!(endpoint.env, format!("SILICON_{}_BACKEND_URL", app.to_uppercase()));
            assert_eq!(address(endpoint.env, endpoint.default).as_deref(), Ok(endpoint.default));
        }
        assert_eq!(CALC_PAGES, Endpoint { default: "https://calc.teamofsilicons.com", env: "SILICON_CALC_URL" });
    }

    #[test]
    fn an_old_accounts_setting_never_falls_back_to_the_default() {
        for old in OLD_ACCOUNTS_SETTINGS {
            let only_old = |name: &str| (name == old).then(|| "https://accounts.example".to_owned());
            let refused = ACCOUNTS_BACKEND.or_default(only_old).unwrap_err();
            assert!(refused.starts_with(&format!("{old} is now SILICON_ACCOUNTS_BACKEND_URL")), "{refused}");
            assert_eq!(CALC_BACKEND.or_default(only_old).as_deref(), Ok(CALC_BACKEND.default));
            let both = |name: &str| only_old(name).or_else(|| (name == ACCOUNTS_BACKEND.env).then(|| "https://new.example".to_owned()));
            assert_eq!(ACCOUNTS_BACKEND.or_default(both).as_deref(), Ok("https://new.example"));
        }
    }

    #[test]
    fn only_https_leaves_this_machine() {
        let ok = |raw: &str| address("X", raw);
        assert_eq!(ok(" https://backend.example.com/ ").as_deref(), Ok("https://backend.example.com"));
        for local in ["http://localhost:8730", "http://calc.localhost:1", "http://127.0.0.1:8730", "http://[::1]:8730"] {
            assert_eq!(ok(local).as_deref(), Ok(local));
        }
        for bad in ["http://backend.example.com", "http://localhost.example.com", "http://10.0.0.4:8730", "ftp://x.example", "backend.example.com", ""] {
            assert!(ok(bad).is_err(), "{bad}");
        }
        let secret = ok("https://me:hunter2@backend.example.com").unwrap_err();
        assert!(!secret.contains("hunter2"), "{secret}");
        assert!(ok("https://backend.example.com/?a=1").is_err());
    }
}
