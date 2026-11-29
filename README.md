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
`~/Library/Application Support/piekstra.walgreens/browser-profile-<PROFILE>`.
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
cargo install --git https://github.com/own-your-health/walgreens-cli --tag v0.1.0 --locked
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

Every command that reads the account needs `--profile` (or
`WALGREENS_PROFILE`). There is no default profile, and a lone profile is
never picked. Every command takes `--json`.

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
| `auth login\|status\|logout\|reset` | the session, kept in an encrypted vault whose key is in the keychain |
| `profiles list\|add\|remove` | one profile per Walgreens account |
| `patients list` | the account holder (patient-list/v1) |
| `fills list [--since] [--until]` | the fills (fill-list/v1) |
| `immunizations list` | the immunizations (immunization-list/v1) |
| `records export` | the records (records-stream/v1) |
| `api <METHOD> <PATH>` | one of the reads `docs/api.md` lists, as it answers |
| `config path\|show`, `self-update`, `completions`, `info` | the family's standard commands |

Exit codes: 0 ok, 1 a local failure (Chrome would not start or quit, the
Chrome profile is busy or broken), 2 usage, 3 sign-in needed, 4 not found,
5 Walgreens failed or answered nothing clear, 6 confirmation needed, 130 a
sign-in interrupted with Ctrl-C.

## License

Copyright (C) 2026 Caleb Piekstra. Licensed under the GNU Affero General
Public License, version 3 only (AGPL-3.0-only); see LICENSE.
