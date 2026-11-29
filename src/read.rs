//! The commands that read the account: `patients list`, `fills list`,
//! `immunizations list` and `records export`.

use std::io::Write;

use pk_cli_core::dates::{self, Civil};
use pk_cli_core::{output, CliError};
use pk_med_records::{create_export_file, Finished, RecordsExport};
use serde_json::{json, Value};

use crate::cli::{Command, ExportArgs, FillsArgs, FillsCmd, ImmunizationsCmd, PatientsCmd, RecordsCmd, BIN};
use crate::records::{self, Records};
use crate::site::{self, Fill, Holder, Immunization};
use crate::wag::Reader;

/// The checks a reading command's arguments get before the vault or the
/// site is touched.
pub fn check_args(cmd: &Command, json: bool) -> Result<(), CliError> {
    match cmd {
        Command::Records(RecordsCmd::Export(args)) => export_args(args, json),
        Command::Fills(FillsCmd::List(args)) => range(args).map(|_| ()),
        _ => Ok(()),
    }
}

/// `--since` and `--until` as days: the 24 months the site keeps to
/// today, by default.
pub fn range(args: &FillsArgs) -> Result<(Civil, Civil), CliError> {
    let (default_since, today) = site::default_range();
    let since = args
        .since
        .as_deref()
        .map(dates::parse_iso)
        .transpose()?
        .unwrap_or(default_since);
    let until = args
        .until
        .as_deref()
        .map(dates::parse_iso)
        .transpose()?
        .unwrap_or(today);
    if since > until {
        return Err(CliError::Usage("--since is after --until".into()));
    }
    Ok((since, until))
}

fn export_args(args: &ExportArgs, json: bool) -> Result<(), CliError> {
    if args.ndjson && json {
        return Err(CliError::Usage(
            "--ndjson writes the records stream, which is the output; drop --json".into(),
        ));
    }
    if args.patient.trim().is_empty() {
        return Err(CliError::Usage("give --patient, an id from `patients list`".into()));
    }
    if args.output.is_some() && !crate::http::Endpoints::current()?.is_test() {
        return Err(CliError::Usage(
            "-o writes records to a plain file, which is for tests against a local server only".into(),
        )
        .with_remedy(format!(
            "pipe real records into medrec: `{BIN} records export --profile <NAME> --patient <ID> --ndjson | medrec \
             import --from walgreens ...`"
        )));
    }
    Ok(())
}

pub fn run(cmd: &Command, reader: &mut Reader, json: bool, quiet: bool) -> Result<(), CliError> {
    match cmd {
        Command::Patients(PatientsCmd::List) => patients(reader, json),
        Command::Fills(FillsCmd::List(args)) => fills(reader, args, json),
        Command::Immunizations(ImmunizationsCmd::List) => immunizations(reader, json),
        Command::Records(RecordsCmd::Export(args)) => export(reader, args, json, quiet),
        _ => unreachable!("app dispatches only the reading commands here"),
    }
}

fn to_json(v: &impl serde::Serialize) -> Result<Value, CliError> {
    serde_json::to_value(v).map_err(|e| CliError::Other(format!("serializing: {e}")))
}

fn patients(reader: &mut Reader, json: bool) -> Result<(), CliError> {
    let h = site::holder(reader)?;
    if json {
        let list = pk_med_records::patient_list(vec![records::context(&h)]);
        output::json(&to_json(&list)?);
    } else {
        output::table(&[json!({"id": records::patient_id(&h), "relationship": "account holder", "name": h.name()})]);
    }
    Ok(())
}

fn fill_row(f: &Fill) -> Value {
    json!({
        "id": records::fill_id(f),
        "rx_number": f.rx_number,
        "fill_date": f.fill_date,
        "drug": f.drug_name,
        "ndc": f.ndc,
        "quantity": f.quantity,
        "prescriber": f.prescriber,
        "pharmacist": f.pharmacist,
        "type": f.prescription_type,
        "paid": f.price.as_deref().and_then(records::amount),
        "plan_paid": f.insurance_savings.as_deref().and_then(records::amount),
        "plan": f.plan,
    })
}

