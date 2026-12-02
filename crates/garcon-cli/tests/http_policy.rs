use std::{path::Path, process::ExitCode};

use garcon_cli::{
    discovery::{RuntimeConnection, RuntimeDiscoveryOptions, discover_runtime},
    garcon_client::{GarconClient, GarconClientError},
};
use garcon_contract::{
    chat_tags_contracts::SetChatTagsRequest, cli_runtime_paths::RuntimeSelection,
    executors::UpdateExecutorRequest,
};
use tokio::process::Command;
use tokio_util::sync::CancellationToken;

#[tokio::main(flavor = "current_thread")]
async fn main() -> ExitCode {
    let args = std::env::args().skip(1).collect::<Vec<_>>();
    // The probe mode is named explicitly so that test-runner flags are never read as its arguments.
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
    if let [mode, config, broken_url] = args.as_slice()
        && mode == "probe-receipt-errors"
    {
        probe_receipt_errors(config, broken_url).await;
        return ExitCode::SUCCESS;
    }
    if let [mode, url] = args.as_slice()
        && mode == "probe-mutations"
    {
        probe_mutations(url).await;
        return ExitCode::SUCCESS;
    }
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap();
    let output = Command::new("bun")
        .current_dir(root)
        .arg("crates/garcon-cli/tests/oracles/http-policy.ts")
        .arg(env!("CARGO_BIN_EXE_garcon-cli"))
        .arg(std::env::current_exe().unwrap())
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

async fn probe_mutations(url: &str) {
    let client = GarconClient::new(RuntimeConnection {
        base_url: url.into(),
        instance_id: "synthetic-controller".into(),
        endpoint_instance_id: "synthetic-controller".into(),
        default_executor_id: "local".into(),
        workspace_name: None,
        local_capability: "synthetic".into(),
        workspace_dir: None,
    });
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

async fn probe_receipt_errors(config_dir: &str, broken_url: &str) {
    let runtime = discover_runtime(
        RuntimeDiscoveryOptions {
            config_dir,
            runtime: RuntimeSelection::Controller,
            server_url: None,
            signal: None,
        },
        |message| eprintln!("{message}"),
    )
    .await
    .unwrap();
    let broken_connection = RuntimeConnection {
        base_url: broken_url.into(),
        instance_id: runtime.connection.instance_id.clone(),
        endpoint_instance_id: runtime.connection.endpoint_instance_id.clone(),
        default_executor_id: runtime.connection.default_executor_id.clone(),
        workspace_name: None,
        local_capability: runtime.connection.local_capability.clone(),
        workspace_dir: None,
    };
    let client = GarconClient::new(runtime.connection);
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
    let error = GarconClient::new(broken_connection)
        .get_turn_receipt("1785337200123456", "interrupted-body", None)
        .await
        .unwrap_err();
    assert!(
        matches!(error, GarconClientError::Transport(_)),
        "expected receipt body transport error: {error}"
    );
}

async fn probe_reserved_executor_id(config_dir: &str, id: &str) -> Result<(), GarconClientError> {
    let runtime = discover_runtime(
        RuntimeDiscoveryOptions {
            config_dir,
            runtime: RuntimeSelection::Controller,
            server_url: None,
            signal: None,
        },
        |message| eprintln!("{message}"),
    )
    .await?;
    let client = GarconClient::new(runtime.connection);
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
