//! Reads on www.walgreens.com as one profile, with the session's cookies,
//! as the site's own pages send them (docs/api.md, "Reading").
//!
//! - Every read carries the cookies, a browser `User-Agent`, and `Origin`
//!   and `Referer` of the site.
//! - A POST carries `X-XSRF-TOKEN` with the value of `<meta name="_csrf">`
//!   in a signed-in page, read once per run.
//! - A redirect to the sign-in page, or a 401, is a session that has ended:
//!   exit 3, with `auth login` as the remedy. There is no renewal without a
//!   person: Walgreens has no refresh token a client can use.
//! - Cookies the answers set go back into the vault, while it still has the
//!   sign-in this run started with.

use pk_cli_config::profile::StoredProfile;
use pk_cli_config::ConfigStore;
use pk_cli_core::{CliError, Reason};
use pk_cli_secrets::Secret;
use serde_json::Value;

use crate::cli::BIN;
use crate::http::{Answer, Client, Endpoints, Request};
use crate::session::{Login, LoginStore};

/// The signed-in page whose HTML carries the CSRF token.
pub const ACCOUNT_PAGE: &str = "/youraccount/default.jsp";
/// The CSRF header's name (`<meta name="_csrfHeader">`).
pub const CSRF_HEADER: &str = "X-XSRF-TOKEN";

pub struct Reader {
    store: LoginStore,
    config: ConfigStore,
    profile: StoredProfile,
    login: Login,
    http: Client,
    pub endpoints: Endpoints,
    csrf: Option<Secret>,
    /// Whether this run has already stamped `used_at`.
    marked_used: bool,
    /// Whether this run has said that it could not keep the session's changes.
    warned: bool,
}

impl Reader {
    /// `config` says, when a change of the session is kept, whether the profile
    /// is still there.
    pub fn open(profile: &StoredProfile, config: ConfigStore) -> Result<Reader, CliError> {
        let store = LoginStore::open()?;
        let login = store.load(profile)?;
        let http = Client::new(login.user_agent.as_deref())?;
        Ok(Reader {
            store,
            config,
            profile: profile.clone(),
            login,
            http,
            endpoints: Endpoints::current()?,
            csrf: None,
            marked_used: false,
            warned: false,
        })
    }

    fn ended(&self) -> CliError {
        CliError::Auth(format!(
            "the Walgreens session stored for profile `{}` has ended",
            self.profile.name()
        ))
        .because(Reason::CredentialRefused)
        .with_remedy(format!("{BIN} auth login --profile {}", self.profile.name()))
    }

    /// Put the session as it is now back in the vault, unless another sign-in
    /// replaced it or the profile was removed meanwhile. The read it follows
    /// went as it went, so a failure is a warning, once per run.
    fn keep(&mut self) {
        let load = || crate::app::configured(&self.config);
        let kept = self
            .store
            .put_back(load, &self.profile, &self.login, |_| self.login.copy());
        if let (Err(e), false) = (kept, self.warned) {
            eprintln!("warning: the session's changes were not stored: {}", e.message());
            self.warned = true;
        }
    }

    fn url(&self, path: &str) -> Result<String, CliError> {
        if !path.starts_with('/') || path.starts_with("//") || path.contains("://") {
            return Err(CliError::Usage(format!(
                "`{path}`: give a path on the site, starting with /"
            )));
        }
        Ok(format!("{}{path}", self.endpoints.site))
    }

    /// One request with the session; the answer's cookies are kept.
    fn send(&mut self, req: Request<'_>, referer: &str) -> Result<Answer, CliError> {
        let site = crate::http::SITE;
        let req = req
            .header("Cookie", self.login.jar.header().expose())
            .header("Origin", site)
            .header("Referer", format!("{site}{referer}"));
        let a = self.http.send(req)?;
        let changed = self.login.jar.absorb(&a.cookies);
        if a.status == 401 || signed_out_redirect(&a) {
            // Keep what the answer set, but a refused read is not a use.
            self.login.refused_at = Some(crate::time::now_rfc3339());
            self.keep();
            return Err(self.ended());
        }
        if changed {
            // Keep the cookies. Whether the read went through is the
            // caller's to say (`went_through`): a 200 can be a challenge
            // page, and a rate limit or server error says nothing.
            self.keep();
        }
        if a.status == 403 && a.text().contains("Access Denied") {
            return Err(CliError::Upstream(
                "Walgreens' edge refused the read (403 Access Denied): a bot check, not the session".into(),
            )
            .because(Reason::ClientBlocked)
            .with_remedy("wait and read again later; do not sign in again for it (docs/api.md, \"Traps\")"));
        }
        Ok(a)
    }

