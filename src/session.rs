//! Where a profile's sign-in is kept: the one seam that knows.
//!
//! A [`Login`] is the Walgreens session: the cookies a signed-in browser
//! holds for walgreens.com, and the browser's User-Agent. It is kept as one
//! JSON entry per profile in walgreens's vault (`pk_cli_auth::vault`,
//! cli-common DESIGN.md §2.5): an encrypted owner-only file under
//! `~/.config/walgreens/vault/`, all under one key, the keychain item
//! `vault-key` in `piekstra.walgreens`. A run with nothing stored reads no
//! keychain item at all. No password is ever stored: the person signs in
//! in a browser (docs/api.md, "Signing in").
//!
//! [`KEYCHAIN_SERVICE_ENV`] is for the tests and the smoke run: while it is
//! set, the vault is under `$XDG_CONFIG_HOME/walgreens/vault`, which must
//! then be set, and its key is a file beside it ([`TestFileKeys`]), not a
//! keychain item. No test reads or writes the keychain.

use std::collections::BTreeMap;
use std::path::PathBuf;

use pk_cli_auth::vault::KeyStore;
use pk_cli_auth::vault::{self, Vault};
use pk_cli_config::profile::ProfileName;
use pk_cli_core::{CliError, Reason};
use pk_cli_secrets::Secret;
use serde::{Deserialize, Serialize};

use crate::cli::BIN;

/// Names the keychain service holding the vault's key instead of
/// `piekstra.walgreens`, and moves the vault under `$XDG_CONFIG_HOME`. For
/// the tests and the smoke run only.
pub const KEYCHAIN_SERVICE_ENV: &str = "WALGREENS_KEYCHAIN_SERVICE";

/// The session's cookies by name. Every value is a secret: the jar is never
/// printed, and only its names and count are ever reported.
#[derive(Default)]
pub struct Jar {
    cookies: BTreeMap<String, Secret>,
}

impl Jar {
    pub fn new() -> Jar {
        Jar::default()
    }

    /// Set (or replace) one cookie. An empty value is the site deleting it.
    pub fn set(&mut self, name: &str, value: &str) {
        let name = name.trim();
        if name.is_empty() {
            return;
        }
        if value.is_empty() {
            self.cookies.remove(name);
        } else {
            self.cookies.insert(name.to_string(), Secret::new(value.to_string()));
        }
    }

    pub fn get(&self, name: &str) -> Option<&Secret> {
        self.cookies.get(name)
    }

    pub fn contains(&self, name: &str) -> bool {
        self.cookies.contains_key(name)
    }

    pub fn len(&self) -> usize {
        self.cookies.len()
    }

    pub fn is_empty(&self) -> bool {
        self.cookies.is_empty()
    }

    /// A `Cookie` header: `name=value; ...`.
    pub fn header(&self) -> Secret {
        Secret::new(
            self.cookies
                .iter()
                .map(|(n, v)| format!("{n}={}", v.expose()))
                .collect::<Vec<_>>()
                .join("; "),
        )
    }

    /// The jar read from a `Cookie` header's `name=value; ...` form.
    pub fn from_header(header: &str) -> Jar {
        let mut jar = Jar::new();
        for pair in header.split(';') {
            if let Some((n, v)) = pair.split_once('=') {
                jar.set(n, v.trim());
            }
        }
        jar
    }

    /// The answer's `Set-Cookie` pairs, kept.
    pub fn absorb(&mut self, set: &[(String, String)]) -> bool {
        let mut changed = false;
        for (n, v) in set {
            if self.cookies.get(n.as_str()).map(Secret::expose) != Some(v.as_str()) {
                self.set(n, v);
                changed = true;
            }
        }
        changed
    }
}

/// A stored sign-in. The jar is the secret; the rest is not.
pub struct Login {
    pub jar: Jar,
    /// The User-Agent of the browser the person signed in with, sent with
    /// every read so the session sees one browser.
    pub user_agent: Option<String>,
    /// When the person signed in, RFC 3339 UTC.
    pub signed_in_at: Option<String>,
    /// When a read last went through, RFC 3339 UTC.
    pub used_at: Option<String>,
    /// When the site last refused the session (a 401 or the sign-in page),
    /// RFC 3339 UTC. Set means it has ended; a sign-in replaces the Login.
    pub refused_at: Option<String>,
}

#[derive(Serialize)]
struct EntryOut<'a> {
    cookies: BTreeMap<&'a str, &'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    user_agent: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    signed_in_at: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    used_at: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    refused_at: Option<&'a str>,
}

#[derive(Deserialize)]
struct EntryIn {
    cookies: BTreeMap<String, String>,
    #[serde(default)]
    user_agent: Option<String>,
    #[serde(default)]
    signed_in_at: Option<String>,
    #[serde(default)]
    used_at: Option<String>,
    #[serde(default)]
    refused_at: Option<String>,
}

