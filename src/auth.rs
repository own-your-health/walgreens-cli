//! `auth login`, `auth status`, `auth logout`, `auth reset`, and `api`.

use std::time::Duration;

use pk_cli_auth::profile::{browser_signin, remove_with_browser};
use pk_cli_auth::refresh_lock::RefreshLock;
use pk_cli_auth::vault::{Held, KEY_UNUSABLE};
use pk_cli_auth::{AuthLogin, AuthMethod, AuthStatus};
use pk_cli_config::profile::command::DropEntry;
use pk_cli_config::profile::leftovers::{Leftover, Leftovers, LeftoversArgs};
use pk_cli_config::profile::{ProfileName, Profiles, StorageName, StoredProfile};
use pk_cli_core::{output, CliError};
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

/// `load` reads the profiles as they are now: a sign-in whose profile was
/// removed meanwhile stores nothing.
pub fn login(
    cmd: &LoginCmd,
    signed_in: &StoredProfile,
    json: bool,
    quiet: bool,
    load: impl Fn() -> Result<Profiles, CliError>,
) -> Result<(), CliError> {
    if cmd.timeout == 0 {
        return Err(CliError::Usage("--timeout must be at least 1 second".into()));
    }
    login_in(
        &LoginStore::open()?,
        &Endpoints::current()?,
        cmd,
        signed_in,
        json,
        quiet,
        load,
    )
}

