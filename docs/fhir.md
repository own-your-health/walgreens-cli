# The FHIR walgreens writes

health-records/v1, method `portal`. Every resource carries `meta.source`
`walgreens:site` and the tag `mapped-from-walgreens-site` in
`https://github.com/own-your-health/walgreens-cli/fhir/tag`. Its id comes
from the site's own numbers for it, so a resource read twice is one
resource. An entry the site repeats exactly is written once; two entries
that share an id and differ in anything written end the stream with exit
5, rather than drop either.

| System | Value |
|---|---|
| `urn:walgreens:rx` | the prescription's Rx number (`rxNumber`) |
| `urn:walgreens:immunization` | the immunization record's id (`IRID`) |
| `urn:walgreens:store` | a store's number (`storeNumber`) |
| `http://hl7.org/fhir/sid/ndc` | the drug's NDC, as the site prints it (11 digits, or 5-4-2) |

## The stream

One stream, the account holder's:

| Resource | From | Carries |
|---|---|---|
| `Organization` `walgreens` | | Walgreens, the pharmacy |
| `Patient` | `/account/userInfo` | the name, birth date and gender |
| `Organization` `store-<number>` | an immunization's `address` | the store's number, city and state, `partOf` Walgreens |
| `MedicationDispense` | each `rxRecords[]` entry | the fill |
| `Immunization` | each `history[]` entry | the immunization |

The Patient's id is `w` and the first 20 hex digits of SHA-256 over
`walgreens-profile` and the account's `profileId`, each written with its
length. The stream header's `patient` names no one.

The Patient carries no address, phone or email.

## MedicationDispense

| Element | From |
|---|---|
| `id` | `fill-<rxNumber>-<fillDate as YYYYMMDD>`: the site numbers no fill |
| `identifier` | `urn:walgreens:rx` = `rxNumber` |
| `status` | `completed`: the record lists fills handed over, and marks none returned or cancelled |
| `category.text` | `prescriptionType` |
| `medicationCodeableConcept` | `coding` NDC = `ndcNumber` when it is an NDC; `text` = `drugName` as printed |
| `quantity` | `quantity`'s number as `value`, and what follows it as `unit` |
| `whenHandedOver` | `fillDate`, a date |
| `performer[0]` | `Organization/walgreens`, display `Walgreens` |
| `performer[1]` | the `pharmacist` by name, function `finalchecker` |
| `authorizingPrescription` | `#rx`, the contained MedicationRequest |
| `contained[0]` | `MedicationRequest` `rx`: `identifier` = the Rx number, `requester.display` = the prescriber's name, `status` `unknown`, `intent` `order` |
| `extension` `…/medrec-cli/fhir/patient-paid` | `price` ("Paid"), `valueMoney` USD |
| `extension` `…/medrec-cli/fhir/plan-paid` | `insuranceSavings` ("Insurance saved you"), `valueMoney` USD |
| `extension` `…/medrec-cli/fhir/plan` | `insurance.plan`, `valueString` |

A price extension is written only for a positive amount: `$0.00` and a
missing price are both left out. The extensions' base is
`https://own-your-health.github.io/medrec-cli/fhir/`.

Left out, since the site does not give them: `type` (first fill or
refill), `daysSupply`, `whenPrepared`, `dosageInstruction`, an RxNorm code,
and a full price. The store that filled each prescription is not given
either, so the first performer is Walgreens itself.

Never written: `insurance.claimRefNumber`, member, group and card numbers,
the holder's address and phone.

## Immunization

| Element | From |
|---|---|
| `id` | `immunization-` and 20 hex digits of SHA-256 over the record id (`IRID`), the vaccine and the date, since the record id is not unique per vaccine |
| `identifier` | `urn:walgreens:immunization` = `IRID`, shared by the vaccines of one record |
| `status` | `completed` |
| `vaccineCode.text` | `vaccineName` |
| `occurrenceDateTime` | `dateReceived`, a date |
| `performer[0]` | function `AP`; the store's Organization when the record names a store number, else `provider` as a display |
| `note` | `provider`, `wagServiceName` and `sourceSystem`, as text |

`digitalVaxCode` is not written.
