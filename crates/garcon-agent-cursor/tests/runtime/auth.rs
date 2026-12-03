use std::rc::Rc;

use garcon_agent_cursor::{config::CursorConfig, cursor_auth::get_cursor_auth_status};
use garcon_contract::agent_execution::AgentAuthSource;
use garcon_interface::{host::AgentEnvironmentReader, resources::ExecutorResult};
use serde_json::json;

struct Environment {
    binary: Option<String>,
    api_key: Option<&'static str>,
}

impl AgentEnvironmentReader for Environment {
    fn get(&self, name: &str) -> ExecutorResult<Option<String>> {
        Ok(match name {
            "CURSOR_API_KEY" => self.api_key.map(str::to_owned),
            "GARCON_CURSOR_BINARY" => {
                Some(self.binary.clone().expect("API key must bypass CLI lookup"))
            }
            _ => None,
        })
    }
}

fn cli(body: &str) -> (tempfile::TempDir, CursorConfig) {
    let directory = tempfile::tempdir().unwrap();
    let binary = directory.path().join("cursor-agent");
    let script = format!(
        "#!/bin/sh\n[ \"$#\" = 3 ] && [ \"$1\" = status ] && [ \"$2\" = --format ] && [ \"$3\" = json ] || exit 12\nprintf '%s\\n' '{body}'\n"
    );
    garcon_cases::fixtures::write_executable(&binary, script.as_bytes(), 0o700).unwrap();
    let config = CursorConfig::new(Rc::new(Environment {
        binary: Some(binary.to_str().unwrap().into()),
        api_key: None,
    }));
    (directory, config)
}

#[tokio::test]
async fn treats_cursor_api_key_as_authenticated_without_shelling_out() {
    let config = CursorConfig::new(Rc::new(Environment {
        binary: None,
        api_key: Some("cursor-test-key"),
    }));
    let status = get_cursor_auth_status(&config).await.unwrap();
    assert!(status.authenticated);
    assert!(!status.can_reauth);
    assert_eq!(status.label, "CURSOR_API_KEY");
    assert_eq!(status.source, AgentAuthSource::Environment);
    assert!(status.detail.is_none());
}

#[tokio::test]
async fn names_status_output_that_is_not_json_without_echoing_it() {
    let (_directory, config) = cli("Status: SYNTHETIC_SENTINEL");
    let status = get_cursor_auth_status(&config).await.unwrap();
    assert_eq!(
        serde_json::to_value(status).unwrap(),
        json!({
            "authenticated": false, "canReauth": false, "label": "", "source": "none",
            "detail": "Cursor status output is not valid JSON."
        })
    );
}

#[tokio::test]
async fn parses_authenticated_cli_status_json() {
    let (_directory, config) =
        cli(r#"{"status":"authenticated","isAuthenticated":true,"email":"dev@example.test"}"#);
    let status = get_cursor_auth_status(&config).await.unwrap();
    assert_eq!(
        serde_json::to_value(status).unwrap(),
        json!({
            "authenticated": true, "canReauth": false, "label": "dev@example.test", "source": "cli"
        })
    );
}

#[tokio::test]
async fn reports_unauthenticated_cli_status_details() {
    let (_directory, config) =
        cli(r#"{"status":"unauthenticated","isAuthenticated":false,"message":"Not logged in"}"#);
    let status = get_cursor_auth_status(&config).await.unwrap();
    assert_eq!(
        serde_json::to_value(status).unwrap(),
        json!({
            "authenticated": false, "canReauth": false, "label": "", "source": "none",
            "detail": "Not logged in"
        })
    );
}
