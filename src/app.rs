//! The command dispatch, and the commands that read no record: `profiles`,
//! `config`, `info`, `completions`, `self-update`.

use clap::{CommandFactory, FromArgMatches};
use pk_cli_config::profile::{ProfileName, Profiles};
use pk_cli_config::ConfigStore;
use pk_cli_core::info::{AuthInfo, CliInfo};
use pk_cli_core::{output, CliError};
use pk_cli_selfupdate::Updater;
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::cli::*;
use crate::source;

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
    let matches = Cli::command().get_matches();
    let mut cli = Cli::from_arg_matches(&matches).unwrap_or_else(|e| e.exit());
    cli.profile_flag = source::given_on_line(&matches);
    if let Err(e) = run(&cli) {
        std::process::exit(output::fail(&e, cli.common.json));
    }
}

pub fn run(cli: &Cli) -> Result<(), CliError> {
    let ctx = Ctx {
        cli,
        store: ConfigStore::new(BIN).with_override(cli.config.clone()),
    };
    match &cli.command {
        Command::Auth(AuthCmd::Reset { force }) => {
            source::no_profile(cli, "auth reset")?;
            // A config that cannot be read does not block the vault's wipe:
            // only the Chrome profiles go unlisted.
            let profiles: Vec<ProfileName> = match ctx.config() {
                Ok(cfg) => cfg
                    .profiles
                    .list()
                    .profiles
                    .iter()
                    .filter_map(|p| ProfileName::parse(&p.name).ok())
                    .collect(),
                Err(e) => {
                    ctx.note(&format!(
                        "warning: {}; the kept Chrome profiles are not removed",
                        e.message()
                    ));
                    Vec::new()
                }
            };
            crate::auth::reset(&profiles, *force, cli.common.interactive(), ctx.json(), ctx.quiet())
        }
        Command::Auth(cmd) => {
            let cfg = ctx.config()?;
            let profile = source::login_profile(cli, &cfg.profiles)?;
            match cmd {
                AuthCmd::Login(args) => crate::auth::login(args, &profile, ctx.json(), ctx.quiet()),
                AuthCmd::Status => crate::auth::status(&profile, ctx.json(), ctx.quiet()),
                AuthCmd::Logout => crate::auth::logout(&profile, ctx.json(), ctx.quiet()),
                AuthCmd::Reset { .. } => unreachable!("handled above"),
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
            let cfg = ctx.config()?;
            let profile = source::login_profile(cli, &cfg.profiles)?;
            let mut reader = crate::wag::Reader::open(&profile)?;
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
            let cfg = ctx.config()?;
            let profile = source::login_profile(cli, &cfg.profiles)?;
            let mut reader = crate::wag::Reader::open(&profile)?;
            crate::read::run(&cli.command, &mut reader, ctx.json(), ctx.quiet())
        }
        Command::Profiles(cmd) => {
            source::no_profile(cli, "profiles")?;
            profiles_cmd(&ctx, cmd)
        }
        Command::Config(cmd) => {
            source::no_profile(cli, "config")?;
            config(&ctx, cmd)
        }
        Command::SelfUpdate(args) => {
            source::no_profile(cli, "self-update")?;
            Updater {
                repo: REPO.into(),
                binary: BIN.into(),
                target: env!("BUILD_TARGET").into(),
                current: env!("CARGO_PKG_VERSION").into(),
            }
            .run(args, ctx.json(), ctx.quiet())
        }
        Command::Completions { shell } => {
            source::no_profile(cli, "completions")?;
            clap_complete::generate(*shell, &mut Cli::command(), BIN, &mut std::io::stdout());
            Ok(())
        }
        Command::Info => {
            source::no_profile(cli, "info")?;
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

fn profiles_cmd(ctx: &Ctx, cmd: &ProfilesCmd) -> Result<(), CliError> {
    match cmd {
        ProfilesCmd::List => {
            let list = ctx.config()?.profiles.list();
            if ctx.json() {
                output::json(&serde_json::to_value(&list).unwrap_or_default());
            } else if list.profiles.is_empty() {
                ctx.note(&format!(
                    "no profiles: `{BIN} profiles add <NAME>`, one per Walgreens account"
                ));
            } else {
                for p in &list.profiles {
                    println!("{}", p.name);
                }
            }
            Ok(())
        }
        ProfilesCmd::Add { name } => {
            let name = ProfileName::parse(name)?;
            let mut cfg = ctx.config()?;
            let added = cfg.profiles.add(name.clone());
            if added {
                ctx.store.save(&cfg)?;
            }
            output::emit(
                ctx.json(),
                "profile-add",
                json!({ "profile": name.as_str(), "added": added }),
                |_| {
                    ctx.note(&if added {
                        format!("added profile {name}; sign in with `{BIN} auth login --profile {name}`")
                    } else {
                        format!("profile {name} is already configured")
                    })
                },
            );
            Ok(())
        }
        ProfilesCmd::Remove { name, force } => {
            let name = ProfileName::parse(name)?;
            pk_cli_core::confirm::require_confirmable(*force, ctx.cli.common.interactive(), "remove a profile")?;
            if !ctx.config()?.profiles.contains(&name) {
                return Err(CliError::NotFound(format!("no profile `{name}`"))
                    .with_remedy(format!("`{BIN} profiles list` shows the configured ones")));
            }
            pk_cli_core::confirm::confirm(*force, &format!("Remove profile {name} and the session stored for it?"))?;
            let removed = crate::auth::forget_profile(&name)?;
            let mut cfg = ctx.config()?;
            cfg.profiles.remove(&name);
            ctx.store.save(&cfg)?;
            output::emit(
                ctx.json(),
                "profile-remove",
                json!({ "profile": name.as_str(), "session_removed": removed }),
                |_| {
                    ctx.note(&format!(
                        "removed profile {name}{}",
                        if removed { " and its stored session" } else { "" }
                    ))
                },
            );
            Ok(())
        }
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
