#![cfg(unix)]

use std::path::Path;

use garcon_agent_codex::{
    app_server::run_single_query::{CodexSingleQueryOptions, run_single_query},
    runtime_types::CodexProviderConfig,
};
use garcon_cases::fixtures::write_executable;
use garcon_contract::chat_modes::{PermissionMode, ThinkingMode};
use indexmap::IndexMap;
use serde_json::{Value, json};
use tokio::{fs, process::Command, task::LocalSet};

const ORACLES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/oracles");

#[tokio::test]
async fn missing_single_query_executable_uses_bun_spawn_diagnostic() {
    LocalSet::new()
        .run_until(async {
            let directory = tempfile::tempdir().unwrap();
            let error = run_single_query(
                "Synthetic input".into(),
                CodexSingleQueryOptions {
                    env_overrides: Some(IndexMap::from([
                        ("GARCON_CODEX_CLI".into(), "synthetic-codex".into()),
                        ("PATH".into(), directory.path().to_str().unwrap().into()),
                    ])),
                    ..Default::default()
                },
            )
            .await
            .unwrap_err();
            assert_eq!(
                error.to_string(),
                "Executable not found in $PATH: \"synthetic-codex\""
            );
        })
        .await;
}

#[tokio::test]
async fn isolated_codex_exec_matches_bun_on_arguments_stdin_and_result() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let binary = root.path().join("fake-codex");
            let fixture = format!("{ORACLES}/single-query-fixture.ts").replace('\'', "'\\''");
            write_executable(
                &binary,
                format!("#!/bin/sh\nexec bun '{fixture}' \"$@\"\n"),
                0o755,
            )
            .unwrap();
            for mode in ["file", "stdout", "failure"] {
                let original_trace = root.path().join(format!("{mode}.original.json"));
                let native_trace = root.path().join(format!("{mode}.rust.json"));
                let oracle = Command::new("bun")
                    .arg(format!("{ORACLES}/single-query.ts"))
                    .arg(&binary)
                    .arg(&original_trace)
                    .arg(mode)
                    .output()
                    .await
                    .unwrap();
                assert!(
                    oracle.status.success(),
                    "{}",
                    String::from_utf8_lossy(&oracle.stderr)
                );
                let result = run_single_query(
                    "Synthetic prompt.\n".into(),
                    CodexSingleQueryOptions {
                        model: Some("synthetic-model".into()),
                        project_path: Some("/synthetic".into()),
                        permission_mode: Some(PermissionMode::BypassPermissions),
                        thinking_mode: Some(if mode == "file" {
                            ThinkingMode::Max
                        } else {
                            ThinkingMode::None
                        }),
                        env_overrides: Some(IndexMap::from([
                            ("GARCON_CODEX_CLI".into(), binary.to_str().unwrap().into()),
                            (
                                "SYNTHETIC_TRACE".into(),
                                native_trace.to_str().unwrap().into(),
                            ),
                            ("SYNTHETIC_MODE".into(), mode.into()),
                        ])),
                        codex_config: Some(CodexProviderConfig {
                            config:
                                json!({"service_tier":"ultrafast","model_provider":"synthetic"})
                                    .as_object()
                                    .unwrap()
                                    .clone(),
                            env: Some(IndexMap::from([(
                                "SYNTHETIC_KEY".into(),
                                "fixture-value".into(),
                            )])),
                            model_catalog_path: Some("/synthetic/models.json".into()),
                        }),
                        ..Default::default()
                    },
                )
                .await;
                let actual = match result {
                    Ok(content) => json!({"content":content}),
                    Err(error) => json!({"error":error.to_string()}),
                };
                assert_eq!(
                    serde_json::to_vec(&actual).unwrap(),
                    oracle.stdout,
                    "{mode}"
                );
                let trace = fs::read(&native_trace).await.unwrap();
                let expected = fs::read(&original_trace).await.unwrap();
                let actual: Value = garcon_js::json::from_slice(&trace).unwrap();
                let original: Value = garcon_js::json::from_slice(&expected).unwrap();
                let args = actual["args"].as_array().unwrap();
                let sandbox = args.iter().position(|arg| arg == "--sandbox").unwrap();
                assert_eq!(
                    args[sandbox + 1],
                    "read-only",
                    "background queries must not inherit workspace write access"
                );
                assert_eq!(
                    &args[args.len() - 3..],
                    &[
                        json!("--config"),
                        json!("service_tier=\"default\""),
                        json!("-")
                    ]
                );
                assert!(
                    !fs::try_exists(
                        Path::new(actual["outputPath"].as_str().unwrap())
                            .parent()
                            .unwrap()
                    )
                    .await
                    .unwrap()
                );
                assert!(
                    !fs::try_exists(
                        Path::new(original["outputPath"].as_str().unwrap())
                            .parent()
                            .unwrap()
                    )
                    .await
                    .unwrap()
                );
                let without_temp_path = |mut frame: Value| {
                    frame["outputPath"] = Value::Null;
                    serde_json::to_vec(&frame).unwrap()
                };
                assert_eq!(without_temp_path(actual), without_temp_path(original));
            }
        })
        .await;
}
