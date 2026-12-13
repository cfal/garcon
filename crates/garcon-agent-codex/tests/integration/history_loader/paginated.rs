use std::{io::ErrorKind, path::Path, rc::Rc, time::Duration};

use futures::{FutureExt, TryStreamExt};
use garcon_agent_codex::CodexAgentIntegration;
use garcon_agent_codex::app_server::{
    cli::{CodexCommandSource, ResolvedCodexCli},
    client::{CodexAppServerClient, CodexAppServerClientOptions},
    paginated_history_source::PaginatedCodexHistorySource,
    runtime::managed::{CodexAppServerRuntime, CodexAppServerRuntimeOptions},
};
use garcon_agents_common::{
    lifecycle::process_exit_fence::UnconfirmedProcessExit,
    native_session::path_native_session::{PathNativeSessionCodec, PathNativeSessionValue},
};
use garcon_base::panic_containment::test_fault;
use garcon_cases::fixtures::write_executable;
use garcon_contract::{
    agent_integration::AgentSettingsEnvelope,
    chat_modes::{PermissionMode, ThinkingMode},
};
use garcon_interface::{
    errors::AgentIntegrationError,
    host::AgentEnvironmentReader,
    integration::{AgentIntegration, AgentIntegrationClass},
    native_fork::{AgentNativeForkOutcome, AgentNativeForkRequest},
    native_history::{AgentHistoryImportRequest, AgentHistoryStream},
    native_message_source::get_native_message_revision_source,
    resources::ExecutorResult,
    transcript::AgentChatReference,
};
use garcon_test_doubles::conformance_host;
use serde_json::{Value, json};
use tokio::{
    fs,
    io::{AsyncReadExt, AsyncWriteExt},
    net::{UnixListener, UnixStream},
    process::Command,
    task::LocalSet,
    time::timeout,
};
use tokio_util::sync::CancellationToken;

const ORACLES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/oracles");
const REAP_SITE: &str = "codex.app_server.reap";
const SHUTDOWN_SITE: &str = "codex.app_server.shutdown";
const CHILD_ROOT: &str = "GARCON_TEST_PAGINATED_CODEX_ROOT";
const LIMIT: Duration = Duration::from_secs(10);