    /// A read went through: the account page carried its token, or an answer
    /// was the JSON asked for. Stamps `used_at` (once per run) and clears a
    /// recorded refusal.
    pub fn went_through(&mut self) -> Result<(), CliError> {
        if !self.marked_used {
            self.login.used_at = Some(crate::time::now_rfc3339());
            self.login.refused_at = None;
            self.keep();
            self.marked_used = true;
        }
        Ok(())
    }

    /// The CSRF token: `<meta name="_csrf" content="...">` in the account
    /// page, once per run.
    fn csrf(&mut self) -> Result<Secret, CliError> {
        if let Some(t) = &self.csrf {
            return Ok(Secret::new(t.expose().to_string()));
        }
        let url = self.url(ACCOUNT_PAGE)?;
        let a = self.send(Request::get(&url).header("Accept", "text/html"), "/")?;
        if !a.ok() {
            return Err(CliError::Upstream(format!("the account page answered {}", a.status)));
        }
        let token = meta_content(&a.text(), "_csrf").ok_or_else(|| {
            CliError::Upstream("the account page carries no CSRF token".into()).with_remedy("docs/api.md, \"Traps\"")
        })?;
        self.csrf = Some(Secret::new(token.clone()));
        self.went_through()?;
        Ok(Secret::new(token))
    }

    /// GET `path` (with its query), JSON.
    pub fn get(&mut self, path: &str, referer: &str) -> Result<Answer, CliError> {
        let url = self.url(path)?;
        self.send(Request::get(&url).header("Accept", "application/json"), referer)
    }

    /// POST `body` as JSON to `path`, with the CSRF token.
    pub fn post(&mut self, path: &str, body: &Value, referer: &str) -> Result<Answer, CliError> {
        let url = self.url(path)?;
        let token = self.csrf()?;
        let mut req = Request::post(&url, "application/json", body.to_string())
            .header("Accept", "application/json")
            .header(CSRF_HEADER, token.expose());
        if let Some(s) = self.login.jar.get("session_id") {
            req = req.header("usersessionid", s.expose());
        }
        self.send(req, referer)
    }

    /// The answer as JSON, or exit 5 naming the read.
    pub fn json(&mut self, a: Answer, what: &str) -> Result<Value, CliError> {
        if !a.ok() {
            return Err(CliError::Upstream(format!("{what} answered {}", a.status)));
        }
        let v = a.json(what)?;
        self.went_through()?;
        Ok(v)
    }
}

/// What one check of a jar against the site found.
pub enum Probe {
    /// `/account/userInfo` answered 200 with a `profileId`.
    SignedIn,
    /// A 401, or a redirect to the sign-in page: no session (yet).
    SignedOut(String),
    /// An answer that says nothing about the session (a 429, a 5xx, the
    /// edge's 403 page).
    Inconclusive {
        reason: String,
        retry_after: Option<std::time::Duration>,
    },
    /// Anything else: the site answered in a way no later check changes.
    Failed(CliError),
}

