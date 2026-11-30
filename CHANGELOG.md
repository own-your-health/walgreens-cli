# Changelog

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
