//! The account as FHIR R4 in records-stream/v1 (health-records/v1, method
//! `portal`; docs/fhir.md): the holder's Patient, Walgreens as the
//! pharmacy (Organization), a MedicationDispense per fill with its
//! prescription contained, and an Immunization per immunization with the
//! store that gave it (Organization).

use std::collections::BTreeMap;
use std::io::Write;

use pk_cli_core::CliError;
use pk_med_records::dto::{kind, method, relationship};
use pk_med_records::{Finished, Header, Organization, PatientContext, RawResource, RecordsWriter, Source};
use serde_json::{json, Map, Number, Value};
use sha2::{Digest, Sha256};

use crate::cli::BIN;
use crate::site::{Fill, Holder, Immunization};

pub const META_SOURCE: &str = "walgreens:site";
pub const TAG_SYSTEM: &str = "https://github.com/own-your-health/walgreens-cli/fhir/tag";
pub const TAG_MAPPED: &str = "mapped-from-walgreens-site";
pub const RX_SYSTEM: &str = "urn:walgreens:rx";
pub const IMMUNIZATION_SYSTEM: &str = "urn:walgreens:immunization";
pub const STORE_SYSTEM: &str = "urn:walgreens:store";
pub const NDC_SYSTEM: &str = "http://hl7.org/fhir/sid/ndc";
pub const ORG_ID: &str = "walgreens";
pub const ORG_NAME: &str = "Walgreens";
/// medrec's price extensions (medrec-cli docs/fhir.md).
pub const EXT_PATIENT_PAID: &str = "https://own-your-health.github.io/medrec-cli/fhir/patient-paid";
pub const EXT_PLAN_PAID: &str = "https://own-your-health.github.io/medrec-cli/fhir/plan-paid";
pub const EXT_PLAN: &str = "https://own-your-health.github.io/medrec-cli/fhir/plan";
const PERFORMER_FUNCTION: &str = "http://terminology.hl7.org/CodeSystem/medicationdispense-performer-function";
const IMMUNIZATION_FUNCTION: &str = "http://terminology.hl7.org/CodeSystem/v2-0443";

/// A FHIR id from a prefix and one of the site's numbers: letters and
/// digits kept, anything else a `-`, cut to 64.
pub fn id_of(prefix: &str, number: &str) -> String {
    let mut body: String = number
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect();
    while body.contains("--") {
        body = body.replace("--", "-");
    }
    let mut id = format!("{prefix}-{}", body.trim_matches('-'));
    id.truncate(64);
    id.trim_end_matches('-').to_string()
}

/// A letter, then the first 20 hex digits of SHA-256 over the parts, each
/// written with its length (health-records/v1 §1.3).
fn digest(letter: char, parts: &[&str]) -> String {
    let mut h = Sha256::new();
    for p in parts {
        h.update(format!("{}:{p};", p.len()).as_bytes());
    }
    let hex: String = h.finalize().iter().map(|b| format!("{b:02x}")).collect();
    format!("{letter}{}", &hex[..20])
}

/// The holder's id, from the account's profile id.
pub fn patient_id(h: &Holder) -> String {
    digest('w', &["walgreens-profile", &h.profile_id])
}

/// A fill's id: the Rx number and the fill date, since the site numbers
/// no fill.
pub fn fill_id(f: &Fill) -> String {
    id_of("fill", &format!("{}-{}", f.rx_number, f.fill_date.replace('-', "")))
}

/// An immunization's id: a digest of the site's record id, the vaccine and
/// the date together. The record id (`IRID`) is not unique per vaccine, so
/// it alone does not name one immunization.
pub fn immunization_id(i: &Immunization) -> String {
    let record = i.record_id.as_deref().unwrap_or("");
    format!("immunization-{}", &digest('x', &[record, &i.vaccine, &i.date])[1..])
}

pub fn store_id(number: &str) -> String {
    id_of("store", number)
}

fn meta(last_updated: &str) -> Value {
    json!({
        "lastUpdated": last_updated,
        "source": META_SOURCE,
        "tag": [{"system": TAG_SYSTEM, "code": TAG_MAPPED, "display": "Mapped by walgreens from walgreens.com"}],
    })
}

pub fn organization() -> Organization {
    Organization {
        id: ORG_ID.into(),
        name: ORG_NAME.into(),
        fhir_base: "https://www.walgreens.com/".into(),
        vendor: Some("walgreens".into()),
        location: None,
        aliases: vec!["Walgreens Pharmacy".into()],
    }
}

