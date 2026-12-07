#![cfg(unix)]

use std::rc::Rc;

use garcon_agent_pi::{
    config::create_pi_config,
    pi_cli::{
        PI_PLAN_PREFIX, build_pi_cli_env, build_pi_prompt, require_explicit_pi_model,
        run_single_query,
    },
};
use garcon_contract::chat_modes::PermissionMode;
use garcon_interface::{host::AgentEnvironmentReader, resources::ExecutorResult};
use serde_json::json;
use tokio::process::Command;

struct Environment(String);

impl AgentEnvironmentReader for Environment {
    fn get(&self, name: &str) -> ExecutorResult<Option<String>> {
        Ok((name == "GARCON_PI_BINARY").then(|| self.0.clone()))
    }
}

#[tokio::test]
async fn echoes_stdin_and_preserves_the_real_exit_diagnostic_over_a_failed_write() {
    let directory = tempfile::tempdir().unwrap();
    let binary = directory.path().join("fake-pi");
    garcon_cases::fixtures::write_executable(
        &binary,
        include_bytes!("../fixtures/one-shot-pi.sh"),
        0o700,
    )
    .unwrap();
    let original = Command::new("bun")
        .arg(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/oracles/single-query.ts"
        ))
        .arg(&binary)
        .arg(directory.path())
        .output()
        .await
        .unwrap();
    assert!(
        original.status.success(),
        "{}",
        String::from_utf8_lossy(&original.stderr)
    );

    let config = create_pi_config(Rc::new(Environment(binary.to_str().unwrap().to_owned())));
    let mut options = json!({
        "model": "synthetic/success",
        "thinkingMode": "high",
        "projectPath": directory.path(),
    });
    let success = run_single_query(" fixture prompt \n", &options, None, &config)
        .await
        .unwrap();
    options["model"] = json!("synthetic/failure");
    let failure = run_single_query(&"x".repeat(1024 * 1024), &options, None, &config)
        .await
        .unwrap_err();

    assert_eq!(success, "echo: fixture prompt");
    assert_eq!(
        failure.to_string(),
        "Pi command failed with code 7. Check Pi on this executor."
    );
    let actual = serde_json::to_vec(&[success, failure.to_string()]).unwrap();
    assert_eq!(actual, original.stdout);
}

#[tokio::test]
async fn forwards_supported_effort_clamps_larger_modes_and_maps_none_to_off() {
    let directory = tempfile::tempdir().unwrap();
    let binary = directory.path().join("fake-pi");
    // Drains the prompt first: a child that exits without reading it races the
    // parent's write into a broken pipe, which the command reports as a failure.
    garcon_cases::fixtures::write_executable(
        &binary,
        b"#!/bin/sh\ncat >/dev/null\nprintf '%s\\n' \"$@\"\n",
        0o700,
    )
    .unwrap();
    let config = create_pi_config(Rc::new(Environment(binary.to_str().unwrap().into())));
    for (mode, effort) in [("high", "high"), ("ultra", "xhigh"), ("none", "off")] {
        let output = run_single_query(
            "hello",
            &json!({
                "cwd": directory.path(), "model": "fixture/model", "thinkingMode": mode,
            }),
            None,
            &config,
        )
        .await
        .unwrap();
        assert_eq!(
            output.lines().collect::<Vec<_>>(),
            [
                "--mode",
                "text",
                "--no-session",
                "--no-tools",
                "--model",
                "fixture/model",
                "--thinking",
                effort
            ]
        );
    }
}

#[tokio::test]
async fn rejects_the_default_model_because_pi_requires_an_explicit_selection() {
    let directory = tempfile::tempdir().unwrap();
    let missing_binary = directory.path().join("missing");
    let config = create_pi_config(Rc::new(Environment(
        missing_binary.to_str().unwrap().into(),
    )));
    for model in ["", "default"] {
        let model = json!(model);
        assert!(require_explicit_pi_model(&model).is_err());
        let error = run_single_query("hello", &json!({"model":model}), None, &config)
            .await
            .unwrap_err();
        assert_eq!(
            error.to_string(),
            "Pi requires an explicit model selection."
        );
    }
}

