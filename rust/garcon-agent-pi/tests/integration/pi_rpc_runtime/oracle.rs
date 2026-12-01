//! Compares a failed handshake and a failed spawn with what the original
//! reports for the same Pi CLI.

use std::{cell::Cell, rc::Rc};

use garcon_agent_pi::{lazy_runtime::PiRuntime, runtime_types::PiStartRequest};
use serde_json::json;
use tokio::{process::Command, task::LocalSet};

use super::harness::{ExecutionOptions, Harness, SESSION_ID, runtime_with_binary, settle_io};

#[tokio::test]
async fn a_missing_handshake_model_does_not_match_the_literal_model_unknown() {
    LocalSet::new()
        .run_until(async {
            let harness = Harness::new(None).await;
            let runtime = harness.runtime();
            let activated = Rc::new(Cell::new(false));
            let callback_activation = Rc::clone(&activated);
            let (mut request, _unused) = harness.start(ExecutionOptions {
                command: Some("not started"),
                spawn: Some(json!({ "omitModel": true })),
                ..Default::default()
            });
            request.execution.model = "unknown".to_owned();
            let started = runtime
                .start_session(PiStartRequest {
                    on_session_activated: Some(Rc::new(move |_| {
                        callback_activation.set(true);
                        Ok(())
                    })),
                    ..request
                })
                .await;
            let running = runtime.is_running(SESSION_ID);
            runtime.shutdown().await.unwrap();

            let error = started.err().expect("missing handshake model must fail");
            assert_eq!(
                error.to_string(),
                "Pi resolved model unknown instead of unknown"
            );
            assert!(!activated.get());
            assert!(!running);
        })
        .await;
}

#[tokio::test]
async fn a_cli_that_cannot_be_started_fails_the_start_before_a_session_exists() {
    LocalSet::new()
        .run_until(async {
            let harness = Harness::new(None).await;
            let missing = "garcon-pi-missing-7c2f4a";
            let original = Command::new("bun")
                .arg(concat!(
                    env!("CARGO_MANIFEST_DIR"),
                    "/tests/oracles/missing-binary.ts"
                ))
                .arg(missing)
                .arg(harness.root())
                .output()
                .await
                .unwrap();
            assert!(
                original.status.success(),
                "{}",
                String::from_utf8_lossy(&original.stderr)
            );
            let original: serde_json::Value =
                garcon_js::json::from_slice(&original.stdout).unwrap();
            let runtime = runtime_with_binary(missing, harness.logger().clone());

            let (request, published) = harness.start(ExecutionOptions {
                command: Some("not started"),
                ..Default::default()
            });
            let started = runtime.start_session(request).await;
            runtime.shutdown().await.unwrap();

            let error = started.err().expect("a missing CLI must fail the start");
            assert_eq!(error.to_string(), original["failure"].as_str().unwrap());
            assert_eq!(
                error.to_string(),
                format!("Executable not found in $PATH: \"{missing}\"")
            );
            // A dropped sender ends the channel without a run outcome.
            settle_io().await;
            assert_eq!(json!(published.events()), json!([]));
        })
        .await;
}