fn organization_resource(pulled_at: &str) -> Value {
    json!({
        "resourceType": "Organization",
        "id": ORG_ID,
        "meta": meta(pulled_at),
        "type": [{"coding": [{"system": "http://terminology.hl7.org/CodeSystem/organization-type", "code": "prov", "display": "Healthcare Provider"}], "text": "Pharmacy"}],
        "name": ORG_NAME,
        "alias": ["Walgreens Pharmacy"],
        "telecom": [{"system": "url", "value": "https://www.walgreens.com/"}],
    })
}

fn org_ref() -> Value {
    json!({"reference": format!("Organization/{ORG_ID}"), "display": ORG_NAME})
}

/// A store by its number, as the immunization record names it.
pub fn store_name(i: &Immunization) -> Option<String> {
    let n = i.store_number.as_ref()?;
    let place: Vec<&str> = [i.city.as_deref(), i.state.as_deref()].into_iter().flatten().collect();
    Some(if place.is_empty() {
        format!("{ORG_NAME} #{n}")
    } else {
        format!("{ORG_NAME} #{n}, {}", place.join(", "))
    })
}

fn store_resource(i: &Immunization, pulled_at: &str) -> Option<Value> {
    let n = i.store_number.as_ref()?;
    let mut v = json!({
        "resourceType": "Organization",
        "id": store_id(n),
        "meta": meta(pulled_at),
        "identifier": [{"system": STORE_SYSTEM, "value": n}],
        "name": store_name(i)?,
        "partOf": org_ref(),
    });
    let mut address = Map::new();
    if let Some(c) = &i.city {
        address.insert("city".into(), c.clone().into());
    }
    if let Some(s) = &i.state {
        address.insert("state".into(), s.clone().into());
    }
    if !address.is_empty() {
        v["address"] = json!([address]);
    }
    Some(v)
}

pub fn context(h: &Holder) -> PatientContext {
    PatientContext {
        id: patient_id(h),
        organization: ORG_ID.into(),
        label: None,
        relationship: Some(relationship::SELF.into()),
        kind: Some(kind::PATIENT.into()),
        member_role: None,
        fhir_user: None,
        name: Some(h.name()).filter(|n| !n.is_empty()),
        session: None,
    }
}

fn patient_resource(h: &Holder, pulled_at: &str) -> Value {
    let mut v = json!({
        "resourceType": "Patient",
        "id": patient_id(h),
        "meta": meta(pulled_at),
        "managingOrganization": org_ref(),
    });
    let mut name = Map::new();
    if let Some(l) = &h.last_name {
        name.insert("family".into(), l.clone().into());
    }
    if let Some(f) = &h.first_name {
        name.insert("given".into(), json!([f]));
    }
    if !name.is_empty() {
        v["name"] = json!([name]);
    }
    if let Some(b) = &h.birth_date {
        v["birthDate"] = b.clone().into();
    }
    match h.gender.as_deref().map(str::to_ascii_uppercase).as_deref() {
        Some("F") | Some("FEMALE") => v["gender"] = "female".into(),
        Some("M") | Some("MALE") => v["gender"] = "male".into(),
        Some(_) => v["gender"] = "unknown".into(),
        None => {}
    }
    v
}

// ------------------------------------------------------------------ fills

/// An NDC as the site prints it, when it is one: 11 digits, or 5-4-2.
pub fn ndc(raw: &str) -> Option<String> {
    let raw = raw.trim();
    let groups: Vec<&str> = raw.split('-').collect();
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    let ok = match groups.as_slice() {
        [all] => all.len() == 11 && digits(all),
        [a, b, c] => a.len() == 5 && b.len() == 4 && c.len() == 2 && [a, b, c].iter().all(|g| digits(g)),
        _ => false,
    };
    ok.then(|| raw.to_string())
}

/// An amount the site prints (`$12.34`, `12.34`, `1,234.50`) as a JSON
/// number, when it is a positive one. Zero and unknown are both left out.
pub fn amount(raw: &str) -> Option<Number> {
    let t: String = raw
        .trim()
        .trim_start_matches('$')
        .chars()
        .filter(|c| *c != ',')
        .collect();
    let (whole, frac) = t.split_once('.').unwrap_or((&t, ""));
    if whole.is_empty() && frac.is_empty()
        || !whole.bytes().all(|b| b.is_ascii_digit())
        || !frac.bytes().all(|b| b.is_ascii_digit())
    {
        return None;
    }
    if !t.bytes().any(|b| (b'1'..=b'9').contains(&b)) {
        return None;
    }
    let whole = whole.trim_start_matches('0');
    let text = match (whole.is_empty(), frac.is_empty()) {
        (true, true) => return None,
        (true, false) => format!("0.{frac}"),
        (false, true) => whole.to_string(),
        (false, false) => format!("{whole}.{frac}"),
    };
    serde_json::from_str(&text).ok()
}

