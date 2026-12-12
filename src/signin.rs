//! The sign-in hand-off: the one seam between `auth login` and the browser.
//!
//! Walgreens' sign-in is behind Akamai's bot manager, which refuses it from
//! an HTTP client and has refused it in a Chrome with a debugging port
//! (docs/api.md, "Signing in"). So the person signs in by hand in a plain
//! Chrome window, in a Chrome profile walgreens keeps for the login, and
//! walgreens takes the session's cookies once it exists. walgreens never
//! sees the password and never fills the form.
//!
//! [`for_endpoints`] picks the implementation: the browser for the real
//! site, and for the tests' loopback site a stand-in that asks the mock for
//! the cookies a browser would have been given.

use std::time::{Duration, Instant};

use pk_cli_config::profile::{ProfileName, StorageName, StoredProfile};
use pk_cli_core::{CliError, Reason};

use crate::cli::BIN;
use crate::http::{Client, Endpoints, Request};
use crate::session::Jar;

/// The cookie the site's sign-in sets, and that a signed-in jar holds.
pub const SIGNED_IN_COOKIE: &str = "jwt";
/// The cookie domain whose cookies are the session.
pub const COOKIE_DOMAIN: &str = "walgreens.com";
/// Where the person signs in.
pub const LOGIN_URL: &str = "https://www.walgreens.com/login.jsp";

/// What a sign-in hands over: the session's cookies and the browser's
/// User-Agent.
pub struct Signed {
    pub jar: Jar,
    pub user_agent: Option<String>,
}

pub trait SignIn {
    /// One sign-in, by the person, for `profile`. Never retried: a refused
    /// sign-in raises the bot manager's risk score.
    fn sign_in(&self, profile: &StoredProfile, timeout: Duration, quiet: bool) -> Result<Signed, CliError>;
}

/// The sign-in for these endpoints.
pub fn for_endpoints(endpoints: &Endpoints) -> Box<dyn SignIn> {
    if endpoints.is_test() {
        Box::new(TestSite {
            site: endpoints.site.clone(),
        })
    } else {
        Box::new(Browser)
    }
}

/// Remove a login's kept Chrome profile (`pk_cli_browser::Launch::profile_name`,
/// named by its storage name). Whether there was one. A test run never touches
/// the real one.
pub fn forget_browser_profile(storage: &StorageName) -> Result<bool, CliError> {
    if crate::session::hermetic() {
        return Ok(false);
    }
    pk_cli_browser::forget_named_profile(BIN, storage)
        .map_err(|e| CliError::Other(format!("removing the Chrome profile: {e}")))
}

/// Every Chrome profile walgreens keeps, whichever config its login is in. A
/// test run sees none.
pub fn browser_profiles() -> Result<Vec<StorageName>, CliError> {
    if crate::session::hermetic() {
        return Ok(Vec::new());
    }
    Ok(pk_cli_browser::named_profiles(BIN)?)
}

/// Whether the login's Chrome profile exists.
pub fn browser_profile_exists(storage: &StorageName) -> bool {
    !crate::session::hermetic() && pk_cli_browser::named_profile_exists(BIN, storage).unwrap_or(false)
}

/// What `auth login` adds after a sign-in that did not finish. The browser
/// crate's message already says to run `auth login` again; a kept Chrome
/// profile that is already signed in sets no newer `jwt`, so the window
/// would wait for nothing, and `auth logout` starts it over.
pub fn again(profile: &ProfileName) -> String {
    format!(
        "if the window showed you already signed in, run `{BIN} auth logout --profile {profile}` \
         before `{BIN} auth login --profile {profile}`"
    )
}

/// The hand-off in Chrome (`pk_cli_browser`'s `sign_in_without_port`):
///
/// 1. once per Chrome profile, the profile is set to restore its session;
/// 2. Chrome opens on the sign-in page with no debugging port;
/// 3. once the profile's cookie store holds a `jwt` newer than before, that
///    Chrome is quit with SIGINT, so the session is saved;
/// 4. Chrome reopens with a port on the restored session, and the capture
///    takes the walgreens.com cookie jar once `/account/userInfo` answers
///    signed in, then closes it.
struct Browser;

