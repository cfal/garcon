//! Checks the auth status, models, and warnings for an unavailable Cursor CLI.
//! A PATH entry without the execute bit needs
//! the PATH of a running process, which no test can change for another, so
//! this test starts a copy of itself on that PATH to make the same launches.

#![cfg(unix)]

use std::{cell::RefCell, ffi::OsStr, os::unix::fs::PermissionsExt, rc::Rc};

use garcon_agent_cursor::{
    config::CursorConfig, cursor_auth::get_cursor_auth_status, cursor_models::get_cursor_models,
};
use garcon_agents_common::test_support::assert_cli_probe_skipped;
use garcon_interface::{
    host::{AgentEnvironmentReader, AgentLogger},
    resources::ExecutorResult,
};
use garcon_js::json::Opaque;
use indexmap::IndexMap;
use serde_json::{Value, json};
use tokio::{fs, process::Command, task::LocalSet};

// The name is nowhere on the PATH of a test machine.
const MISSING_NAME: &str = "garcon-cursor-missing-3b8d51";
// Marks the copy of this test that runs on the PATH holding the candidate.
const UNLAUNCHABLE: &str = "GARCON_CURSOR_UNLAUNCHABLE";
const REPORT: &str = "GARCON_CURSOR_UNLAUNCHABLE_OUTCOME ";
const TEST: &str =
    "missing_binary::a_cli_that_cannot_be_started_is_reported_as_the_original_reports_it";

struct Environment(String);

impl AgentEnvironmentReader for Environment {
    fn get(&self, name: &str) -> ExecutorResult<Option<String>> {
        Ok((name == "GARCON_CURSOR_BINARY").then(|| self.0.clone()))
    }
}

#[derive(Default)]
struct Warnings(RefCell<Vec<String>>);

impl AgentLogger for Warnings {
    fn debug(&self, _message: &str, _fields: Option<&IndexMap<String, Opaque>>) {}
    fn info(&self, _message: &str, _fields: Option<&IndexMap<String, Opaque>>) {}
    fn error(&self, _message: &str, _fields: Option<&IndexMap<String, Opaque>>) {}
    fn warn(&self, message: &str, fields: Option<&IndexMap<String, Opaque>>) {
        assert_eq!(message, "Cursor model discovery failed");
        let error = fields
            .and_then(|fields| fields.get("error"))
            .and_then(|error| error.as_str());
        self.0.borrow_mut().push(error.unwrap_or("null").to_owned());
    }
}

fn unavailable(detail: &str) -> Value {
    json!({
        "auth": {"authenticated": false, "canReauth": false, "label": "", "source": "none", "detail": detail},
        "models": [],
        "warnings": [detail]
    })
}

async fn port(binary: &str) -> Value {
    let config = CursorConfig::new(Rc::new(Environment(binary.to_owned())));
    let warnings = Warnings::default();
    let auth = get_cursor_auth_status(&config).await.unwrap();
    let models = get_cursor_models(&config, &warnings).await;
    json!({ "auth": auth, "models": models, "warnings": warnings.0.into_inner() })
}

#[tokio::test]
async fn a_cli_that_cannot_be_started_is_reported_as_the_original_reports_it() {
    let unlaunchable = std::env::var_os(UNLAUNCHABLE).is_some();
    LocalSet::new()
        .run_until(async {
            if unlaunchable {
                println!("{REPORT}{}", port("cursor-agent").await);
                return;
            }
            let directory = tempfile::tempdir().unwrap();
            let missing_path = directory.path().join("missing");
            let explicit = missing_path.to_str().unwrap();
            assert_eq!(
                port(explicit).await,
                unavailable(&format!(
                    "ENOENT: no such file or directory, posix_spawn '{explicit}'"
                )),
            );
            let actual =
                assert_cli_probe_skipped(OsStr::new(MISSING_NAME), 2, port(MISSING_NAME)).await;
            let not_found = format!("Executable not found in $PATH: \"{MISSING_NAME}\"");
            assert_eq!(actual, unavailable(&not_found));

            // PATH discovery ignores candidates without the execute bit.
            let candidate = directory.path().join("cursor-agent");
            fs::write(&candidate, "#!/bin/sh\n").await.unwrap();
            fs::set_permissions(&candidate, std::fs::Permissions::from_mode(0o644))
                .await
                .unwrap();
            let path = directory.path();
            let copy = Command::new(std::env::current_exe().unwrap())
                .args(["--exact", TEST, "--nocapture", "--test-threads=1"])
                .env("PATH", path)
                .env(UNLAUNCHABLE, path)
                .output()
                .await
                .unwrap();
            assert!(
                copy.status.success(),
                "{}\n{}",
                String::from_utf8_lossy(&copy.stdout),
                String::from_utf8_lossy(&copy.stderr)
            );
            let stdout = String::from_utf8_lossy(&copy.stdout);
            let report = stdout
                .lines()
                .find_map(|line| line.split_once(REPORT).map(|(_, report)| report))
                .unwrap_or_else(|| panic!("the copy reports no outcome:\n{stdout}"));
            assert_eq!(
                garcon_js::json::from_str::<Value>(report).unwrap(),
                unavailable("Executable not found in $PATH: \"cursor-agent\"")
            );
        })
        .await;
}
