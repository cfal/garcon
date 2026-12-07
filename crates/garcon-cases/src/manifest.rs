//! A case corpus on disk: `cases.jsonl`, one case per line, with optional
//! `manifest.json` provenance and `known-differences.jsonl` approvals.

use std::fs;
use std::io::ErrorKind;
use std::path::Path;

use serde_json::Value;

use crate::compare::first_difference_exact;
use crate::markers;

pub struct KnownDifference {
    pub result: Value,
    pub reason: String,
}

pub struct RecordedCase {
    pub id: String,
    pub function: String,
    pub args: Vec<Value>,
    pub result: Value,
    pub known: Option<KnownDifference>,
}

pub struct Recording {
    pub module: String,
    pub cases: Vec<RecordedCase>,
}

#[expect(
    clippy::disallowed_methods,
    reason = "case files hold markers, not JavaScript values, and this crate depends on no workspace crate"
)]
fn parse_case(line: &str) -> Result<RecordedCase, String> {
    let value: Value = serde_json::from_str(line).map_err(|error| error.to_string())?;
    let Some(entries) = value.as_object() else {
        return Err("a case is a JSON object".to_owned());
    };
    let field = |name: &str| entries.get(name);
    let id = match field("id") {
        Some(Value::String(id)) => id.clone(),
        _ => return Err("a case needs a string `id`".to_owned()),
    };
    let function = match field("fn") {
        Some(Value::String(function)) => function.clone(),
        _ => return Err(format!("case {id}: `fn` is not a string")),
    };
    let args = match field("args") {
        Some(Value::Array(args)) => args.clone(),
        _ => return Err(format!("case {id}: `args` is not an array")),
    };
    let Some(result) = field("result") else {
        return Err(format!("case {id}: no `result`"));
    };
    Ok(RecordedCase {
        id,
        function,
        args,
        result: result.clone(),
        known: None,
    })
}

#[expect(
    clippy::disallowed_methods,
    reason = "the approval uses case markers rather than JavaScript values"
)]
fn attach_known(line: &str, cases: &mut [RecordedCase]) -> Result<(), String> {
    let value: Value = serde_json::from_str(line).map_err(|error| error.to_string())?;
    let function = value
        .get("fn")
        .and_then(Value::as_str)
        .filter(|name| !name.is_empty())
        .ok_or("a known difference needs a non-empty string `fn`")?;
    let args = value
        .get("args")
        .and_then(Value::as_array)
        .ok_or("a known difference needs an `args` array")?;
    let result = value
        .get("result")
        .ok_or("a known difference needs a `result`")?;
    let reason = value
        .get("reason")
        .and_then(Value::as_str)
        .filter(|reason| !reason.trim().is_empty())
        .ok_or("a known difference needs a non-empty `reason`")?;
    let mut matches = cases.iter_mut().filter(|case| {
        case.function == function
            && case.args.len() == args.len()
            && case
                .args
                .iter()
                .zip(args)
                .all(|(a, b)| first_difference_exact(a, b).is_none())
    });
    let case = matches.next().ok_or_else(|| {
        format!("stale known difference: `{function}` has no recorded case with those arguments")
    })?;
    if matches.next().is_some() || case.known.is_some() {
        return Err(format!(
            "ambiguous or duplicate known difference for {}",
            case.id
        ));
    }
    if matches!(
        markers::kind(&case.result),
        Some("returned-error" | "rejection")
    ) && markers::kind(result) == Some("error")
    {
        return Err(format!(
            "{}: approved Error outcome kind not recorded; use returned-error or rejection",
            case.id
        ));
    }
    case.known = Some(KnownDifference {
        result: result.clone(),
        reason: reason.to_owned(),
    });
    Ok(())
}