/// A quantity as `{value, unit}`: its leading number, and what follows as
/// the unit.
pub fn quantity(raw: &str) -> Option<Value> {
    let raw = raw.trim();
    let end = raw
        .find(|c: char| !(c.is_ascii_digit() || c == '.'))
        .unwrap_or(raw.len());
    let value: Number = serde_json::from_str(raw[..end].trim_end_matches('.')).ok()?;
    let unit = raw[end..].trim();
    let mut q = json!({"value": value});
    if !unit.is_empty() {
        q["unit"] = unit.into();
    }
    Some(q)
}

fn money(n: Number) -> Value {
    json!({"value": n, "currency": "USD"})
}

fn medication(f: &Fill) -> Value {
    let mut m = Map::new();
    if let Some(code) = f.ndc.as_deref().and_then(ndc) {
        m.insert("coding".into(), json!([{"system": NDC_SYSTEM, "code": code}]));
    }
    if let Some(d) = &f.drug_name {
        m.insert("text".into(), d.clone().into());
    }
    Value::Object(m)
}

pub fn dispense(h: &Holder, f: &Fill, pulled_at: &str) -> Value {
    let subject = json!({"reference": format!("Patient/{}", patient_id(h))});
    let mut rx = json!({
        "resourceType": "MedicationRequest",
        "id": "rx",
        "identifier": [{"system": RX_SYSTEM, "value": f.rx_number}],
        "status": "unknown",
        "intent": "order",
        "medicationCodeableConcept": medication(f),
        "subject": subject,
    });
    if let Some(p) = &f.prescriber {
        rx["requester"] = json!({"display": p});
    }
    let mut performer = vec![json!({"actor": org_ref()})];
    if let Some(p) = &f.pharmacist {
        performer.push(json!({
            "function": {"coding": [{"system": PERFORMER_FUNCTION, "code": "finalchecker", "display": "Final Checker"}]},
            "actor": {"display": p},
        }));
    }
    let mut v = json!({
        "resourceType": "MedicationDispense",
        "id": fill_id(f),
        "meta": meta(pulled_at),
        "contained": [rx],
        "identifier": [{"system": RX_SYSTEM, "value": f.rx_number}],
        "status": "completed",
        "medicationCodeableConcept": medication(f),
        "subject": subject,
        "performer": performer,
        "authorizingPrescription": [{"reference": "#rx"}],
        "whenHandedOver": f.fill_date,
    });
    if let Some(t) = &f.prescription_type {
        v["category"] = json!({"text": t});
    }
    if let Some(q) = f.quantity.as_deref().and_then(quantity) {
        v["quantity"] = q;
    }
    let mut ext = Vec::new();
    if let Some(n) = f.price.as_deref().and_then(amount) {
        ext.push(json!({"url": EXT_PATIENT_PAID, "valueMoney": money(n)}));
    }
    if let Some(n) = f.insurance_savings.as_deref().and_then(amount) {
        ext.push(json!({"url": EXT_PLAN_PAID, "valueMoney": money(n)}));
    }
    if let Some(p) = &f.plan {
        ext.push(json!({"url": EXT_PLAN, "valueString": p}));
    }
    if !ext.is_empty() {
        v["extension"] = ext.into();
    }
    v
}

// --------------------------------------------------------- immunizations

