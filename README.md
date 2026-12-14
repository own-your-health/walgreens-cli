# walgreens

Unofficial; not affiliated with or endorsed by Walgreens Co.

`walgreens` reads a Walgreens pharmacy account's own records, as the
account's holder, from walgreens.com. They can go to
[medrec](https://github.com/own-your-health/medrec-cli) (`medrec import
--from walgreens`) or into files you keep yourself. It reads:

- the prescription fills of the last 24 months, as the site's
  "Prescription records" page lists them: the drug and its NDC, the fill
  date, the quantity, the prescriber, the pharmacist, what you paid and
  what the plan paid;
- the immunizations Walgreens holds: the vaccine, the date, and where it
  was given.

It is read-only. It sends the requests the site's own pages send to show
these records, and nothing that changes the account.

## Who it is for

Anyone with a walgreens.com account, signing in as themselves. You need:

- macOS with Google Chrome in `/Applications` (the release builds are tested
  there). The sign-in happens in Chrome, by you;
- the account's email and password, typed by you into Chrome. walgreens
  never sees or stores them.

## Walgreens' terms

Walgreens publishes no patient-access API, and its terms of use limit
automated access to its site. Using walgreens is your decision. It reads
only your own account, as you, with the site's own requests, at the pace of
one command. Do not run it in a loop, and do not run it against an account
that is not yours.

## Signing in

The site's sign-in is behind a bot manager that refuses a sign-in from a
program, and from a Chrome window a program controls. So `walgreens auth
login` opens a plain Chrome window on the sign-in page, with no debugging
port and no automation flag, and you sign in there yourself. Once the
sign-in shows up in Chrome's cookie store, walgreens quits that Chrome so
the session is saved, reopens it briefly with a debugging port, copies the
walgreens.com cookies into its encrypted vault once the site answers signed
in, and closes it. If a stored session still works, `auth login` keeps it
and opens no window; to sign in again anyway, `walgreens auth logout
--profile <PROFILE>` first.

The Chrome profile is kept for the login at
`~/Library/Application Support/piekstra.walgreens/browser-profile-<STORAGE_NAME>`.
walgreens sets it to continue where it left off, so **it keeps the
session's cookies on disk** between runs, until `walgreens auth logout
--profile <PROFILE>` (or `profiles remove`, or `auth reset`) deletes it.

**A session lasts about 10 to 30 minutes outside the browser**, and
walgreens cannot renew one without you. Sign in just before an export. A
read whose session has ended exits 3 and names the command that signs in
again. `walgreens auth status --profile <PROFILE> --json` says, without a
request, whether a session is `stored`, `likely_ended` (unused for 30
minutes), `ended` (refused on the last read), `unreadable` or `none`, in
its `session` field.

Try one sign-in at a time. If the site refuses it ("Sorry, we're
experiencing an issue"), stop for the day: each refused attempt makes the
next one more likely to be refused.

## Install

From a release: pick the target for the machine, `aarch64-apple-darwin`
(Apple silicon), `x86_64-apple-darwin` (Intel Mac) or
`x86_64-unknown-linux-gnu`.

```sh
t=aarch64-apple-darwin
gh release download --repo own-your-health/walgreens-cli --pattern "walgreens-$t.tar.gz*" &&
  shasum -a 256 -c "walgreens-$t.tar.gz.sha256" &&
  tar -xzf "walgreens-$t.tar.gz" &&
  mkdir -p ~/.local/bin && mv walgreens ~/.local/bin/
```

`~/.local/bin` must be on `PATH`, or move the binary to a directory that is.

Or from source, at a tag:

```sh
cargo install --git https://github.com/own-your-health/walgreens-cli --tag v0.3.0 --locked
```

`walgreens self-update` moves to the newest release.

## Quick start

```sh
walgreens profiles add me
walgreens auth login --profile me              # sign in in the Chrome window it opens
walgreens patients list --profile me           # the account holder, with the id
walgreens fills list --profile me              # the last 24 months
walgreens immunizations list --profile me
walgreens records export --profile me --patient <ID> --ndjson | medrec import --from walgreens
```

Every command that uses a sign-in needs `--profile <NAME>`, before or after the
command. Without it the command is exit 2 and lists the configured profiles,
before the keychain is read or a request made. There is no default, no
environment variable names one, and a lone profile is never picked. Every
command takes `--json`.

## Records

`records export` writes the account holder's records as one
records-stream/v1 stream (health-records/v1):

| Resource | What |
|---|---|
| `Patient` | the account holder |
| `Organization` | Walgreens, the pharmacy; and each store where an immunization was given |
| `MedicationDispense` | one per fill, with its prescription as a contained `MedicationRequest` |
| `Immunization` | one per immunization |

`docs/fhir.md` has the mapping, and `docs/api.md` every request.

Family members whose prescriptions the account manages are not read.

## Commands

| Command | |
|---|---|
| `auth key` | read the vault's key past every cache and say whether macOS asked (auth-key/v1); no profile. Run it once at the screen after an install or an update and choose "Always Allow"; `--no-dialog` then checks, exit 0 when the next read raises no dialog, exit 3 when it would |
| `auth login\|status\|logout\|reset` | the session, kept in an encrypted vault whose key is in the keychain |
| `profiles list\|add\|rename\|remove\|leftovers` | one profile per Walgreens account (profile-list/v1, profile-change/v1, profile-leftovers/v1, profile-leftover-removed/v1) |
| `patients list` | the account holder (patient-list/v1) |
| `fills list [--since] [--until]` | the fills (fill-list/v1) |
| `immunizations list` | the immunizations (immunization-list/v1) |
| `records export` | the records (records-stream/v1) |
| `api <METHOD> <PATH>` | one of the reads `docs/api.md` lists, as it answers |
| `config path\|show`, `self-update`, `completions`, `info` | the family's standard commands |

| Exit code | When |
| --- | --- |
| 0 | ok |
| 1 | a local failure: Chrome would not start or quit, or the Chrome profile is busy or broken. From the keychain: the vault's key is lost (`walgreens auth reset`), what is stored does not read (`walgreens auth logout`), or the key was not given at a terminal: its dialog was denied there, or the keychain is locked; nothing is lost, so run the command again and allow it. While the dialog is open the command waits |
| 2 | usage |
| 3 | sign-in needed. Also the vault's key not given with nobody to answer: a read without a terminal that waited 60 seconds for its dialog (`WALGREENS_KEYCHAIN_WAIT` sets another wait in seconds, `0` for none; do not run it again at once, since each run raises another dialog: answer it, or run `walgreens auth key` at the screen), `profiles leftovers` with `--no-dialog` or `--wait`, and `auth key` whenever it did not get the key |
| 4 | not found |
| 5 | Walgreens failed or answered nothing clear; the keychain is out of reach (`error.reason` is `keychain_unreachable`: the process outlived its login session, or runs with another HOME); or another walgreens held the session lock for too long. After that last one `auth logout` has deleted the session: run it again to finish |
| 6 | a destructive command (`auth reset`, `profiles remove`, `profiles leftovers --remove`) without a terminal to ask on and without `--force` |
| 130 | a sign-in interrupted with Ctrl-C |

A key that was not given has `error.reason` `key_not_read`, whatever the exit
code: exit 1 at a terminal, exit 3 without one past its wait, and exit 3 from
`auth key` always (cli-common's `auth key` contract, DESIGN.md §1.4). A script
that must tell "allow the keychain's dialog" from "sign in again" reads
`error.reason`.

`records export --ndjson` that fails before its stream begins prints the error
line, then its `--json` error document (`{"error": {code, message, reason?,
remedy?}}`) as the last line of stderr, so medrec reads why; stdout stays empty.

## Profiles

A storage name is a profile's own and never changes: the name the profile was
added with, or for one added since `profiles rename` came, that name and 16
random hex digits (`storage_name` in the config). So a profile removed and
added again, or a config made anew, starts signed out.

`profiles leftovers` lists what is kept that no profile in this config has, and
`--remove <STORAGE_NAME>` deletes one after asking. Another `--config` of yours
may still use a listed one.

`medrec refresh` finds a source's login by the profile's name. After a rename,
bind the source again: `medrec --profile <FOLDER> refresh add --source <ID>
--provider-profile <NEW NAME>`.

`auth logout` removes the session, then the Chrome profile. `profiles remove`
starts with the Chrome profile and, while Chrome is open on it, removes
nothing. `auth reset` removes every session, the vault's key and every Chrome
profile walgreens keeps, for every `--config`: they share one vault.

### Upgrading

From 0.2 to 0.3 (cli-common v0.57.0), nothing to do for sign-ins. Scripts change
where they relied on one of these:

- `auth reset` is cli-common's `auth-reset/v1`, the family's shared document: it
  counts what went as `entries_removed`, gives `browser_profiles_removed` as
  before, `also` with the kept Chrome profiles, `ended_at_provider: false` and,
  where the names read without a dialog, `entries_of_no_profile`. `removed`, the
  same count as `entries_removed`, is still there and deprecated: it goes at the
  next minor version.
- New: `auth key` reads the vault's key past every cache and says whether macOS
  asked (auth-key/v1). Run it once at the screen after an install or an update.
- A command that nobody watches no longer waits for ever for the keychain:
  without a terminal it ends after 60 seconds with exit 3 (`key_not_read`).
- A missing, unknown or malformed `--profile` has a reason in the JSON error.
- Going back to 0.2: the first `profiles add` or `rename` keeps the config as it
  was, in `config.json.before-storage-names`; put that file in the place of
  `config.json`.

From 0.1 to 0.2, nothing to do for sign-ins: the profiles you have keep their names,
sessions and Chrome profiles and settings. Scripts change where they relied on one of these:

- `WALGREENS_PROFILE` is not read. Pass `--profile`.
- `profiles add` and `profiles remove` print `profile-change/v1`.
- `profiles add` of a configured profile is exit 2 (it was 0), and `profiles
  remove` of one that is not is exit 2 (it was 4). A setup step that may run
  twice checks `profiles list --json` first.
- A keychain that is out of reach (the process outlived its login session, or
  runs with another HOME) is exit 5 (it was 1), with `error.reason`
  `keychain_unreachable`. A vault key that was not given is exit 1 as before,
  now with `error.reason` `key_not_read`.
- `auth reset` removes the Chrome profiles of every `--config`, not only this
  one's, and no longer fails when the config cannot be read.

Going back to v0.1.1 works until a profile is added or renamed. After that
v0.1.1 refuses the config (exit 1, "was written by a newer version") and
changes nothing. Before going back, remove each profile added since and rename
each renamed one back, with this release. A profile removed for this is added
and signed in again there.

## License

Copyright (C) 2026 Caleb Piekstra. Licensed under the GNU Affero General
Public License, version 3 only (AGPL-3.0-only); see LICENSE.
