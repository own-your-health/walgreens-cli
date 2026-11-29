# Changelog

## 0.1.0

- First release, on cli-common v0.40.0: the sign-in hand-off in a Chrome with
  no debugging port (`sign_in_without_port`), the session kept in a vault; `patients`,
  `fills`, `immunizations`, `records export` (MedicationDispense per fill,
  Immunization per immunization), `api`, `profiles`, `config`,
  `self-update`, `completions`, `info`.
- `pk-med-records` is pinned to medical-common commit 8178da4 (0.6.14, which
  pins cli-common v0.40.0) until its v0.6.14 tag exists; a later release moves
  to the tag.
