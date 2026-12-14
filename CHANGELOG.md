# Changelog

## 0.3.0

On cli-common v0.57.0 and medical-common v0.6.21 (from v0.56.0 and v0.6.17).

- **Breaking: `auth reset` is cli-common's.** `auth-reset/v1` counts what went as
  `entries_removed`. `removed`, the same count, is still there and deprecated:
  it goes at the next minor version; read `entries_removed`.
  `browser_profiles_removed` stays, and `also` names the kept Chrome profiles
  with their count. It also gives `ended_at_provider: false` and, where the names
  read without a dialog, `entries_of_no_profile`. A Chrome profile that stays (its
  Chrome is open) is exit 1 after the rest went, naming it, as before.
- **A command that nobody watches no longer waits for ever for the keychain.**
  Without a terminal it ends after 60 seconds with exit 3 (`key_not_read`). Do not
  run it again at once, since each run raises another dialog: answer the dialog,
  or run `walgreens auth key` at the screen and choose Always Allow.
  `WALGREENS_KEYCHAIN_WAIT` sets another wait in seconds, `0` for none.
- **A missing, unknown or malformed `--profile` has a reason in the JSON error**:
  `profile_required`, `profile_unknown`, `profile_invalid`. Exit 2, as before.
- **Going back**: the first `profiles add` or `rename` of this release keeps the
  config as it was, in `config.json.before-storage-names`. To return to 0.2.0,
  install it and put that file in the place of `config.json`. Profiles added since
  are not in it.
- New: `auth key` reads the vault's key past every cache and says whether macOS
  asked (auth-key/v1). Run it once at the screen after an install or an update.
- New: `records export --ndjson` that fails before its stream begins ends stderr
  with its `--json` error document, so medrec reads its reason. The stream, and
  stdout, are as before; `--ndjson --json` is still refused.
- `WALGREENS_KEYCHAIN_SERVICE` no longer puts the vault's key in a file: in a
  release build that service's key is a keychain item. The tests' key file is in a
  build with the feature `test-keys` alone (`WALGREENS_TEST_KEYS`).

## 0.2.0

- **Breaking: every command that uses a sign-in names its profile with
  `--profile`.** `WALGREENS_PROFILE` is no longer read. Without the flag it is exit 2,
  listing the configured profiles, before the keychain is read or a request
  made.
- **Breaking: `profiles add` and `profiles remove` print `profile-change/v1`**
  (`action`, `name`), not `profile-add/v1` and `profile-remove/v1`. Adding a
  configured profile is exit 2 (was 0 with `added: false`), and removing one
  that is not is exit 2 (was 4).
- **Breaking: a keychain that is out of reach is exit 5 (was 1)**,
  `error.reason` `keychain_unreachable`: the process outlived its login session,
  or runs with another HOME. A vault key that was not given is exit 1 as before,
  now with `error.reason` `key_not_read`.
- `profiles rename <FROM> <TO>`: the profile stays signed in. `profiles
  leftovers` lists what is kept that no profile in the config has; `--remove
  <STORAGE_NAME>` deletes one after asking. A profile added from now on keeps
  what it has under a storage name of its own, so one removed and added again
  starts signed out.
- `auth login` reads the vault's key before it asks Walgreens or opens a window,
  and stores nothing for a profile that was removed meanwhile.
- Fixed: a read that was running while the profile was signed in again wrote its
  own session over the new one, or marked the new one as ended. It now writes
  only over the sign-in it read.
- `auth logout` leaves the Chrome profile in place when the session could not be
  deleted. `profiles remove` starts with the Chrome profile, and removes nothing
  while Chrome is open on it or the keychain is out of reach.
- `auth reset` says that it covers every `--config`, and removes every Chrome
  profile walgreens keeps. It removed those of this config's profiles, and
  failed when the config could not be read.
- A read whose session could not be written back succeeds with a warning. It
  failed. When another walgreens keeps the session lock, a run waits for it once
  and then writes back no more.
- Two walgreens commands that change the config at once both land.
- cli-common v0.56.0 and medical-common v0.6.17. Building needs Rust 1.89.

Upgrading and going back: README, "Upgrading".

## 0.1.1

- `auth status --json` gives `renews: false` and `lasts_secs: 600`, which
  medrec's refresh policy reads in place of its defaults.
- An unfinished sign-in no longer says to run `auth login` again twice; the
  remedy adds only the `auth logout` step for a window already signed in.

## 0.1.0

- First release, on cli-common v0.40.0: the sign-in hand-off in a Chrome with
  no debugging port (`sign_in_without_port`), the session kept in a vault; `patients`,
  `fills`, `immunizations`, `records export` (MedicationDispense per fill,
  Immunization per immunization), `api`, `profiles`, `config`,
  `self-update`, `completions`, `info`.
