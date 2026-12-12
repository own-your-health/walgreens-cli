# Fixtures

Every fixture is synthetic. Its keys, nesting and types follow the answers
`docs/api.md` describes. Its values are invented:

- the person is Alex Example, born on 1 January 1990. The prescribers and
  pharmacists are Sam, Robin and Pat Example;
- the prescription record holds three fills of two prescriptions, and the
  immunization record three immunizations: two that share one record id
  (the site's record id is not unique per vaccine), and one with its own;
- the drugs, vaccines, plan and services are `Example …`;
- numbers are zeros followed by at most three digits (`0000001`), NDCs are
  zeros and one digit, and phone numbers start with 555;
- emails are at `example.com`, addresses on Example St, amounts round;
- tokens are `example-…`.

No fixture is a capture, and none holds a value, a count or a scenario
taken from a real account. `tests/no_personal_data.rs` checks the tracked
files for personal-data shapes, and checks that the people the site
fixtures name are the invented ones.

`written-by-v0.1.1.json` is a config, a vault (its files in base64) and the
vault's key, written by walgreens v0.1.1's own code with dummy values: two
profiles, each with a session. The key was made for this file.