impl Login {
    fn entry(&self) -> EntryOut<'_> {
        EntryOut {
            cookies: self.jar.cookies.iter().map(|(n, v)| (n.as_str(), v.expose())).collect(),
            user_agent: self.user_agent.as_deref(),
            signed_in_at: self.signed_in_at.as_deref(),
            used_at: self.used_at.as_deref(),
            refused_at: self.refused_at.as_deref(),
        }
    }

    fn from_entry(read: EntryIn) -> Option<Login> {
        let mut jar = Jar::new();
        for (n, v) in &read.cookies {
            jar.set(n, v);
        }
        (!jar.is_empty()).then(|| Login {
            jar,
            user_agent: read.user_agent.filter(|u| !u.is_empty()),
            signed_in_at: read.signed_in_at,
            used_at: read.used_at,
            refused_at: read.refused_at,
        })
    }
}

/// The sign-ins, one per profile.
pub struct LoginStore {
    vault: Vault,
}

impl LoginStore {
    /// The store every command uses: the vault of `piekstra.walgreens`, or
    /// with [`KEYCHAIN_SERVICE_ENV`] a test's.
    pub fn open() -> Result<LoginStore, CliError> {
        let vault = match service_override(service_env().as_deref()) {
            None => Vault::for_binary(BIN)?,
            Some(_) => {
                let dir = test_vault_dir()?;
                Vault::new(
                    TestFileKeys {
                        dir: dir.join("test-keys"),
                    },
                    dir,
                )
            }
        };
        Ok(LoginStore { vault })
    }

    /// A store over `vault`: the tests' in-memory one.
    pub fn with_vault(vault: Vault) -> LoginStore {
        LoginStore { vault }
    }

    /// The sign-in stored for the profile, `None` when none is. An entry
    /// this walgreens cannot read is an error naming the profile and the
    /// command that removes it, never what it holds.
    pub fn get(&self, profile: &ProfileName) -> Result<Option<Login>, CliError> {
        let Some(raw) = self.vault.get(&entry(profile)).map_err(|e| remedied(e, profile))? else {
            return Ok(None);
        };
        let read: EntryIn = serde_json::from_str(raw.expose()).map_err(|_| unreadable(profile))?;
        Login::from_entry(read).map(Some).ok_or_else(|| unreadable(profile))
    }

    /// The sign-in, for a command that reads the account: none stored is
    /// exit 3, with the command that stores one.
    pub fn load(&self, profile: &ProfileName) -> Result<Login, CliError> {
        self.get(profile)?.ok_or_else(|| {
            CliError::Auth(format!("no sign-in is stored for profile `{profile}`"))
                .because(Reason::NoCredential)
                .with_remedy(format!("{BIN} auth login --profile {profile}"))
        })
    }

    pub fn put(&self, profile: &ProfileName, login: &Login) -> Result<(), CliError> {
        self.vault
            .put_json(&entry(profile), &login.entry())
            .map_err(|e| remedied(e, profile))
    }

    /// Whether there was a sign-in to remove. Reads no keychain item.
    pub fn delete(&self, profile: &ProfileName) -> Result<bool, CliError> {
        self.vault.delete(&entry(profile))
    }

    /// Remove every sign-in and the vault's key (`auth reset`). How many
    /// entries were removed.
    pub fn clear(&self) -> Result<usize, CliError> {
        self.vault.clear()
    }
}

/// The vault's key as an owner-only file, for the tests and the smoke run
/// alone ([`KEYCHAIN_SERVICE_ENV`]): each `walgreens` a test runs is a new process
/// on a freshly built binary, which a keychain item would make ask for
/// approval.
struct TestFileKeys {
    dir: PathBuf,
}

impl TestFileKeys {
    fn path(&self, account: &str) -> PathBuf {
        self.dir.join(account.replace(['/', '\\'], "_"))
    }
}

impl KeyStore for TestFileKeys {
    fn get(&self, account: &str) -> Result<Option<Secret>, CliError> {
        match std::fs::read_to_string(self.path(account)) {
            Ok(v) => Ok(Some(Secret::new(v))),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(CliError::Keychain(format!("reading the test key: {e}"))),
        }
    }

    fn set(&self, account: &str, value: &Secret) -> Result<(), CliError> {
        crate::fsutil::write_private(&self.path(account), value.expose().as_bytes())
    }

    fn delete(&self, account: &str) -> Result<bool, CliError> {
        match std::fs::remove_file(self.path(account)) {
            Ok(()) => Ok(true),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
            Err(e) => Err(CliError::Keychain(format!("removing the test key: {e}"))),
        }
    }
}

/// The vault entry of a profile's sign-in.
fn entry(profile: &ProfileName) -> String {
    profile.as_str().to_string()
}

/// The vault's errors with walgreens's own commands as their remedies.
fn remedied(e: CliError, profile: &ProfileName) -> CliError {
    match e.remedy() {
        Some(vault::REMEDY_DELETE_ENTRY) => e
            .with_remedy(format!("{BIN} auth logout --profile {profile}, then sign in again"))
            .because(Reason::CredentialUnreadable),
        Some(vault::REMEDY_CLEAR) => e.with_remedy(format!(
            "{BIN} auth reset removes every stored sign-in and the key; then sign in again"
        )),
        _ => e,
    }
}