/// [`login`] with its arguments checked, into `store`.
pub(crate) fn login_in(
    store: &LoginStore,
    endpoints: &Endpoints,
    cmd: &LoginCmd,
    signed_in: &StoredProfile,
    json: bool,
    quiet: bool,
    load: impl Fn() -> Result<Profiles, CliError>,
) -> Result<(), CliError> {
    let profile = signed_in.name();
    // Before the site is asked or a window opens, so no sign-in is spent on a
    // session that would not be stored.
    store.before_signin()?;
    // A session that still works is kept: in a Chrome profile that is still
    // signed in no new sign-in cookie would appear, and the window would
    // wait for nothing. Only a signed-out answer opens it.
    // An entry that can never be read is replaced by the new sign-in.
    let stored = match store.held(signed_in)? {
        Held::Nothing => None,
        Held::Is(login) => Some(login),
        Held::Lost(e) => {
            if !quiet {
                eprintln!("warning: {}; a new sign-in replaces it", e.message());
            }
            None
        }
    };
    if let Some(mut stored) = stored {
        let ua = stored.user_agent.clone();
        match crate::wag::probe(endpoints, &mut stored.jar, ua.as_deref()) {
            crate::wag::Probe::SignedIn => {
                stored.used_at = Some(crate::time::now_rfc3339());
                stored.refused_at = None;
                store.put_back(&load, signed_in, &stored, |_| stored.copy())?;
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
                // The stored cookies stay as they were.
                store.put_back(&load, signed_in, &stored, |mut kept| {
                    kept.refused_at = Some(crate::time::now_rfc3339());
                    kept
                })?;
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
    let timeout = Duration::from_secs(cmd.timeout);
    let (now, cookies) = browser_signin(
        &store.lock,
        &load,
        signed_in,
        || crate::signin::for_endpoints(endpoints).sign_in(signed_in, timeout, quiet),
        |_, signed| {
            let now = crate::time::now_rfc3339();
            let cookies = signed.jar.len();
            let login = Login {
                jar: signed.jar,
                user_agent: signed.user_agent,
                signed_in_at: Some(now.clone()),
                used_at: None,
                refused_at: None,
            };
            store.put(signed_in, &login).map(|()| (now, cookies))
        },
        crate::signin::forget_browser_profile,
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

/// Whether the profile has an entry, and the login in it. A key that was not
/// given or is lost is an error: neither says the profile is signed out. A
/// damaged entry is there, with no login to read and a warning.
fn held_by(store: &LoginStore, profile: &StoredProfile, quiet: bool) -> Result<(bool, Option<Login>), CliError> {
    Ok(match store.held(profile)? {
        Held::Nothing => (false, None),
        Held::Is(login) => (true, Some(login)),
        Held::Lost(e) if e.reason() == Some(KEY_UNUSABLE) => return Err(e),
        Held::Lost(e) => {
            if !quiet {
                eprintln!("warning: {}", e.message());
            }
            (true, None)
        }
    })
}

/// `auth status`: local facts only, no request.
pub fn status(stored_profile: &StoredProfile, json: bool, quiet: bool) -> Result<(), CliError> {
    let profile = stored_profile.name();
    let (stored, login) = held_by(&LoginStore::open()?, stored_profile, quiet)?;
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
    let browser_profile = crate::signin::browser_profile_exists(stored_profile.storage());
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

pub fn logout(profile: &StoredProfile, json: bool, quiet: bool) -> Result<(), CliError> {
    let store = LoginStore::open()?;
    let forget = Some(|| crate::signin::forget_browser_profile(profile.storage()));
    let done = run_logout(&store.lock, || store.delete(profile), forget, profile.name())?;
    let (removed, browser) = (done.session_removed, done.browser_profile_removed.unwrap_or(false));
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
        eprintln!("{what} for profile `{}`", profile.name());
    }
    Ok(())
}

/// What `auth logout` removed.
#[derive(Debug, PartialEq, Eq)]
struct LoggedOut {
    session_removed: bool,
    browser_profile_removed: Option<bool>,
}

fn session_said(removed: bool) -> &'static str {
    match removed {
        true => "the session was removed",
        false => "no session was stored",
    }
}

fn profile_said(removed: Option<bool>) -> &'static str {
    match removed {
        Some(true) => "the browser profile was removed",
        _ => "no browser profile was kept",
    }
}

/// `auth logout`'s two removals: the session first, under `lock`, then the
/// browser profile (`None` leaves it alone). A session that could not be
/// deleted stops it, with the browser profile left too. One that was deleted
/// while another process kept the lock does not: the browser profile goes as
/// well, and the error is then the lock's, since a command that is finishing
/// can store the session again. The removals are passed in, so a test never
/// removes the owner's session or profile.
fn run_logout(
    lock: &RefreshLock,
    delete_session: impl Fn() -> Result<bool, CliError>,
    forget_profile: Option<impl FnOnce() -> Result<bool, CliError>>,
    who: &ProfileName,
) -> Result<LoggedOut, CliError> {
    let again = format!("run `{BIN} auth logout --profile {who}` again");
    let gone = lock
        .forget_settling(delete_session, || Ok(()))
        .map_err(|e| match e.remedy() {
            None => e
                .with_note("the browser profile was left in place")
                .with_remedy(again.clone()),
            // That remedy is for the cause: what is left to do goes before it.
            Some(_) => e.with_note(format_args!("the browser profile was left in place; {again}")),
        })?;
    let session_removed = gone.found || gone.again.unwrap_or(false);
    let browser = forget_profile.map(|forget| forget()).transpose();
    match (gone.unsettled, browser) {
        (None, Ok(browser_profile_removed)) => Ok(LoggedOut {
            session_removed,
            browser_profile_removed,
        }),
        (None, Err(e)) => Err(e.with_remedy(format!(
            "{}; the browser profile is all that is left: {again}",
            session_said(session_removed)
        ))),
        (Some(e), Ok(browser)) => Err(e.with_remedy(format!("{}; {again}", profile_said(browser)))),
        (Some(e), Err(browser)) => Err(e
            .with_note(format_args!(
                "the browser profile is still on this machine and may hold its session: {browser}"
            ))
            .with_remedy(again)),
    }
}

/// `profiles remove`: refused while Chrome is open on the profile or the
/// keychain is out of reach, with everything in place; `drop_entry` takes the
/// profile out of the config under the lock.
pub fn remove_login(gone: &StoredProfile, drop_entry: DropEntry<'_>) -> Result<(), CliError> {
    remove_from(
        &LoginStore::open()?,
        gone,
        crate::signin::forget_browser_profile,
        drop_entry,
    )
}

/// [`remove_login`] over `store`. It reads no keychain item.
pub(crate) fn remove_from(
    store: &LoginStore,
    gone: &StoredProfile,
    forget_browser: impl Fn(&StorageName) -> Result<bool, CliError>,
    drop_entry: DropEntry<'_>,
) -> Result<(), CliError> {
    let check = || store.reachable();
    remove_with_browser(
        &store.lock,
        gone,
        check,
        forget_browser,
        || store.delete(gone),
        drop_entry,
    )
    .map(drop)
}

/// What `profiles leftovers` looks at: the vault, and the Chrome profiles.
pub fn leftovers(args: &LeftoversArgs, found: &mut Leftovers) -> Result<(), CliError> {
    LoginStore::open()?.leftovers(args, found)?;
    for storage in crate::signin::browser_profiles()? {
        found.browser_profile(storage);
    }
    Ok(())
}

/// The steps that can refuse come first, with everything then left in place:
/// the keychain, then the browser profile (a Chrome still open on it).
pub fn remove_leftover(left: &Leftover) -> Result<(), CliError> {
    remove_leftover_from(&LoginStore::open()?, left, crate::signin::forget_browser_profile)
}

/// [`remove_leftover`] over `store`.
fn remove_leftover_from(
    store: &LoginStore,
    left: &Leftover,
    forget_browser: impl Fn(&StorageName) -> Result<bool, CliError>,
) -> Result<(), CliError> {
    if left.entries > 0 {
        store.read_key()?;
    }
    forget_browser(&left.storage_name)?;
    store.remove_leftover(left)
}

// ----------------------------------------------------------------- reset

/// What `auth reset` asks. One vault serves every `--config`, so it names
/// how many sessions no profile of this one has, when the vault can be
/// listed without a keychain dialog; its key is often why one resets it.
fn reset_question(store: &LoginStore, load: impl FnOnce() -> Result<Profiles, CliError>) -> String {
    let quietly = LeftoversArgs {
        no_dialog: true,
        ..Default::default()
    };
    let others = load().and_then(|profiles| {
        let mut found = Leftovers::new(BIN, &profiles)?;
        store.leftovers(&quietly, &mut found)?;
        Ok(found.list().leftovers.iter().map(|l| l.entries).sum::<usize>())
    });
    let others = match others {
        Ok(0) | Err(_) => String::new(),
        Ok(1) => ", 1 of them of no profile in this config".into(),
        Ok(n) => format!(", {n} of them of no profile in this config"),
    };
    format!(
        "Remove every stored session in {BIN}'s vault{others}, the vault's key from the keychain, and every kept \
         Chrome profile? Every --config shares them. Walgreens is not told. Each profile signs in again after"
    )
}

/// `auth reset`: every stored session, the vault's key, and every kept Chrome
/// profile, each of which holds a session too, whichever `--config` they are
/// of. A partial reset prints only its error.
pub fn reset(
    force: bool,
    interactive: bool,
    json: bool,
    quiet: bool,
    load: impl FnOnce() -> Result<Profiles, CliError>,
) -> Result<(), CliError> {
    pk_cli_core::confirm::require_confirmable(force, interactive, "remove every --config's stored sessions")?;
    let store = LoginStore::open()?;
    if !force {
        pk_cli_core::confirm::confirm(force, &reset_question(&store, load))?;
    }
    let removed = store.clear()?;
    let kept = crate::signin::browser_profiles().map_err(|e| {
        e.with_note(format_args!(
            "{removed} stored session(s) and the vault's key were removed, and no kept Chrome profile was"
        ))
    })?;
    let mut browsers = 0;
    let mut left = Vec::new();
    for storage in kept {
        match crate::signin::forget_browser_profile(&storage) {
            Ok(true) => browsers += 1,
            Ok(false) => {}
            Err(e) => {
                if !quiet {
                    eprintln!("warning: `{storage}`: {}", e.message());
                }
                left.push(storage.to_string());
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

    use pk_cli_auth::vault::{MemoryKeys, Refusal, Vault};
    use pk_cli_secrets::Secret;
    use std::cell::Cell;
    use std::sync::Arc;

    /// A folder of the test's own, not made yet.
    fn temp_dir(tag: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("{BIN}-auth-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    fn dummy_session() -> Login {
        Login {
            jar: crate::session::Jar::from_header("jwt=dummy"),
            user_agent: None,
            signed_in_at: Some("2026-01-02T03:04:05Z".into()),
            used_at: None,
            refused_at: None,
        }
    }

    fn adult1() -> ProfileName {
        ProfileName::parse("adult1").unwrap()
    }

    /// A profile a release from before storage names added.
    fn stored(name: &str) -> StoredProfile {
        let profiles: Profiles = serde_json::from_str(&format!(r#"{{"{name}":{{}}}}"#)).unwrap();
        profiles.stored(&ProfileName::parse(name).unwrap()).unwrap()
    }

    /// One vault serves every `--config`: the question says so, with how many
    /// sessions are of no profile here. Counting them asks the person nothing:
    /// with a keychain that would show a dialog, the number is left out.
    #[test]
    fn a_reset_says_what_it_takes_from_other_configs() {
        let dir = temp_dir("reset");
        let keys = Arc::new(MemoryKeys::new());
        let open = || LoginStore::with_vault(Vault::new(keys.clone(), dir.join("vault")));
        let profiles = |names: &str| -> Profiles { serde_json::from_str(names).unwrap() };
        for name in ["adult1", "adult2"] {
            open().put(&stored(name), &dummy_session()).unwrap();
        }
        let both = profiles(r#"{"adult1":{},"adult2":{}}"#);
        let asked = reset_question(&open(), || Ok(both));
        assert!(!asked.contains("of them"), "{asked}");
        let one = || Ok(profiles(r#"{"adult1":{}}"#));
        let asked = reset_question(&open(), one);
        assert!(asked.contains("vault, 1 of them of no profile"), "{asked}");

        keys.refuse(Refusal::Denied);
        let reads = keys.reads();
        let asked = reset_question(&open(), one);
        assert!(!asked.contains("of them"), "{asked}");
        assert!(asked.contains("Every --config shares them"), "{asked}");
        assert_eq!(keys.reads(), reads, "a dialog");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// `auth status` of an entry that does not read: it is there, and not signed
    /// in. Another profile's is not touched by it.
    #[test]
    fn a_damaged_entry_is_stored_and_not_signed_in() {
        let dir = temp_dir("damaged");
        let keys = Arc::new(MemoryKeys::new());
        let open = || LoginStore::with_vault(Vault::new(keys.clone(), dir.join("vault")));
        for name in ["adult1", "adult2"] {
            open().put(&stored(name), &dummy_session()).unwrap();
        }
        let vault = Vault::new(keys.clone(), dir.join("vault"));
        vault.put("adult1", &Secret::new("not-a-session")).unwrap();
        let of = |name: &str| held_by(&open(), &stored(name), true).unwrap();
        assert!(matches!(of("adult1"), (true, None)));
        assert!(matches!(of("adult2"), (true, Some(_))));
        assert!(matches!(of("adult3"), (false, None)));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A keychain that does not give the key has lost nothing: a new sign-in
    /// and the removal of a leftover stop before the browser or stdin is
    /// touched, with every file as it was, also for a profile with no session
    /// beside another's, and `auth status` has the error. `auth logout` and
    /// `profiles remove` read no key, and stop only where nothing can be
    /// deleted.
    #[test]
    fn a_keychain_that_does_not_give_the_key_stops_with_nothing_changed() {
        let dir = temp_dir("refused");
        let keys = Arc::new(MemoryKeys::new());
        let open = || LoginStore::with_vault(Vault::new(keys.clone(), dir.join("vault")));
        let profiles: Profiles = serde_json::from_str(r#"{"adult1":{},"adult3":{}}"#).unwrap();
        let (held, new) = (stored("adult1"), stored("adult3"));
        // Asking the site whether the stored session works would be exit 5, with
        // no keychain reason: nothing listens there.
        let nowhere = Endpoints {
            site: "http://127.0.0.1:9".into(),
        };
        let cmd = {
            use clap::Parser;
            let words = ["walgreens", "auth", "login"];
            match crate::cli::Cli::try_parse_from(words).unwrap().command {
                crate::cli::Command::Auth(crate::cli::AuthCmd::Login(cmd)) => cmd,
                _ => panic!("not auth login"),
            }
        };
        let sign_in =
            |who: &StoredProfile| login_in(&open(), &nowhere, &cmd, who, false, true, || Ok(profiles.clone()));
        for name in ["adult1", "adult2"] {
            open().put(&stored(name), &dummy_session()).unwrap();
        }
        let left = Leftover {
            storage_name: StorageName::parse("adult2").unwrap(),
            entries: 1,
            browser_profile: true,
            files: 0,
        };
        let files = || {
            let all = std::fs::read_dir(dir.join("vault")).unwrap();
            let mut all: Vec<_> = all.map(|f| f.unwrap().path()).collect();
            all.sort();
            let read = |f: std::path::PathBuf| (f.clone(), std::fs::read(f).unwrap());
            all.into_iter().map(read).collect::<Vec<_>>()
        };
        let before = files();
        let touched = |_: &StorageName| -> Result<bool, CliError> { panic!("the browser profile was touched") };
        let stays = || -> Result<(), CliError> { panic!("the config entry was dropped") };
        let refusals = Refusal::ALL.map(Some).into_iter().chain([None]);
        for (how, code) in refusals.zip([1, 3, 3, 5]) {
            match how {
                Some(how) => keys.refuse(how),
                None => keys.cut_off(),
            }
            let logout = |forget: &dyn Fn(&StorageName) -> Result<bool, CliError>| {
                let store = open();
                let forget = || forget(held.storage());
                run_logout(&store.lock, || store.delete(&held), Some(forget), held.name())
            };
            match how {
                // No key is read, so it goes through.
                Some(_) => {
                    let done = logout(&|_| Ok(true)).unwrap();
                    assert!(done.session_removed && done.browser_profile_removed == Some(true));
                    assert_eq!(files().len(), before.len() - 1);
                    for (path, bytes) in &before {
                        std::fs::write(path, bytes).unwrap();
                    }
                }
                None => {
                    let e = logout(&touched).unwrap_err();
                    assert_eq!((e.exit_code(), files()), (code, before.clone()));
                    let e = remove_from(&open(), &held, touched, &stays).unwrap_err();
                    assert_eq!((e.exit_code(), files()), (code, before.clone()));
                }
            }
            let stopped = [
                sign_in(&held).unwrap_err(),
                sign_in(&new).unwrap_err(),
                held_by(&open(), &held, true).err().unwrap(),
                remove_leftover_from(&open(), &left, touched).unwrap_err(),
            ];
            for e in stopped {
                assert!(e.key_not_given(), "{how:?}: {e}");
                assert_eq!((e.exit_code(), files()), (code, before.clone()), "{how:?}: {e}");
            }
            keys.reconnect();
        }
        remove_leftover_from(&open(), &left, |_| Ok(true)).unwrap();
        assert_eq!(files().len(), before.len() - 1);
        // With the key lost nothing could be stored: each names the way out.
        keys.forget();
        let before = files();
        let mut found = Leftovers::new(BIN, &profiles).unwrap();
        let listed = open().leftovers(&LeftoversArgs::default(), &mut found);
        let lost = [
            sign_in(&held),
            sign_in(&new),
            remove_leftover_from(&open(), &left, touched),
            listed,
        ];
        for e in lost.map(Result::unwrap_err) {
            assert_eq!((e.exit_code(), files()), (1, before.clone()));
            assert!(e.remedy().unwrap().starts_with("walgreens auth reset"), "{e}");
        }
        let e = held_by(&open(), &held, true).err().unwrap();
        assert!(e.remedy().unwrap().starts_with("walgreens auth reset"), "{e}");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// `profiles remove` needs no key: with it lost, the profile's session and
    /// config entry go, and another profile's session stays.
    #[test]
    fn removing_a_profile_needs_no_key() {
        let dir = temp_dir("remove");
        let keys = Arc::new(MemoryKeys::new());
        let open = || LoginStore::with_vault(Vault::new(keys.clone(), dir.join("vault")));
        for name in ["adult1", "adult2"] {
            open().put(&stored(name), &dummy_session()).unwrap();
        }
        keys.forget();
        let (reads, dropped) = (keys.reads(), Cell::new(false));
        let drop_entry = || {
            dropped.set(true);
            Ok(())
        };
        remove_from(&open(), &stored("adult1"), |_| Ok(true), &drop_entry).unwrap();
        assert!(dropped.get());
        assert_eq!(keys.reads(), reads);
        assert!(matches!(open().held(&stored("adult1")).unwrap(), Held::Nothing));
        assert!(matches!(open().held(&stored("adult2")).unwrap(), Held::Lost(_)));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A session that was deleted while another process kept the refresh lock:
    /// the browser profile goes too, and the error is the lock's, also when a
    /// Chrome open on the browser profile keeps that. A session that stayed
    /// keeps the browser profile, and the error names the command to run again.
    #[test]
    fn a_logout_without_the_lock_removes_the_browser_profile_too() {
        let lock = RefreshLock::for_test().wait_at_most(Duration::from_millis(50));
        let again = format!("{BIN} auth logout --profile adult1");
        let forgotten = Cell::new(false);
        let browser = || {
            forgotten.set(true);
            Ok(true)
        };
        let held = |f: &dyn Fn() -> Result<LoggedOut, CliError>| RefreshLock::at(lock.path()).hold(|| Ok(f())).unwrap();
        let e = held(&|| run_logout(&lock, || Ok(true), Some(browser), &adult1())).unwrap_err();
        assert_eq!(e.exit_code(), 5, "{e}");
        assert!(forgotten.replace(false), "the browser profile stayed");
        let remedy = e.remedy().unwrap();
        assert!(
            remedy.contains("the browser profile was removed") && remedy.contains(&again),
            "{remedy}"
        );

        let in_use = || Err(CliError::Other("a Chrome has it".into()));
        let e = held(&|| run_logout(&lock, || Ok(true), Some(in_use), &adult1())).unwrap_err();
        assert_eq!(e.exit_code(), 5, "{e}");
        assert!(e.message().contains("still on this machine"), "{e}");
        assert!(e.remedy().unwrap().contains(&again), "{e}");

        // A cause with a remedy of its own keeps it, and what is left is said too.
        for own in [None, Some("unlock the keychain")] {
            let stays = || {
                let e = CliError::Other("deleting the entry: no".into());
                Err(own.into_iter().fold(e, |e, own| e.with_remedy(own)))
            };
            let e = run_logout(&lock, stays, Some(browser), &adult1()).unwrap_err();
            assert!(!forgotten.get());
            assert!(e.message().contains("the browser profile was left in place"), "{e}");
            assert!(e.to_string().contains(&again), "{e}");
            assert!(own.is_none_or(|own| e.remedy() == Some(own)), "{e}");
        }
    }
}
