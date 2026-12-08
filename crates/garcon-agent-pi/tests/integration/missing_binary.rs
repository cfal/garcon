//! A Pi CLI that cannot be started is reported as the original reports it,
//! from the auth label to the failure of a single query.

#![cfg(unix)]

use std::{path::Path, rc::Rc};

use garcon_agent_pi::{
    config::create_pi_config, pi_auth::get_pi_auth_status, pi_cli::run_single_query,
    pi_models::PiModelCatalogService,
};
use garcon_interface::{host::AgentEnvironmentReader, resources::ExecutorResult};
use serde_json::{Value, json};
use tokio::task::LocalSet;

// The name is nowhere on the PATH of a test machine.
const MISSING_NAME: &str = "garcon-pi-missing-7c2f4a";

struct Environment(String);

impl AgentEnvironmentReader for Environment {
    fn get(&self, name: &str) -> ExecutorResult<Option<String>> {
        Ok(match name {
            "GARCON_PI_BINARY" => Some(self.0.clone()),
            "NODE_ENV" => Some("test".to_owned()),
            _ => None,
        })
    }
}

async fn port(binary: &str, directory: &Path) -> Value {
    let config = Rc::new(create_pi_config(Rc::new(Environment(binary.to_owned()))));
    let models = Rc::new(PiModelCatalogService::new(config.clone()));
    let status = get_pi_auth_status(&models, None).await.unwrap();
    let failure = run_single_query(
        " fixture prompt \n",
        &json!({ "projectPath": directory, "thinkingMode": "high", "model": "synthetic/success" }),
        None,
        &config,
    )
    .await
    .unwrap_err()
    .to_string();
    json!({
        "status": {
            "authenticated": status.authenticated,
            "canReauth": status.can_reauth,
            "label": status.label,
        },
        "failure": failure,
    })
}

#[tokio::test]
async fn a_cli_that_cannot_be_started_is_reported_as_the_original_reports_it() {
    LocalSet::new()
        .run_until(async {
            let directory = tempfile::tempdir().unwrap();
            let missing_path = directory.path().join("missing-pi");
            for (binary, expected) in [
                (
                    MISSING_NAME,
                    format!("Executable not found in $PATH: \"{MISSING_NAME}\""),
                ),
                (
                    missing_path.to_str().unwrap(),
                    format!(
                        "ENOENT: no such file or directory, posix_spawn '{}'",
                        missing_path.display()
                    ),
                ),
            ] {
                assert_eq!(
                    port(binary, directory.path()).await,
                    json!({
                        "status": { "authenticated": false, "canReauth": false, "label": expected },
                        "failure": expected,
                    }),
                    "{binary}"
                );
            }
        })
        .await;
}
