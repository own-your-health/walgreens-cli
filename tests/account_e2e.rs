//! Every reading command, end to end against the synthetic walgreens.com
//! of `support`: the sign-in hand-off, the CSRF token, the three reads,
//! the records stream, and a session that ends. The vault is a test one
//! under a temp config directory (`WALGREENS_KEYCHAIN_SERVICE`), so no
//! keychain item is read, and no browser is opened.

mod support;
mod support_bin;

use assert_cmd::Command;
use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use pk_cli_config::profile::NEWER_KEY;
use serde_json::Value;
use support::Mock;

fn tmp() -> std::path::PathBuf {
    use std::sync::atomic::{AtomicUsize, Ordering};
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let dir = std::env::temp_dir().join(format!(
        "walgreens-e2e-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

struct World {
    mock: Mock,
    config: std::path::PathBuf,
}

impl World {
    fn new() -> World {
        let w = World {
            mock: Mock::start(),
            config: tmp(),
        };
        w.cmd().args(["-q", "profiles", "add", "home"]).assert().success();
        w
    }

    fn cmd(&self) -> Command {
        let mut c = support_bin::command();
        c.env("WALGREENS_KEYCHAIN_SERVICE", "piekstra.walgreens.hermetic-tests")
            .env("WALGREENS_TEST_KEYS", "1")
            .env("XDG_CONFIG_HOME", &self.config)
            .env("WALGREENS_TEST_ROOT", &self.mock.root)
            .env("HOME", self.config.join("home"))
            .env_remove("NO_COLOR");
        c
    }

    fn signed_in() -> World {
        let w = World::new();
        w.cmd()
            .args(["-q", "auth", "login", "--profile", "home"])
            .assert()
            .success();
        w
    }

    fn json(&self, args: &[&str]) -> Value {
        let out = self
            .cmd()
            .args(args)
            .args(["--profile", "home", "--json"])
            .assert()
            .success();
        serde_json::from_slice(&out.get_output().stdout).unwrap()
    }

    fn patient(&self) -> String {
        self.json(&["patients", "list"])["items"][0]["id"]
            .as_str()
            .unwrap()
            .to_string()
    }

    fn stream(&self) -> Vec<Value> {
        let patient = self.patient();
        let out = self
            .cmd()
            .args([
                "-q",
                "records",
                "export",
                "--profile",
                "home",
                "--patient",
                &patient,
                "--ndjson",
            ])
            .assert()
            .success();
        lines(&out.get_output().stdout)
    }
}

fn lines(out: &[u8]) -> Vec<Value> {
    String::from_utf8_lossy(out)
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect()
}

fn of_type<'a>(lines: &'a [Value], t: &str) -> Vec<&'a Value> {
    lines.iter().filter(|l| l["resourceType"] == t).collect()
}

#[test]
fn the_sign_in_is_kept_and_reported() {
    let w = World::signed_in();
    assert_eq!(w.mock.sign_ins(), 1);
    let s = w.json(&["auth", "status"]);
    assert_eq!(s["schema"], "auth-status/v1");
    assert_eq!(s["authenticated"], true);
    assert_eq!(s["method"], "browser-session");
    assert_eq!(s["likely_ended"], false);
    assert_eq!(s["session"], "stored");
    assert_eq!(s["renews_itself"], false);
    assert_eq!(s["renews"], false);
    assert_eq!(s["lasts_secs"], 600);
    assert!(s["signed_in_at"].is_string());
}

#[test]
fn a_working_session_is_kept_and_an_ended_one_is_replaced() {
    let w = World::signed_in();
    let again = w.json(&["auth", "login"]);
    assert_eq!(again["already_signed_in"], true);
    assert_eq!(w.mock.sign_ins(), 1, "no window for a session that works");
    w.mock.end_session();
    w.cmd().args(["fills", "list", "--profile", "home"]).assert().code(3);
    assert_eq!(w.json(&["auth", "status"])["session"], "ended");
    let fresh = w.json(&["auth", "login"]);
    assert_eq!(fresh["already_signed_in"], false);
    assert_eq!(w.mock.sign_ins(), 2, "a signed-out answer opens the window");
    w.json(&["patients", "list"]);
    assert_eq!(
        w.json(&["auth", "status"])["session"],
        "stored",
        "a new sign-in clears the refusal"
    );
}

#[test]
fn a_check_that_says_nothing_opens_no_window() {
    // None is the edge's 403 page; a 200 is one without a profileId.
    for status in [None, Some(429), Some(503), Some(200), Some(400)] {
        let w = World::signed_in();
        match status {
            None => w.mock.block(),
            Some(s) => w.mock.answer_user_info(s),
        }
        let out = w
            .cmd()
            .args(["auth", "login", "--profile", "home", "--json"])
            .assert()
            .code(5);
        let e: Value = serde_json::from_slice(&out.get_output().stdout).unwrap();
        assert!(e["error"]["remedy"].as_str().unwrap().contains("no window"), "{e}");
        assert_eq!(w.mock.sign_ins(), 1, "{status:?}: no second sign-in");
    }
}

#[test]
fn a_sign_in_that_does_not_finish_leaves_the_session_ended() {
    let w = World::signed_in();
    assert_eq!(w.json(&["auth", "status"])["session"], "stored");
    w.mock.end_session();
    w.mock.fail_sign_in();
    w.cmd().args(["auth", "login", "--profile", "home"]).assert().code(3);
    let s = w.json(&["auth", "status"]);
    assert_eq!(s["session"], "ended", "{s}");
    assert_eq!(s["authenticated"], false);
}

#[test]
fn a_server_error_neither_clears_a_refusal_nor_counts_as_use() {
    let w = World::signed_in();
    w.mock.end_session();
    w.cmd().args(["fills", "list", "--profile", "home"]).assert().code(3);
    let before = w.json(&["auth", "status"]);
    assert_eq!(before["session"], "ended");
    w.mock.outage(Some(503));
    w.cmd().args(["patients", "list", "--profile", "home"]).assert().code(5);
    let after = w.json(&["auth", "status"]);
    assert_eq!(after["session"], "ended", "{after}");
    assert_eq!(after["used_at"], before["used_at"]);
    // The cookie the 503 set is kept: the next read sends it.
    w.mock.outage(None);
    w.cmd().args(["patients", "list", "--profile", "home"]).assert().code(3);
    assert!(w.mock.last_cookie().contains("bm_sv=example-bm-3"));
}

#[test]
fn a_read_that_goes_through_clears_a_refusal_and_counts_as_use() {
    // Through the account page's token (POST reads) and through a JSON
    // answer alone (a GET that never loads the page).
    let reads: [&[&str]; 2] = [
        &["patients", "list", "--profile", "home"],
        &[
            "-q",
            "api",
            "GET",
            "/rx-settings/svc/serverDateTime",
            "--profile",
            "home",
        ],
    ];
    for read in reads {
        let w = World::signed_in();
        assert!(w.json(&["auth", "status"])["used_at"].is_null());
        w.mock.end_session();
        w.cmd().args(["fills", "list", "--profile", "home"]).assert().code(3);
        assert_eq!(w.json(&["auth", "status"])["session"], "ended");
        w.mock.restore_session();
        w.cmd().args(read).assert().success();
        let s = w.json(&["auth", "status"]);
        assert_eq!(s["session"], "stored", "{read:?}: {s}");
        assert!(s["refused_at"].is_null(), "{read:?}: {s}");
        assert!(s["used_at"].is_string(), "{read:?}: {s}");
    }
}

#[test]
fn a_200_page_without_the_token_is_not_a_use() {
    let w = World::signed_in();
    w.mock.end_session();
    w.cmd().args(["fills", "list", "--profile", "home"]).assert().code(3);
    let before = w.json(&["auth", "status"]);
    w.mock.challenge();
    w.cmd().args(["patients", "list", "--profile", "home"]).assert().code(5);
    let after = w.json(&["auth", "status"]);
    assert_eq!(after["session"], "ended", "{after}");
    assert_eq!(after["used_at"], before["used_at"]);
}

#[test]
fn a_kept_session_keeps_the_cookies_its_check_got() {
    let w = World::signed_in();
    w.json(&["auth", "login"]);
    w.mock.end_session();
    // The check's userInfo rotated bm_sv; the stored jar has the new one.
    w.cmd().args(["fills", "list", "--profile", "home"]).assert().code(3);
    assert!(w.mock.last_cookie().contains("bm_sv=example-bm-2"));
}

#[test]
fn reads_carry_the_session_and_keep_what_the_site_sets() {
    let w = World::signed_in();
    let p = w.json(&["patients", "list"]);
    assert_eq!(p["schema"], "patient-list/v1");
    assert_eq!(p["items"].as_array().unwrap().len(), 1);
    assert_eq!(p["items"][0]["relationship"], "self");
    // userInfo set a new bot-manager cookie; the next read sends it.
    w.json(&["fills", "list"]);
    let cookie = w.mock.last_cookie();
    assert!(cookie.contains("bm_sv=example-bm-2"), "the rotated cookie is sent");
    assert!(cookie.contains("jwt=example-jwt"));
    // The CSRF token is read from the account page once per run.
    let pages = w
        .mock
        .requests()
        .iter()
        .filter(|r| r.as_str() == "GET /youraccount/default.jsp")
        .count();
    assert_eq!(pages, 2, "one account page per run (two runs)");
}

#[test]
fn fills_list_sends_the_pages_filter() {
    let w = World::signed_in();
    let f = w.json(&["fills", "list", "--since", "2025-01-01", "--until", "2025-06-30"]);
    assert_eq!(f["schema"], "fill-list/v1");
    let items = f["items"].as_array().unwrap();
    assert_eq!(items.len(), 3);
    assert_eq!(items[0]["fill_date"], "2025-03-01", "newest first");
    assert_eq!(items[0]["paid"].to_string(), "10.00");
    assert!(items[2]["paid"].is_null(), "a zero price is no price");
    let body = &w.mock.printrx_bodies()[0];
    assert_eq!(body["filter"]["startDate"], "01/01/2025");
    assert_eq!(body["filter"]["endDate"], "06/30/2025");
    assert_eq!(body["filter"]["sortName"], "filldate");
}

#[test]
fn immunizations_list_reads_by_the_profile_id() {
    let w = World::signed_in();
    let i = w.json(&["immunizations", "list"]);
    assert_eq!(i["schema"], "immunization-list/v1");
    let items = i["items"].as_array().unwrap();
    assert_eq!(items.len(), 3);
    assert_eq!(items[0]["date"], "2024-10-01");
    assert_eq!(items[0]["where"], "Walgreens #00001, Exampleton, EX");
    assert_eq!(items[2]["where"], "Example Clinic");
    // Two vaccines on one site record are two items, with their own ids.
    assert_eq!(items[0]["record_id"], items[1]["record_id"]);
    assert_ne!(items[0]["id"], items[1]["id"]);
}

#[test]
fn the_stream_is_the_holders_records() {
    let w = World::signed_in();
    let lines = w.stream();
    assert_eq!(lines[0]["schema"], "records-stream/v1");
    assert_eq!(lines[0]["method"], "portal");
    assert!(lines[0]["patient"]["name"].is_null(), "the header names no one");
    let trailer = lines.last().unwrap();
    assert_eq!(trailer["complete"], true, "{trailer}");
    assert_eq!(of_type(&lines, "Patient").len(), 1);
    let orgs = of_type(&lines, "Organization");
    assert_eq!(orgs.len(), 2, "Walgreens and the one store");
    let d = of_type(&lines, "MedicationDispense");
    assert_eq!(d.len(), 3);
    let first = d[0];
    assert_eq!(first["performer"][0]["actor"]["reference"], "Organization/walgreens");
    assert_eq!(first["contained"][0]["resourceType"], "MedicationRequest");
    assert_eq!(first["identifier"][0]["system"], "urn:walgreens:rx");
    assert_ne!(
        d[0]["id"], d[1]["id"],
        "two fills of one prescription are two dispenses"
    );
    let imm = of_type(&lines, "Immunization");
    assert_eq!(imm.len(), 3, "both vaccines of one record are exported");
    assert_eq!(imm[0]["identifier"], imm[1]["identifier"], "one site record");
    assert_ne!(imm[0]["id"], imm[1]["id"]);
    assert_eq!(imm[0]["performer"][0]["actor"]["reference"], "Organization/store-00001");
    // The trailer counts what was written.
    let counts = &trailer["counts"];
    assert_eq!(counts["Immunization"], 3, "{trailer}");
    assert_eq!(counts["MedicationDispense"], 3, "{trailer}");
    assert_eq!(counts["Organization"], 2, "{trailer}");
    assert_eq!(counts["Patient"], 1, "{trailer}");
    // What the stream must never carry.
    let text = lines.iter().map(Value::to_string).collect::<String>();
    for never in [
        "000000000000001",
        "claimRefNumber",
        "example-jwt",
        "100 Example St",
        "5550100001",
    ] {
        assert!(!text.contains(never), "the stream carries {never}");
    }
}

#[test]
fn a_stream_to_a_directory_is_for_test_servers() {
    let w = World::signed_in();
    let dir = tmp();
    let patient = w.patient();
    let out = w
        .cmd()
        .args(["records", "export", "--profile", "home", "--patient", &patient, "-o"])
        .arg(&dir)
        .arg("--json")
        .assert()
        .success();
    let v: Value = serde_json::from_slice(&out.get_output().stdout).unwrap();
    assert_eq!(v["schema"], "records-export/v1");
    assert!(dir.join("records.ndjson").exists());
}

#[test]
fn an_unknown_patient_is_exit_4() {
    let w = World::signed_in();
    w.cmd()
        .args([
            "records",
            "export",
            "--profile",
            "home",
            "--patient",
            "w0000",
            "--ndjson",
        ])
        .assert()
        .code(4);
}

#[test]
fn an_ended_session_is_exit_3_with_the_sign_in_as_remedy() {
    let w = World::signed_in();
    w.mock.end_session();
    for args in [vec!["fills", "list"], vec!["patients", "list"]] {
        let out = w
            .cmd()
            .args(&args)
            .args(["--profile", "home", "--json"])
            .assert()
            .code(3);
        let e: Value = serde_json::from_slice(&out.get_output().stdout).unwrap();
        assert_eq!(
            e["error"]["remedy"].as_str().unwrap(),
            "walgreens auth login --profile home",
            "{e}"
        );
    }
    assert_eq!(w.mock.sign_ins(), 1, "no sign-in without the person");
    // A refused read is not a use: status says ended, not stored.
    let s = w.json(&["auth", "status"]);
    assert_eq!(s["session"], "ended", "{s}");
    assert_eq!(s["authenticated"], false);
    assert!(s["refused_at"].is_string());
}

#[test]
fn an_edge_block_is_exit_5_and_not_a_sign_in() {
    let w = World::signed_in();
    w.mock.block();
    let out = w
        .cmd()
        .args(["fills", "list", "--profile", "home", "--json"])
        .assert()
        .code(5);
    let e: Value = serde_json::from_slice(&out.get_output().stdout).unwrap();
    assert_eq!(e["error"]["reason"], "client_blocked", "{e}");
}

#[test]
fn a_broken_read_ends_the_stream_incomplete() {
    let w = World::signed_in();
    let patient = w.patient();
    w.mock.break_immunizations();
    let out = w
        .cmd()
        .args([
            "-q",
            "records",
            "export",
            "--profile",
            "home",
            "--patient",
            &patient,
            "--ndjson",
        ])
        .assert()
        .code(5);
    let lines = lines(&out.get_output().stdout);
    assert_eq!(lines.last().unwrap()["complete"], false);
}

#[test]
fn api_reads_one_listed_read() {
    let w = World::signed_in();
    let out = w
        .cmd()
        .args(["-q", "api", "POST", "/account/userInfo", "--profile", "home"])
        .assert()
        .success();
    let v: Value = serde_json::from_slice(&out.get_output().stdout).unwrap();
    assert_eq!(v["profileId"], "0000001");
    w.cmd()
        .args([
            "-q",
            "api",
            "GET",
            "/rx-settings/svc/serverDateTime",
            "--profile",
            "home",
        ])
        .assert()
        .success();
}

/// A run that started with one sign-in never writes over a newer one, which
/// can be another account's: neither the cookies its answers set nor the
/// refusal it met. The profile that was removed and added again gets nothing.
#[test]
fn a_read_never_writes_over_a_newer_sign_in() {
    let w = World::signed_in();
    let words = ["--profile", "home"];
    let mut commands = [w.cmd(), w.cmd()];
    commands[0].args(["auth", "logout"]).args(words);
    commands[1].args(["auth", "login"]).args(words);
    let (tell, codes) = std::sync::mpsc::channel();
    w.mock.meanwhile(move || {
        // A sign-in is told from another by when it was made, to the second.
        std::thread::sleep(std::time::Duration::from_millis(1100));
        for mut c in commands {
            let _ = tell.send(c.output().unwrap().status.code());
        }
    });
    // The first run's session ended with the second sign-in.
    w.cmd().args(["patients", "list"]).args(words).assert().code(3);
    assert_eq!(codes.iter().collect::<Vec<_>>(), [Some(0), Some(0)]);
    let s = w.json(&["auth", "status"]);
    assert_eq!(s["session"], "stored", "{s}");
    assert!(s["refused_at"].is_null() && s["used_at"].is_null(), "{s}");
    w.json(&["patients", "list"]);
    assert_eq!(w.mock.sign_ins(), 2);

    let mut commands = [w.cmd(), w.cmd()];
    commands[0].args(["profiles", "remove", "home", "--force"]);
    commands[1].args(["profiles", "add", "home"]);
    let (tell, codes) = std::sync::mpsc::channel();
    w.mock.meanwhile(move || {
        for mut c in commands {
            let _ = tell.send(c.output().unwrap().status.code());
        }
    });
    w.json(&["patients", "list"]);
    assert_eq!(codes.iter().collect::<Vec<_>>(), [Some(0), Some(0)]);
    assert_eq!(w.json(&["auth", "status"])["session"], "none");
}

/// A read whose session could not be put back went through all the same: its
/// output and exit 0, with one warning however often it tried.
#[test]
fn a_read_whose_session_cannot_be_kept_succeeds_with_one_warning() {
    let w = World::signed_in();
    let read = |w: &World| {
        let args = ["fills", "list", "--profile", "home", "--json"];
        let out = w.cmd().args(args).assert().success().get_output().clone();
        (out.stdout, String::from_utf8(out.stderr).unwrap())
    };
    let (normal, quiet) = read(&w);
    assert!(!quiet.contains("warning"), "{quiet}");
    let config = w.config.join("walgreens/config.json");
    let kept = std::fs::read(&config).unwrap();
    let broken = config.clone();
    w.mock
        .meanwhile(move || std::fs::write(&broken, "not a config").unwrap());
    let (out, said) = read(&w);
    assert_eq!(out, normal);
    let warning = "the session's changes were not stored";
    assert_eq!(said.matches(warning).count(), 1, "{said}");
    std::fs::write(&config, kept).unwrap();
    assert_eq!(w.json(&["auth", "status"])["session"], "stored");
}

/// What v0.1.1 wrote (`fixtures/written-by-v0.1.1.json`) is read with no
/// sign-in and no new key. A rename moves none of it, and the config keeps the
/// shape v0.1.1 reads until then.
#[test]
fn what_v0_1_1_stored_works_without_a_new_sign_in() {
    let w = World {
        mock: Mock::start(),
        config: tmp(),
    };
    w.mock.restore_session();
    let old: Value = serde_json::from_str(include_str!("fixtures/written-by-v0.1.1.json")).unwrap();
    let vault = w.config.join("walgreens/vault");
    std::fs::create_dir_all(vault.join("test-keys")).unwrap();
    let config = w.config.join("walgreens/config.json");
    std::fs::write(&config, old["config"].to_string()).unwrap();
    for (file, sealed) in old["vault"].as_object().unwrap() {
        let bytes = STANDARD.decode(sealed.as_str().unwrap()).unwrap();
        std::fs::write(vault.join(file), bytes).unwrap();
    }
    let key = vault.join("test-keys/vault-key");
    std::fs::write(&key, old["vault_key"].as_str().unwrap()).unwrap();
    let files = || {
        let all = std::fs::read_dir(&vault).unwrap();
        let mut all: Vec<String> = all.map(|f| f.unwrap().file_name().into_string().unwrap()).collect();
        all.retain(|f| !f.starts_with('.'));
        all.sort();
        all
    };
    let before = files();
    let reads = |profile: &str| {
        let words = ["patients", "list", "--profile", profile];
        w.cmd().args(words).assert().success();
    };
    reads("adult1");
    let raw = || std::fs::read_to_string(&config).unwrap();
    assert!(
        !raw().contains(NEWER_KEY) && !raw().contains("storage_name"),
        "{}",
        raw()
    );

    w.cmd()
        .args(["profiles", "rename", "adult1", "home"])
        .assert()
        .success();
    reads("home");
    assert_eq!(files(), before);
    assert_eq!(
        std::fs::read_to_string(&key).unwrap(),
        old["vault_key"].as_str().unwrap()
    );
    assert!(raw().contains(NEWER_KEY));
    let left = w.cmd().args(["profiles", "leftovers", "--json"]).assert().success();
    let left: Value = serde_json::from_slice(&left.get_output().stdout).unwrap();
    assert_eq!(left["leftovers"], serde_json::json!([]), "{left}");
}

#[test]
fn logout_removes_the_session() {
    let w = World::signed_in();
    let v = w.json(&["auth", "logout"]);
    assert_eq!(v["session_removed"], true);
    assert_eq!(w.json(&["auth", "status"])["authenticated"], false);
    w.cmd().args(["fills", "list", "--profile", "home"]).assert().code(3);
}