pub fn immunization(h: &Holder, i: &Immunization, pulled_at: &str) -> Value {
    let mut v = json!({
        "resourceType": "Immunization",
        "id": immunization_id(i),
        "meta": meta(pulled_at),
        "status": "completed",
        "vaccineCode": {"text": i.vaccine},
        "patient": {"reference": format!("Patient/{}", patient_id(h))},
        "occurrenceDateTime": i.date,
    });
    if let Some(r) = &i.record_id {
        v["identifier"] = json!([{"system": IMMUNIZATION_SYSTEM, "value": r}]);
    }
    let actor = match (&i.store_number, store_name(i)) {
        (Some(n), Some(name)) => Some(json!({"reference": format!("Organization/{}", store_id(n)), "display": name})),
        _ => i.provider.as_ref().map(|p| json!({"display": p})),
    };
    if let Some(actor) = actor {
        v["performer"] = json!([{
            "function": {"coding": [{"system": IMMUNIZATION_FUNCTION, "code": "AP", "display": "Administering Provider"}]},
            "actor": actor,
        }]);
    }
    let mut notes = Vec::new();
    if let Some(p) = &i.provider {
        notes.push(format!("Provider: {p}"));
    }
    if let Some(s) = &i.service {
        notes.push(format!("Service: {s}"));
    }
    if let Some(s) = &i.source_system {
        notes.push(format!("Recorded by: {s}"));
    }
    if !notes.is_empty() {
        v["note"] = notes.into_iter().map(|t| json!({"text": t})).collect::<Vec<_>>().into();
    }
    v
}

// ------------------------------------------------------------ the stream

/// The resources in order, each id once. A resource the site repeats
/// exactly is written once; two that share an id and differ in anything
/// written end the stream (exit 5), since dropping either would lose a
/// record.
pub fn unique(kind: &str, resources: impl Iterator<Item = Value>) -> Result<Vec<Value>, CliError> {
    let mut seen: BTreeMap<String, usize> = BTreeMap::new();
    let mut out: Vec<Value> = Vec::new();
    for v in resources {
        let id = v["id"].as_str().unwrap_or_default().to_string();
        match seen.get(&id) {
            Some(&at) if out[at] == v => {}
            Some(_) => {
                return Err(CliError::Upstream(format!(
                    "two {kind} entries on the site share the id {id} and differ; walgreens will not drop either"
                ))
                .with_remedy("report it with the field names that differ (docs/fhir.md, ids); no values"))
            }
            None => {
                seen.insert(id, out.len());
                out.push(v);
            }
        }
    }
    Ok(out)
}

pub fn header(h: &Holder, pulled_at: &str) -> Header {
    let mut header = Header::new(
        Source::new(BIN, env!("CARGO_PKG_VERSION")),
        organization(),
        context(h),
        pulled_at,
    );
    header.method = Some(method::PORTAL.into());
    // `name` is for the person's own terminal; the stream names the person
    // by its Patient.
    header.patient.name = None;
    header
}

fn write(w: &mut RecordsWriter<impl Write>, v: &Value) -> Result<(), CliError> {
    w.resource(&RawResource::from_value(v)?)?;
    Ok(())
}

/// What the stream reads: the fills and the immunizations, from the live
/// site or a test's.
pub trait Records {
    fn fills(&mut self) -> Result<Vec<Fill>, CliError>;
    fn immunizations(&mut self) -> Result<Vec<Immunization>, CliError>;
}

