//! Where a profile's sign-in is kept: the one seam that knows.
//!
//! A [`Login`] is the Walgreens session: the cookies a signed-in browser
//! holds for walgreens.com, and the browser's User-Agent. It is kept as one
//! JSON entry per profile, named by the profile's storage name, which a rename
//! leaves alone, in walgreens's vault (`pk_cli_auth::vault`,
//! cli-common DESIGN.md §2.5): an encrypted owner-only file under
//! `~/.config/walgreens/vault/`, all under one key, the keychain item
//! `vault-key` in `piekstra.walgreens`. A run with nothing stored reads no
//! keychain item, except `auth login`, which reads the key when an earlier
//! sign-in left one. No password is ever stored: the person signs in
//! in a browser (docs/api.md, "Signing in").
//!
//! [`KEYCHAIN_SERVICE_ENV`] is for the tests and the smoke run: while it is
//! set, the vault is under `$XDG_CONFIG_HOME/walgreens/vault`, which must
//! then be set, and its key is a keychain item of that service. In a build with
//! the feature `test-keys` alone, which no release has, [`TEST_KEYS_ENV`] puts
//! the key in a file beside the vault instead (`TestFileKeys`). No variable
//! moves the key of an installed `walgreens` into a file. No test reads or
//! writes the keychain.

use std::collections::BTreeMap;
use std::path::PathBuf;

use pk_cli_auth::profile::{store_renewal, vault_leftovers};
use pk_cli_auth::refresh_lock::RefreshLock;
#[cfg(feature = "test-keys")]
use pk_cli_auth::vault::KeyStore;
use pk_cli_auth::vault::{Held, KeyState, Vault, KEY_UNUSABLE};
use pk_cli_config::profile::leftovers::{Leftover, Leftovers, LeftoversArgs};
use pk_cli_config::profile::{ProfileName, Profiles, StorageName, StoredProfile};
use pk_cli_core::{CliError, Reason};
use pk_cli_secrets::Secret;
use serde::{Deserialize, Serialize};

use crate::cli::BIN;

/// Names the keychain service holding the vault's key instead of
/// `piekstra.walgreens`, and moves the vault under `$XDG_CONFIG_HOME`. For
/// the tests and the smoke run only.
pub const KEYCHAIN_SERVICE_ENV: &str = "WALGREENS_KEYCHAIN_SERVICE";

/// With [`KEYCHAIN_SERVICE_ENV`], in a build with the feature `test-keys`: the
/// vault's key in a file beside the vault. Read by no release.
#[cfg(feature = "test-keys")]
pub const TEST_KEYS_ENV: &str = "WALGREENS_TEST_KEYS";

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
    /// Whether `stored` is this sign-in still, whatever a read of it changed
    /// since. A newer one can be another account's.
    pub fn same_sign_in(&self, stored: &Login) -> bool {
        self.signed_in_at == stored.signed_in_at
    }

    pub(crate) fn copy(&self) -> Login {
        Login {
            jar: Jar {
                cookies: self
                    .jar
                    .cookies
                    .iter()
                    .map(|(n, v)| (n.clone(), Secret::new(v.expose())))
                    .collect(),
            },
            user_agent: self.user_agent.clone(),
            signed_in_at: self.signed_in_at.clone(),
            used_at: self.used_at.clone(),
            refused_at: self.refused_at.clone(),
        }
    }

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
    /// Held around every write and removal of a sign-in.
    pub lock: RefreshLock,
}

impl LoginStore {
    /// The store every command uses: the vault of `piekstra.walgreens`, or
    /// with [`KEYCHAIN_SERVICE_ENV`] a test's.
    pub fn open() -> Result<LoginStore, CliError> {
        let vault = match service_override(service_env().as_deref()) {
            None => Vault::for_binary(BIN)?,
            #[cfg(feature = "test-keys")]
            Some(_) if std::env::var_os(TEST_KEYS_ENV).is_some_and(|v| !v.is_empty()) => {
                let dir = test_vault_dir()?;
                Vault::new(
                    TestFileKeys {
                        dir: dir.join("test-keys"),
                    },
                    dir,
                )
            }
            Some(service) => Vault::new(pk_cli_secrets::CredentialStore::new(service), test_vault_dir()?),
        };
        let lock = match hermetic() {
            false => RefreshLock::for_binary(BIN)?,
            true => lock_beside(&vault),
        };
        Ok(LoginStore { vault, lock })
    }