impl SignIn for Browser {
    fn sign_in(&self, profile: &StoredProfile, timeout: Duration, quiet: bool) -> Result<Signed, CliError> {
        use pk_cli_browser::{capture, Capture, Confirm, HostRule, Launch, SignInWait};

        let endpoints = Endpoints::production();
        let launch = Launch::new(BIN)
            .url(LOGIN_URL)
            .profile_name(profile.storage())
            .quiet(quiet)
            .login_hint(format!("{BIN} auth login --profile {}", profile.name()))
            .sign_in_without_port(SignInWait::new(COOKIE_DOMAIN, SIGNED_IN_COOKIE));
        let host = HostRule::domain(COOKIE_DOMAIN).map_err(CliError::from)?;
        // The jar the check found signed in, with the cookies its answers
        // set: what the vault keeps, rather than the browser's copy from
        // before those reads.
        let checked: std::sync::Arc<std::sync::Mutex<Option<Jar>>> = Default::default();
        let slot = checked.clone();
        let pacer = std::sync::Mutex::new(Pacer::default());
        let check = Capture::new("Walgreens", host)
            .cookie_jar(COOKIE_DOMAIN)
            .with_user_agent()
            .confirm(move |c| {
                let mut jar = jar_of(c);
                if !jar.contains(SIGNED_IN_COOKIE) {
                    return Confirm::NotYet(format!("no `{SIGNED_IN_COOKIE}` cookie yet"));
                }
                if let Some(reason) = pacer.lock().ok().and_then(|p| p.held(Instant::now())) {
                    return Confirm::NotYet(reason);
                }
                let p = crate::wag::probe(&endpoints, &mut jar, c.user_agent());
                if let Ok(mut pc) = pacer.lock() {
                    pc.record(&p, Instant::now());
                }
                if matches!(p, crate::wag::Probe::SignedIn) {
                    if let Ok(mut s) = slot.lock() {
                        *s = Some(jar);
                    }
                }
                to_confirm(p)
            });
        match capture(launch, &check, timeout) {
            Ok(c) => {
                let jar = checked
                    .lock()
                    .ok()
                    .and_then(|mut s| s.take())
                    .unwrap_or_else(|| jar_of(&c));
                confirm(jar, c.user_agent().map(str::to_string))
            }
            Err(e) => Err(from_browser(e, profile.name(), quiet)),
        }
    }
}

/// The session check, as the capture's confirm hook answers it.
fn to_confirm(p: crate::wag::Probe) -> pk_cli_browser::Confirm {
    use pk_cli_browser::Confirm;
    match p {
        crate::wag::Probe::SignedIn => Confirm::Ready,
        crate::wag::Probe::SignedOut(reason) => Confirm::NotYet(reason),
        crate::wag::Probe::Inconclusive { reason, retry_after } => Confirm::Undecided { reason, retry_after },
        crate::wag::Probe::Failed(e) => Confirm::Fail(e),
    }
}

/// A browser error as `auth login` ends with it. A timeout or a closed
/// window is exit 3 with the way to try again; Ctrl-C ends the process
/// with the family's interrupt code, 130, as pk-cli-browser's second Ctrl-C
/// does; the rest keep the crate's own codes and messages.
fn from_browser(e: pk_cli_browser::BrowserError, profile: &ProfileName, quiet: bool) -> CliError {
    use pk_cli_browser::BrowserError;
    match e {
        BrowserError::TimedOut(m) | BrowserError::WindowClosed(m) => CliError::Auth(m)
            .because(Reason::NoCredential)
            .with_remedy(again(profile)),
        BrowserError::Canceled => {
            if !quiet {
                eprintln!("sign-in canceled; nothing was stored");
            }
            std::process::exit(INTERRUPTED)
        }
        other => other.into(),
    }
}

/// How long the capture waits after the site answers signed out before it
/// checks again: about 20 checks in the default 600 seconds, not one per
/// 3-second poll.
pub const SIGNED_OUT_PAUSE: Duration = Duration::from_secs(30);

/// Holds the capture's check back for [`SIGNED_OUT_PAUSE`] after the site
/// answers signed out, so a session it refuses is not asked about at every
/// poll. While held, the check answers the site's last reason, which is
/// what a timeout reports.
#[derive(Default)]
pub struct Pacer {
    signed_out: Option<(Instant, String)>,
}

impl Pacer {
    /// The last signed-out reason, while the pause lasts; `None` when a
    /// check may go to the site.
    pub fn held(&self, now: Instant) -> Option<String> {
        let (at, reason) = self.signed_out.as_ref()?;
        (now.duration_since(*at) < SIGNED_OUT_PAUSE).then(|| reason.clone())
    }

