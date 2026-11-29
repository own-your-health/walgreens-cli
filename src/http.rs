//! The one host walgreens reads, and one HTTP client for it.
//!
//! Every read goes to `www.walgreens.com`, with the session's cookies, as
//! the site's own pages send it (docs/api.md). No redirect is followed: a
//! redirect from a read is the site sending a signed-out visitor to its
//! sign-in page, and is answered as that.

use std::time::Duration;

use pk_cli_core::CliError;
use reqwest::blocking::Client as Http;
use reqwest::header::{CONTENT_TYPE, LOCATION, RETRY_AFTER, SET_COOKIE};

use crate::session;

/// What every request says it is.
pub const USER_AGENT: &str =
    "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/158.0.0.0 Safari/537.36";

/// For the tests and the smoke run only, with
/// [`session::KEYCHAIN_SERVICE_ENV`] set: the site is this loopback root
/// instead. Ignored otherwise.
pub const TEST_ROOT_ENV: &str = "WALGREENS_TEST_ROOT";

pub const SITE: &str = "https://www.walgreens.com";

/// Where the site is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Endpoints {
    /// The site's root, without a trailing `/`.
    pub site: String,
}

impl Endpoints {
    pub fn production() -> Endpoints {
        Endpoints { site: SITE.into() }
    }

    /// Production, or under the tests' override a server on this machine.
    pub fn current() -> Result<Endpoints, CliError> {
        if session::hermetic() {
            if let Some(root) = std::env::var(TEST_ROOT_ENV).ok().filter(|v| !v.trim().is_empty()) {
                return Endpoints::under(&root);
            }
        }
        Ok(Endpoints::production())
    }

    /// The site under one loopback root.
    pub fn under(root: &str) -> Result<Endpoints, CliError> {
        let u = url::Url::parse(root).map_err(|_| CliError::Usage(format!("{TEST_ROOT_ENV} is not a URL")))?;
        let loopback = match u.host() {
            Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
            Some(url::Host::Ipv6(ip)) => ip.is_loopback(),
            Some(url::Host::Domain(d)) => d == "localhost",
            None => false,
        };
        if !loopback {
            return Err(CliError::Usage(format!(
                "{TEST_ROOT_ENV} must be a server on this machine"
            )));
        }
        Ok(Endpoints {
            site: root.trim_end_matches('/').to_string(),
        })
    }

    /// Whether these are a test server's.
    pub fn is_test(&self) -> bool {
        *self != Endpoints::production()
    }
}

/// One answer.
#[derive(Debug, Clone)]
pub struct Answer {
    pub status: u16,
    pub content_type: Option<String>,
    /// `Location`, as sent.
    pub location: Option<String>,
    /// `name=value` of each `Set-Cookie`.
    pub cookies: Vec<(String, String)>,
    /// `Retry-After`, as sent.
    pub retry_after: Option<String>,
    pub body: Vec<u8>,
}

impl Answer {
    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }

    /// An answer that says nothing about the session: a 429, a 5xx, or a
    /// 403 HTML page from the edge (`pk_cli_core::transport`).
    pub fn inconclusive(&self) -> Option<pk_cli_core::transport::Inconclusive> {
        pk_cli_core::transport::inconclusive_answer(
            self.status,
            self.content_type.as_deref(),
            self.retry_after.as_deref(),
            i64::try_from(crate::time::now()).unwrap_or(i64::MAX),
        )
    }

    pub fn ok(&self) -> bool {
        (200..300).contains(&self.status)
    }

    pub fn json(&self, what: &str) -> Result<serde_json::Value, CliError> {
        serde_json::from_slice(&self.body).map_err(|_| {
            CliError::Upstream(format!(
                "{what} answered {} with something that is not JSON",
                self.status
            ))
            .with_remedy("docs/api.md, \"Traps\"")
        })
    }
}

/// A request: method, URL, headers and an optional body. Header values may
/// be secrets; a request is never printed.
pub struct Request<'a> {
    pub method: reqwest::Method,
    pub url: &'a str,
    pub headers: Vec<(&'a str, String)>,
    pub body: Option<Vec<u8>>,
}

