//! `auth login`, `auth status`, `auth logout`, `auth reset`, and `api`.

use std::time::Duration;

use pk_cli_auth::{AuthLogin, AuthMethod, AuthStatus};
use pk_cli_config::profile::ProfileName;
use pk_cli_core::{output, CliError, Reason};
use serde_json::{json, Value};

use crate::cli::{LoginCmd, BIN};
use crate::http::Endpoints;
use crate::session::{Login, LoginStore};
use crate::wag::Reader;

/// How long a session lasts outside the browser, at most, as measured
/// (docs/api.md, "How long a session lasts"): after this, `auth status`
/// says it has likely ended.
pub const SESSION_MINUTES: u64 = 30;

// ----------------------------------------------------------------- login

pub fn login(cmd: &LoginCmd, profile: &ProfileName, json: bool, quiet: bool) -> Result<(), CliError> {
    if cmd.timeout == 0 {
        return Err(CliError::Usage("--timeout must be at least 1 second".into()));
    }
    let store = LoginStore::open()?;
    let endpoints = Endpoints::current()?;
    // A session that still works is kept: in a Chrome profile that is still
    // signed in no new sign-in cookie would appear, and the window would
    // wait for nothing. Only a signed-out answer opens it.
    // An entry this walgreens cannot read is replaced by the new sign-in;
    // any other vault error stops here, before a window opens.
    let stored = match store.get(profile) {
        Ok(l) => l,
        Err(e) if e.reason() == Some(Reason::CredentialUnreadable) => {
            if !quiet {
                eprintln!("warning: {}; a new sign-in replaces it", e.message());
            }
            None
        }
        Err(e) => return Err(e),
    };
    if let Some(mut stored) = stored {
        let ua = stored.user_agent.clone();
        match crate::wag::probe(&endpoints, &mut stored.jar, ua.as_deref()) {
            crate::wag::Probe::SignedIn => {
                stored.used_at = Some(crate::time::now_rfc3339());
                stored.refused_at = None;
                store.put(profile, &stored)?;
                if !quiet {
                    eprintln!(
                        "already signed in as profile `{profile}`; the stored session still works. To sign in \
                         again (another account, say), run `{BIN} auth logout --profile {profile}` first."
                    );
                }
                if json {
                    let mut v = AuthLogin::stored(true).to_json();
                    v["already_signed_in"] = json!(true);
                    v["signed_in_at"] = json!(stored.signed_in_at);
                    output::json(&v);
                }
                return Ok(());
            }
            crate::wag::Probe::SignedOut(_) => {
                // Record what the check saw before the window opens, so that
                // a sign-in that does not finish leaves `ended`, not `stored`.
                // The entry is reloaded: the stored cookies stay as they were.
                if let Ok(Some(mut kept)) = store.get(profile) {
                    kept.refused_at = Some(crate::time::now_rfc3339());
                    store.put(profile, &kept)?;
                }
            }
            crate::wag::Probe::Inconclusive { reason, .. } => {
                return Err(CliError::Upstream(format!(
                    "could not tell whether the stored session still works: {reason}"
                ))
                .with_remedy(format!(
                    "no window was opened; try again in a few minutes. If it keeps happening, `{BIN} auth logout \
                     --profile {profile}` removes the stored session, and `auth login` then opens the window"
                )));
            }
            crate::wag::Probe::Failed(e) => {
                return Err(e.with_remedy(format!(
                    "no window was opened. If it keeps happening, `{BIN} auth logout --profile {profile}` removes \
                     the stored session, and `auth login` then opens the window"
                )))
            }
        }
    }
    let signed = crate::signin::for_endpoints(&endpoints).sign_in(profile, Duration::from_secs(cmd.timeout), quiet)?;
    let now = crate::time::now_rfc3339();
    let cookies = signed.jar.len();
    store.put(
        profile,
        &Login {
            jar: signed.jar,
            user_agent: signed.user_agent,
            signed_in_at: Some(now.clone()),
            used_at: None,
            refused_at: None,
        },
    )?;
    if !quiet {
        eprintln!(
            "signed in; the session ({cookies} cookies) is stored for profile `{profile}`. It lasts about 10 to 30 \
             minutes outside the browser: export now."
        );
    }
    if json {
        let mut v = AuthLogin::stored(true).to_json();
        v["already_signed_in"] = json!(false);
        v["signed_in_at"] = json!(now);
        output::json(&v);
    }
    Ok(())
}