#[tokio::test]
async fn pagination_and_rollout_evidence_match_bun_for_order_and_failures() {
    LocalSet::new().run_until(async {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        let binary = root.join("fake-codex");
        let fixture = format!("{ORACLES}/paginated-history-fixture.ts").replace('\'', "'\\''");
        write_executable(&binary, format!("#!/bin/sh\nexec bun '{fixture}' \"$@\"\n"), 0o755).unwrap();
        let rollout = root.join("rollout.jsonl");
        let evidence = [
            json!({"type":"AgentMessage","id":"first"}),
            json!({"type":"UserMessage","id":"requested","client_id":"synthetic-request","content":[{"type":"text","text":"Steered request."}]}),
            json!({"type":"AgentMessage","id":"last"}),
        ].into_iter().map(|item| format!("{}\n", json!({
            "type":"event_msg", "timestamp":"2026-01-02T03:04:05.000Z",
            "payload":{"type":"item_completed","turn_id":"turn","item":item}
        }))).collect::<String>();
        fs::write(&rollout, evidence).await.unwrap();
        for mode in ["valid", "ambiguous", "repeated-cursor", "orphan", "missing-lineage", "cyclic-lineage"] {
            let actual_trace = root.join(format!("{mode}.rust.jsonl"));
            let create_client = {
                let binary = binary.to_str().unwrap().to_owned();
                let trace = actual_trace.to_str().unwrap().to_owned();
                Rc::new(move || {
                    let binary = binary.clone();
                    let mut options = CodexAppServerClientOptions::new(Rc::new(move |_| {
                        let command = binary.clone();
                        async move { Ok(ResolvedCodexCli { command, source: CodexCommandSource::Path }) }.boxed_local()
                    }));
                    options.env.insert("SYNTHETIC_CODEX_TRACE".into(), trace.clone());
                    options.env.insert("SYNTHETIC_CODEX_MODE".into(), mode.into());
                    Ok(CodexAppServerClient::new(options))
                })
            };
            let runtime = CodexAppServerRuntime::new(CodexAppServerRuntimeOptions::new(
                Rc::new(move |_, _, proxy| {
                    assert_eq!(proxy, garcon_contract::provider_proxy::ProviderProxyPolicy::Inherit);
                    create_client()
                }),
                Rc::new(|| "synthetic-occurrence".into()),
            ));
            let source = PaginatedCodexHistorySource {
                native_path: rollout.to_str().unwrap().into(), thread_id: "thread".into(),
                created_at: "2026-01-01T00:00:00.000Z".into(),
            };
            let loaded = source.load(&runtime, &CancellationToken::new()).await;
            let actual = match loaded {
                Ok(messages) => {
                    let messages = messages.iter().map(|message| json!({
                        "message":message.value, "source":get_native_message_revision_source(message),
                    })).collect::<Vec<_>>();
                    assert_eq!(mode, "valid");
                    assert_eq!(messages[1]["message"]["metadata"]["upstreamRequestId"], "synthetic-request");
                    json!({"messages":messages})
                }
                Err(error) => {
                    assert_ne!(mode, "valid", "{error}");
                    let error = error.downcast_ref::<AgentIntegrationError>().unwrap();
                    json!({"error":error.to_string(),"code":error.code.as_str(),"retryable":error.retryable,"details":error.details})
                }
            };
            let expected = if mode == "valid" {
                include_str!("../../fixtures/paginated-history.json").trim_end()
            } else {
                r#"{"error":"Codex paginated history is unavailable","code":"TRANSCRIPT_UNAVAILABLE","retryable":true,"details":{"operation":"load-paginated-history","provider":"codex","reason":"provider-error"}}"#
            };
            assert_eq!(serde_json::to_string(&actual).unwrap(), expected, "{mode}");
            let trace = fs::read_to_string(actual_trace).await.unwrap();
            let paged: Vec<_> = trace.lines().filter(|line| {
                let row: Value = garcon_js::json::parse(line).unwrap();
                matches!(row["method"].as_str(), Some("thread/items/list" | "thread/turns/list"))
            }).collect();
            let expected_trace = if mode == "repeated-cursor" {
                include_str!("../../fixtures/paginated-history-repeated-cursor.jsonl")
            } else {
                include_str!("../../fixtures/paginated-history-requests.jsonl")
            };
            assert_eq!(paged, expected_trace.lines().collect::<Vec<_>>(), "{mode}");
        }
    }).await;
}

struct IsolatedEnvironment(String);

impl AgentEnvironmentReader for IsolatedEnvironment {
    fn get(&self, name: &str) -> ExecutorResult<Option<String>> {
        Ok((name == "CODEX_HOME").then(|| self.0.clone()))
    }
}

