use std::{path::Path, process::ExitCode, time::Duration};

use garcon_cli::{
    client::{
        GarconClient, GarconClientError,
        discovery::{RuntimeDiscoveryOptions, discover_runtime},
    },
    commands::consultation::{
        ConsultationDependencies, ConsultationInvocation, ResumeInvocation, settle_consultation,
    },
    errors::{CliErrorPhase, CliExitCode},
};
use garcon_contract::{
    chat_id::ChatId, chat_tags_contracts::SetChatTagsRequest, cli_runtime_paths::RuntimeSelection,
    executors::UpdateExecutorRequest,
};
use garcon_ipc::{Endpoint, RuntimeKind};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    process::Command,
    time::timeout,
};
use tokio_util::sync::CancellationToken;

#[path = "support/http_policy_ipc.rs"]
mod http_policy_ipc;

#[tokio::main(flavor = "current_thread")]
async fn main() -> ExitCode {
    let args = std::env::args().skip(1).collect::<Vec<_>>();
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
    rejects_unsolicited_upgrade().await;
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
        .current_dir(crate_dir.join("../.."))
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

async fn rejects_unsolicited_upgrade() {
    #[cfg(unix)]
    let root = tempfile::Builder::new().tempdir_in("/tmp").unwrap();
    #[cfg(not(unix))]
    let root = tempfile::tempdir().unwrap();
    let endpoint = Endpoint::resolve(root.path(), RuntimeKind::Controller)
        .await
        .unwrap();
    let mut listener = endpoint.listen().await.unwrap();
    let context = serde_json::json!({
        "serverInstanceId": "synthetic-controller",
        "defaultExecutorId": "local",
        "workspaceName": null,
        "role": "controller",
        "endpointGeneration": listener.generation().to_string(),
    });
    let context_reply = format!(
        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{context}",
        context.to_string().len()
    );
    let upgrade =
        "HTTP/1.1 101 Switching Protocols\r\nConnection: upgrade\r\nUpgrade: example\r\n\r\n";
    let peer = async {
        for (request, reply) in [
            ("GET /api/v1/cli/context ", context_reply.as_str()),
            ("GET /api/v1/chats/turn-receipt?", upgrade),
            ("POST /api/v1/chats/search/rebuild ", upgrade),
        ] {
            let mut stream = BufReader::new(listener.accept().await.unwrap());
            let mut line = String::new();
            stream.read_line(&mut line).await.unwrap();
            assert!(line.starts_with(request), "{line}");
            loop {
                line.clear();
                assert_ne!(stream.read_line(&mut line).await.unwrap(), 0);
                if line == "\r\n" {
                    break;
                }
                assert!(!line.to_ascii_lowercase().starts_with("upgrade:"));
            }
            stream.get_mut().write_all(reply.as_bytes()).await.unwrap();
        }
    };
    let probe = async {
        let client = discover(root.path().to_str().unwrap()).await.unwrap();
        let read = client
            .get_turn_receipt("1785337200123456", "upgrade", None)
            .await
            .unwrap_err();
        assert!(matches!(read, GarconClientError::Transport(_)), "{read}");
        assert!(read.to_string().contains("no confirmed response"));
        assert!(!read.to_string().contains("outcome is unknown"));
        let mutation = client.rebuild_transcript_search(None).await.unwrap_err();
        assert!(mutation.to_string().contains("mutation outcome is unknown"));
        assert!(matches!(
            mutation
                .diagnostic()
                .cause
                .as_deref()
                .and_then(|cause| cause.downcast_ref::<GarconClientError>()),
            Some(GarconClientError::Transport(_))
        ));
    };
    timeout(Duration::from_secs(10), async {
        tokio::join!(peer, probe);
    })
    .await
    .unwrap();
    listener.close().await.unwrap();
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
    let invocation = ResumeInvocation {
        chat_id: ChatId::parse_str("1785337200123456").unwrap(),
        agent_id: None,
        model_selection: None,
        modes: Default::default(),
        options: Default::default(),
    };
    let mut accepted = None;
    let result = settle_consultation(
        ConsultationInvocation::Resume(&invocation),
        "Synthetic prompt",
        &client,
        None,
        &ConsultationDependencies::default(),
        |turn| {
            accepted = Some((turn.chat_id.clone(), turn.turn_id.clone()));
            Ok(())
        },
    )
    .await;
    assert_eq!(accepted, Some((invocation.chat_id, "turn-1".into())));
    let Err(GarconClientError::Http(denied)) = result else {
        panic!("expected receipt denial after acceptance");
    };
    assert_eq!(denied.status, 403);
    assert_eq!(denied.error_code.as_deref(), Some("CLI_ACCESS_DENIED"));
    assert_eq!(denied.diagnostic.phase, CliErrorPhase::Authentication);
    assert_eq!(denied.diagnostic.exit_code, CliExitCode::ConnectionFailure);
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