    /// What a check found: a signed-out answer starts the pause; any other
    /// ends it.
    pub fn record(&mut self, p: &crate::wag::Probe, now: Instant) {
        self.signed_out = match p {
            crate::wag::Probe::SignedOut(reason) => Some((now, reason.clone())),
            _ => None,
        };
    }
}

/// The exit code of a sign-in the owner interrupted with Ctrl-C.
pub const INTERRUPTED: i32 = 130;

/// The capture's walgreens.com cookies as a jar.
fn jar_of(c: &pk_cli_browser::Captured) -> Jar {
    let mut jar = Jar::new();
    for cookie in c.jar() {
        jar.set(cookie.name(), cookie.value().expose());
    }
    jar
}

/// The tests' site: its `/__test/browser-sign-in` answers with the cookies
/// the person's browser would hold after signing in.
struct TestSite {
    site: String,
}

impl SignIn for TestSite {
    fn sign_in(&self, _profile: &StoredProfile, _timeout: Duration, _quiet: bool) -> Result<Signed, CliError> {
        let url = format!("{}/__test/browser-sign-in", self.site);
        let a = Client::new(None)?.send(Request::get(&url))?;
        let mut jar = Jar::new();
        jar.absorb(&a.cookies);
        confirm(jar, None)
    }
}

/// A capture is a sign-in only when it holds the sign-in cookie.
pub fn confirm(jar: Jar, user_agent: Option<String>) -> Result<Signed, CliError> {
    if !jar.contains(SIGNED_IN_COOKIE) {
        return Err(CliError::Auth("the browser holds no Walgreens sign-in".into()).because(Reason::NoCredential));
    }
    Ok(Signed { jar, user_agent })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wag::Probe;
    use pk_cli_browser::{BrowserError, Confirm};

    fn home() -> ProfileName {
        ProfileName::parse("home").unwrap()
    }

    #[test]
    fn the_session_check_maps_onto_the_capture() {
        assert!(matches!(to_confirm(Probe::SignedIn), Confirm::Ready));
        assert!(matches!(to_confirm(Probe::SignedOut("401".into())), Confirm::NotYet(_)));
        assert!(matches!(
            to_confirm(Probe::Inconclusive {
                reason: "429".into(),
                retry_after: None
            }),
            Confirm::Undecided { .. }
        ));
        assert!(matches!(
            to_confirm(Probe::Failed(CliError::Upstream("418".into()))),
            Confirm::Fail(_)
        ));
    }

    #[test]
    fn an_unfinished_sign_in_is_exit_3_and_says_how_to_try_again() {
        for e in [
            BrowserError::TimedOut("timed out".into()),
            BrowserError::WindowClosed("closed".into()),
        ] {
            let e = from_browser(e, &home(), true);
            assert_eq!(e.exit_code(), 3);
            let remedy = e.remedy().unwrap();
            assert!(remedy.contains("auth logout --profile home"), "{remedy}");
            assert!(!remedy.contains("again"), "the crate's message says it: {remedy}");
        }
        assert_eq!(
            from_browser(BrowserError::Undecided("5xx".into()), &home(), true).exit_code(),
            5
        );
        assert_eq!(
            from_browser(BrowserError::ProfileInUse("busy".into()), &home(), true).exit_code(),
            1
        );
    }

    #[test]
    fn a_signed_out_answer_holds_the_next_check_back() {
        let t0 = Instant::now();
        let mut p = Pacer::default();
        assert_eq!(p.held(t0), None, "the first check goes");
        p.record(&Probe::SignedOut("the account page answered 401".into()), t0);
        let within = t0 + SIGNED_OUT_PAUSE - Duration::from_secs(1);
        assert_eq!(p.held(within).as_deref(), Some("the account page answered 401"));
        assert_eq!(p.held(t0 + SIGNED_OUT_PAUSE), None, "it goes again after the pause");
        for other in [
            Probe::SignedIn,
            Probe::Inconclusive {
                reason: "429".into(),
                retry_after: None,
            },
        ] {
            p.record(&Probe::SignedOut("401".into()), t0);
            p.record(&other, t0);
            assert_eq!(p.held(t0), None);
        }
    }

    #[test]
    fn a_jar_without_the_sign_in_cookie_is_no_sign_in() {
        assert_eq!(confirm(Jar::from_header("bm_sv=x"), None).err().unwrap().exit_code(), 3);
        assert!(confirm(Jar::from_header("jwt=x"), None).is_ok());
    }
}