    /// The vault, for `auth reset` (`pk_cli_auth::reset::Reset`) and `auth key`.
    pub fn vault(&self) -> &Vault {
        &self.vault
    }

    /// A store over `vault`: the tests' in-memory one.
    pub fn with_vault(vault: Vault) -> LoginStore {
        let lock = lock_beside(&vault);
        LoginStore { vault, lock }
    }

    /// What is stored for the profile. An entry that can never be read is
    /// [`Held::Lost`], which names the profile and the command that removes it,
    /// never what it holds. A keychain that did not give the key is an error:
    /// the entry is fine, and the same command works later.
    pub fn held(&self, profile: &StoredProfile) -> Result<Held<Login>, CliError> {
        let read = |raw: &Secret| Ok(serde_json::from_str(raw.expose()).ok().and_then(Login::from_entry));
        let held = self.vault.held(entry(profile), read)?;
        Ok(held.map_lost(|e| remedied(e, profile.name())))
    }

    /// [`held`](Self::held), with a lost entry as an error.
    pub fn get(&self, profile: &StoredProfile) -> Result<Option<Login>, CliError> {
        self.held(profile)?.into_result()
    }

    /// The sign-in, for a command that reads the account: none stored is
    /// exit 3, with the command that stores one.
    pub fn load(&self, profile: &StoredProfile) -> Result<Login, CliError> {
        let name = profile.name();
        self.get(profile)?.ok_or_else(|| {
            CliError::Auth(format!("no sign-in is stored for profile `{name}`"))
                .because(Reason::NoCredential)
                .with_remedy(format!("{BIN} auth login --profile {name}"))
        })
    }

    pub fn put(&self, profile: &StoredProfile, login: &Login) -> Result<(), CliError> {
        self.vault.put_json(entry(profile), &login.entry()).map_err(lost_key)
    }

    /// Whether a sign-in could be stored, asked before one starts: the lock is
    /// free and the keychain gives the vault's key.
    pub fn before_signin(&self) -> Result<(), CliError> {
        self.vault.before_signin().map_err(lost_key)?;
        self.lock.before_signin()
    }

    /// Store what a command made of `seen`, the sign-in it read before, under
    /// the lock. Only while the stored one is that sign-in still and the
    /// profile is configured (`load` reads the profiles as they are now): a
    /// newer sign-in, which can be another account's, is never written over.
    /// Whether it wrote.
    pub fn put_back(
        &self,
        load: impl FnOnce() -> Result<Profiles, CliError>,
        profile: &StoredProfile,
        seen: &Login,
        change: impl FnOnce(Login) -> Login,
    ) -> Result<bool, CliError> {
        self.lock.hold(|| match self.get(profile)? {
            Some(stored) if seen.same_sign_in(&stored) => {
                store_renewal(load, profile, |_| self.put(profile, &change(stored)))?;
                Ok(true)
            }
            _ => Ok(false),
        })
    }

    /// Delete the profile's sign-in, which is all walgreens keeps for it in
    /// the vault. Whether there was one. By name, so it needs no key:
    /// `profiles remove` and `auth logout` work with the key lost and raise no
    /// keychain dialog.
    pub fn delete(&self, profile: &StoredProfile) -> Result<bool, CliError> {
        self.vault.delete(entry(profile))
    }

    /// Exit 5 when the keychain is out of reach, where [`delete`](Self::delete)
    /// would refuse. It reads no key.
    pub fn reachable(&self) -> Result<(), CliError> {
        self.vault.reachable()
    }

    /// The vault's part of `profiles leftovers`. walgreens's entries are the
    /// bare storage names, which the library, looking for `<storage name>/…`,
    /// does not count.
    pub fn leftovers(&self, args: &LeftoversArgs, found: &mut Leftovers) -> Result<(), CliError> {
        vault_leftovers(&self.vault, args, &[], found).map_err(lost_key)?;
        for name in self.vault.names().map_err(lost_key)? {
            if let Ok(storage) = StorageName::parse(&name) {
                found.entry(storage);
            }
        }
        Ok(())
    }

