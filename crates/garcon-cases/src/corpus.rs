//! A native table test corpus: one case per line in `cases.jsonl`.

use std::{
    collections::HashSet,
    fs,
    path::{Path, PathBuf},
};

use serde_json::Value;

pub struct Case {
    pub id: String,
    pub function: String,
    pub args: Vec<Value>,
    pub result: Value,
}

pub struct Corpus {
    pub path: PathBuf,
    pub cases: Vec<Case>,
}

#[expect(
    clippy::disallowed_methods,
    reason = "case files hold markers, not JavaScript values, and this crate depends on no workspace crate"
)]
fn parse_case(line: &str) -> Result<Case, String> {
    let Value::Object(mut fields) = serde_json::from_str(line).map_err(|e| e.to_string())? else {
        return Err("a case is a JSON object".into());
    };
    let Some(Value::String(id)) = fields.shift_remove("id") else {
        return Err("a case needs a string `id`".into());
    };
    let Some(Value::String(function)) = fields.shift_remove("fn") else {
        return Err(format!("case {id}: `fn` is not a string"));
    };
    let Some(Value::Array(args)) = fields.shift_remove("args") else {
        return Err(format!("case {id}: `args` is not an array"));
    };
    let Some(result) = fields.shift_remove("result") else {
        return Err(format!("case {id}: no `result`"));
    };
    Ok(Case {
        id,
        function,
        args,
        result,
    })
}

pub fn read(directory: &Path) -> Result<Corpus, String> {
    let path = directory.join("cases.jsonl");
    let text = fs::read_to_string(&path).map_err(|error| format!("{}: {error}", path.display()))?;
    let mut ids = HashSet::new();
    let mut cases = Vec::new();
    for (index, line) in text.lines().enumerate() {
        if line.trim().is_empty() {
            continue;
        }
        let error_at_line =
            |error: &dyn std::fmt::Display| format!("{}:{}: {error}", path.display(), index + 1);
        let case = parse_case(line).map_err(|error| error_at_line(&error))?;
        if case.id.trim().is_empty() || case.function.trim().is_empty() {
            return Err(error_at_line(
                &"case IDs and function names must not be empty",
            ));
        }
        if !ids.insert(case.id.clone()) {
            return Err(error_at_line(&format_args!(
                "duplicate case ID {}",
                case.id
            )));
        }
        cases.push(case);
    }
    if cases.is_empty() {
        return Err(format!("{}: empty case corpus", path.display()));
    }
    Ok(Corpus { path, cases })
}

#[cfg(test)]
mod tests {
    use super::*;

    const CASE: &str = r#"{"id":"parse#0","fn":"parse","args":[],"result":true}"#;

    fn read_error(text: &str) -> String {
        let directory = tempfile::tempdir().unwrap();
        fs::write(directory.path().join("cases.jsonl"), text).unwrap();
        read(directory.path()).err().expect("invalid corpus")
    }

    #[test]
    fn malformed_case_reports_its_line() {
        assert!(read_error(&format!("{CASE}\nnot JSON")).contains("cases.jsonl:2:"));
    }

    #[test]
    fn duplicate_case_id_reports_its_line_and_id() {
        assert!(
            read_error(&format!("{CASE}\n{CASE}"))
                .ends_with("cases.jsonl:2: duplicate case ID parse#0")
        );
    }

    #[test]
    fn an_empty_corpus_fails() {
        assert!(read_error("\n  \n").ends_with("cases.jsonl: empty case corpus"));
    }
}
