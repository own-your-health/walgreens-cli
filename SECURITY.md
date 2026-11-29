# Security

Report a vulnerability privately through GitHub's "Report a vulnerability"
(Security tab), not in an issue.

## What walgreens touches

- It contacts `www.walgreens.com`, and GitHub for `self-update`. No other
  host. No redirect is followed.
- It never sees the account's password: the person types it into Chrome.
- `auth login` opens Google Chrome in a profile kept for the login at
  `~/Library/Application Support/piekstra.walgreens/browser-profile-<PROFILE>`.
  Chrome runs without a debugging port while the person signs in. It is
  then reopened with a port bound to loopback, only as long as copying the
  cookies takes, and closed. While the port is open, any process on the
  machine could read the session.
- It sends the reads the site's own pages send. `walgreens api` is held to
  the reads `docs/api.md` lists, checked before anything is sent.
- It stores one vault entry per profile: the session's cookies, the
  browser's User-Agent, and two times. The vault (`pk_cli_auth::vault`) is
  encrypted owner-only files under `~/.config/walgreens/vault/`, with one
  key in the keychain (service `piekstra.walgreens`, account `vault-key`).
- The kept Chrome profile is set to continue where it left off, so it
  holds the session's cookies on disk, in Chrome's own encrypted cookie
  store, between runs. `auth logout` and `profiles remove` delete it.
- A cookie value never goes on a command line or into a log. No error
  quotes an answer's body.
- The config file (`0600`) holds the profile names: no secret, no email,
  no record.

## What walgreens never does

- Changes anything on the account: no refill, order, message or setting.
- Signs in by itself, or retries a refused sign-in.
- Sends a record or its contents anywhere except stdout, or a file or
  directory you name.