/// The holder's stream. A read that fails ends it incomplete, since a
/// store reads a complete stream's fills as all of them.
pub fn export<W: Write>(h: &Holder, source: &mut dyn Records, out: W) -> Result<Finished, CliError> {
    let pulled_at = crate::time::now_rfc3339();
    let mut w = RecordsWriter::start(out, &header(h, &pulled_at))?;
    let result = (|| -> Result<(), CliError> {
        write(&mut w, &organization_resource(&pulled_at))?;
        write(&mut w, &patient_resource(h, &pulled_at))?;
        let fills = source.fills()?;
        let immunizations = source.immunizations()?;
        for v in unique("MedicationDispense", fills.iter().map(|f| dispense(h, f, &pulled_at)))? {
            write(&mut w, &v)?;
        }
        let mut stores = BTreeMap::new();
        for i in &immunizations {
            if let (Some(n), Some(s)) = (&i.store_number, store_resource(i, &pulled_at)) {
                stores.entry(n.clone()).or_insert(s);
            }
        }
        for s in stores.values() {
            write(&mut w, s)?;
        }
        for v in unique(
            "Immunization",
            immunizations.iter().map(|i| immunization(h, i, &pulled_at)),
        )? {
            write(&mut w, &v)?;
        }
        Ok(())
    })();
    w.finish(crate::time::now_rfc3339(), result.as_ref().err())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn holder() -> Holder {
        Holder {
            profile_id: "0000001".into(),
            first_name: Some("Alex".into()),
            last_name: Some("Example".into()),
            birth_date: Some("1990-01-01".into()),
            gender: Some("F".into()),
        }
    }

    fn fill() -> Fill {
        Fill {
            rx_number: "0000001-00001".into(),
            fill_date: "2025-01-02".into(),
            drug_name: Some("EXAMPLEDRUG 10MG TABLET".into()),
            ndc: Some("00000000001".into()),
            quantity: Some("30".into()),
            prescription_type: Some("Retail".into()),
            pharmacist: Some("Pat Example".into()),
            prescriber: Some("Sam Example".into()),
            price: Some("$10.00".into()),
            insurance_savings: Some("0.00".into()),
            plan: Some("Example Plan".into()),
        }
    }

    #[test]
    fn a_fill_is_a_dispense_with_its_prescription_contained() {
        let v = dispense(&holder(), &fill(), "2026-01-01T00:00:00Z");
        // The date's digits are joined at runtime: a run of 8 reads as a number.
        assert_eq!(v["id"], format!("fill-0000001-00001-{}", ["2025", "01", "02"].concat()));
        assert_eq!(v["status"], "completed");
        assert_eq!(v["medicationCodeableConcept"]["coding"][0]["system"], NDC_SYSTEM);
        assert_eq!(v["performer"][0]["actor"]["display"], ORG_NAME);
        assert_eq!(v["performer"][1]["function"]["coding"][0]["code"], "finalchecker");
        assert_eq!(v["authorizingPrescription"][0]["reference"], "#rx");
        assert_eq!(v["contained"][0]["requester"]["display"], "Sam Example");
        assert_eq!(v["whenHandedOver"], "2025-01-02");
        assert!(v.get("type").is_none(), "no fill number, no FF/RF");
        let ext = v["extension"].as_array().unwrap();
        assert_eq!(ext.len(), 2, "a zero plan payment is left out: {ext:?}");
        assert_eq!(ext[0]["url"], EXT_PATIENT_PAID);
        assert_eq!(ext[0]["valueMoney"]["value"].to_string(), "10.00");
        assert_eq!(ext[1]["valueString"], "Example Plan");
        assert_eq!(v["quantity"]["value"].to_string(), "30");
    }

    #[test]
    fn amounts_ndcs_and_quantities() {
        assert_eq!(amount("$1,234.50").unwrap().to_string(), "1234.50");
        assert_eq!(amount("0.50").unwrap().to_string(), "0.50");
        for none in ["0", "0.00", "$0.00", "", "-5.00", "n/a", "."] {
            assert!(amount(none).is_none(), "{none}");
        }
        assert_eq!(ndc("00000-0000-01").as_deref(), Some("00000-0000-01"));
        assert_eq!(ndc("00000000001").as_deref(), Some("00000000001"));
        assert!(ndc("0000000001").is_none());
        assert!(ndc("abc").is_none());
        assert_eq!(quantity("30 TAB").unwrap(), json!({"value": 30, "unit": "TAB"}));
        assert_eq!(quantity("2.5").unwrap()["value"].to_string(), "2.5");
        assert!(quantity("some").is_none());
    }

    #[test]
    fn ids_are_stable_and_fhir_safe() {
        assert_eq!(id_of("store", "00001"), "store-00001");
        let id = patient_id(&holder());
        assert_eq!(id.len(), 21);
        assert!(id.starts_with('w'));
        let i = Immunization {
            record_id: None,
            vaccine: "Example vaccine".into(),
            date: "2025-01-02".into(),
            provider: None,
            source_system: None,
            service: None,
            store_number: None,
            city: None,
            state: None,
        };
        assert_eq!(immunization_id(&i), immunization_id(&i.clone()));
        assert!(immunization_id(&i).len() <= 64);
        // One record with two vaccines is two immunizations.
        let a = Immunization {
            record_id: Some("1".into()),
            ..i.clone()
        };
        let b = Immunization {
            vaccine: "Another example vaccine".into(),
            ..a.clone()
        };
        assert_ne!(immunization_id(&a), immunization_id(&b));
        assert_ne!(immunization_id(&a), immunization_id(&i), "the record id counts");
    }

    #[test]
    fn an_exact_repeat_is_dropped_and_a_conflict_stops() {
        let a = json!({"id": "x-1", "status": "completed"});
        let b = json!({"id": "x-2", "status": "completed"});
        let out = unique("Immunization", [a.clone(), b.clone(), a.clone()].into_iter()).unwrap();
        assert_eq!(out, vec![a.clone(), b]);
        let changed = json!({"id": "x-1", "status": "entered-in-error"});
        let e = unique("Immunization", [a, changed].into_iter()).err().unwrap();
        assert_eq!(e.exit_code(), 5);
        assert!(e.to_string().contains("x-1"));
    }
}