impl<'a> Request<'a> {
    pub fn get(url: &'a str) -> Request<'a> {
        Request {
            method: reqwest::Method::GET,
            url,
            headers: Vec::new(),
            body: None,
        }
    }

    pub fn post(url: &'a str, content_type: &str, body: impl Into<Vec<u8>>) -> Request<'a> {
        Request {
            method: reqwest::Method::POST,
            url,
            headers: vec![("Content-Type", content_type.to_string())],
            body: Some(body.into()),
        }
    }

    pub fn header(mut self, name: &'a str, value: impl Into<String>) -> Request<'a> {
        self.headers.push((name, value.into()));
        self
    }
}

pub struct Client {
    http: Http,
}

impl Client {
    /// A client that says it is `user_agent` (the signed-in browser's), or
    /// [`USER_AGENT`].
    pub fn new(user_agent: Option<&str>) -> Result<Client, CliError> {
        let http = Http::builder()
            .user_agent(user_agent.unwrap_or(USER_AGENT))
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(60))
            .connect_timeout(Duration::from_secs(15))
            .build()
            .map_err(|e| CliError::Other(format!("building the HTTP client: {e}")))?;
        Ok(Client { http })
    }

    /// Send one request; no redirect is followed. A URL that is not https
    /// (or a loopback test server) is refused before anything is sent.
    pub fn send(&self, req: Request<'_>) -> Result<Answer, CliError> {
        pk_cli_core::transport::require_secure_url(req.url)?;
        let mut b = self.http.request(req.method, req.url);
        for (name, value) in req.headers {
            b = b.header(name, value);
        }
        if let Some(body) = req.body {
            b = b.body(body);
        }
        let resp = b.send().map_err(|e| {
            let host = url::Url::parse(req.url)
                .ok()
                .and_then(|u| u.host_str().map(str::to_string))
                .unwrap_or_default();
            CliError::Upstream(format!("could not reach {host}: {}", without_url(&e)))
        })?;
        let status = resp.status().as_u16();
        let headers = resp.headers();
        let content_type = headers
            .get(CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .map(str::to_string);
        let location = headers.get(LOCATION).and_then(|v| v.to_str().ok()).map(str::to_string);
        let retry_after = headers
            .get(RETRY_AFTER)
            .and_then(|v| v.to_str().ok())
            .map(str::to_string);
        let cookies = headers
            .get_all(SET_COOKIE)
            .iter()
            .filter_map(|v| v.to_str().ok())
            .filter_map(set_cookie)
            .collect();
        let body = resp
            .bytes()
            .map_err(|e| CliError::Upstream(format!("reading an answer: {}", without_url(&e))))?
            .to_vec();
        Ok(Answer {
            status,
            content_type,
            location,
            cookies,
            retry_after,
            body,
        })
    }
}

/// One `Set-Cookie` as `(name, value)`; a cookie the site expires (`Max-Age=0`)
/// has an empty value, which the jar reads as deleted.
fn set_cookie(line: &str) -> Option<(String, String)> {
    let mut parts = line.split(';');
    let (name, value) = parts.next()?.split_once('=')?;
    let expired = parts.any(|a| a.trim().eq_ignore_ascii_case("max-age=0"));
    let value = if expired { "" } else { value.trim() };
    Some((name.trim().to_string(), value.to_string()))
}

/// reqwest's error text without the URL, which may carry a one-time token.
fn without_url(e: &reqwest::Error) -> String {
    let kind = if e.is_timeout() {
        "timed out"
    } else if e.is_connect() {
        "could not connect"
    } else if e.is_body() || e.is_decode() {
        "the answer broke off"
    } else {
        "the request failed"
    };
    kind.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_test_root_must_be_loopback() {
        let e = Endpoints::under("http://127.0.0.1:9/").unwrap();
        assert_eq!(e.site, "http://127.0.0.1:9");
        assert!(e.is_test());
        assert!(Endpoints::under("https://example.com/").is_err());
        assert!(Endpoints::under("not a url").is_err());
        assert!(!Endpoints::production().is_test());
    }

    #[test]
    fn an_expired_cookie_has_no_value() {
        assert_eq!(set_cookie("a=1; Path=/; HttpOnly"), Some(("a".into(), "1".into())));
        assert_eq!(set_cookie("a=1; Max-Age=0; Path=/"), Some(("a".into(), String::new())));
        assert_eq!(set_cookie("garbage"), None);
    }

    #[test]
    fn plain_http_off_this_machine_is_refused() {
        let c = Client::new(None).unwrap();
        let e = c.send(Request::get("http://example.com/x")).err().unwrap();
        assert_eq!(e.exit_code(), 2, "{e}");
    }
}
