//! The text the original reports when a shared leaf cannot start its process,
//! which `tests/oracles/shared-launch-failures.ts` computes: the launch of a
//! browser-code sign-in and the connect of the ACP transport.

#![cfg(unix)]

use std::{
    collections::BTreeMap, env, ffi::OsStr, fs, io, os::unix::fs::PermissionsExt, path::Path,
    rc::Rc, time::Duration,
};

use garcon_agents_common::acp::{
    client::{AcpClient, AcpClientOptions},
    protocol::garcon_initialize_params,
    transport::{AcpSpawnSpec, AcpTransport, AcpTransportOptions},
};
use garcon_agents_common::auth::cli_login_controller::{
    CliLoginCommand, CliLoginController, CliLoginControllerOptions, CliLoginMode,
};
use garcon_agents_common::{
    cli_update::bounded_command::{BoundedCommandOptions, run_bounded_command},
    which::which,
};
use garcon_base::errors::{ErrorInput, error_metadata, has_node_error_code};
use garcon_interface::{host::AgentLogger, resources::ExecutorResult};
use garcon_js::json::Opaque;
use indexmap::IndexMap;
use serde_json::{Value, json};
use tokio::{process::Command, task::LocalSet};

// The name is nowhere on the PATH of a test machine.
const MISSING_NAME: &str = "garcon-shared-missing-5a0c3e";
const CHILD_PATH_FIXTURE: &str = "GARCON_SHARED_LAUNCH_CHILD_PATH_FIXTURE";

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

#[tokio::test]
async fn a_leaf_uses_the_child_path_to_classify_launch_failures() {
    if let Some(root) = env::var_os(CHILD_PATH_FIXTURE) {
        LocalSet::new()
            .run_until(replay_child_path(Path::new(&root)))
            .await;
        return;
    }

    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    let parent = root.join("parent");
    let child = root.join("child");
    fs::create_dir(&parent).unwrap();
    fs::create_dir(&child).unwrap();
    let interpreter = root.join("non-executable-interpreter");
    fs::write(&interpreter, "#!/bin/sh\n").unwrap();
    fs::set_permissions(&interpreter, fs::Permissions::from_mode(0o644)).unwrap();
    for (file, script) in [
        (parent.join("parent-only"), "#!/bin/sh\nexit 0\n".to_owned()),
        (
            child.join("child-only"),
            format!("#!{}\n", interpreter.display()),
        ),
    ] {
        fs::write(&file, script).unwrap();
        fs::set_permissions(&file, fs::Permissions::from_mode(0o755)).unwrap();
    }

    let bun = which(OsStr::new("bun")).unwrap();
    let output = Command::new(bun)
        .arg(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/oracles/shared-launch-child-path.ts"
        ))
        .arg(root)
        .env("PATH", &parent)
        .output()
        .await
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let original: [[Value; 3]; 2] = garcon_js::json::from_slice(&output.stdout).unwrap();
    for error in &original[0] {
        assert_eq!(
            error,
            &json!({
                "code": "ENOENT",
                "message": "Executable not found in $PATH: \"parent-only\""
            })
        );
    }
    for error in &original[1] {
        assert_eq!(error["code"], "EACCES", "{error}");
    }

    let output = Command::new(env::current_exe().unwrap())
        .args([
            "--exact",
            "a_leaf_uses_the_child_path_to_classify_launch_failures",
        ])
        .env("PATH", &parent)
        .env(CHILD_PATH_FIXTURE, root)
        .output()
        .await
        .unwrap();
    assert!(
        output.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

async fn replay_child_path(root: &Path) {
    let path = root.join("child").into_os_string().into_string().unwrap();
    for command in ["parent-only", "child-only"] {
        let login_options = {
            let mut options = CliLoginControllerOptions::new(
                move || {
                    Ok(CliLoginCommand {
                        executable: command.into(),
                        args: Vec::new(),
                    })
                },
                CliLoginMode::BrowserCode,
                Rc::new(SilentLogger),
            );
            options.cwd = Some(root.to_path_buf());
            let path = path.clone();
            options.environment = Some(Rc::new(move || {
                Ok(IndexMap::from([("PATH".into(), path.clone().into())]))
            }));
            options
        };
        let login = CliLoginController::new(login_options);
        let client = AcpClient::new(
            AcpTransport::new(AcpTransportOptions::default()),
            AcpClientOptions {
                initialize: garcon_initialize_params(None).unwrap(),
                authenticate_method_id: None,
            },
        );
        let errors = [
            login.launch().await.unwrap_err(),
            client
                .connect(&AcpSpawnSpec {
                    command: command.to_owned(),
                    args: Vec::new(),
                    cwd: root.to_str().unwrap().to_owned(),
                    env: BTreeMap::from([("PATH".into(), Some(path.clone()))]),
                })
                .await
                .unwrap_err(),
            Box::new(
                run_bounded_command(
                    command,
                    &[],
                    BoundedCommandOptions {
                        env: &IndexMap::from([("PATH".into(), path.clone())]),
                        timeout: Duration::from_secs(1),
                        max_output_bytes: 4096,
                        on_line: None,
                    },
                )
                .await
                .unwrap_err(),
            ),
        ];
        for (leaf, error) in ["login", "connect", "bounded"].into_iter().zip(errors) {
            let code = error_metadata(error.as_ref()).code;
            if command == "parent-only" {
                assert_eq!(code, Some("ENOENT"), "{leaf}: {error}");
                assert_eq!(
                    error.to_string(),
                    "Executable not found in $PATH: \"parent-only\"",
                    "{leaf}"
                );
            } else {
                // Only the PATH miss is translated; a resolved candidate keeps its OS failure.
                assert_eq!(code, Some("EACCES"), "{leaf}: {error}");
                let error = error.downcast::<io::Error>().unwrap();
                assert_eq!(error.raw_os_error(), Some(libc::EACCES), "{leaf}: {error}");
            }
        }
    }
}