// ---------------------------------------------------------------- status

/// The shortest session life measured outside the browser (docs/api.md).
const SESSION_LASTS_SECS: u64 = 600;

/// Minutes from an RFC 3339 UTC time to now, when it parses.

fn minutes_since(at: &str) -> Option<u64> {
    let secs = crate::time::parse_rfc3339(at)?;
    let now = i64::try_from(crate::time::now()).ok()?;
    u64::try_from(now - secs).ok().map(|s| s / 60)
}

/// `auth status --json`'s `session`: what the vault holds for the profile,
/// judged without a request: by its age and by whether the site refused it
/// on a read.
///
/// - `none`: nothing is stored;
/// - `stored`: a session is stored and was used within the last
///   [`SESSION_MINUTES`] minutes;
/// - `likely_ended`: one is stored and was last used longer ago;
/// - `ended`: the site refused the stored session on the last read;
/// - `unreadable`: an entry is stored that this walgreens cannot read.
pub fn session_state(stored: bool, readable: bool, refused: bool, likely_ended: bool) -> &'static str {
    match (stored, readable, refused, likely_ended) {
        (false, ..) => "none",
        (true, false, ..) => "unreadable",
        (true, true, true, _) => "ended",
        (true, true, false, true) => "likely_ended",
        (true, true, false, false) => "stored",
    }
}

/// `auth status`: local facts only, no request.
pub fn status(profile: &ProfileName, json: bool, quiet: bool) -> Result<(), CliError> {
    let store = LoginStore::open()?;
    let (stored, login) = match store.get(profile) {
        Ok(l) => (l.is_some(), l),
        Err(e) if e.reason() == Some(Reason::CredentialUnreadable) => {
            if !quiet {
                eprintln!("warning: {}", e.message());
            }
            (true, None)
        }
        Err(e) => return Err(e),
    };
    let signed_in_at = login.as_ref().and_then(|l| l.signed_in_at.clone());
    let used_at = login.as_ref().and_then(|l| l.used_at.clone());
    // The session's age counts from its last use: each read that goes
    // through is the site seeing it alive.
    let age = used_at.as_deref().or(signed_in_at.as_deref()).and_then(minutes_since);
    let likely_ended = age.is_some_and(|m| m >= SESSION_MINUTES);
    let refused_at = login.as_ref().and_then(|l| l.refused_at.clone());
    let refused = refused_at.is_some();
    let mut status = AuthStatus::new(
        true,
        login.is_some() && !likely_ended && !refused,
        AuthMethod::BrowserSession,
    );
    status.account = Some(profile.to_string());
    status.credential_in_keychain = Some(stored);
    let browser_profile = crate::signin::browser_profile_exists(profile);
    let state = session_state(stored, login.is_some(), refused, likely_ended);
    if json {
        let mut v = status.to_json();
        v["session"] = json!(state);
        v["signed_in_at"] = json!(signed_in_at);
        v["used_at"] = json!(used_at);
        v["refused_at"] = json!(refused_at);
        v["minutes_since_use"] = json!(age);
        v["likely_ended"] = json!(login.is_some() && likely_ended);
        v["renews_itself"] = json!(false);
        // Read by medrec's refresh policy: walgreens never renews a session,
        // and 600 s is the shortest life measured outside the browser.
        v["renews"] = json!(false);
        v["lasts_secs"] = json!(SESSION_LASTS_SECS);
        v["browser_profile"] = json!(browser_profile);
        output::json(&v);
    } else {
        status.render();
        if let Some(at) = &signed_in_at {
            println!("Signed in:     {at}");
        }
        if let Some(at) = &used_at {
            println!("Last read:     {at}");
        }
        if login.is_some() {
            if let Some(at) = &refused_at {
                println!("Session:       ended; the site refused it at {at}. `{BIN} auth login --profile {profile}`");
            } else if likely_ended {
                println!(
                    "Session:       likely ended (over {SESSION_MINUTES} minutes); `{BIN} auth login --profile \
                     {profile}`"
                );
            } else {
                println!("Session:       lasts about 10 to 30 minutes outside the browser; not renewed");
            }
        }
    }
    Ok(())
}

