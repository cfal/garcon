use std::{path::Path, process::ExitCode};

use garcon_cli::{
    discovery::{RuntimeDiscoveryOptions, discover_runtime},
    garcon_client::{GarconClient, GarconClientError},
};
use garcon_contract::{
    chat_tags_contracts::SetChatTagsRequest, cli_runtime_paths::RuntimeSelection,
    executors::UpdateExecutorRequest,
};
use tokio::process::Command;
use tokio_util::sync::CancellationToken;

mod http_policy_ipc;

#[tokio::main(flavor = "current_thread")]
async fn main() -> ExitCode {
    let args = std::env::args().skip(1).collect::<Vec<_>>();
    // The probe mode is named explicitly so that test-runner flags are never read as its arguments.
    if let [mode, config, role] = args.as_slice()
        && matches!(mode.as_str(), "ipc-fixture" | "ipc-busy-fixture")
    {
        http_policy_ipc::serve(Path::new(config), role, mode == "ipc-busy-fixture")
            .await
            .unwrap();
        return ExitCode::SUCCESS;
    }
    if let [mode, config, id] = args.as_slice()
        && mode == "probe-reserved-executor-id"
    {
        return match probe_reserved_executor_id(config, id).await {
            Ok(()) => ExitCode::SUCCESS,
            Err(error) => {
                let error = error.diagnostic();
                eprintln!("{}: {error}", error.phase);
                ExitCode::from(error.exit_code as u8)
            }
        };
    }
    if let [mode, config] = args.as_slice()
        && mode == "probe-receipt-errors"
    {
        probe_receipt_errors(config).await;
        return ExitCode::SUCCESS;
    }
    if let [mode, config] = args.as_slice()
        && mode == "probe-mutations"
    {
        probe_mutations(config).await;
        return ExitCode::SUCCESS;
    }
    let crate_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let harness = std::env::current_exe().unwrap();
    if cfg!(unix) {
        let output = Command::new("bun")
            .arg(crate_dir.join("tests/oracles/ipc-policy-transport-smoke.ts"))
            .arg(&harness)
            .output()
            .await
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
    let output = Command::new("bun")
        .current_dir(crate_dir.join("../../.."))
        .arg(crate_dir.join("tests/oracles/http-policy.ts"))
        .arg(env!("CARGO_BIN_EXE_garcon-cli"))
        .arg(harness)
        .output()
        .await
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    ExitCode::SUCCESS
}

async fn discover(config_dir: &str) -> Result<GarconClient, GarconClientError> {
    let runtime = discover_runtime(RuntimeDiscoveryOptions {
        config_dir,
        runtime: RuntimeSelection::Controller,
        signal: None,
    })
    .await?;
    Ok(GarconClient::new(runtime.connection))
}

async fn probe_mutations(config_dir: &str) {
    let client = discover(config_dir).await.unwrap();
    let request = SetChatTagsRequest {
        chat_id: "1785337200123456".into(),
        tags: vec![],
    };
    let error = client.set_chat_tags(&request, None).await.unwrap_err();
    assert!(matches!(error, GarconClientError::Transport(_)));
    assert!(error.to_string().contains("no confirmed response"));
    let signal = CancellationToken::new();
    signal.cancel();
    let error = client
        .rebuild_transcript_search(Some(&signal))
        .await
        .unwrap_err();
    assert_eq!(error.diagnostic().exit_code as u8, 130);
    let error = client.rebuild_transcript_search(None).await.unwrap_err();
    assert!(error.to_string().contains("mutation outcome is unknown"));
}

async fn probe_receipt_errors(config_dir: &str) {
    let client = discover(config_dir).await.unwrap();
    for (turn, expected_delay) in [("retry-seconds", 3_000), ("retry-cap", 5_000)] {
        let error = client
            .get_turn_receipt("1785337200123456", turn, None)
            .await
            .unwrap_err();
        let GarconClientError::Http(error) = error else {
            panic!("expected HTTP receipt error: {error}");
        };
        assert_eq!(error.status, 503);
        assert_eq!(error.retry_after_ms, Some(expected_delay));
    }
    let error = client
        .get_turn_receipt("1785337200123456", "interrupted-body", None)
        .await
        .unwrap_err();
    assert!(
        matches!(error, GarconClientError::Transport(_)),
        "expected receipt body transport error: {error}"
    );
}

async fn probe_reserved_executor_id(config_dir: &str, id: &str) -> Result<(), GarconClientError> {
    let client = discover(config_dir).await?;
    client
        .update_executor(
            id,
            &UpdateExecutorRequest {
                allow_executor_management: None,
                label: Some("Synthetic".into()),
                enabled: None,
                allow_controller_cli: None,
                connection: None,
            },
            None,
        )
        .await?;
    client.delete_executor(id, None).await?;
    client.get_executor_connection(id, None).await?;
    Ok(())
}
