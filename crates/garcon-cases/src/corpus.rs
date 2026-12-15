use std::{
    collections::HashSet,
    fs, io,
    path::{Path, PathBuf},
};

use flate2::read::MultiGzDecoder;
use serde_json::Value;

use crate::markers;

pub(crate) struct Case {
    pub id: String,
    pub function: String,
    pub args: Vec<Value>,
    pub result: Value,
}

pub(crate) struct Corpus {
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
    let Some(mut result) = fields.shift_remove("result") else {
        return Err(format!("case {id}: no `result`"));
    };
    let mut args = args;
    markers::expand_repeats(args.iter_mut().chain(std::iter::once(&mut result)))
        .map_err(|error| format!("case {id}: {error}"))?;
    Ok(Case {
        id,
        function,
        args,
        result,
    })
}

fn source(directory: &Path) -> Result<(PathBuf, String), String> {
    let plain = directory.join("cases.jsonl");
    let gzip = directory.join("cases.jsonl.gz");
    let exists = |path: &Path| {
        path.try_exists()
            .map_err(|error| format!("{}: {error}", path.display()))
    };
    let (path, text) = if exists(&gzip)? {
        if exists(&plain)? {
            return Err(format!(
                "{}: both cases.jsonl and cases.jsonl.gz exist",
                directory.display()
            ));
        }
        let text =
            fs::File::open(&gzip).and_then(|file| io::read_to_string(MultiGzDecoder::new(file)));
        (gzip, text)
    } else {
        let text = fs::read_to_string(&plain);
        (plain, text)
    };
    let text = text.map_err(|error| format!("{}: {error}", path.display()))?;
    Ok((path, text))
}

pub fn read_case_text(directory: &Path) -> Result<String, String> {
    source(directory).map(|(_, text)| text)
}

pub(crate) fn read(directory: &Path) -> Result<Corpus, String> {
    let (path, text) = source(directory)?;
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
    use std::io::Write;

    use flate2::{Compression, write::GzEncoder};

    use super::*;

    const CASE: &str = r#"{"id":"parse#0","fn":"parse","args":[],"result":true}"#;

    fn compressed(text: &str) -> Vec<u8> {
        let mut encoder = GzEncoder::new(Vec::new(), Compression::fast());
        encoder.write_all(text.as_bytes()).unwrap();
        encoder.finish().unwrap()
    }

    #[test]
    fn compressed_cases_keep_line_numbers_across_members() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("cases.jsonl.gz");
        let first = compressed(&format!("{CASE}\r\n"));
        fs::write(&path, &first).unwrap();
        let corpus = read(directory.path()).unwrap();
        assert_eq!(corpus.path, path);
        assert_eq!(corpus.cases[0].id, "parse#0");
        fs::write(&path, [first, compressed(CASE)].concat()).unwrap();
        let error = read(directory.path()).err().unwrap();
        assert!(error.ends_with("cases.jsonl.gz:2: duplicate case ID parse#0"));
    }

    #[test]
    fn truncated_compressed_cases_fail_even_after_a_complete_record() {
        let directory = tempfile::tempdir().unwrap();
        let mut bytes = compressed(CASE);
        bytes.pop();
        fs::write(directory.path().join("cases.jsonl.gz"), bytes).unwrap();
        let error = read_case_text(directory.path()).unwrap_err();
        assert!(error.contains("cases.jsonl.gz:"));
    }

    #[test]
    fn competing_case_sources_are_rejected() {
        let directory = tempfile::tempdir().unwrap();
        fs::write(directory.path().join("cases.jsonl"), CASE).unwrap();
        fs::write(directory.path().join("cases.jsonl.gz"), compressed(CASE)).unwrap();
        let error = read_case_text(directory.path()).unwrap_err();
        assert!(error.contains("both cases.jsonl and cases.jsonl.gz exist"));
    }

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
    fn repeat_markers_in_arguments_and_results_read_as_their_text() {
        let directory = tempfile::tempdir().unwrap();
        fs::write(
            directory.path().join("cases.jsonl"),
            r#"{"id":"f#0","fn":"f","args":[{"$":"repeat","value":["a",["bc",2]]}],"result":{"$":"repeat","value":[["x",3]]}}"#,
        )
        .unwrap();
        let corpus = read(directory.path()).unwrap();
        assert_eq!(corpus.cases[0].args, [Value::from("abcbc")]);
        assert_eq!(corpus.cases[0].result, Value::from("xxx"));
    }

    #[test]
    fn a_malformed_repeat_marker_reports_its_line_and_case() {
        let error = read_error(&format!(
            "{CASE}\n{}",
            r#"{"id":"f#1","fn":"f","args":[{"$":"repeat","value":[["",1]]}],"result":null}"#
        ));
        assert!(
            error.contains("cases.jsonl:2: case f#1: a repeated run"),
            "{error}"
        );
    }

    #[test]
    fn repeat_markers_past_the_byte_limit_report_their_line_and_case() {
        let half = markers::MAX_EXPANDED_BYTES / 2;
        let error = read_error(&format!(
            r#"{CASE}
{{"id":"f#2","fn":"f","args":[{{"$":"repeat","value":[["a",{half}]]}}],"result":{{"$":"repeat","value":[["b",{}]]}}}}"#,
            half + 1
        ));
        assert!(
            error.contains("cases.jsonl:2: case f#2: repeat markers in one case expand beyond"),
            "{error}"
        );
    }

    #[test]
    fn an_empty_corpus_fails() {
        assert!(read_error("\n  \n").ends_with("cases.jsonl: empty case corpus"));
    }
}
