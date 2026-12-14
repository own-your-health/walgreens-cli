//! The command dispatch, and the commands that read no record: `profiles`,
//! `config`, `info`, `completions`, `self-update`.

use clap::{CommandFactory, Parser};
use pk_cli_config::profile::command::{run_without_adopt, update_in, Change, DropEntry, ProfileHost};
use pk_cli_config::profile::leftovers::{Leftover, Leftovers, LeftoversArgs};
use pk_cli_config::profile::{Profiles, StoredProfile};
use pk_cli_config::ConfigStore;
use pk_cli_core::info::{AuthInfo, CliInfo};
use pk_cli_core::{output, CliError};
use pk_cli_selfupdate::Updater;
use pk_med_records::{refuse_profile, require_profile, EarlierSignIns};
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::cli::*;

const REPO: &str = "own-your-health/walgreens-cli";
/// `info`'s profiles: health-records/v1.
pub const PROFILES: &[&str] = &[pk_med_records::PROFILE];

/// The config file: the profiles by name. No secret, email or patient id is
/// in it.
#[derive(Debug, Default, Serialize, Deserialize)]
pub struct Config {
    /// The logins, one per Walgreens account.
    #[serde(default, skip_serializing_if = "Profiles::is_empty")]
    pub profiles: Profiles,
}

pub(crate) struct Ctx<'a> {
    pub cli: &'a Cli,
    pub store: ConfigStore,
}

impl Ctx<'_> {
    pub fn json(&self) -> bool {
        self.cli.common.json
    }

    pub fn quiet(&self) -> bool {
        self.cli.common.quiet
    }

    pub fn note(&self, msg: &str) {
        if !self.cli.common.quiet {
            eprintln!("{msg}");
        }
    }

    pub fn config(&self) -> Result<Config, CliError> {
        self.store.load::<Config>()
    }

    fn profiles(&self) -> Result<Profiles, CliError> {
        configured(&self.store)
    }

    /// The login `--profile` names, which must be configured: exit 2
    /// otherwise, before any keychain read or request.
    fn profile(&self) -> Result<StoredProfile, CliError> {
        let given = self.cli.profile.profile.as_deref();
        require_profile(given, &self.profiles()?, BIN, EarlierSignIns::Never)
    }

    /// For a command that uses no one profile's sign-in: `--profile` is exit 2.
    fn no_profile(&self, command: &str) -> Result<(), CliError> {
        refuse_profile(self.cli.profile.profile.as_deref(), BIN, command)
    }
}

/// The config this command line names.
fn config_store(cli: &Cli) -> ConfigStore {
    ConfigStore::new(BIN).with_override(cli.config.clone())
}

pub fn main() {
    // A reader that closes the pipe early (`walgreens api ... | head`) ends the
    // process quietly, as it does any Unix tool, instead of a panic in
    // println!.
    #[cfg(unix)]
    // SAFETY: called first, before any thread starts; it only resets the
    // disposition Rust's runtime set for SIGPIPE back to the default.
    unsafe {
        libc::signal(libc::SIGPIPE, libc::SIG_DFL);
    }
    let cli = Cli::parse();
    // `auth key` prints its own report; its exit code is the report's.
    if let Command::Auth(AuthCmd::Key(args)) = &cli.command {
        match auth_key(&cli, args) {
            Ok(0) => return,
            Ok(code) => std::process::exit(code),
            Err(e) => std::process::exit(output::fail(&e, cli.common.json)),
        }
    }
    if let Err(e) = run(&cli) {
        // An export that failed before its stream began: after the line people
        // read, its `--json` document as stderr's last line, for medrec to
        // read its reason (medical-common v0.6.20). One that failed after
        // the header ended its stream and exited already.
        if let Command::Records(RecordsCmd::Export(args)) = &cli.command {
            if args.ndjson {
                std::process::exit(pk_med_records::fail_before_header(&e));
            }
        }
        std::process::exit(output::fail(&e, cli.common.json));
    }
}

/// `auth key`: the vault's key read past every cache, with a lost key naming
/// `auth reset`, as every other read does. It needs no profile and refuses one.
pub fn auth_key(cli: &Cli, args: &pk_cli_auth::key::KeyArgs) -> Result<i32, CliError> {
    pk_med_records::refuse_profile(cli.profile.profile.as_deref(), BIN, "auth key")?;
    let store = crate::session::LoginStore::open()?;
    let check = store.vault().check_key(args)?.map_failure(crate::session::lost_key);
    Ok(check.emit(cli.common.json))
}

