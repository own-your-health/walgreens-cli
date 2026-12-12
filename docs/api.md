# How walgreens reads a Walgreens account

Walgreens publishes no patient-access API. walgreens.com's pages request
their records as JSON from the site itself. walgreens sends those same
requests, with the same headers, and no others. Everything here is the
site's own requests, as its pages send them, written down in November
2026.

Every request goes to `https://www.walgreens.com`. The sign-in page is for
customers ("Your Account"). Pharmacy staff do not sign in there.

## Signing in

The browser signs in with `POST /profile/v1/login` and a JSON body of the
user name and password. It sends a `deviceinfo` header, a FingerprintJS
result as JSON, and `x-xsrf-token`. The answer sets the session's cookies,
among them `jwt`, `profileId`, `2fa_v2`, `myWagId`, `sysId`,
`encLoyaltyId` and `FirstName`. The login bundle also names
`/profile/v1/sendCode`, `/profile/v1/validate/pincode`,
`/profile/v1/authenticate`, `/profile/v1/checkAccount` and
`/profile/v1/retrieveUser`, for the code step and account recovery. These
were not observed.

The sign-in is behind Akamai's bot manager (`_abck`, `bm_sz`, `ak_bmsc`,
`bm_*` cookies). What was observed:

| Where the sign-in ran | Sign-ins | Refused |
|---|---|---|
| An HTTP client | 1 | 1 (403 `Access Denied`, before any password check) |
| Chrome with `--remote-debugging-port` | 3 | 2 |
| Chrome without a debugging port | 3 | 0 |

A refused attempt seems to raise the account's risk score: the refusal
right after the HTTP attempt was in a window that otherwise worked. So
walgreens never signs in itself. `auth login` hands the sign-in to the
person, through pk-cli-browser's `Launch::sign_in_without_port` (cli-common
v0.40.0):

1. First it reads `/account/userInfo` with the stored cookies, if any. A
   200 with a `profileId` keeps them: no window opens, since in a Chrome
   profile that is still signed in no new sign-in cookie would appear. Only
   a 401 or a redirect to the sign-in page goes on. An answer that says
   nothing (a 429, a 5xx, the edge's 403 page, a 200 without the CSRF token
   or the `profileId`) exits 5 with no window, and so does any other
   status. If that keeps happening, `walgreens auth logout --profile <NAME>`
   removes the stored session, and `auth login` then opens the window. When
   the check finds the session signed in, the cookies its answers set are
   kept. When it finds it signed out, the stored cookies are left as they
   were and `refused_at` is recorded. On any other answer the entry is not
   changed. To sign in again
   while a session works (another account, say), `auth logout` first.
2. Once per Chrome profile, the profile is set to continue where it left
   off (`session.restore_on_startup = 1`), so the session-only cookies
   survive a restart. Chrome runs for that with a debugging port, on
   `about:blank` and its own settings page alone, and closes before the
   sign-in window opens.
3. Chrome opens on `/login.jsp` in the profile walgreens keeps for the
   login, `~/Library/Application Support/piekstra.walgreens/browser-profile-<STORAGE_NAME>`,
   with no debugging port and no automation flags. The person signs in.
4. The crate reads the profile's cookie database (names and creation times
   only) every 2 seconds until a `jwt` for `walgreens.com` newer than the
   one there before appears, then quits that Chrome with `SIGINT`, so the
   session is saved. `SIGTERM` would record a crash and lose it.
5. Chrome reopens with a debugging port and no URL, on the restored
   session. The capture takes the `walgreens.com` cookie jar and Chrome's
   User-Agent once `/account/userInfo`, with the account page's CSRF token,
   answers 200 with a `profileId`, with the cookies those two answers set.
   After a signed-out answer the check waits 30 seconds before asking again,
   so a session the site refuses is not asked about at every poll. A 401 or a redirect waits; an answer
   that says nothing backs off and asks again. Then Chrome closes.
6. The cookies and the User-Agent go into the vault.

