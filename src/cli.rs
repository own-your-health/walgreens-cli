//! The command tree (piekstra-cli/1, health-records/v1).

use std::path::PathBuf;

use clap::{Args, Parser, Subcommand};
use clap_complete::Shell;
use pk_cli_config::profile::command::ProfilesWithoutAdopt;
use pk_cli_config::profile::{FlagHelp, ProfileFlag};
use pk_cli_core::CommonArgs;
use pk_cli_selfupdate::SelfUpdateArgs;

pub const BIN: &str = "walgreens";

/// What `--profile`'s help says.
pub struct Help;

impl FlagHelp for Help {
    const ABOUT: &'static str =
        "The login to use, one per Walgreens account. Every command that uses a sign-in (auth, \
                                 patients, fills, immunizations, records, api) requires it, except `auth reset`, \
                                 which covers every profile; `auth reset` and the other commands refuse it. There is \
                                 no default.";
    const SIGN_IN: &'static str = "auth login --profile <NAME>";
}

/// A Walgreens pharmacy account's own records: prescription fills and
/// immunizations. Read-only; unofficial, not affiliated with or endorsed by
/// Walgreens Co.
#[derive(Parser, Debug)]
#[command(name = BIN, version, long_version = pk_cli_core::version!(), about, long_about = None)]
pub struct Cli {
    #[command(flatten)]
    pub common: CommonArgs,

    /// Override the config file location.
    #[arg(long, global = true, value_name = "PATH")]
    pub config: Option<PathBuf>,

    #[command(flatten)]
    pub profile: ProfileFlag<Help>,

    #[command(subcommand)]
    pub command: Command,
}

#[derive(Subcommand, Debug)]
pub enum Command {
    /// The Walgreens sign-in: one per --profile.
    #[command(subcommand)]
    Auth(AuthCmd),
    /// The logins: one profile per Walgreens account: list, add,
    /// rename and remove them, and list what no profile has
    /// (profile-list/v1, profile-change/v1, profile-leftovers/v1).
    #[command(subcommand)]
    Profiles(ProfilesWithoutAdopt),
    /// The person the account belongs to (patient-list/v1).
    #[command(subcommand)]
    Patients(PatientsCmd),
    /// The prescription fills of the last 24 months, as the site's
    /// "Prescription records" lists them (fill-list/v1).
    #[command(subcommand)]
    Fills(FillsCmd),
    /// The immunizations Walgreens holds for the account
    /// (immunization-list/v1).
    #[command(subcommand)]
    Immunizations(ImmunizationsCmd),
    /// The account's records as a records-stream/v1 NDJSON stream.
    #[command(subcommand)]
    Records(RecordsCmd),
    /// One read of the site as --profile, printed as it answers. Read-only:
    /// only the reads docs/api.md lists are sent.
    Api(ApiArgs),
    /// Where the config file is, and what it holds.
    #[command(subcommand)]
    Config(ConfigCmd),
    /// Update to the latest release from GitHub.
    SelfUpdate(SelfUpdateArgs),
    /// Print a shell completion script.
    Completions { shell: Shell },
    /// Machine-readable capability discovery (cli-info/v1).
    Info,
}