fn read_known(directory: &Path, cases: &mut [RecordedCase]) -> Result<(), String> {
    let path = directory.join("known-differences.jsonl");
    let text = match fs::read_to_string(&path) {
        Ok(text) => text,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(format!("{}: {error}", path.display())),
    };
    for (index, line) in text.lines().enumerate() {
        if !line.trim().is_empty() {
            attach_known(line, cases)
                .map_err(|error| format!("{}:{}: {error}", path.display(), index + 1))?;
        }
    }
    Ok(())
}

#[expect(
    clippy::disallowed_methods,
    reason = "the manifest holds case provenance, and this crate depends on no workspace crate"
)]
fn read_module(directory: &Path) -> Result<String, String> {
    let path = directory.join("manifest.json");
    let manifest: Value = match fs::read_to_string(&path) {
        Ok(text) => {
            serde_json::from_str(&text).map_err(|error| format!("{}: {error}", path.display()))?
        }
        Err(error) if error.kind() == ErrorKind::NotFound => Value::Null,
        Err(error) => return Err(format!("{}: {error}", path.display())),
    };
    Ok(manifest
        .get("module")
        .and_then(Value::as_str)
        .map_or_else(|| directory.display().to_string(), str::to_owned))
}

/// Reads cases, optional provenance, and any approved differences.
pub fn read(directory: &Path) -> Result<Recording, String> {
    let cases_path = directory.join("cases.jsonl");
    let text = fs::read_to_string(&cases_path)
        .map_err(|error| format!("{}: {error}", cases_path.display()))?;
    let module = read_module(directory)?;
    let mut parsed = Vec::new();
    for (index, line) in text.lines().enumerate() {
        if line.is_empty() {
            continue;
        }
        parsed.push(
            parse_case(line)
                .map_err(|error| format!("{}:{}: {error}", cases_path.display(), index + 1))?,
        );
    }
    read_known(directory, &mut parsed)?;
    Ok(Recording {
        module,
        cases: parsed,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const CASE: &str = r#"{"id":"parse#0","fn":"parse","args":[],"result":true}"#;

    #[test]
    fn edited_cases_ignore_the_manifest_digest_and_count() {
        let directory = tempfile::tempdir().unwrap();
        fs::write(directory.path().join("cases.jsonl"), CASE).unwrap();
        fs::write(
            directory.path().join("manifest.json"),
            r#"{"module":"fixture.ts","cases":0,"sha256":"e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"}"#,
        )
        .unwrap();

        let recording = read(directory.path()).unwrap();
        assert_eq!(recording.module, "fixture.ts");
        assert_eq!(recording.cases.len(), 1);
        assert_eq!(recording.cases[0].id, "parse#0");
    }

    #[test]
    fn uses_the_directory_when_module_provenance_is_absent() {
        let directory = tempfile::tempdir().unwrap();
        let directory = directory.path();
        fs::write(directory.join("cases.jsonl"), CASE).unwrap();

        let recording = read(directory).unwrap();
        assert_eq!(recording.module, directory.display().to_string());
        assert_eq!(recording.cases.len(), 1);

        fs::write(directory.join("manifest.json"), "{}").unwrap();
        assert_eq!(read(directory).unwrap().module, recording.module);
    }

    #[test]
    fn malformed_case_reports_its_line() {
        let directory = tempfile::tempdir().unwrap();
        let cases = directory.path().join("cases.jsonl");
        fs::write(&cases, format!("{CASE}\nnot JSON")).unwrap();
        let error = read(directory.path()).err().expect("invalid case JSON");
        assert!(error.starts_with(&format!("{}:2: ", cases.display())));
    }

    #[test]
    fn malformed_manifest_is_not_treated_as_absent() {
        let directory = tempfile::tempdir().unwrap();
        let manifest = directory.path().join("manifest.json");
        fs::write(directory.path().join("cases.jsonl"), CASE).unwrap();
        fs::write(&manifest, "{").unwrap();
        let error = read(directory.path()).err().expect("invalid manifest JSON");
        assert!(error.starts_with(&format!("{}: ", manifest.display())));
    }
}
