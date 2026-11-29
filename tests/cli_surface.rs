//! Black-box tests of the binary's surface. None reaches walgreens.com: each renders
//! help or info, or is refused by argument checks that run before the vault
//! or the network is read, or reads an empty test vault. The config
//! directory is a temp dir, never the developer's, and `WALGREENS_PROFILE`
//! is cleared. `WALGREENS_KEYCHAIN_SERVICE` is set, so the vault's key is a
//! test file, never a keychain item.

mod support_bin;

use assert_cmd::Command;
use predicates::prelude::*;
use serde_json::Value;

fn tmp() -> std::path::PathBuf {
    use std::sync::atomic::{AtomicUsize, Ordering};
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let dir = std::env::temp_dir().join(format!(
        "walgreens-cli-test-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// A config directory with profiles `home` and `work`.
fn configured() -> std::path::PathBuf {
    let base = tmp();
    std::fs::create_dir_all(base.join("walgreens")).unwrap();
    std::fs::write(
        base.join("walgreens").join("config.json"),
        serde_json::json!({ "profiles": { "home": {}, "work": {} } }).to_string(),
    )
    .unwrap();
    base
}

fn cb_in(config: std::path::PathBuf) -> Command {
    let mut cmd = support_bin::command();
    cmd.env("WALGREENS_KEYCHAIN_SERVICE", "piekstra.walgreens.hermetic-tests")
        .env("XDG_CONFIG_HOME", config)
        // No test reaches walgreens.com: a read that got past its checks would hit
        // this closed port.
        .env("WALGREENS_TEST_ROOT", "http://127.0.0.1:9/")
        .env_remove("WALGREENS_PROFILE")
        .env_remove("NO_COLOR");
    cmd
}

fn cb() -> Command {
    cb_in(configured())
}

fn error_of(out: &assert_cmd::assert::Assert) -> Value {
    serde_json::from_slice(&out.get_output().stdout).expect("one JSON error document on stdout")
}

const COMMANDS: &[&str] = &[
    "auth login",
    "auth status",
    "auth logout",
    "auth reset",
    "profiles list",
    "profiles add",
    "profiles remove",
    "patients list",
    "fills list",
    "immunizations list",
    "records export",
    "api",
    "config path",
    "config show",
    "self-update",
    "completions",
    "info",
];

#[test]
fn every_command_renders_help() {
    for c in COMMANDS {
        let args: Vec<&str> = c.split(' ').chain(["--help"]).collect();
        cb().args(&args).assert().success();
    }
}

#[test]
fn help_says_read_only_and_unofficial() {
    let out = cb().arg("--help").assert().success();
    let help = String::from_utf8_lossy(&out.get_output().stdout).to_lowercase();
    assert!(help.contains("read-only") && help.contains("unofficial"), "{help}");
}

#[test]
fn info_declares_the_profiles_and_the_login_profiles_capability() {
    let out = cb().arg("info").assert().success();
    let v: Value = serde_json::from_slice(&out.get_output().stdout).unwrap();
    assert_eq!(v["schema"], "cli-info/v1");
    assert_eq!(v["name"], "walgreens");
    let caps: Vec<&str> = v["capabilities"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(Value::as_str)
        .collect();
    assert!(caps.contains(&"login-profiles"), "{caps:?}");
    let profiles: Vec<&str> = v["profiles"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(Value::as_str)
        .collect();
    assert!(profiles.contains(&"health-records/v1"), "{profiles:?}");
    assert!(v["build"].is_object(), "info names the build");
}

#[test]
fn completions_render() {
    for shell in ["bash", "zsh", "fish"] {
        cb().args(["completions", shell]).assert().success();
    }
}

#[test]
fn no_color_is_accepted() {
    cb().env("NO_COLOR", "1").arg("info").assert().success();
}

#[test]
fn a_login_command_without_a_profile_is_a_usage_error() {
    for args in [
        vec!["auth", "status", "--json"],
        vec!["api", "POST", "/account/userInfo", "--json"],
    ] {
        let out = cb().args(&args).assert().code(2);
        let e = error_of(&out);
        assert!(e["error"]["message"].as_str().unwrap().contains("home"), "{e}");
    }
}

#[test]
fn a_lone_profile_is_never_picked() {
    let base = tmp();
    cb_in(base.clone())
        .args(["-q", "profiles", "add", "solo"])
        .assert()
        .success();
    cb_in(base).args(["auth", "status"]).assert().code(2);
}

#[test]
fn an_unknown_profile_is_a_usage_error() {
    let out = cb()
        .args(["auth", "status", "--profile", "nobody", "--json"])
        .assert()
        .code(2);
    assert!(error_of(&out)["error"]["message"].as_str().unwrap().contains("home"));
}

#[test]
fn the_variable_is_the_fallback() {
    cb().env("WALGREENS_PROFILE", "home")
        .args(["auth", "status", "--json"])
        .assert()
        .success()
        .stdout(predicate::str::contains("\"authenticated\": false"));
}

#[test]
fn a_command_without_a_login_takes_no_profile() {
    for args in [vec!["info"], vec!["profiles", "list"], vec!["config", "path"]] {
        let mut a = args.clone();
        a.extend(["--profile", "home"]);
        cb().args(&a).assert().code(2);
    }
}

#[test]
fn auth_status_without_a_sign_in_says_so() {
    let out = cb()
        .args(["auth", "status", "--profile", "home", "--json"])
        .assert()
        .success();
    let v: Value = serde_json::from_slice(&out.get_output().stdout).unwrap();
    assert_eq!(v["schema"], "auth-status/v1");
    assert_eq!(v["authenticated"], false);
    assert_eq!(v["credential_in_keychain"], false);
    assert_eq!(v["session"], "none");
}

#[test]
fn auth_logout_without_a_sign_in_removes_nothing() {
    cb().args(["auth", "logout", "--profile", "home", "--json"])
        .assert()
        .success()
        .stdout(predicate::str::contains("\"session_removed\": false"));
}

#[test]
fn auth_reset_with_an_unreadable_config_fails_after_the_wipe() {
    let base = configured();
    std::fs::write(base.join("walgreens").join("config.json"), "not json").unwrap();
    let out = cb_in(base)
        .args(["auth", "reset", "--force", "--json"])
        .assert()
        .code(1);
    let v = error_of(&out);
    assert!(v["error"]["message"].as_str().unwrap().contains("still on disk"), "{v}");
    assert!(v.get("schema").is_none(), "one document: the error");
}

#[test]
fn auth_reset_needs_force_without_a_terminal() {
    cb().args(["auth", "reset"]).assert().code(6);
    cb().args(["-q", "auth", "reset", "--force"]).assert().success();
}

#[test]
fn a_read_without_a_sign_in_is_exit_3() {
    let out = cb()
        .args(["fills", "list", "--profile", "home", "--json"])
        .assert()
        .code(3);
    let e = error_of(&out);
    assert!(e["error"]["remedy"].as_str().unwrap().contains("auth login"), "{e}");
}

#[test]
fn api_sends_only_the_listed_reads() {
    for (m, p) in [
        ("POST", "/profile/v1/login"),
        ("GET", "/account/userInfo"),
        ("DELETE", "/account/userInfo"),
        ("POST", "https://example.com/account/userInfo"),
    ] {
        cb().args(["api", m, p, "--profile", "home"]).assert().code(2);
    }
    cb().args([
        "api",
        "POST",
        "/account/userInfo",
        "--body",
        "not json",
        "--profile",
        "home",
    ])
    .assert()
    .code(2);
}

#[test]
fn auth_login_takes_no_password() {
    // --fresh-profile is refused too: the hand-off needs the kept profile.
    for flag in ["--password", "--username", "--stdin", "--fresh-profile"] {
        cb().args(["auth", "login", "--profile", "home", flag, "x"])
            .assert()
            .code(2);
    }
    cb().args(["auth", "login", "--profile", "home", "--timeout", "0"])
        .assert()
        .code(2);
}

#[test]
fn profiles_add_list_remove() {
    let base = tmp();
    cb_in(base.clone())
        .args(["-q", "profiles", "add", "adult1"])
        .assert()
        .success();
    cb_in(base.clone())
        .args(["profiles", "add", "Bad Name"])
        .assert()
        .code(2);
    cb_in(base.clone())
        .args(["profiles", "list"])
        .assert()
        .success()
        .stdout(predicate::str::contains("adult1"));
    cb_in(base.clone())
        .args(["profiles", "remove", "adult1"])
        .assert()
        .code(6);
    cb_in(base.clone())
        .args(["-q", "profiles", "remove", "adult1", "--force"])
        .assert()
        .success();
    cb_in(base)
        .args(["profiles", "remove", "adult1", "--force"])
        .assert()
        .code(4);
}

#[test]
fn a_reading_command_checks_its_arguments_before_the_vault() {
    // --ndjson with --json, and -o against the real site, are refused first.
    cb().args([
        "records",
        "export",
        "--profile",
        "home",
        "--patient",
        "w1",
        "--ndjson",
        "--json",
    ])
    .assert()
    .code(2);
    cb().env_remove("WALGREENS_TEST_ROOT")
        .args(["records", "export", "--profile", "home", "--patient", "w1", "-o", "out"])
        .assert()
        .code(2);
    cb().args(["records", "export", "--profile", "home", "--ndjson"])
        .assert()
        .code(2);
    for range in [
        vec!["--since", "2020-13-01"],
        vec!["--until", "soon"],
        vec!["--since", "2025-02-01", "--until", "2025-01-01"],
    ] {
        cb().args(["fills", "list", "--profile", "home"])
            .args(&range)
            .assert()
            .code(2);
    }
}

#[test]
fn config_show_holds_no_secret() {
    let out = cb().args(["config", "show", "--json"]).assert().success();
    let v: Value = serde_json::from_slice(&out.get_output().stdout).unwrap();
    assert_eq!(v["schema"], "config/v1");
    assert!(v["profiles"]["home"].is_object());
}
