use std::rc::Rc;

use garcon_cases::fixtures::write_executable;
use garcon_test_doubles::TestEnvironment;
use serde_json::json;

use super::*;

#[tokio::test]
async fn auth_probe_matches_bun_without_a_real_account_or_cli() {
    const ORACLES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/oracles");
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("codex-home");
    tokio::fs::create_dir_all(&home).await.unwrap();
    let binary = dir.path().join("fake-codex");
    let fixture = format!("{ORACLES}/auth-fixture.ts").replace('\'', "'\\''");
    write_executable(
        &binary,
        format!("#!/bin/sh\nexec bun '{fixture}' \"$@\"\n"),
        0o755,
    )
    .unwrap();
    let token = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .encode(b"{\"email\":\"synthetic@example.invalid\"}");
    tokio::fs::write(
        home.join("auth.json"),
        serde_json::to_vec(&json!({"tokens":{"id_token":format!("synthetic.{token}.synthetic")}}))
            .unwrap(),
    )
    .await
    .unwrap();
    for mode in [
        "chatgpt",
        "api-key",
        "not-logged-in",
        "configured-key",
        "failure",
        "timeout",
        "missing-cli",
    ] {
        let executable = if mode == "missing-cli" {
            dir.path().join("unavailable-codex")
        } else {
            binary.clone()
        };
        let timeout = if mode == "timeout" { 75 } else { 3_000 };
        let mut variables = vec![("CODEX_HOME", home.to_str().unwrap())];
        if mode == "configured-key" {
            variables.push(("OPENAI_API_KEY", "synthetic-key"));
        }
        let config = CodexConfig::new(Rc::new(TestEnvironment::new(variables)));
        let expected = match mode {
            "chatgpt" => {
                r#"{"status":{"authenticated":true,"canReauth":true,"label":"synthetic@example.invalid","kind":"chatgpt"}}"#
            }
            "api-key" | "configured-key" => {
                r#"{"status":{"authenticated":true,"canReauth":false,"label":"","kind":"api-key"}}"#
            }
            "not-logged-in" => {
                r#"{"status":{"authenticated":false,"canReauth":true,"label":"","kind":"none"}}"#
            }
            "failure" => {
                r#"{"error":{"code":"PROVIDER_FAILURE","message":"Codex login status exited with code 9: Synthetic fault","retryable":true}}"#
            }
            "timeout" => {
                r#"{"error":{"code":"TIMEOUT","message":"Codex authentication check timed out after 75ms.","retryable":true}}"#
            }
            "missing-cli" => {
                r#"{"error":{"code":"PROVIDER_FAILURE","message":"Codex CLI was not found on this executor. Put Codex on the service PATH or set GARCON_CODEX_CLI to its executable (codex.exe on Windows).","retryable":false}}"#
            }
            _ => unreachable!(),
        };
        let actual =
            get_auth_status_with_environment(&config, None, Duration::from_millis(timeout), || {
                IndexMap::from([
                    (
                        "GARCON_CODEX_CLI".into(),
                        executable.to_str().unwrap().into(),
                    ),
                    ("SYNTHETIC_MODE".into(), mode.into()),
                    ("PATH".into(), std::env::var("PATH").unwrap()),
                ])
            })
            .await;
        let actual = match actual {
            Ok(status) => json!({"status":status}),
            Err(error) => {
                let error = error.downcast_ref::<AgentIntegrationError>().unwrap();
                json!({"error":{"code":error.code.as_str(),"message":error.message,"retryable":error.retryable}})
            }
        };
        assert_eq!(serde_json::to_string(&actual).unwrap(), expected, "{mode}");
    }
}

#[tokio::test]
async fn login_status_creates_a_private_home_even_if_launch_fails() {
    use std::os::unix::fs::PermissionsExt;
    let root = tempfile::tempdir().unwrap();
    let home = root.path().join("codex-home");
    let config = CodexConfig::new(Rc::new(TestEnvironment::new([(
        "CODEX_HOME",
        home.to_str().unwrap(),
    )])));
    let missing = root.path().join("missing-cli");
    let result = run_codex_login_status(&config, || {
        IndexMap::from([("GARCON_CODEX_CLI".into(), missing.to_str().unwrap().into())])
    })
    .await;
    assert!(result.is_err());
    assert_eq!(
        tokio::fs::metadata(home)
            .await
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o700
    );
}