`--timeout` (600 seconds by default) bounds the sign-in window, and then,
separately, the capture on the restored session, so one `auth login` can
wait up to twice it. Running out, or closing the window, exits 3: run
`walgreens auth login --profile <NAME>` again and sign in in the window. If
the window showed the person already signed in, the kept profile is signed
in while the vault is not, and no newer `jwt` appears: `walgreens auth
logout --profile <NAME>` first starts it over. A capture whose every check
was inconclusive until the end exits 5. Ctrl-C stores nothing and exits
with code 130. A Chrome still running in the profile, or one that would not
quit or recorded a crash, exits 1 with the crate's message. `--fresh-profile` does not exist here:
the hand-off needs the kept profile.

The kept profile holds the session's cookies on disk, in Chrome's own
encrypted store, until `auth logout` (or `profiles remove`, or `auth
reset`) deletes it. Deleting it is also the
only way to undo the continue-where-you-left-off setting.

The browser-explore plugin's `browser-handoff` skill describes the
technique.

## How long a session lasts

Many of the site's cookies are session-only, and `jwt` and
`session_id` are among them. Used only from HTTP, keeping every
`Set-Cookie` the answers send and reading `/account/userInfo` every 10
minutes, a session ended after 10 to 30 minutes in two runs: one answered
401 at 20 minutes, the other ended between 20 and 30.

walgreens does not keep a session alive. The site's own pages call
`POST /login/token/refresh`, which was not tried from HTTP. Sign in just
before an export: `auth login` and the reads that follow run within the
same few minutes. `auth status` says a session has likely ended once 30
minutes have passed since its last use. It sends no request to find out.

`auth status --json` (auth-status/v1) names the state in `session`:

| `session` | `authenticated` | Means |
|---|---|---|
| `none` | false | nothing is stored for the profile |
| `stored` | true | a session is stored and was used within 30 minutes |
| `likely_ended` | false | one is stored, last used longer ago: sign in before reading |
| `ended` | false | the site refused it on the last read (a 401 or the sign-in page): sign in |
| `unreadable` | false | an entry is stored that can never be read: `auth login` replaces it |

With a keychain that does not give the vault's key, or with the key lost,
`auth status` is an error and prints no state.

`used_at` moves only when a read goes through: the account page carried
its CSRF token, or an answer was the JSON asked for. A refused read sets
`refused_at` instead, and so does an `auth login` whose check finds the
stored session signed out. It is cleared by a new sign-in, by a later read
that goes through, or by `auth login` finding the stored session still
signed in. A rate limit or a server error changes neither. A run writes
neither over a sign-in newer than the one it read. `auth status` also carries
`signed_in_at`, `used_at`, `refused_at`, `minutes_since_use`,
`likely_ended`, `renews_itself` (always false) and `browser_profile`
(whether the kept Chrome profile exists). For medrec's refresh policy it
gives `renews: false` (walgreens never renews a session) and `lasts_secs:
600`, the shortest session life measured outside the browser.

## Reading

Every read carries:

- every cookie of the jar, in `Cookie`;
- the browser's `User-Agent`;
- `Origin: https://www.walgreens.com` and a `Referer` on the site.

A POST also carries `X-XSRF-TOKEN`. Its value is the `content` of
`<meta name="_csrf">` in a signed-in page's HTML. walgreens reads it from
`GET /youraccount/default.jsp` once per run. The header's name is in
`<meta name="_csrfHeader">`. The `XSRF-TOKEN` cookie is `httponly`, and its
value is not the header's: a read that sends it is answered 401. The
`usersessionid` header is the `session_id` cookie. The pages send it, and
reads work without it. walgreens sends it when the jar has the cookie.

A signed-out read is answered `302` to `/login.jsp`, or `401`. walgreens
exits 3 with `walgreens auth login --profile <NAME>` as the remedy. Cookies
the answers set go back into the vault.