pub fn run(cli: &Cli) -> Result<(), CliError> {
    let ctx = Ctx {
        cli,
        store: config_store(cli),
    };
    match &cli.command {
        Command::Auth(AuthCmd::Reset { force }) => {
            ctx.no_profile("auth reset")?;
            // Asks, or needs --force (exit 6), before the vault is opened.
            pk_cli_core::confirm::require_confirmable(
                *force,
                cli.common.interactive(),
                "remove every --config's stored sessions",
            )?;
            let store = crate::session::LoginStore::open()?;
            let load = || ctx.profiles();
            let browsers = || crate::auth::forget_kept_browser_profiles(ctx.quiet());
            pk_cli_auth::reset::Reset::new(BIN, "Walgreens", store.vault(), &store.lock)
                .profiles(&load)
                .count_as("sessions_removed")
                .also_as("browser_profiles_removed", "kept Chrome profiles", &browsers)
                .run(&pk_cli_auth::reset::ResetArgs { force: *force }, &cli.common)
        }
        Command::Auth(cmd) => {
            let profile = ctx.profile()?;
            match cmd {
                AuthCmd::Login(args) => crate::auth::login(args, &profile, ctx.json(), ctx.quiet(), || ctx.profiles()),
                AuthCmd::Status => crate::auth::status(&profile, ctx.json(), ctx.quiet()),
                AuthCmd::Logout => crate::auth::logout(&profile, ctx.json(), ctx.quiet()),
                AuthCmd::Reset { .. } | AuthCmd::Key(_) => unreachable!("handled above"),
            }
        }
        Command::Api(args) => {
            // The read first, so anything else never reaches the vault.
            let (_, body) = crate::auth::check_api(&args.method, &args.path, args.body.as_deref())?;
            if !args.path.starts_with('/') || args.path.contains("://") {
                return Err(CliError::Usage(format!(
                    "`{}`: give a path on the site, starting with /",
                    args.path
                )));
            }
            let profile = ctx.profile()?;
            let mut reader = crate::wag::Reader::open(&profile, config_store(cli))?;
            crate::auth::api(
                &mut reader,
                &args.path,
                body.as_ref(),
                args.output.as_deref(),
                ctx.quiet(),
            )
        }
        Command::Patients(_) | Command::Fills(_) | Command::Immunizations(_) | Command::Records(_) => {
            crate::read::check_args(&cli.command, ctx.json())?;
            let profile = ctx.profile()?;
            let mut reader = crate::wag::Reader::open(&profile, config_store(cli))?;
            crate::read::run(&cli.command, &mut reader, ctx.json(), ctx.quiet())
        }
        Command::Profiles(cmd) => {
            ctx.no_profile("profiles")?;
            run_without_adopt(cmd, &Host(&ctx.store), &cli.common)
        }
        Command::Config(cmd) => {
            ctx.no_profile("config")?;
            config(&ctx, cmd)
        }
        Command::SelfUpdate(args) => {
            ctx.no_profile("self-update")?;
            Updater {
                repo: REPO.into(),
                binary: BIN.into(),
                target: env!("BUILD_TARGET").into(),
                current: env!("CARGO_PKG_VERSION").into(),
            }
            .run(args, ctx.json(), ctx.quiet())
        }
        Command::Completions { shell } => {
            ctx.no_profile("completions")?;
            clap_complete::generate(*shell, &mut Cli::command(), BIN, &mut std::io::stdout());
            Ok(())
        }
        Command::Info => {
            ctx.no_profile("info")?;
            output::json(&serde_json::to_value(info()).expect("CliInfo serializes"));
            Ok(())
        }
    }
}

/// `info`: cli-info/v1, with the health-records/v1 profile and `login-profiles`, since every command that reads the
/// account takes `--profile`.
pub fn info() -> CliInfo {
    CliInfo::new(
        BIN,
        env!("CARGO_PKG_VERSION"),
        &format!("https://github.com/{REPO}"),
        AuthInfo {
            required: true,
            method: "browser-session".into(),
            login_hint: Some(format!("{BIN} auth login --profile <NAME>")),
        },
        &[
            "profiles",
            "patients",
            "fills",
            "immunizations",
            "records",
            "api",
            pk_med_records::LOGIN_PROFILES,
        ],
    )
    .with_profiles(PROFILES)
    .with_build(pk_cli_core::build_info!())
}

// -------------------------------------------------------------- profiles

/// The profiles in the config as it is now.
pub(crate) fn configured(store: &ConfigStore) -> Result<Profiles, CliError> {
    Ok(store.load::<Config>()?.profiles)
}

/// What walgreens keeps for a profile beside its config entry: the vault entry
/// and the Chrome profile, under its storage name.
struct Host<'a>(&'a ConfigStore);

impl ProfileHost for Host<'_> {
    type Help = Help;
    fn bin(&self) -> &str {
        BIN
    }
    fn load(&self) -> Result<Profiles, CliError> {
        configured(self.0)
    }
    fn save(&self, profiles: &Profiles) -> Result<(), CliError> {
        self.update(&mut |now| {
            *now = profiles.clone();
            Ok(())
        })
    }
    fn update(&self, change: Change<'_>) -> Result<(), CliError> {
        update_in(self.0, |cfg: &mut Config| &mut cfg.profiles, change)
    }
    fn remove_data(&self, gone: &StoredProfile, drop_entry: DropEntry<'_>) -> Result<(), CliError> {
        crate::auth::remove_login(gone, drop_entry)
    }
    fn leftovers(&self, args: &LeftoversArgs, found: &mut Leftovers) -> Result<(), CliError> {
        crate::auth::leftovers(args, found)
    }
    fn remove_leftover(&self, left: &Leftover) -> Result<(), CliError> {
        crate::auth::remove_leftover(left)
    }
}

// ---------------------------------------------------------------- config

fn config(ctx: &Ctx, cmd: &ConfigCmd) -> Result<(), CliError> {
    match cmd {
        ConfigCmd::Path => {
            let path = ctx.store.path()?;
            if ctx.json() {
                output::json(&json!({ "schema": "config-path/v1", "path": path.display().to_string() }));
            } else {
                println!("{}", path.display());
            }
            Ok(())
        }
        ConfigCmd::Show => {
            let cfg = ctx.config()?;
            let v = serde_json::to_value(&cfg).unwrap_or_default();
            if ctx.json() {
                let mut v = v;
                v["schema"] = "config/v1".into();
                output::json(&v);
            } else if v.as_object().is_some_and(|o| o.is_empty()) {
                ctx.note(&format!("no settings (`{BIN} profiles add <NAME>` adds a profile)"));
            } else {
                output::render(&v);
            }
            Ok(())
        }
    }
}