    /// Read the vault's key, which the removal of a leftover needs: lost or
    /// not given, nothing of it goes.
    pub fn read_key(&self) -> Result<(), CliError> {
        match self.vault.read_key()? {
            KeyState::Lost(e) => Err(lost_key(e)),
            KeyState::NoEntries | KeyState::Read => Ok(()),
        }
    }

    /// Delete the entry counted in `left`, which no profile has.
    pub fn remove_leftover(&self, left: &Leftover) -> Result<(), CliError> {
        self.lock.forget(|| match left.entries {
            0 => Ok(false),
            _ => self.vault.delete(left.storage_name.as_str()),
        })?;
        Ok(())
    }

    /// Remove every session and the vault's key, for every `--config`
    /// (`auth reset`), and say how many entries went. Through the lock, as
    /// every removal is, so a command that is finishing cannot put its session
    /// back.
    pub fn clear(&self) -> Result<usize, CliError> {
        self.lock.forget(|| self.vault.clear())
    }
}

/// The vault's key as an owner-only file, for the black-box tests alone
/// ([`TEST_KEYS_ENV`], in a build with the feature `test-keys`): each `walgreens` a test runs is a new process
/// on a freshly built binary, which a keychain item would make ask for
/// approval.
#[cfg(feature = "test-keys")]
struct TestFileKeys {
    dir: PathBuf,
}

#[cfg(feature = "test-keys")]
impl TestFileKeys {
    fn path(&self, account: &str) -> PathBuf {
        self.dir.join(account.replace(['/', '\\'], "_"))
    }
}

#[cfg(feature = "test-keys")]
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

/// The vault entry of a profile's sign-in: its storage name alone, as every
/// release has written it.
fn entry(profile: &StoredProfile) -> &str {
    profile.storage().as_str()
}

/// A lost entry's error with walgreens's own command as its remedy.
fn remedied(e: CliError, profile: &ProfileName) -> CliError {
    match e.reason() {
        Some(KEY_UNUSABLE) => lost_key(e),
        _ => e.with_remedy(format!("{BIN} auth logout --profile {profile}, then sign in again")),
    }
}