async fn with_import_fixture(
    test_name: &str,
    check: impl AsyncFnOnce(&Path, AgentIntegration, AgentHistoryImportRequest, UnixListener),
) {
    let Some(root) = std::env::var_os(CHILD_ROOT) else {
        let root = tempfile::tempdir().unwrap();
        let binary = root.path().join("fake-codex");
        let fixture = format!("{ORACLES}/paginated-history-fixture.ts").replace('\'', "'\\''");
        write_executable(
            &binary,
            format!(
                "#!/bin/sh\nif [ \"$1 $2\" = 'login status' ]; then\n  printf '%s\\n' 'Not logged in'\n  exit 1\nfi\nexec bun '{fixture}' \"$@\"\n"
            ),
            0o755,
        )
        .unwrap();
        let output = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", test_name, "--test-threads=1"])
            .env(CHILD_ROOT, root.path())
            .env("GARCON_CODEX_CLI", &binary)
            .env("SYNTHETIC_CODEX_TRACE", root.path().join("trace.jsonl"))
            .env("SYNTHETIC_CODEX_MODE", "hold-page")
            .env(
                "SYNTHETIC_CODEX_READER_SOCKET",
                root.path().join("reader.sock"),
            )
            .output()
            .await
            .unwrap();
        assert!(
            output.status.success() && String::from_utf8_lossy(&output.stdout).contains("1 passed"),
            "{}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr),
        );
        return;
    };

    LocalSet::new()
        .run_until(timeout(LIMIT, async {
            let root = Path::new(&root);
            let rollout = root.join("rollout.jsonl");
            fs::write(&rollout, concat!(
                r#"{"type":"session_meta","timestamp":"2026-01-01T00:00:00Z","payload":{"id":"thread","history_mode":"paginated"}}"#,
                "\n"
            ))
            .await
            .unwrap();
            let mut host = conformance_host("codex", root).unwrap();
            host.environment = Rc::new(IsolatedEnvironment(root.to_str().unwrap().into()));
            let integration = CodexAgentIntegration.create(host);
            integration.lifecycle.start().await.unwrap();
            let request = AgentHistoryImportRequest {
                chat: AgentChatReference {
                    chat_id: "chat".into(),
                    agent_id: "codex".into(),
                    agent_session_id: Some("thread".into()),
                    project_path: root.to_str().unwrap().into(),
                    model: "synthetic-model".into(),
                    native_session: PathNativeSessionCodec::new("codex").encode(
                        PathNativeSessionValue {
                            path: rollout.to_str().map(str::to_owned),
                            agent_session_id: Some("thread".into()),
                            model_endpoint_id: None,
                        },
                    ),
                    carry_over_revision: "synthetic".into(),
                    native_seed_receipt: None,
                    settings: AgentSettingsEnvelope {
                        owner_id: "codex".into(),
                        schema_version: 1,
                        values: json!({}).into(),
                    },
                },
                signal: CancellationToken::new(),
            };
            let listener = UnixListener::bind(root.join("reader.sock")).unwrap();
            check(&root.join("fake-codex"), integration, request, listener).await;
        }))
        .await
        .unwrap();
}

async fn wait_for_live_page(
    stream: &mut AgentHistoryStream<'_>,
    listener: &UnixListener,
) -> UnixStream {
    let mut peer = tokio::select! {
        result = stream.try_next() => panic!("import ended before the page was held: {result:?}"),
        peer = listener.accept() => peer.unwrap().0,
    };
    assert_eq!(peer.read_u8().await.unwrap(), b'P');
    assert_eq!(
        peer.try_read(&mut [0]).unwrap_err().kind(),
        ErrorKind::WouldBlock
    );
    peer
}

#[tokio::test]
async fn cancelled_paginated_import_preserves_reap_loss_and_stop_reports_the_reader() {
    with_import_fixture(
        "history_loader::paginated::cancelled_paginated_import_preserves_reap_loss_and_stop_reports_the_reader",
        async |binary, integration, request, listener| {
            let mut reap = test_fault::hold(REAP_SITE, binary);
            let signal = request.signal.clone();
            let mut stream = integration.native_history_import.as_ref().unwrap().load(request, None);
            let mut peer = wait_for_live_page(&mut stream, &listener).await;
            reap.entered().await;
            signal.cancel();
            let mut reading = std::pin::pin!(stream.try_next());
            assert!(futures::poll!(&mut reading).is_pending());
            assert_eq!(peer.read_u8().await.unwrap(), b'E', "cancellation must close stdin");
            assert_eq!(peer.try_read(&mut [0]).unwrap_err().kind(), ErrorKind::WouldBlock);
            reap.release_failing();
            let error = reading.await.unwrap_err();
            assert_eq!(error.to_string(), "Codex app-server exit observation was lost");
            assert_eq!(peer.read(&mut [0]).await.unwrap(), 0);

            let _no_new_shutdown = test_fault::arm_once(SHUTDOWN_SITE);
            let error = integration.lifecycle.stop().await.unwrap_err();
            let error = error.downcast_ref::<UnconfirmedProcessExit>().unwrap();
            let [key] = error.keys() else {
                panic!("expected only the unconfirmed reader: {error}");
            };
            assert!(key.strip_prefix("paginated history reader ")
                .is_some_and(|id| id.parse::<usize>().is_ok()));
            assert!(std::panic::catch_unwind(|| test_fault::maybe_panic(SHUTDOWN_SITE)).is_err(),
                "stop started a second reader termination");
        },
    )
    .await;
}