// ---------------------------------------------------------------- logout

pub fn logout(profile: &ProfileName, json: bool, quiet: bool) -> Result<(), CliError> {
    let removed = LoginStore::open()?.delete(profile)?;
    let browser = crate::signin::forget_browser_profile(profile)?;
    if json {
        output::json(&json!({
            "schema": "auth-logout/v1",
            "session_removed": removed,
            "browser_profile_removed": browser,
        }));
    } else if !quiet {
        let what = match (removed, browser) {
            (true, true) => "removed the session and the Chrome profile",
            (true, false) => "removed the session",
            (false, true) => "removed the Chrome profile",
            (false, false) => "nothing was stored",
        };
        eprintln!("{what} for profile `{profile}`");
    }
    Ok(())
}

/// The profile's session and Chrome profile, removed (`profiles remove`).
/// Whether there was a session.
pub fn forget_profile(profile: &ProfileName) -> Result<bool, CliError> {
    let removed = LoginStore::open()?.delete(profile)?;
    crate::signin::forget_browser_profile(profile)?;
    Ok(removed)
}

/// `auth reset`: every stored session, the vault's key, and the kept Chrome
/// profile of every configured profile, each of which holds a session too.
/// `profiles` is the config's error when it could not be read to list them: the
/// vault is still cleared, and the run then fails saying the Chrome
/// profiles are still on disk. A partial reset prints only its error.
pub fn reset(
    profiles: Result<&[ProfileName], CliError>,
    force: bool,
    interactive: bool,
    json: bool,
    quiet: bool,
) -> Result<(), CliError> {
    pk_cli_core::confirm::require_confirmable(force, interactive, "remove every stored session")?;
    pk_cli_core::confirm::confirm(
        force,
        "Remove every stored session, the vault's key from the keychain, and every kept Chrome profile?",
    )?;
    let removed = LoginStore::open()?.clear()?;
    let profiles = match profiles {
        Ok(p) => p,
        Err(e) => {
            return Err(CliError::Other(format!(
            "removed {removed} stored session(s) and the vault's key, but the config could not be read ({}), so no \
             kept Chrome profile was removed; they are still on disk with their session cookies",
            e.message()
        ))
            .with_remedy(format!(
                "repair or restore the config (`{BIN} config path`), then run `{BIN} auth reset` again"
            )))
        }
    };
    let mut browsers = 0;
    let mut left = Vec::new();
    for p in profiles {
        match crate::signin::forget_browser_profile(p) {
            Ok(true) => browsers += 1,
            Ok(false) => {}
            Err(e) => {
                if !quiet {
                    eprintln!("warning: profile `{p}`: {}", e.message());
                }
                left.push(p.to_string());
            }
        }
    }
    if !left.is_empty() {
        return Err(CliError::Other(format!(
            "removed {removed} stored session(s), the vault's key and {browsers} Chrome profile(s), but the Chrome \
             profile of {} is still on disk",
            left.join(", ")
        ))
        .with_remedy(format!("quit its Chrome and run `{BIN} auth reset` again")));
    }
    if json {
        output::json(&json!({
            "schema": "auth-reset/v1",
            "removed": removed,
            "browser_profiles_removed": browsers,
        }));
    } else if !quiet {
        eprintln!("removed {removed} stored session(s), the vault's key and {browsers} Chrome profile(s)");
    }
    Ok(())
}

// ------------------------------------------------------------------- api

