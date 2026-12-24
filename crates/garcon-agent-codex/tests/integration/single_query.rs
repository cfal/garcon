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
use tokio::{fs, task::LocalSet};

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
                let native_trace = root.path().join(format!("{mode}.rust.json"));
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
                let expected_result = match mode {
                    "file" => json!({"content": "Synthetic last message."}),
                    "stdout" => json!({"content": "Synthetic stdout."}),
                    "failure" => {
                        json!({"error": "Codex exec failed with code 7: Synthetic CLI failure."})
                    }
                    _ => unreachable!(),
                };
                assert_eq!(actual, expected_result, "{mode}");
                let trace = fs::read(&native_trace).await.unwrap();
                let mut actual: Value = garcon_js::json::from_slice(&trace).unwrap();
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
                let mut expected: Value =
                    garcon_js::json::parse(include_str!("../fixtures/single-query-request.json"))
                        .unwrap();
                if mode != "file" {
                    let args = expected["args"].as_array_mut().unwrap();
                    let effort = args
                        .iter()
                        .position(|arg| arg == "model_reasoning_effort=\"max\"")
                        .unwrap();
                    args.drain(effort - 1..=effort);
                }
                actual["outputPath"] = Value::Null;
                assert_eq!(actual, expected, "{mode}");
            }
        })
        .await;
}

#[tokio::test]
async fn exec_applies_proxy_after_environment_overrides() {
    use garcon_contract::provider_proxy::ProviderProxyPolicy;

    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let binary = root.path().join("fake-codex");
            let names = [
                "HTTP_PROXY",
                "http_proxy",
                "HTTPS_PROXY",
                "https_proxy",
                "NO_PROXY",
                "no_proxy",
                "ALL_PROXY",
                "all_proxy",
                "SYNTHETIC_SENTINEL",
            ];
            let parent = names.map(std::env::var_os);
            let values = names
                .map(|name| format!("\"${{{name}-absent}}\""))
                .join(" ");
            write_executable(
                &binary,
                format!("#!/bin/sh\ncat >/dev/null\nprintf '%s\\n' {values}\n"),
                0o755,
            )
            .unwrap();
            let mut env = IndexMap::from(names.map(|name| (name.to_owned(), name.to_owned())));
            env.insert("GARCON_CODEX_CLI".into(), binary.to_str().unwrap().into());
            for (proxy, expected) in [
                (ProviderProxyPolicy::Inherit, names),
                (
                    ProviderProxyPolicy::Direct,
                    [
                        "absent",
                        "absent",
                        "absent",
                        "absent",
                        "absent",
                        "absent",
                        "absent",
                        "absent",
                        "SYNTHETIC_SENTINEL",
                    ],
                ),
                (
                    ProviderProxyPolicy::Custom {
                        http_proxy: None,
                        https_proxy: Some("http://synthetic.invalid".into()),
                        no_proxy: "localhost".into(),
                    },
                    [
                        "absent",
                        "absent",
                        "http://synthetic.invalid",
                        "http://synthetic.invalid",
                        "localhost",
                        "localhost",
                        "absent",
                        "absent",
                        "SYNTHETIC_SENTINEL",
                    ],
                ),
            ] {
                let observed = run_single_query(
                    "synthetic".into(),
                    CodexSingleQueryOptions {
                        proxy,
                        env_overrides: Some(env.clone()),
                        ..Default::default()
                    },
                )
                .await
                .unwrap();
                assert_eq!(observed, expected.join("\n"));
                assert!(names.map(std::env::var_os) == parent);
            }
        })
        .await;
}