#[tokio::test]
async fn dropping_a_paginated_import_closes_stdin_and_stop_joins_its_reap() {
    with_import_fixture(
        "history_loader::paginated::dropping_a_paginated_import_closes_stdin_and_stop_joins_its_reap",
        async |binary, integration, request, listener| {
            let mut reap = test_fault::hold(REAP_SITE, binary);
            let importer = integration.native_history_import.as_ref().unwrap();
            let mut stream = importer.load(request.clone(), None);
            let mut peer = wait_for_live_page(&mut stream, &listener).await;
            reap.entered().await;
            drop(stream);
            assert_eq!(peer.read_u8().await.unwrap(), b'E', "drop must close stdin before stop");
            peer.write_u8(b'X').await.unwrap();
            assert_eq!(peer.read(&mut [0]).await.unwrap(), 0);

            let mut stopping = std::pin::pin!(integration.lifecycle.stop());
            assert!(futures::poll!(&mut stopping).is_pending(), "stop must join the held reap");
            let error = importer.load(request, None).try_next().await.unwrap_err();
            assert_eq!(error.to_string(), "Codex app-server runtime is shut down");
            reap.release();
            stopping.await.unwrap();
        },
    )
    .await;
}

#[tokio::test]
async fn a_lost_paginated_reader_does_not_fence_a_same_thread_fork() {
    with_import_fixture(
        "history_loader::paginated::a_lost_paginated_reader_does_not_fence_a_same_thread_fork",
        async |binary, integration, request, listener| {
            let mut reap = test_fault::hold(REAP_SITE, binary);
            let source = request.chat.clone();
            let mut stream = integration
                .native_history_import
                .as_ref()
                .unwrap()
                .load(request, None);
            let mut peer = wait_for_live_page(&mut stream, &listener).await;
            reap.entered().await;
            reap.release_failing();
            assert_eq!(
                stream.try_next().await.unwrap_err().to_string(),
                "Codex app-server exit observation was lost"
            );
            assert_eq!(peer.read(&mut [0]).await.unwrap(), 0);

            let forked = integration
                .forking
                .as_ref()
                .unwrap()
                .fork(
                    AgentNativeForkRequest {
                        chat_id: "forked-chat".into(),
                        project_path: source.project_path.clone(),
                        model: source.model.clone(),
                        permission_mode: PermissionMode::Default,
                        thinking_mode: ThinkingMode::None,
                        settings: source.settings.clone(),
                        endpoint: None,
                        signal: CancellationToken::new(),
                        source,
                        provider_meta: None,
                    },
                    None,
                )
                .await
                .expect("lost read-only process must not fence a same-thread fork");
            let AgentNativeForkOutcome::Materialized { session } = forked else {
                panic!("same-thread fork did not materialize");
            };
            assert_eq!(session.agent_session_id, "forked-thread");
            let trace = fs::read_to_string(binary.with_file_name("trace.jsonl"))
                .await
                .unwrap();
            let fork_targets = trace
                .lines()
                .filter_map(|line| {
                    let frame: Value = garcon_js::json::from_str(line).unwrap();
                    (frame["method"] == "thread/fork")
                        .then(|| frame["params"]["threadId"].as_str().unwrap().to_owned())
                })
                .collect::<Vec<_>>();
            assert_eq!(fork_targets, ["thread"]);

            let error = integration.lifecycle.stop().await.unwrap_err();
            let error = error.downcast_ref::<UnconfirmedProcessExit>().unwrap();
            let [key] = error.keys() else {
                panic!("expected only the unconfirmed reader: {error}");
            };
            assert!(key.starts_with("paginated history reader "));
        },
    )
    .await;
}
