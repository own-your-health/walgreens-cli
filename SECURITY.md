# Security

Report a vulnerability privately through GitHub's "Report a vulnerability"
(Security tab), not in an issue.

## What walgreens touches

- It contacts `www.walgreens.com`, and GitHub for `self-update`. No other
  host. No redirect is followed.
- It never sees the account's password: the person types it into Chrome.
- `auth login` opens Google Chrome in a profile kept for the login at
  `~/Library/Application Support/piekstra.walgreens/browser-profile-<STORAGE_NAME>`.
  Chrome runs without a debugging port while the person signs in. Once per
  Chrome profile, before that, it runs with a port on `about:blank` and
  Chrome's settings page alone, to set the profile to restore its session.
  After the sign-in it is reopened with a port bound to loopback until the
  site answers signed in and the cookies are copied, or the wait runs out
  (up to `--timeout`), and closed. While a port is open, any process on the
  machine could read the session.
- It sends the reads the site's own pages send. `walgreens api` is held to
  the reads `docs/api.md` lists, checked before anything is sent.
- It stores one vault entry per profile: the session's cookies, the
  browser's User-Agent, and two times. The vault (`pk_cli_auth::vault`) is
  encrypted owner-only files under `~/.config/walgreens/vault/`, with one
  key in the keychain (service `piekstra.walgreens`, account `vault-key`).
  Every write and removal holds one lock,
  `~/.config/walgreens/token-refresh.lock`. What a read changes in the entry
  goes back only over the sign-in it read, never over a newer one.
- The kept Chrome profile is set to continue where it left off, so it
  holds the session's cookies on disk, in Chrome's own encrypted cookie
  store, between runs. `auth logout`, `profiles remove` and `auth reset`
  delete it. `auth reset` covers every `--config`: all of them share the
  vault, and it deletes every Chrome profile walgreens keeps.
- `auth logout` removes the session first, then the Chrome profile. `profiles
  remove` starts with the Chrome profile and removes nothing while Chrome is
  open on it. Neither needs the vault's key. With the keychain out of reach
  both stop with nothing removed. `profiles leftovers` lists what no profile in
  the config has, and `--remove` deletes it after asking.
- A keychain dialog that is denied stops `auth login` before
  Walgreens is asked or a window opens, with nothing changed.
  While it is open, the command waits at a terminal; without one it waits
  60 seconds and ends with exit 3 (`key_not_read`), nothing changed.
- Walgreens is not told of a removal: the session ends there by itself.
- A cookie value never goes on a command line or into a log. No error
  quotes an answer's body.
- The config file (`0600`) holds the profile names and their storage names: no secret, no email,
  no record.
  The first storage name written to it leaves a copy of the file as it was
  beside it, `config.json.before-storage-names` (`0600` too), for going back to
  a release before; it holds the same kind of content.
- A release build keeps the vault's key only in the keychain. The tests' key in a
  file (`WALGREENS_TEST_KEYS`) is in a build with the feature `test-keys` alone, which
  no release has: `make smoke` checks that the binary does not hold the variable.

## What walgreens never does

- Changes anything on the account: no refill, order, message or setting.
- Signs in by itself, or retries a refused sign-in.
- Sends a record or its contents anywhere except stdout, or a file or
  directory you name.
