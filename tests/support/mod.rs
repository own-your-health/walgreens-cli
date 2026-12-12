//! A walgreens.com on 127.0.0.1 that answers as docs/api.md says the real
//! one does: the account page with its CSRF token, the account's profile,
//! the prescription record and the immunization record. A read needs the
//! session's cookie, and a POST the CSRF token, as on the site. Its
//! `/__test/browser-sign-in` hands out the cookies a browser would hold
//! after the person signed in. Synthetic throughout: the answers are
//! `tests/fixtures`.

#![allow(dead_code)]

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};

use serde_json::{json, Value};

pub const JWT: &str = "example-jwt";
pub const CSRF: &str = "example-csrf-token";
/// The account's `profileId`, which the immunization service takes as `meId`.
pub const ME_ID: &str = "0000001";

fn fixture(path: &str) -> String {
    std::fs::read_to_string(format!("{}/tests/fixtures/{path}", env!("CARGO_MANIFEST_DIR"))).unwrap()
}

#[derive(Default)]
pub struct State {
    /// The `jwt` the site takes now; empty once the session has ended.
    pub jwt: String,
    pub sign_ins: usize,
    /// Every request line, in order.
    pub requests: Vec<String>,
    /// The last `Cookie` header a read sent.
    pub last_cookie: String,
    /// The printrx bodies sent.
    pub printrx_bodies: Vec<Value>,
    /// The site's edge answers 403 Access Denied.
    pub blocked: bool,
    /// The immunization record answers 500.
    pub immunizations_broken: bool,
    /// The account's profile answers this status instead.
    pub user_info_status: Option<u16>,
    /// The browser sign-in ends with no sign-in cookie.
    pub sign_in_fails: bool,
    /// Every read answers this status, and rotates bm_sv.
    pub outage: Option<u16>,
    /// The account page answers 200 with a challenge page and no token.
    pub challenge: bool,
    /// Run once, while the next read is being answered.
    pub meanwhile: Option<Box<dyn FnOnce() + Send>>,
}

pub struct Mock {
    pub root: String,
    pub state: Arc<Mutex<State>>,
}

impl Mock {
    pub fn start() -> Mock {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let root = format!("http://127.0.0.1:{port}");
        let state = Arc::new(Mutex::new(State::default()));
        let shared = state.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(stream) = stream else { continue };
                let shared = shared.clone();
                std::thread::spawn(move || handle(stream, &shared));
            }
        });
        Mock { root, state }
    }

    /// The session ends, as the site's do after 10 to 30 minutes.
    pub fn end_session(&self) {
        self.state.lock().unwrap().jwt.clear();
    }

    /// The site takes the same session again, as after a passing hiccup.
    pub fn restore_session(&self) {
        self.state.lock().unwrap().jwt = JWT.into();
    }

    /// The person closes the window without signing in.
    pub fn fail_sign_in(&self) {
        self.state.lock().unwrap().sign_in_fails = true;
    }

    /// The account page answers a 200 challenge page with no CSRF token.
    pub fn challenge(&self) {
        self.state.lock().unwrap().challenge = true;
    }

    /// Every read answers `status` (a 503, say) and sets a cookie.
    pub fn outage(&self, status: Option<u16>) {
        self.state.lock().unwrap().outage = status;
    }

    pub fn block(&self) {
        self.state.lock().unwrap().blocked = true;
    }

    pub fn answer_user_info(&self, status: u16) {
        self.state.lock().unwrap().user_info_status = Some(status);
    }

    pub fn break_immunizations(&self) {
        self.state.lock().unwrap().immunizations_broken = true;
    }

    /// What another walgreens does while the next read is being answered, with
    /// the session that read came with. It runs on the mock's thread, where a
    /// failed assertion fails no test: send what it found back.
    pub fn meanwhile(&self, change: impl FnOnce() + Send + 'static) {
        self.state.lock().unwrap().meanwhile = Some(Box::new(change));
    }

    pub fn sign_ins(&self) -> usize {
        self.state.lock().unwrap().sign_ins
    }

    pub fn requests(&self) -> Vec<String> {
        self.state.lock().unwrap().requests.clone()
    }

    pub fn last_cookie(&self) -> String {
        self.state.lock().unwrap().last_cookie.clone()
    }

    pub fn printrx_bodies(&self) -> Vec<Value> {
        self.state.lock().unwrap().printrx_bodies.clone()
    }
}