| Request | Answer | Used for |
|---|---|---|
| `POST /account/userInfo` `{}` | `basicProfile` (`firstName`, `lastName`, `dateOfBirth`, `gender`, `email`, `homeAddress`, `phone[]`, `storeInfo`, …), `profileId`, `regType`, `acctStatus` | the account holder |
| `POST /familymgmt/members/membersinfo` `{"psmRequired": true, "pendingInvitations": true}` | `adminProfiles[]` (`firstName`, `lastName`, `profileId`, `emailId`), `messages[]` | not used: family members |
| `POST /familymgmt/members/fullaccess` `{}` | the same shape | not used |
| `POST /rx-settings/printrx/load` | see below | the fills |
| `GET /rx-settings/svc/serverDateTime` | `serverDateTime` | not used |
| `GET /hcimmunizationrecordsvc/svc/v1/vaccineHistory?source=immhist&meId=<id>` | `history[]` | the immunizations |
| `POST /hcimmunizationrecordsvc/svc/v1/recommendations` `{meId, dob}` | not shaped | not used |
| `POST /hcimmunizationrecordsvc/svc/v1/immunizationservices` `{meId}` | not shaped | not used |

`walgreens api <METHOD> <PATH>` sends any of these and nothing else.

### Prescription records

The "Prescription records" page (`/rx-settings/printrx`) sends this body,
with these values exactly:

```json
{"filter": {"startDate": "MM/DD/YYYY", "endDate": "MM/DD/YYYY",
  "dateRetained": false, "sortName": "filldate", "sortOrder": "descending",
  "switchFamilyMemeber": false,
  "filterBy": {"prescriber": ["All"], "prescriptionType": ["All"]}}}
```

The page sends empty dates by default. walgreens sends the 24 months the
site keeps online, to today, or the range `--since` and `--until` give.

The answer holds:

- the account holder: `firstName`, `lastName`, `gender`, `dob`,
  `phoneNumber`, `address`;
- `store` (`address`, `phone`);
- totals: `genericsSavedAmount`, `insuranceSavedAmount`,
  `moreGenericsSavedAmount`, `totalAmount`;
- `filter` (with `currentDate`), `pageFilter` (`prescriptionType[]` and
  `prescriber[]`, each `{name, count}`), `ememberId`, `messages[]`;
- `rxRecords[]`, one per fill: `rxNumber`, `fillDate` (`MM/DD/YYYY`),
  `drugName`, `ndcNumber`, `quantity`, `prescriptionType`, `price` ("Paid"),
  `insuranceSavings` ("Insurance saved you"), `pharmacist`,
  `prescriber{firstName, lastName}`, `insurance{plan, claimRefNumber}`,
  `drugImageUrl` and `hideNudge`.

A fill has no fill number and no store of its own. The answer's `store`
is the account's store, not necessarily the one that filled each
prescription, so walgreens does not attribute fills to it.

### Immunizations

`vaccineHistory` answers `meId{$eq}`, `source{$eq}`, and `history[]`:
`vaccineName`, `dateReceived`, `provider`, `sourceSystem`, `IRID` (a
number), `wagServiceName`, `digitalVaxCode`, and `address` (`line1`,
`line2`, `city`, `state`, `zip`, `country`, `intersection`, `storeNumber`,
`phoneNumber`).

`meId` is the account's `profileId` from `/account/userInfo`. That answer
has no field named `meId`; its id fields are `profileId` and
`basicProfile.storeInfo.regStore`. A read with `meId=<profileId>` answers
every immunization on the account.

## Traps

- **The printrx filter.** Any other value is answered 200 with no
  `rxRecords` and a message `WAG_E_RXPRINT_006` "System Exception
  Occurred": `sortName` `fillDate`, `sortOrder` `desc`, or empty `filterBy`
  arrays. walgreens exits 5 on an answer with no `rxRecords` and an error
  message.
- **The CSRF header** is the meta tag's value, never the cookie's.
- **Akamai at the edge.** A read answered 403 with an `Access Denied` page
  is the edge refusing this client, not the session (exit 5, reason
  `client_blocked`). Signing in again does not help and costs a sign-in.
- **Every answer is personal.** userInfo and printrx carry the holder's
  address and phone, and printrx each claim's reference number.
  walgreens's output and records never carry the address, phone, claim
  reference, member or group numbers.

## Status

Every request in the reading table was observed signed in, in November
2026, and the userInfo, printrx and vaccineHistory reads were then sent
outside the browser with the headers this page gives. The browser hand-off
was run by hand. walgreens's own `auth login`, and its
reads, have been run only against the tests' local site so far.
