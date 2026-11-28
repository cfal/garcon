use std::{os::unix::fs::PermissionsExt, rc::Rc};

use garcon_interface::host::AgentEnvironmentReader;
use serde_json::json;

use super::*;

struct Environment {
    home: String,
    api_key: bool,
}

impl AgentEnvironmentReader for Environment {
    fn get(&self, key: &str) -> ExecutorResult<Option<String>> {
        Ok(match key {
            "OPENAI_API_KEY" if self.api_key => Some("synthetic-key".into()),
            "CODEX_HOME" => Some(self.home.clone()),
            _ => None,
        })
    }
}

#[tokio::test]
async fn auth_probe_matches_bun_without_a_real_account_or_cli() {
    const ORACLES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/oracles");
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("codex-home");
    tokio::fs::create_dir_all(&home).await.unwrap();
    let binary = dir.path().join("fake-codex");
    let fixture = format!("{ORACLES}/auth-fixture.ts").replace('\'', "'\\''");
    tokio::fs::write(&binary, format!("#!/bin/sh\nexec bun '{fixture}' \"$@\"\n"))
        .await
        .unwrap();
    tokio::fs::set_permissions(&binary, std::fs::Permissions::from_mode(0o755))
        .await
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
        let config = CodexConfig::new(Rc::new(Environment {
            home: home.to_str().unwrap().into(),
            api_key: mode == "configured-key",
        }));
        let oracle = Command::new("bun")
            .arg(format!("{ORACLES}/auth.ts"))
            .env("GARCON_CODEX_CLI", &executable)
            .env("SYNTHETIC_MODE", mode)
            .env_remove("CODEX_API_KEY")
            .env_remove("OPENAI_API_KEY")
            .env_remove("OPENAI_BASE_URL")
            .arg(&home)
            .arg(timeout.to_string())
            .output()
            .await
            .unwrap();
        assert!(
            oracle.status.success(),
            "{}",
            String::from_utf8_lossy(&oracle.stderr)
        );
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
        assert_eq!(
            serde_json::to_vec(&actual).unwrap(),
            oracle.stdout,
            "{mode}"
        );
    }
}