fn unreadable(profile: &ProfileName) -> CliError {
    CliError::Keychain(format!(
        "the sign-in stored for profile `{profile}` is not the shape this walgreens writes"
    ))
    .because(Reason::CredentialUnreadable)
    .with_remedy(format!("{BIN} auth logout --profile {profile}, then sign in again"))
}

/// Whether [`KEYCHAIN_SERVICE_ENV`] points the store elsewhere: a test or
/// the smoke run.
pub fn hermetic() -> bool {
    service_override(service_env().as_deref()).is_some()
}

/// A test's vault: under `$XDG_CONFIG_HOME/walgreens`, which must be set, so a test
/// never opens the owner's `~/.config/walgreens/vault`.
fn test_vault_dir() -> Result<PathBuf, CliError> {
    match std::env::var_os("XDG_CONFIG_HOME").filter(|v| !v.is_empty()) {
        Some(base) => Ok(PathBuf::from(base).join(BIN).join("vault")),
        None => Err(CliError::Usage(format!(
            "{KEYCHAIN_SERVICE_ENV} is for tests and goes with XDG_CONFIG_HOME, so a test's vault is never the \
             owner's"
        ))),
    }
}

/// The variable's value. One that is not UTF-8 still counts as set, so it
/// never falls back to the real service.
fn service_env() -> Option<String> {
    std::env::var_os(KEYCHAIN_SERVICE_ENV).map(|v| v.to_string_lossy().into_owned())
}

/// A blank value names no service.
fn service_override(value: Option<&str>) -> Option<&str> {
    value.map(str::trim).filter(|s| !s.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;
    use pk_cli_auth::vault::MemoryKeys;
    use std::sync::Arc;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("walgreens-session-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    fn home() -> ProfileName {
        ProfileName::parse("home").unwrap()
    }

    fn dummy() -> Login {
        Login {
            jar: Jar::from_header("jwt=dummy-jwt; session_id=dummy-session"),
            user_agent: Some("Mozilla/5.0 (test)".into()),
            signed_in_at: Some("2026-01-02T03:04:05Z".into()),
            used_at: None,
            refused_at: None,
        }
    }

    #[test]
    fn a_blank_service_names_none() {
        assert_eq!(service_override(None), None);
        assert_eq!(service_override(Some("  ")), None);
        assert_eq!(service_override(Some("x.hermetic")), Some("x.hermetic"));
    }

    /// One entry per profile; nothing stored reads no key, and no secret is
    /// on disk in the clear.
    #[test]
    fn each_profile_has_its_own_entry() {
        let dir = temp_dir("entries");
        let keys = Arc::new(MemoryKeys::new());
        let store = LoginStore::with_vault(Vault::new(keys.clone(), &dir));
        let work = ProfileName::parse("work").unwrap();
        assert!(store.get(&home()).unwrap().is_none());
        assert_eq!(keys.reads(), 0, "nothing stored, nothing read");

        store.put(&home(), &dummy()).unwrap();
        let read = store.get(&home()).unwrap().unwrap();
        assert_eq!(read.jar.get("jwt").map(Secret::expose), Some("dummy-jwt"));
        assert_eq!(read.jar.len(), 2);
        assert_eq!(read.user_agent.as_deref(), Some("Mozilla/5.0 (test)"));
        assert!(store.get(&work).unwrap().is_none());

        for file in std::fs::read_dir(&dir).unwrap() {
            let path = file.unwrap().path();
            if path.is_dir() {
                continue;
            }
            let text = String::from_utf8_lossy(&std::fs::read(path).unwrap()).into_owned();
            assert!(!text.contains("dummy-jwt") && !text.contains("dummy-session"));
        }
        assert!(store.delete(&home()).unwrap());
        assert!(!store.delete(&home()).unwrap());
        assert!(store.load(&home()).err().unwrap().is_auth());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn the_jar_keeps_what_the_site_sets() {
        let mut jar = Jar::from_header("a=1; b=2");
        assert!(!jar.absorb(&[("a".into(), "1".into())]));
        assert!(jar.absorb(&[("a".into(), "3".into()), ("c".into(), "4".into())]));
        assert!(jar.absorb(&[("b".into(), String::new())]), "an empty value deletes");
        assert_eq!(jar.header().expose(), "a=3; c=4");
    }

    #[test]
    fn an_unreadable_entry_is_named_not_quoted() {
        let dir = temp_dir("unreadable");
        let vault = Vault::new(MemoryKeys::new(), &dir);
        vault.put("home", &Secret::new(r#"{"token":"dummy_secret"}"#)).unwrap();
        let store = LoginStore::with_vault(vault);
        let e = store.get(&home()).err().unwrap();
        assert_eq!(e.reason(), Some(Reason::CredentialUnreadable));
        assert!(!e.to_string().contains("dummy"), "{e}");
        assert!(e.remedy().unwrap().contains("auth logout --profile home"));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