struct Req {
    method: String,
    path: String,
    query: String,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

impl Req {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(n, _)| n.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }

    fn param(&self, name: &str) -> Option<String> {
        url::form_urlencoded::parse(self.query.as_bytes())
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.into_owned())
    }

    fn json(&self) -> Value {
        serde_json::from_slice(&self.body).unwrap_or(Value::Null)
    }
}

fn read_req(stream: &mut TcpStream) -> Option<Req> {
    let mut r = BufReader::new(stream.try_clone().ok()?);
    let mut line = String::new();
    r.read_line(&mut line).ok()?;
    let mut parts = line.split_whitespace();
    let method = parts.next()?.to_string();
    let target = parts.next()?.to_string();
    let mut headers = Vec::new();
    loop {
        let mut h = String::new();
        r.read_line(&mut h).ok()?;
        let h = h.trim_end();
        if h.is_empty() {
            break;
        }
        if let Some((n, v)) = h.split_once(':') {
            headers.push((n.trim().to_string(), v.trim().to_string()));
        }
    }
    let len = headers
        .iter()
        .find(|(n, _)| n.eq_ignore_ascii_case("content-length"))
        .and_then(|(_, v)| v.parse().ok())
        .unwrap_or(0);
    let mut body = vec![0; len];
    r.read_exact(&mut body).ok()?;
    let (path, query) = target
        .split_once('?')
        .map(|(p, q)| (p.to_string(), q.to_string()))
        .unwrap_or((target, String::new()));
    Some(Req {
        method,
        path,
        query,
        headers,
        body,
    })
}