/// The reads `api` sends: the method and the path without its query, as
/// docs/api.md lists them. Every one only reads.
pub const API_READS: &[(&str, &str)] = &[
    ("POST", "/account/userInfo"),
    ("POST", "/familymgmt/members/membersinfo"),
    ("POST", "/familymgmt/members/fullaccess"),
    ("POST", "/rx-settings/printrx/load"),
    ("GET", "/rx-settings/svc/serverDateTime"),
    ("GET", "/hcimmunizationrecordsvc/svc/v1/vaccineHistory"),
    ("POST", "/hcimmunizationrecordsvc/svc/v1/recommendations"),
    ("POST", "/hcimmunizationrecordsvc/svc/v1/immunizationservices"),
];

/// The read `method path` names, checked before the vault is opened.
pub fn check_api(method: &str, path: &str, body: Option<&str>) -> Result<(&'static str, Option<Value>), CliError> {
    let m = method.to_ascii_uppercase();
    let bare = path.split('?').next().unwrap_or("");
    let Some((m, _)) = API_READS.iter().find(|(rm, rp)| *rm == m && *rp == bare) else {
        let list: Vec<String> = API_READS.iter().map(|(m, p)| format!("{m} {p}")).collect();
        return Err(CliError::Usage(format!(
            "`{method} {bare}` is not one of the reads walgreens sends: {}",
            list.join(", ")
        )));
    };
    let body = match (*m, body) {
        ("GET", Some(_)) => return Err(CliError::Usage("a GET takes no --body".into())),
        ("GET", None) => None,
        (_, Some(b)) => {
            Some(serde_json::from_str::<Value>(b).map_err(|_| CliError::Usage("--body is not JSON".into()))?)
        }
        (_, None) => Some(json!({})),
    };
    Ok((m, body))
}

/// `api`: the answer's body on stdout or to a file, its status and type on
/// stderr.
pub fn api(
    reader: &mut Reader,
    path: &str,
    body: Option<&Value>,
    out: Option<&std::path::Path>,
    quiet: bool,
) -> Result<(), CliError> {
    let a = match body {
        Some(b) => reader.post(path, b, "/")?,
        None => reader.get(path, "/")?,
    };
    if a.ok() && serde_json::from_slice::<Value>(&a.body).is_ok() {
        reader.went_through()?;
    }
    if !quiet {
        eprintln!(
            "{} {} ({} bytes)",
            a.status,
            a.content_type.as_deref().unwrap_or("no type"),
            a.body.len()
        );
    }
    match out {
        Some(p) => crate::fsutil::write_private(p, &a.body)?,
        None => {
            use std::io::Write;
            std::io::stdout()
                .write_all(&a.body)
                .map_err(|e| CliError::Other(format!("writing stdout: {e}")))?;
        }
    }
    if a.status >= 400 {
        return Err(CliError::Upstream(format!("walgreens.com answered {}", a.status)));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_session_state_is_one_word() {
        assert_eq!(session_state(false, false, false, false), "none");
        assert_eq!(session_state(true, false, true, true), "unreadable");
        assert_eq!(session_state(true, true, false, false), "stored");
        assert_eq!(session_state(true, true, false, true), "likely_ended");
        assert_eq!(session_state(true, true, true, false), "ended");
        assert_eq!(session_state(true, true, true, true), "ended");
    }

    #[test]
    fn api_sends_only_the_listed_reads() {
        assert_eq!(check_api("post", "/account/userInfo", None).unwrap().0, "POST");
        assert_eq!(
            check_api(
                "GET",
                "/hcimmunizationrecordsvc/svc/v1/vaccineHistory?source=immhist",
                None
            )
            .unwrap()
            .1,
            None
        );
        for (m, p) in [
            ("GET", "/account/userInfo"),
            ("POST", "/profile/v1/login"),
            ("DELETE", "/x"),
        ] {
            assert_eq!(check_api(m, p, None).err().unwrap().exit_code(), 2, "{m} {p}");
        }
        assert!(check_api("POST", "/account/userInfo", Some("not json")).is_err());
        assert!(check_api("GET", "/rx-settings/svc/serverDateTime", Some("{}")).is_err());
    }
}
