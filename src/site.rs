//! The site's answers: the account holder (`/account/userInfo`), the fills
//! (`/rx-settings/printrx/load`) and the immunizations
//! (`/hcimmunizationrecordsvc/svc/v1/vaccineHistory`), read into the shapes
//! the commands and the FHIR mapping use (docs/api.md, "Reading").

use pk_cli_core::dates::{self, Civil};
use pk_cli_core::CliError;
use serde_json::{json, Value};

use crate::wag::Reader;

/// How far back the site keeps fills online.
pub const MONTHS_ONLINE: u32 = 24;

/// A field as text: a string as given, a number as written; empty is none.
pub fn text(v: &Value) -> Option<String> {
    match v {
        Value::String(s) => Some(s.trim().to_string()).filter(|s| !s.is_empty()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

/// The signed-in account's holder.
#[derive(Debug, Clone)]
pub struct Holder {
    pub profile_id: String,
    pub first_name: Option<String>,
    pub last_name: Option<String>,
    /// ISO `YYYY-MM-DD`.
    pub birth_date: Option<String>,
    pub gender: Option<String>,
    /// The id the immunization service takes (`meId`).
    pub me_id: String,
}

impl Holder {
    pub fn name(&self) -> String {
        [self.first_name.as_deref(), self.last_name.as_deref()]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join(" ")
    }
}

/// The first value of a key named `key` anywhere in `v`, depth first.
fn find_key<'a>(v: &'a Value, key: &str) -> Option<&'a Value> {
    match v {
        Value::Object(o) => o
            .get(key)
            .filter(|x| text(x).is_some())
            .or_else(|| o.values().find_map(|x| find_key(x, key))),
        Value::Array(a) => a.iter().find_map(|x| find_key(x, key)),
        _ => None,
    }
}

/// `/account/userInfo`'s answer as the holder. The immunization service's
/// `meId` is the answer's `meId` where it has one, and its `profileId`
/// otherwise (docs/api.md, "Immunizations").
pub fn holder_from(v: &Value) -> Result<Holder, CliError> {
    let profile_id = text(&v["profileId"]).ok_or_else(|| {
        CliError::Upstream("the account's profile answered no profileId".into()).with_remedy("docs/api.md, \"Traps\"")
    })?;
    let b = &v["basicProfile"];
    let me_id = find_key(v, "meId").and_then(text).unwrap_or_else(|| profile_id.clone());
    Ok(Holder {
        first_name: text(&b["firstName"]),
        last_name: text(&b["lastName"]),
        birth_date: text(&b["dateOfBirth"]).and_then(|d| crate::time::site_day(&d)),
        gender: text(&b["gender"]),
        profile_id,
        me_id,
    })
}

pub fn holder(reader: &mut Reader) -> Result<Holder, CliError> {
    let a = reader.post("/account/userInfo", &json!({}), "/youraccount/default.jsp")?;
    let v = reader.json(a, "the account's profile")?;
    holder_from(&v)
}

/// One fill on the prescription record.
#[derive(Debug, Clone, PartialEq)]
pub struct Fill {
    pub rx_number: String,
    /// ISO `YYYY-MM-DD`.
    pub fill_date: String,
    pub drug_name: Option<String>,
    pub ndc: Option<String>,
    pub quantity: Option<String>,
    pub prescription_type: Option<String>,
    pub pharmacist: Option<String>,
    pub prescriber: Option<String>,
    /// What the person paid, as the site spells it.
    pub price: Option<String>,
    /// What the plan paid ("Insurance saved you").
    pub insurance_savings: Option<String>,
    pub plan: Option<String>,
}

/// The fills in a printrx answer. An answer with no `rxRecords` and an
/// error message is the site refusing the filter (exit 5).
pub fn fills_from(v: &Value) -> Result<Vec<Fill>, CliError> {
    let Some(records) = v["rxRecords"].as_array() else {
        let messages = v["messages"].as_array().cloned().unwrap_or_default();
        let errors: Vec<String> = messages
            .iter()
            .filter(|m| {
                text(&m["type"]).is_some_and(|t| t.eq_ignore_ascii_case("error"))
                    || text(&m["code"]).is_some_and(|c| c.contains("_E_"))
            })
            .filter_map(|m| text(&m["code"]))
            .collect();
        if !errors.is_empty() {
            return Err(CliError::Upstream(format!(
                "the prescription record refused the request ({})",
                errors.join(", ")
            ))
            .with_remedy("docs/api.md, \"Traps\""));
        }
        return Ok(Vec::new());
    };
    let mut out = Vec::new();
    for r in records {
        let (Some(rx_number), Some(fill_date)) = (
            text(&r["rxNumber"]),
            text(&r["fillDate"]).and_then(|d| crate::time::site_day(&d)),
        ) else {
            continue;
        };
        let p = &r["prescriber"];
        let prescriber = [text(&p["firstName"]), text(&p["lastName"])]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join(" ");
        out.push(Fill {
            rx_number,
            fill_date,
            drug_name: text(&r["drugName"]),
            ndc: text(&r["ndcNumber"]),
            quantity: text(&r["quantity"]),
            prescription_type: text(&r["prescriptionType"]),
            pharmacist: text(&r["pharmacist"]),
            prescriber: Some(prescriber).filter(|s| !s.is_empty()),
            price: text(&r["price"]),
            insurance_savings: text(&r["insuranceSavings"]),
            plan: text(&r["insurance"]["plan"]),
        });
    }
    out.sort_by(|a, b| b.fill_date.cmp(&a.fill_date).then(a.rx_number.cmp(&b.rx_number)));
    Ok(out)
}

/// The printrx request's body, exactly as the site's page sends it; other
/// values are refused with `WAG_E_RXPRINT_006` (docs/api.md, "Traps").
pub fn printrx_body(since: Civil, until: Civil) -> Value {
    json!({"filter": {
        "startDate": dates::fmt_mm_slash_dd_yyyy(since),
        "endDate": dates::fmt_mm_slash_dd_yyyy(until),
        "dateRetained": false,
        "sortName": "filldate",
        "sortOrder": "descending",
        "switchFamilyMemeber": false,
        "filterBy": {"prescriber": ["All"], "prescriptionType": ["All"]},
    }})
}

/// The default range: the 24 months the site keeps, to today.
pub fn default_range() -> (Civil, Civil) {
    let today = dates::today_local();
    (crate::time::months_before(today, MONTHS_ONLINE), today)
}

pub fn fills(reader: &mut Reader, since: Civil, until: Civil) -> Result<Vec<Fill>, CliError> {
    let a = reader.post(
        "/rx-settings/printrx/load",
        &printrx_body(since, until),
        "/rx-settings/printrx",
    )?;
    let v = reader.json(a, "the prescription record")?;
    fills_from(&v)
}

/// One immunization the site holds.
#[derive(Debug, Clone, PartialEq)]
pub struct Immunization {
    /// The record's id at Walgreens (`IRID`), when given.
    pub record_id: Option<String>,
    pub vaccine: String,
    /// ISO `YYYY-MM-DD`.
    pub date: String,
    pub provider: Option<String>,
    pub source_system: Option<String>,
    pub service: Option<String>,
    pub store_number: Option<String>,
    pub city: Option<String>,
    pub state: Option<String>,
}

pub fn immunizations_from(v: &Value) -> Vec<Immunization> {
    let mut out: Vec<Immunization> = v["history"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default()
        .iter()
        .filter_map(|h| {
            let a = &h["address"];
            Some(Immunization {
                vaccine: text(&h["vaccineName"])?,
                date: text(&h["dateReceived"]).and_then(|d| crate::time::site_day(&d))?,
                record_id: text(&h["IRID"]),
                provider: text(&h["provider"]),
                source_system: text(&h["sourceSystem"]),
                service: text(&h["wagServiceName"]),
                store_number: text(&a["storeNumber"]),
                city: text(&a["city"]),
                state: text(&a["state"]),
            })
        })
        .collect();
    out.sort_by(|a, b| b.date.cmp(&a.date).then(a.vaccine.cmp(&b.vaccine)));
    out
}

pub fn immunizations(reader: &mut Reader, holder: &Holder) -> Result<Vec<Immunization>, CliError> {
    let q: String = url::form_urlencoded::Serializer::new(String::new())
        .append_pair("source", "immhist")
        .append_pair("meId", &holder.me_id)
        .finish();
    let a = reader.get(
        &format!("/hcimmunizationrecordsvc/svc/v1/vaccineHistory?{q}"),
        "/healthcare/immunization-records",
    )?;
    let v = reader.json(a, "the immunization record")?;
    Ok(immunizations_from(&v))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_refused_filter_is_an_error_and_no_fills_is_empty() {
        let refused = json!({"messages": [{"code": "WAG_E_RXPRINT_006", "message": "x", "type": "ERROR"}]});
        assert_eq!(fills_from(&refused).err().unwrap().exit_code(), 5);
        assert!(fills_from(&json!({"rxRecords": []})).unwrap().is_empty());
        assert!(fills_from(&json!({})).unwrap().is_empty());
    }

    #[test]
    fn the_body_is_the_pages() {
        let b = printrx_body((2024, 1, 2), (2026, 1, 2));
        assert_eq!(b["filter"]["startDate"], "01/02/2024");
        assert_eq!(b["filter"]["sortName"], "filldate");
        assert_eq!(b["filter"]["sortOrder"], "descending");
        assert_eq!(b["filter"]["filterBy"]["prescriber"], json!(["All"]));
    }

    #[test]
    fn me_id_falls_back_to_the_profile_id() {
        let h = holder_from(&json!({"profileId": "0000001", "basicProfile": {}})).unwrap();
        assert_eq!(h.me_id, "0000001");
        let h = holder_from(&json!({"profileId": "0000001", "x": {"meId": "0000002"}})).unwrap();
        assert_eq!(h.me_id, "0000002");
        assert!(holder_from(&json!({})).is_err());
    }
}