struct Resp {
    status: u16,
    content_type: &'static str,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

fn json_resp(status: u16, body: impl Into<String>) -> Resp {
    Resp {
        status,
        content_type: "application/json",
        headers: Vec::new(),
        body: body.into().into_bytes(),
    }
}

fn redirect(to: &str) -> Resp {
    Resp {
        status: 302,
        content_type: "text/html",
        headers: vec![("Location".into(), to.into())],
        body: Vec::new(),
    }
}

fn handle(mut stream: TcpStream, state: &Arc<Mutex<State>>) {
    let Some(req) = read_req(&mut stream) else { return };
    state
        .lock()
        .unwrap()
        .requests
        .push(format!("{} {}", req.method, req.path));
    let meanwhile = match req.path.starts_with("/__test/") {
        true => None,
        false => state.lock().unwrap().meanwhile.take(),
    };
    if let Some(change) = meanwhile {
        change();
    }
    let resp = route(&req, state);
    let mut out = format!(
        "HTTP/1.1 {} X\r\nContent-Type: {}\r\nContent-Length: {}\r\nConnection: close\r\n",
        resp.status,
        resp.content_type,
        resp.body.len()
    );
    for (n, v) in &resp.headers {
        out.push_str(&format!("{n}: {v}\r\n"));
    }
    out.push_str("\r\n");
    let _ = stream.write_all(out.as_bytes());
    let _ = stream.write_all(&resp.body);
}

fn html(body: String) -> Resp {
    Resp {
        status: 200,
        content_type: "text/html",
        headers: Vec::new(),
        body: body.into_bytes(),
    }
}

fn cookie(req: &Req, name: &str) -> Option<String> {
    req.header("Cookie")?
        .split(';')
        .filter_map(|p| p.split_once('='))
        .find(|(n, _)| n.trim() == name)
        .map(|(_, v)| v.trim().to_string())
}

/// What the page sends; any other filter is refused (docs/api.md, "Traps").
fn printrx_ok(body: &Value) -> bool {
    let f = &body["filter"];
    let day = |v: &Value| v.as_str().is_some_and(|s| s.len() == 10 && s.as_bytes()[2] == b'/');
    day(&f["startDate"])
        && day(&f["endDate"])
        && f["dateRetained"] == false
        && f["sortName"] == "filldate"
        && f["sortOrder"] == "descending"
        && f["switchFamilyMemeber"] == false
        && f["filterBy"] == json!({"prescriber": ["All"], "prescriptionType": ["All"]})
}

fn route(req: &Req, state: &Arc<Mutex<State>>) -> Resp {
    let p = req.path.as_str();
    let mut s = state.lock().unwrap();
    if p == "/__test/browser-sign-in" {
        s.sign_ins += 1;
        if s.sign_in_fails {
            return json_resp(200, "{}");
        }
        // Each sign-in is a session of its own, and ends the one before.
        s.jwt = match s.sign_ins {
            1 => JWT.into(),
            n => format!("{JWT}-{n}"),
        };
        let jwt = s.jwt.clone();
        let mut r = json_resp(200, "{}");
        for c in [
            format!("jwt={jwt}; Path=/; Secure; HttpOnly"),
            "session_id=example-session; Path=/; Secure".into(),
            "XSRF-TOKEN=example-xsrf-cookie; Path=/; Secure; HttpOnly".into(),
            "profileId=0000001; Path=/; Secure".into(),
            "bm_sv=example-bm-1; Path=/".into(),
        ] {
            r.headers.push(("Set-Cookie".into(), c));
        }
        return r;
    }
    if s.challenge && p == "/youraccount/default.jsp" {
        return html("<html><head><title>One moment</title></head><body></body></html>".into());
    }
    if s.blocked {
        return Resp {
            status: 403,
            content_type: "text/html",
            headers: Vec::new(),
            body: b"<HTML><HEAD><TITLE>Access Denied</TITLE></HEAD></HTML>".to_vec(),
        };
    }
    s.last_cookie = req.header("Cookie").unwrap_or("").to_string();
    if let Some(status) = s.outage {
        let mut r = json_resp(status, "{}");
        r.headers
            .push(("Set-Cookie".into(), "bm_sv=example-bm-3; Path=/".into()));
        return r;
    }
    let signed_in = !s.jwt.is_empty() && cookie(req, "jwt").as_deref() == Some(s.jwt.as_str());
    if p == "/youraccount/default.jsp" {
        if !signed_in {
            return redirect("https://www.walgreens.com/login.jsp?ru=%2Fyouraccount%2Fdefault.jsp");
        }
        return html(fixture("site/account-page.html"));
    }
    if !signed_in {
        return json_resp(401, r#"{"messages":[{"code":"WAG_E_SESSION","type":"ERROR"}]}"#);
    }
    if req.header("Origin") != Some("https://www.walgreens.com") {
        return json_resp(403, "{}");
    }
    if req.method == "POST" && req.header("X-XSRF-TOKEN") != Some(CSRF) {
        return json_resp(403, r#"{"messages":[{"code":"WAG_E_CSRF","type":"ERROR"}]}"#);
    }
    match (req.method.as_str(), p) {
        ("POST", "/account/userInfo") => {
            if let Some(status) = s.user_info_status {
                return json_resp(status, "{}");
            }
            let mut r = json_resp(200, fixture("site/user-info.json"));
            // The site rotates its bot-manager cookie on reads.
            r.headers
                .push(("Set-Cookie".into(), "bm_sv=example-bm-2; Path=/".into()));
            r
        }
        ("POST", "/rx-settings/printrx/load") => {
            let body = req.json();
            s.printrx_bodies.push(body.clone());
            if printrx_ok(&body) {
                json_resp(200, fixture("site/printrx.json"))
            } else {
                json_resp(200, fixture("site/printrx-refused.json"))
            }
        }
        ("GET", "/hcimmunizationrecordsvc/svc/v1/vaccineHistory") => {
            if s.immunizations_broken {
                return json_resp(500, "{}");
            }
            if req.param("meId").as_deref() == Some(ME_ID) && req.param("source").as_deref() == Some("immhist") {
                json_resp(200, fixture("site/vaccine-history.json"))
            } else {
                json_resp(400, "{}")
            }
        }
        ("GET", "/rx-settings/svc/serverDateTime") => json_resp(200, r#"{"serverDateTime":"2025-06-01T12:00:00"}"#),
        _ => json_resp(404, "{}"),
    }
}
