//! Runs a small corpus written to disk through the public case runner. The
//! production base-path functions replay their recorded corpus in
//! `garcon-contract`; this file exercises only the runner around a corpus.

use std::{fs, path::PathBuf};

use serde_json::{Value, json};

use garcon_cases::{CaseError, replay, text};

const NOT_ABSOLUTE: &str = "Not an absolute path";

const CORPUS: &str = r#"{"id":"stripMount#0","fn":"stripMount","args":["/tools/garcon/api","/tools/garcon"],"result":"/api"}
{"id":"stripMount#1","fn":"stripMount","args":["/tools/garcon","/tools/garcon"],"result":"/"}
{"id":"stripMount#2","fn":"stripMount","args":["/tools/garcon-api","/tools/garcon"],"result":null}
{"id":"requireAbsolute#0","fn":"requireAbsolute","args":["/garcon"],"result":"/garcon"}
{"id":"requireAbsolute#1","fn":"requireAbsolute","args":["relative"],"result":{"$":"error","name":"Error","message":"Not an absolute path","properties":{}}}
"#;

// Two string functions, with each argument read as it was recorded.
fn dispatch(function: &str, args: &[Value]) -> Result<Value, CaseError> {
    let argument = |index: usize| {
        text(function, args.get(index))
            .and_then(|value| value.ok_or_else(|| CaseError::unhandled(function)))
    };
    match function {
        "stripMount" => {
            let (path, mount) = (argument(0)?, argument(1)?);
            Ok(if path == mount {
                json!("/")
            } else {
                path.strip_prefix(mount)
                    .filter(|rest| rest.starts_with('/'))
                    .map_or(Value::Null, |rest| json!(rest))
            })
        }
        "requireAbsolute" => {
            let path = argument(0)?;
            if path.starts_with('/') {
                Ok(json!(path))
            } else {
                Err(CaseError::new("Error", NOT_ABSOLUTE))
            }
        }
        _ => Err(CaseError::unhandled(function)),
    }
}

// The corpus in a temporary directory, for edits and failure paths.
fn recording() -> (tempfile::TempDir, PathBuf) {
    let root = tempfile::tempdir().expect("a temporary directory");
    let directory = root.path().join("synthetic");
    fs::create_dir(&directory).expect("the directory");
    fs::write(directory.join("cases.jsonl"), CORPUS).expect("the corpus");
    (root, directory)
}

#[test]
fn every_case_of_a_corpus_on_disk_matches() {
    let (_root, directory) = recording();
    let stats = replay(&directory, dispatch);
    assert_eq!((stats.passed, stats.total), (5, 5));
}

#[test]
fn an_edited_case_file_replays() {
    let (_root, directory) = recording();
    let cases = directory.join("cases.jsonl");
    let text = fs::read_to_string(&cases).expect("the case file");
    fs::write(
        &cases,
        format!(
            "{text}{}\n",
            r#"{"id":"requireAbsolute#new","fn":"requireAbsolute","args":["/new"],"result":"/new"}"#
        ),
    )
    .expect("the edit");
    let stats = replay(&directory, dispatch);
    assert_eq!(stats.passed, text.lines().count() + 1);
}

#[test]
#[should_panic(expected = "FAIL stripMount#1 at $.result (value): expected \"/\", got \"//\"")]
fn a_result_that_differs_fails_on_that_field() {
    let (_root, directory) = recording();
    // A planted bug: a path equal to its mount keeps one character too many.
    replay(&directory, |function, args| {
        let value = dispatch(function, args)?;
        Ok(if function == "stripMount" && args.first() == args.get(1) {
            json!(format!("{}/", value.as_str().unwrap_or_default()))
        } else {
            value
        })
    });
}

#[test]
#[should_panic(expected = "FAIL requireAbsolute#1 at $.result.message (value)")]
fn a_thrown_error_that_differs_fails_on_its_message() {
    let (_root, directory) = recording();
    replay(&directory, |function, args| {
        dispatch(function, args).map_err(|_| CaseError::new("Error", "Not absolute"))
    });
}

#[test]
#[should_panic(expected = "cases.jsonl:")]
fn a_missing_recording_fails() {
    let empty = tempfile::tempdir().expect("a temporary directory");
    replay(empty.path(), dispatch);
}