fn fills(reader: &mut Reader, args: &FillsArgs, json: bool) -> Result<(), CliError> {
    let (since, until) = range(args)?;
    let items: Vec<Value> = site::fills(reader, since, until)?.iter().map(fill_row).collect();
    if json {
        output::json(&json!({
            "schema": "fill-list/v1",
            "since": dates::fmt_iso(since),
            "until": dates::fmt_iso(until),
            "items": items,
        }));
    } else if items.is_empty() {
        eprintln!("no fills from {} to {}", dates::fmt_iso(since), dates::fmt_iso(until));
    } else {
        output::table(&output::table_view(
            &items,
            &["fill_date", "rx_number", "drug", "quantity", "prescriber", "paid"],
        ));
    }
    Ok(())
}

fn immunization_row(i: &Immunization) -> Value {
    json!({
        "id": records::immunization_id(i),
        "record_id": i.record_id,
        "date": i.date,
        "vaccine": i.vaccine,
        "where": records::store_name(i).or_else(|| i.provider.clone()),
        "provider": i.provider,
        "service": i.service,
        "source": i.source_system,
    })
}

fn immunizations(reader: &mut Reader, json: bool) -> Result<(), CliError> {
    let h = site::holder(reader)?;
    let items: Vec<Value> = site::immunizations(reader, &h)?.iter().map(immunization_row).collect();
    if json {
        output::json(&json!({ "schema": "immunization-list/v1", "items": items }));
    } else if items.is_empty() {
        eprintln!("no immunizations on the record");
    } else {
        output::table(&output::table_view(&items, &["date", "vaccine", "where"]));
    }
    Ok(())
}

/// The live site, for the stream.
struct Live<'r> {
    reader: &'r mut Reader,
    holder: &'r Holder,
}

impl Records for Live<'_> {
    fn fills(&mut self) -> Result<Vec<Fill>, CliError> {
        let (since, until) = site::default_range();
        site::fills(self.reader, since, until)
    }

    fn immunizations(&mut self) -> Result<Vec<Immunization>, CliError> {
        site::immunizations(self.reader, self.holder)
    }
}

/// The exit code of a stream that ended incomplete: its error's.
fn incomplete_exit(f: &Finished) -> i32 {
    f.trailer.error.as_ref().and_then(|e| e.exit_code).unwrap_or(1)
}

fn export(reader: &mut Reader, args: &ExportArgs, json: bool, quiet: bool) -> Result<(), CliError> {
    let h = site::holder(reader)?;
    if args.patient.trim() != records::patient_id(&h) {
        return Err(CliError::NotFound("no person on this account has that id".into())
            .with_remedy(format!("`{BIN} patients list --profile <NAME>` shows the id")));
    }
    let mut live = Live { reader, holder: &h };
    let finished = match &args.output {
        Some(dir) => {
            let mut file = create_export_file(dir)?;
            let finished = {
                let mut w = std::io::BufWriter::new(&mut file);
                records::export(&h, &mut live, &mut w)?
            };
            let path = file.commit(&finished)?;
            let summary = RecordsExport::new(path.display().to_string(), &finished);
            if json {
                output::json(&to_json(&summary)?);
            } else if !quiet {
                eprintln!("wrote {} ({} resources)", path.display(), finished.trailer.total());
            }
            finished
        }
        None => {
            let stdout = std::io::stdout();
            let mut lock = stdout.lock();
            records::export(&h, &mut live, &mut lock)?
        }
    };
    if !quiet && args.output.is_none() {
        let counts: Vec<String> = finished
            .trailer
            .counts
            .iter()
            .map(|(k, n)| format!("{n} {k}"))
            .collect();
        eprintln!("exported {}", counts.join(", "));
    }
    if !finished.trailer.complete {
        if let Some(e) = &finished.trailer.error {
            eprintln!("error: {} (the stream ends incomplete)", e.message);
        }
        let _ = std::io::stdout().flush();
        std::process::exit(incomplete_exit(&finished));
    }
    Ok(())
}