#[derive(Subcommand, Debug)]
pub enum AuthCmd {
    /// Sign in to walgreens.com as --profile, by hand, in a Chrome window
    /// walgreens opens, and keep the session's cookies in walgreens's vault:
    /// encrypted files under ~/.config/walgreens/vault/, sealed with a key
    /// held in the OS keychain (auth-login/v1). The window has no debugging
    /// port while you sign in; walgreens quits it once you are signed in,
    /// then reopens it briefly to copy the cookies. walgreens never sees or
    /// stores the password. The Chrome profile is kept, with the session's
    /// cookies, at ~/Library/Application Support/piekstra.walgreens/
    /// browser-profile-<STORAGE_NAME> until `auth logout`. A session that still
    /// works is kept, and no window opens; `auth logout` first signs in
    /// anew. A new sign-in replaces the session
    /// stored for the profile. Outside the browser a session lasts about 10
    /// to 30 minutes, so sign in just before an export.
    Login(LoginCmd),
    /// Whether a session is stored for --profile, and when it was last used
    /// (auth-status/v1). Sends no request.
    Status,
    /// Remove the session stored for --profile and its Chrome profile
    /// (auth-logout/v1).
    Logout,
    /// Remove every stored session, the vault's key from the keychain, and
    /// every kept Chrome profile, whichever --config they are of: the family's
    /// auth-reset/v1, with `entries_removed`, `browser_profiles_removed`,
    /// `also`, `ended_at_provider` and `entries_of_no_profile`, and `removed`
    /// (deprecated). A Chrome profile it cannot remove is exit 1 after the
    /// vault is cleared. Asks first; without a terminal it needs --force
    /// (exit 6).
    Reset {
        /// Do not ask.
        #[arg(long)]
        force: bool,
    },
    /// Read the vault's key from the keychain past every cache and say whether
    /// macOS had to ask (auth-key/v1). The first command to run after an
    /// install or an update, at the screen, choosing Always Allow. Exit 3
    /// (`key_not_read`) when the key was not given, or `--no-dialog` finds that
    /// the next read would ask.
    Key(pk_cli_auth::key::KeyArgs),
}

#[derive(Args, Debug)]
pub struct LoginCmd {
    /// How long to wait for the sign-in, in seconds.
    #[arg(long, value_name = "SECONDS", default_value_t = 600)]
    pub timeout: u64,
}

#[derive(Subcommand, Debug)]
pub enum PatientsCmd {
    /// The account holder, with the id `records export --patient` takes.
    #[command(visible_alias = "ls")]
    List,
}

#[derive(Subcommand, Debug)]
pub enum FillsCmd {
    /// The fills, newest first. Without --since, the 24 months the site
    /// keeps online.
    #[command(visible_alias = "ls")]
    List(FillsArgs),
}

#[derive(Args, Debug)]
pub struct FillsArgs {
    /// The first fill date, YYYY-MM-DD.
    #[arg(long, value_name = "DATE")]
    pub since: Option<String>,
    /// The last fill date, YYYY-MM-DD (default today).
    #[arg(long, value_name = "DATE")]
    pub until: Option<String>,
}

#[derive(Subcommand, Debug)]
pub enum ImmunizationsCmd {
    /// The immunizations, newest first.
    #[command(visible_alias = "ls")]
    List,
}

#[derive(Subcommand, Debug)]
pub enum RecordsCmd {
    /// The account holder's records as records-stream/v1 (what `medrec
    /// import --from walgreens` reads): the Patient, Walgreens as the
    /// pharmacy (Organization), a MedicationDispense per fill of the last 24
    /// months and an Immunization per immunization. On stdout with
    /// --ndjson, or to DIR/records.ndjson with -o (test servers only).
    Export(ExportArgs),
}

#[derive(Args, Debug)]
pub struct ExportArgs {
    /// The person, as `patients list` names them.
    #[arg(long, value_name = "ID")]
    pub patient: String,
    /// Write the stream to stdout.
    #[arg(long, conflicts_with = "output", required_unless_present = "output")]
    pub ndjson: bool,
    /// Write the stream to DIR/records.ndjson instead (records-export/v1 on
    /// stdout). For test servers only: real records go straight into medrec.
    #[arg(short, long, value_name = "DIR")]
    pub output: Option<PathBuf>,
}

/// `walgreens api <METHOD> <PATH>`: one of the reads docs/api.md lists.
#[derive(Args, Debug, Clone)]
pub struct ApiArgs {
    /// GET or POST (any case), as the read is sent by the site.
    pub method: String,
    /// The read's path on www.walgreens.com, with its query (e.g.
    /// /account/userInfo).
    pub path: String,
    /// The JSON body of a POST (default `{}`).
    #[arg(long, value_name = "JSON")]
    pub body: Option<String>,
    /// Write the answer's body to this file instead of stdout.
    #[arg(short, long, value_name = "PATH")]
    pub output: Option<PathBuf>,
}

#[derive(Subcommand, Debug)]
pub enum ConfigCmd {
    /// Print the config file path.
    Path,
    /// Show the configuration: the profiles. It holds no secret.
    Show,
}
