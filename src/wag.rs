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
//! - Cookies the answers set go back into the vault.

use pk_cli_config::profile::ProfileName;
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
    profile: ProfileName,
    login: Login,
    http: Client,
    pub endpoints: Endpoints,
    csrf: Option<Secret>,
    /// Whether the vault entry is behind: new cookies, or not yet marked used
    /// this run.
    dirty: bool,
}

impl Reader {
    pub fn open(profile: &ProfileName) -> Result<Reader, CliError> {
        let store = LoginStore::open()?;
        let login = store.load(profile)?;
        let http = Client::new(login.user_agent.as_deref())?;
        Ok(Reader {
            store,
            profile: profile.clone(),
            login,
            http,
            endpoints: Endpoints::current()?,
            csrf: None,
            dirty: true,
        })
    }

    fn ended(&self) -> CliError {
        CliError::Auth(format!(
            "the Walgreens session stored for profile `{}` has ended",
            self.profile
        ))
        .because(Reason::CredentialRefused)
        .with_remedy(format!("{BIN} auth login --profile {}", self.profile))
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
        if self.login.jar.absorb(&a.cookies) {
            self.dirty = true;
        }
        if a.status == 401 || signed_out_redirect(&a) {
            self.save()?;
            return Err(self.ended());
        }
        if a.status == 403 && a.text().contains("Access Denied") {
            return Err(CliError::Upstream(
                "Walgreens' edge refused the read (403 Access Denied): a bot check, not the session".into(),
            )
            .because(Reason::ClientBlocked)
            .with_remedy("wait and read again later; do not sign in again for it (docs/api.md, \"Traps\")"));
        }
        self.save()?;
        Ok(a)
    }

    fn save(&mut self) -> Result<(), CliError> {
        if self.dirty {
            self.login.used_at = Some(crate::time::now_rfc3339());
            self.store.put(&self.profile, &self.login)?;
            self.dirty = false;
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
        a.json(what)
    }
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