#[tokio::test]
async fn surfaces_single_query_failures_without_raw_cli_output() {
    let directory = tempfile::tempdir().unwrap();
    let binary = directory.path().join("fake-pi");
    garcon_cases::fixtures::write_executable(
        &binary,
        b"#!/bin/sh\nprintf 'synthetic stdout\\n'\nprintf 'synthetic stderr\\n' >&2\nexit 3\n",
        0o700,
    )
    .unwrap();
    let config = create_pi_config(Rc::new(Environment(binary.to_str().unwrap().into())));
    let error = run_single_query("hello", &json!({"model":"fixture/model"}), None, &config)
        .await
        .unwrap_err();
    assert_eq!(
        error.to_string(),
        "Pi command failed with code 3. Check Pi on this executor."
    );
}

#[tokio::test]
async fn collects_output_before_input_and_preserves_process_failure_with_exit() {
    let directory = tempfile::tempdir().unwrap();
    let binary = directory.path().join("fake-pi");
    let config = create_pi_config(Rc::new(Environment(binary.to_str().unwrap().into())));
    for (script, expected) in [
        (
            b"#!/bin/sh\nexec 0<&-\ndd if=/dev/zero bs=65536 count=8 2>/dev/null\nexit 0\n".as_slice(),
            "Broken pipe",
        ),
        (
            b"#!/bin/sh\nexec 0<&-\ndd if=/dev/zero bs=65536 count=8 2>/dev/null\nprintf 'Synthetic authentication failure\\n' >&2\nexit 1\n".as_slice(),
            "Pi command failed with code 1. Check Pi on this executor.",
        ),
    ] {
        garcon_cases::fixtures::write_executable(&binary, script, 0o700).unwrap();
        let error = run_single_query("x".repeat(512 * 1024).as_str(), &json!({
            "model":"fixture/model", "timeoutMs": 5000,
        }), None, &config).await.unwrap_err();
        assert!(error.to_string().contains(expected), "{error}");
    }
}

#[test]
fn scrubs_nested_pi_session_environment_and_preserves_extension_configuration() {
    let nested = [
        "PI_CODING_AGENT",
        "PI_SESSION_FILE",
        "PI_SESSION_ID",
        "PI_SESSION_WORKER_CONTROL_ADDRESS",
        "PI_SESSION_WORKER_CONTROL_TOKEN",
        "PI_SESSION_WORKER_SESSION_KEY_BASE64",
        "PI_PROVIDER",
        "PI_MODEL",
        "PI_REASONING_LEVEL",
        "PI_CODING_AGENT_SESSION_DIR",
    ];
    let overrides = nested
        .into_iter()
        .map(|name| (name, "outer"))
        .chain([
            ("PI_OFFLINE", "0"),
            ("PI_SKIP_VERSION_CHECK", "0"),
            ("PI_TELEMETRY", "1"),
            ("PI_PACKAGE_DIR", "/synthetic/pi"),
            ("PI_MODELS_DEV_OVERRIDE_PROVIDERS", "all"),
        ])
        .map(|(key, value)| (key.into(), value.into()))
        .collect();
    let env = build_pi_cli_env(Some(&overrides));
    for name in nested {
        assert!(!env.contains_key(name), "{name}");
    }
    assert_eq!(env["PI_OFFLINE"], "1");
    assert_eq!(env["PI_SKIP_VERSION_CHECK"], "1");
    assert_eq!(env["PI_TELEMETRY"], "0");
    assert_eq!(env["PI_PACKAGE_DIR"], "/synthetic/pi");
    assert_eq!(env["PI_MODELS_DEV_OVERRIDE_PROVIDERS"], "all");
}

#[test]
fn prefixes_plan_mode_prompts_and_leaves_other_modes_untouched() {
    assert_eq!(
        build_pi_prompt("do it", PermissionMode::Default, false),
        "do it"
    );
    assert_eq!(
        build_pi_prompt("do it", PermissionMode::Plan, false),
        format!("{PI_PLAN_PREFIX}\n\ndo it")
    );
    assert_eq!(
        build_pi_prompt("", PermissionMode::Default, true),
        "Please inspect the attached image."
    );
}