/// Check a jar as the site's pages would use it: the account page's CSRF
/// token, then `POST /account/userInfo`. Cookies the answers set go into
/// `jar`, so the caller can keep them; nothing else is kept. Reasons name
/// statuses and paths, never a value.
pub fn probe(endpoints: &Endpoints, jar: &mut crate::session::Jar, user_agent: Option<&str>) -> Probe {
    let http = match Client::new(user_agent) {
        Ok(c) => c,
        Err(e) => return Probe::Failed(e),
    };
    let site = crate::http::SITE;
    let send = |jar: &mut crate::session::Jar, req: Request<'_>, referer: &str| {
        let a = http.send(
            req.header("Cookie", jar.header().expose())
                .header("Origin", site)
                .header("Referer", format!("{site}{referer}")),
        )?;
        jar.absorb(&a.cookies);
        Ok::<Answer, CliError>(a)
    };
    let unreachable = |e: CliError| Probe::Inconclusive {
        reason: e.message().to_string(),
        retry_after: None,
    };
    let page_url = format!("{}{ACCOUNT_PAGE}", endpoints.site);
    let page = match send(jar, Request::get(&page_url).header("Accept", "text/html"), "/") {
        Ok(a) => a,
        Err(e) => return unreachable(e),
    };
    if let Some(p) = judge(&page, "the account page") {
        return p;
    }
    // A 200 without the token is not a signed-out answer (that is a
    // redirect): an interstitial or a changed page, which says nothing.
    let Some(token) = meta_content(&page.text(), "_csrf") else {
        return Probe::Inconclusive {
            reason: "the account page answered 200 without a CSRF token".into(),
            retry_after: None,
        };
    };
    let url = format!("{}/account/userInfo", endpoints.site);
    let mut req = Request::post(&url, "application/json", "{}")
        .header("Accept", "application/json")
        .header(CSRF_HEADER, token);
    if let Some(s) = jar.get("session_id") {
        req = req.header("usersessionid", s.expose().to_string());
    }
    let a = match send(jar, req, ACCOUNT_PAGE) {
        Ok(a) => a,
        Err(e) => return unreachable(e),
    };
    if let Some(p) = judge(&a, "the account's profile") {
        return p;
    }
    match serde_json::from_slice::<Value>(&a.body) {
        Ok(v) if crate::site::text(&v["profileId"]).is_some() => Probe::SignedIn,
        _ => Probe::Inconclusive {
            reason: "the account's profile answered 200 without a profileId".into(),
            retry_after: None,
        },
    }
}

/// What one answer says about the session, if it decides anything before
/// its body is read.
fn judge(a: &Answer, what: &str) -> Option<Probe> {
    if a.status == 401 || signed_out_redirect(a) {
        let how = if a.status == 401 {
            "401".to_string()
        } else {
            format!("{} to the sign-in page", a.status)
        };
        return Some(Probe::SignedOut(format!("{what} answered {how}")));
    }
    if let Some(i) = a.inconclusive() {
        return Some(Probe::Inconclusive {
            reason: format!("{what} answered {}", i.status),
            retry_after: i.retry_after,
        });
    }
    (!a.ok()).then(|| Probe::Failed(CliError::Upstream(format!("{what} answered {}", a.status))))
}

/// A redirect to the sign-in page.
fn signed_out_redirect(a: &Answer) -> bool {
    (300..400).contains(&a.status)
        && a.location
            .as_deref()
            .is_some_and(|l| l.to_ascii_lowercase().contains("login"))
}

/// The `content` of `<meta name="NAME" content="...">`, in either order.
pub fn meta_content(html: &str, name: &str) -> Option<String> {
    let want = format!("name=\"{name}\"");
    let mut rest = html;
    while let Some(i) = rest.find("<meta") {
        let tag_end = rest[i..].find('>').map(|e| i + e).unwrap_or(rest.len());
        let tag = &rest[i..tag_end];
        if tag.contains(&want) {
            let c = tag.find("content=\"")? + "content=\"".len();
            let end = tag[c..].find('"')?;
            let v = &tag[c..c + end];
            return (!v.is_empty()).then(|| v.to_string());
        }
        rest = &rest[tag_end..];
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_csrf_token_comes_from_its_meta_tag() {
        let html = r#"<head><meta name="_csrfHeader" content="X-XSRF-TOKEN"/>
            <meta content="example-csrf" name="_csrf"/></head>"#;
        assert_eq!(meta_content(html, "_csrf").as_deref(), Some("example-csrf"));
        assert_eq!(meta_content(html, "_csrfHeader").as_deref(), Some("X-XSRF-TOKEN"));
        assert_eq!(meta_content("<meta name=\"_csrf\" content=\"\">", "_csrf"), None);
        assert_eq!(meta_content("<p>signed out</p>", "_csrf"), None);
    }

    #[test]
    fn only_a_redirect_to_the_sign_in_page_is_signed_out() {
        let a = |status, location: Option<&str>| Answer {
            status,
            content_type: None,
            location: location.map(str::to_string),
            cookies: Vec::new(),
            retry_after: None,
            body: Vec::new(),
        };
        assert!(signed_out_redirect(&a(
            302,
            Some("https://www.walgreens.com/login.jsp?ru=x")
        )));
        assert!(!signed_out_redirect(&a(302, Some("/youraccount/"))));
        assert!(!signed_out_redirect(&a(200, None)));
    }
}
