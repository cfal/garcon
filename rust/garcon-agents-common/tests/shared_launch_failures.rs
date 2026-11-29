//! The text the original reports when a shared leaf cannot start its process,
//! which `tests/oracles/shared-launch-failures.ts` computes: the launch of a
//! browser-code sign-in and the connect of the ACP transport.

#![cfg(unix)]

use std::{collections::BTreeMap, path::Path, rc::Rc};

use garcon_agents_common::acp::{
    client::{AcpClient, AcpClientOptions},
    protocol::garcon_initialize_params,
    transport::{AcpSpawnSpec, AcpTransport, AcpTransportOptions},
};
use garcon_agents_common::auth::cli_login_controller::{
    CliLoginCommand, CliLoginController, CliLoginControllerOptions, CliLoginMode,
};
use garcon_base::errors::{ErrorInput, has_node_error_code};
use garcon_interface::{host::AgentLogger, resources::ExecutorResult};
use garcon_js::json::Opaque;
use indexmap::IndexMap;
use serde_json::{Value, json};
use tokio::{process::Command, task::LocalSet};

// The name is nowhere on the PATH of a test machine.
const MISSING_NAME: &str = "garcon-shared-missing-5a0c3e";

struct SilentLogger;

impl AgentLogger for SilentLogger {
    fn debug(&self, _message: &str, _fields: Option<&IndexMap<String, Opaque>>) {}
    fn info(&self, _message: &str, _fields: Option<&IndexMap<String, Opaque>>) {}
    fn warn(&self, _message: &str, _fields: Option<&IndexMap<String, Opaque>>) {}
    fn error(&self, _message: &str, _fields: Option<&IndexMap<String, Opaque>>) {}
}

fn failure<T>(result: ExecutorResult<T>) -> Value {
    json!({ "failure": result.err().map(|error| {
        let enoent = has_node_error_code(ErrorInput::Error(error.as_ref()), "ENOENT");
        json!({ "code": enoent.then_some("ENOENT"), "message": error.to_string() })
    }) })
}

async fn original(name: &str, path: &Path, directory: &Path) -> Value {
    let output = Command::new("bun")
        .arg(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/oracles/shared-launch-failures.ts"
        ))
        .arg(name)
        .arg(path)
        .arg(directory)
        .output()
        .await
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    garcon_js::json::from_slice(&output.stdout).unwrap()
}

#[tokio::test]
async fn a_leaf_that_cannot_start_its_process_reports_what_the_original_reports() {
    LocalSet::new()
        .run_until(async {
            let directory = tempfile::tempdir().unwrap();
            let missing_path = directory.path().join("missing");
            let root = directory.path().to_str().unwrap();
            let original = original(MISSING_NAME, &missing_path, directory.path()).await;

            let mut reports = Vec::new();
            for (kind, command) in [
                ("name", MISSING_NAME.to_owned()),
                ("path", missing_path.to_str().unwrap().to_owned()),
            ] {
                let login = CliLoginController::new(CliLoginControllerOptions::new(
                    {
                        let command = command.clone();
                        move || {
                            Ok(CliLoginCommand {
                                executable: command.clone().into(),
                                args: vec!["auth".into(), "login".into()],
                            })
                        }
                    },
                    CliLoginMode::BrowserCode,
                    Rc::new(SilentLogger),
                ));
                let client = AcpClient::new(
                    AcpTransport::new(AcpTransportOptions::default()),
                    AcpClientOptions {
                        initialize: garcon_initialize_params(None).unwrap(),
                        authenticate_method_id: None,
                    },
                );
                reports.push(json!({
                    "kind": kind,
                    "login": failure(login.launch().await),
                    "connect": failure(client.connect(&AcpSpawnSpec {
                        command,
                        args: Vec::new(),
                        cwd: root.to_owned(),
                        env: BTreeMap::new(),
                    }).await),
                }));
            }

            assert_eq!(json!(reports), original);
            let not_found = format!("Executable not found in $PATH: \"{MISSING_NAME}\"");
            for leaf in ["login", "connect"] {
                assert_eq!(original[0][leaf]["failure"]["message"], not_found);
                assert_eq!(
                    original[1][leaf]["failure"]["message"],
                    format!(
                        "ENOENT: no such file or directory, posix_spawn '{}'",
                        missing_path.display()
                    )
                );
            }
        })
        .await;
}
