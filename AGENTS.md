# AGENTS.md — walgreens-cli

`walgreens` reads a Walgreens pharmacy account's own records (prescription
fills and immunizations) for medrec (`medrec import --from walgreens`).
Rust, on cli-common (`pk-cli-*`) and medical-common (`pk-med-*`), pinned to
tags.

## Layout

| File | What it owns |
|---|---|
| `src/cli.rs` | The command tree |
| `src/app.rs` | Dispatch; `Host`, what `profiles` removes and lists; `config`, `info` |
| `src/signin.rs` | The sign-in hand-off: the one seam between `auth login` and Chrome |
| `src/http.rs` | The host, the test root override, one HTTP client |
| `src/wag.rs` | `Reader`: reads with the session's cookies and the CSRF token |
| `src/auth.rs` | `auth *` and `api` |
| `src/session.rs` | The vault entries (the one seam that knows where secrets live), what is held (`Held`), and the lock around each write and removal |
| `src/site.rs` | The site's answers: the holder, the fills, the immunizations |
| `src/records.rs` | The FHIR mapping and the records stream |
| `src/read.rs` | `patients`, `fills`, `immunizations`, `records export` |
| `docs/api.md` | Every request, how it was learned, and the traps |
| `docs/fhir.md` | What each FHIR resource carries |

## Medical data rules

- Real records never reach tracked files, commits, pull requests or issues.
  Tests and fixtures are synthetic: invented values, invented scenarios.
- Field names, paths and codes the site answers with are its contract and
  may appear in fixtures. Which items there are, how many, and any date,
  name, number or amount never come from a real answer.
- No credential in argv or a log. The session's cookies are a credential:
  report their names and count, never a value.

## Profiles

Every command that uses a sign-in needs `--profile` (medical-common DESIGN.md
§1.1). There is no default, and a lone profile is never picked. `profiles` is
cli-common's.

The vault entry and the kept Chrome profile are named by
`StoredProfile::storage()`, never by the profile's name, which a rename
changes. The entry is the bare storage name, as every release has written it,
so `LoginStore::leftovers` counts the entries itself. Each write goes through
`LoginStore::lock`, which is not re-entrant. A read keeps what it changed with
`put_back`, only over the sign-in it read (`Login::same_sign_in`). Only
`Held::Lost` may be replaced or removed unread: an error is a keychain that did
not give the key, and stops a command with nothing changed.

## Walgreens

Read `docs/api.md` before changing a request. The sign-in is behind a bot
manager: walgreens never sends the sign-in request itself and never fills
the form. The window the person signs in in has no debugging port. Chrome
runs with a port only on `about:blank` and Chrome's settings page, once
per Chrome profile, to set it to restore its session, and after the
sign-in, on the restored session. One sign-in per `auth login`; a refusal is not retried. Send
only the reads the site's own pages send, with the values they send.

## Tests are offline, always

`cargo test` and `make verify` reach no Walgreens host, no keychain and no
browser. `WALGREENS_KEYCHAIN_SERVICE` makes the vault a test one, with its
key in a file when `WALGREENS_TEST_KEYS` is set too, in a build with the
feature `test-keys` (`make test` and `make lint` build with it; no release
does). `WALGREENS_TEST_ROOT` points the site at the mock in
`tests/support`, on 127.0.0.1, whose `/__test/browser-sign-in` stands in for
the person's browser. Nothing a test runs opens a window or a dialog.

`tests/profile_required.rs` is the command table, with pk-med-records' tests of
§1.1.

## Shipping

`make verify` is the gate CI runs. `make dogfood` runs the black-box tests
against an installed binary. Releases come from a `v*` tag
(`.github/workflows/release.yml`).