/// The error of a lost key, naming walgreens's own way out.
pub fn lost_key(e: CliError) -> CliError {
    match e.reason() {
        Some(KEY_UNUSABLE) => e.with_remedy(format!(
            "{BIN} auth reset removes every session and the key, for every --config; then sign in again"
        )),
        _ => e,
    }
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

/// A test's lock, beside its vault.
fn lock_beside(vault: &Vault) -> RefreshLock {
    RefreshLock::at(vault.dir().join("../token-refresh.lock"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use pk_cli_auth::vault::MemoryKeys;
    use std::sync::Arc;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("walgreens-session-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir.join("vault")
    }

    fn stored(name: &str) -> StoredProfile {
        let p: Profiles = serde_json::from_str(&format!(r#"{{"{name}":{{}}}}"#)).unwrap();
        p.stored(&ProfileName::parse(name).unwrap()).unwrap()
    }

    fn home() -> StoredProfile {
        stored("home")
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
        let work = stored("work");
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
        std::fs::remove_dir_all(dir.parent().unwrap()).unwrap();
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
        std::fs::remove_dir_all(dir.parent().unwrap()).unwrap();
    }

    /// What a read changes goes back over the sign-in it read, and over no
    /// other: not a newer one, not a removed one, and not for a profile that is
    /// gone or was added again.
    #[test]
    fn a_read_writes_only_over_the_sign_in_it_read() {
        let dir = temp_dir("back");
        let store = LoginStore::with_vault(Vault::new(MemoryKeys::new(), &dir));
        let config: Profiles = serde_json::from_str(r#"{"home":{}}"#).unwrap();
        let back = |config: &Profiles| {
            let used = |mut l: Login| {
                l.used_at = Some("2026-01-02T03:05:00Z".into());
                l
            };
            store.put_back(|| Ok(config.clone()), &home(), &dummy(), used)
        };
        let used_at = || store.get(&home()).unwrap().unwrap().used_at;
        assert!(!back(&config).unwrap(), "nothing is stored");
        assert!(store.get(&home()).unwrap().is_none());

        store.put(&home(), &dummy()).unwrap();
        assert!(back(&config).unwrap());
        assert!(used_at().is_some());

        let newer = Login {
            signed_in_at: Some("2026-01-02T04:00:00Z".into()),
            ..dummy()
        };
        store.put(&home(), &newer).unwrap();
        assert!(!back(&config).unwrap());
        assert_eq!(used_at(), None);

        store.put(&home(), &dummy()).unwrap();
        let mut again = Profiles::new();
        assert!(back(&again).is_err());
        assert!(again.add(ProfileName::parse("home").unwrap()));
        assert!(back(&again).is_err());
        assert_eq!(used_at(), None);
        std::fs::remove_dir_all(dir.parent().unwrap()).unwrap();
    }

    /// A rename moves no session, and a profile added again under a name
    /// does not find the session of the earlier one.
    #[test]
    fn a_session_follows_its_profile_through_a_rename() {
        let dir = temp_dir("rename");
        let store = LoginStore::with_vault(Vault::new(MemoryKeys::new(), &dir));
        let name = |n: &str| ProfileName::parse(n).unwrap();
        let mut profiles: Profiles = serde_json::from_str(r#"{"adult1":{}}"#).unwrap();
        let session = dummy();
        store.put(&profiles.stored(&name("adult1")).unwrap(), &session).unwrap();

        profiles.rename(&name("adult1"), &name("adult2")).unwrap();
        let renamed = profiles.stored(&name("adult2")).unwrap();
        assert!(store.get(&renamed).unwrap().is_some());

        assert!(profiles.add(name("adult1")));
        let again = profiles.stored(&name("adult1")).unwrap();
        assert!(store.get(&again).unwrap().is_none());
        store.put(&again, &session).unwrap();
        assert!(store.delete(&again).unwrap());
        assert!(store.get(&again).unwrap().is_none());
        assert!(store.get(&renamed).unwrap().is_some());
        std::fs::remove_dir_all(dir.parent().unwrap()).unwrap();
    }

    /// A command writes its session back while `auth reset` runs: the reset
    /// waits for it and removes that one too.
    #[test]
    fn a_reset_during_a_write_back_leaves_no_session() {
        let dir = temp_dir("reset");
        let keys = Arc::new(MemoryKeys::new());
        let open = || LoginStore::with_vault(Vault::new(keys.clone(), &dir));
        let session = dummy();
        let reading = open();
        reading.put(&home(), &session).unwrap();
        std::thread::scope(|s| {
            let held = reading.lock.hold(|| {
                let reset = s.spawn(|| open().clear());
                // The reset's first removal, which does not wait.
                let started = std::time::Instant::now();
                while reading.vault.contains(entry(&home()))? {
                    assert!(started.elapsed().as_secs() < 10, "the reset removed nothing");
                    std::thread::sleep(std::time::Duration::from_millis(5));
                }
                reading.put(&home(), &session)?;
                Ok(reset)
            });
            assert_eq!(held.unwrap().join().unwrap().unwrap(), 1);
        });
        assert!(open().get(&home()).unwrap().is_none());
        std::fs::remove_dir_all(dir.parent().unwrap()).unwrap();
    }

    /// `profiles leftovers` lists and deletes sessions no profile has, and
    /// leaves a configured profile's.
    #[test]
    fn leftovers_are_sessions_no_profile_has() {
        let dir = temp_dir("leftovers");
        let store = LoginStore::with_vault(Vault::new(MemoryKeys::new(), &dir));
        let config: Profiles = serde_json::from_str(r#"{"adult1":{}}"#).unwrap();
        for entry in ["adult1", "adult1.0", "_other"] {
            store.vault.put(entry, &Secret::new("{}")).unwrap();
        }
        let list = || {
            let mut found = Leftovers::new(BIN, &config).unwrap();
            store.leftovers(&LeftoversArgs::default(), &mut found).unwrap();
            found.list().leftovers
        };
        assert_eq!(list().len(), 1);
        assert_eq!(list()[0].storage_name.as_str(), "adult1.0");
        store.remove_leftover(&list()[0]).unwrap();
        assert!(list().is_empty());
        assert_eq!(store.vault.names().unwrap(), ["_other", "adult1"]);
        std::fs::remove_dir_all(dir.parent().unwrap()).unwrap();
    }
}
