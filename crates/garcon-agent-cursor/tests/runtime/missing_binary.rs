#![cfg(unix)]
use garcon_test_doubles::RecordingLogger;

use std::{ffi::OsStr, os::unix::fs::PermissionsExt, rc::Rc};

use garcon_agent_cursor::{
    auth::get_cursor_auth_status, config::CursorConfig, models::CursorModelCatalogService,
};
use garcon_agents_common::test_support::assert_cli_probe_skipped;
use garcon_js::SystemClock;
use serde_json::{Value, json};
use tokio::{fs, process::Command, task::LocalSet};

const MISSING_NAME: &str = "garcon-cursor-missing-3b8d51";
const UNLAUNCHABLE: &str = "GARCON_CURSOR_UNLAUNCHABLE";
const REPORT: &str = "GARCON_CURSOR_UNLAUNCHABLE_OUTCOME ";
const TEST: &str =
    "missing_binary::a_cli_that_cannot_be_started_is_reported_as_the_original_reports_it";

use garcon_test_doubles::TestEnvironment;

fn unavailable(detail: &str) -> Value {
    json!({
        "auth": {"authenticated": false, "canReauth": false, "label": "", "source": "none", "detail": detail},
        "models": [],
        "warnings": [detail]
    })
}

async fn port(binary: &str) -> Value {
    let config = CursorConfig::new(Rc::new(TestEnvironment::new([(
        "GARCON_CURSOR_BINARY",
        binary.to_owned(),
    )])));
    let warnings = Rc::new(RecordingLogger::default());
    let auth = get_cursor_auth_status(&config).await.unwrap();
    let models = CursorModelCatalogService::new(config, warnings.clone(), Rc::new(SystemClock))
        .get_models_with_policy(false, false, None)
        .await
        .unwrap();
    json!({ "auth": auth, "models": models, "warnings": warnings.warnings().into_iter().map(|(message, fields)| {
        assert_eq!(message, "Cursor model discovery failed");
        fields["error"].as_str().unwrap_or("null").to_owned()
    }).collect::<Vec<_>>() })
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
