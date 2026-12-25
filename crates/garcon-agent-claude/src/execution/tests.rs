use garcon_agents_common::execution::runtime_events::ProviderRunOutcome;
use garcon_contract::{
    agent_execution::AgentEndpointSelection,
    agent_integration::AgentSettingsEnvelope,
    api_providers::ApiProtocol,
    chat_modes::{PermissionMode, ThinkingMode},
    transcript_seed::{
        CarriedContext, NativeSeedPlacement, NativeSeedReceiptInput, create_native_seed_receipt,
    },
};
use garcon_interface::{execution::AgentExecutionAdmission, transcript::AgentChatReference};
use garcon_test_doubles::{TestEnvironment, conformance_host};
use tokio::{sync::mpsc, task::LocalSet};
use tokio_util::sync::CancellationToken;

use super::*;
use crate::config::create_claude_config;

struct Admission(CancellationToken);

#[async_trait(?Send)]
impl AgentExecutionAdmission for Admission {
    fn signal(&self) -> &CancellationToken {
        &self.0
    }

    async fn mark_started(&self) -> ExecutorResult<()> {
        panic!("provider must not run a prompt")
    }
}

fn fixture(root: &std::path::Path) -> (ClaudeExecution, AgentRuntimeStartRequest) {
    let mut host = conformance_host("claude", root).unwrap();
    let config_home = root.join("config").to_string_lossy().into_owned();
    host.environment = Rc::new(TestEnvironment::new([("CLAUDE_CONFIG_DIR", config_home)]));
    let config = create_claude_config(host.environment.clone());
    let logger = host.logger.clone();
    let runtime = ClaudeCli::with_executable_reader(
        Rc::new(|| Err("synthetic executable read failure".into())),
        logger.clone(),
    );
    let provider = ClaudeExecution {
        host: Rc::new(host),
        runtime,
        native_sessions: Rc::new(PathNativeSessionCodec::new("claude")),
        logger,
        config,
        new_session_id: Rc::new(|| "synthetic-native-id".into()),
    };
    let request = AgentRuntimeStartRequest {
        context: AgentRuntimeExecutionContext {
            chat_id: "synthetic-chat".into(),
            project_path: root.to_string_lossy().into_owned(),
            model: "sonnet".into(),
            permission_mode: PermissionMode::Default,
            thinking_mode: ThinkingMode::None,
            settings: AgentSettingsEnvelope {
                owner_id: "claude".into(),
                schema_version: 1,
                values: json!({"claudeThinkingMode":"auto"}).into(),
            },
            endpoint: None,
            run_id: "synthetic-run".into(),
            submission: None,
            admission: Rc::new(Admission(CancellationToken::new())),
        },
        prompt: "synthetic prompt".into(),
        attachments: Vec::new(),
        carried_context: Some(CarriedContext {
            prefix: "synthetic carried context\n".into(),
            summary_truncated: None,
        }),
        native_fork: None,
    };
    (provider, request)
}

#[tokio::test]
async fn publishes_the_native_binding_and_receipt_before_a_late_start_failure() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let (provider, request) = fixture(root.path());
            let expected_receipt = receipt_for_carried_context(
                request.carried_context.as_ref(),
                "synthetic-native-id",
                None,
            )
            .unwrap();
            let (publish, mut events) = mpsc::unbounded_channel();
            let established = provider
                .start(request, Rc::new(move |event| publish.send(event).unwrap()))
                .await
                .unwrap();
            let AgentRuntimeEvent::Session { session } = events.recv().await.unwrap() else {
                panic!("expected binding before failure");
            };
            assert_eq!(session, established);
            assert_eq!(established.native_seed_receipt, expected_receipt);
            let native = provider
                .native_sessions
                .decode(session.native_session.as_ref())
                .unwrap();
            assert_eq!(
                native.agent_session_id.as_deref(),
                Some("synthetic-native-id")
            );
            assert!(
                std::path::Path::new(native.path.as_deref().unwrap())
                    .starts_with(root.path().join("config").join("projects"))
            );
            let AgentRuntimeEvent::RunEnded {
                run_id,
                outcome: ProviderRunOutcome::Failed { error: Some(error) },
                ..
            } = events.recv().await.unwrap()
            else {
                panic!("expected failed run after publication");
            };
            assert_eq!(run_id, "synthetic-run");
            assert_eq!(error.code, "PROVIDER_FAILURE");
            assert_eq!(
                error.message.as_deref(),
                Some("synthetic executable read failure")
            );
            assert!(provider.running_sessions().is_empty());
        })
        .await;
}

#[tokio::test]
async fn native_fork_rejects_carried_context_before_native_binding_or_process_start() {
    let root = tempfile::tempdir().unwrap();
    let (provider, mut request) = fixture(root.path());
    request.native_fork = Some(
        json!({
            "targetChatId": "synthetic-chat",
            "sourceSessionId": "11111111-1111-4111-8111-111111111111",
            "targetSessionId": "22222222-2222-4222-8222-222222222222",
            "checkpointEntryId": "33333333-3333-4333-8333-333333333333",
        })
        .into(),
    );
    let error = provider
        .start(request, Rc::new(|_| panic!("unexpected publication")))
        .await
        .unwrap_err();
    assert_eq!(
        error.downcast_ref::<AgentIntegrationError>().unwrap().code,
        AgentIntegrationErrorCode::INVALID_SETTINGS
    );
    assert!(provider.running_sessions().is_empty());
}

#[test]
fn native_fork_establishment_attaches_the_retargeted_seed_receipt_without_carried_context() {
    let source = "11111111-1111-4111-8111-111111111111";
    let target = "22222222-2222-4222-8222-222222222222";
    let mut expected = create_native_seed_receipt(NativeSeedReceiptInput {
        agent_session_id: source,
        placement: NativeSeedPlacement::UserPrefix,
        prefix: "synthetic carried context",
        format: None,
    })
    .unwrap();
    expected.agent_session_id = target.into();
    let plan = ClaudeNativeForkPlan {
        target_chat_id: "synthetic-chat".into(),
        source_session_id: source.into(),
        target_session_id: target.into(),
        checkpoint_entry_id: "33333333-3333-4333-8333-333333333333".into(),
        model_endpoint_id: None,
        native_seed_receipt: Some(expected.clone()),
    };
    let opaque = garcon_js::json::Opaque::from_value(serde_json::to_value(&plan).unwrap());
    let decoded = decode_native_fork_plan(&opaque, "synthetic-chat", None, false).unwrap();
    assert_eq!(
        start_native_seed_receipt(Some(&decoded), None, target).unwrap(),
        Some(expected)
    );
}

#[tokio::test]
async fn refuses_non_anthropic_endpoints_before_creating_the_native_binding() {
    let root = tempfile::tempdir().unwrap();
    let (provider, mut request) = fixture(root.path());
    request.context.endpoint = Some(AgentEndpointSelection {
        proxy: Default::default(),
        api_provider_id: "synthetic-provider".into(),
        endpoint_id: "synthetic-endpoint".into(),
        provider_label: "Synthetic".into(),
        protocol: ApiProtocol::OpenAiCompatible,
        base_url: "https://synthetic.invalid".into(),
        model: "synthetic-model".into(),
        is_local: false,
        capabilities: None,
        headers: IndexMap::new(),
        credential: None,
    });
    let error = provider
        .start(request, Rc::new(|_| panic!("unexpected publication")))
        .await
        .unwrap_err();
    let error = error.downcast_ref::<AgentIntegrationError>().unwrap();
    assert_eq!(error.code, AgentIntegrationErrorCode::INVALID_ENDPOINT);
    assert_eq!(
        error.message,
        "Claude requires an Anthropic Messages endpoint"
    );
    assert!(!error.retryable);
    assert!(provider.running_sessions().is_empty());
}

#[tokio::test]
async fn rejects_invalid_models_before_native_path_creation_runtime_admission_or_activation() {
    let root = tempfile::tempdir().unwrap();
    let (mut provider, mut request) = fixture(root.path());
    provider.new_session_id =
        Rc::new(|| panic!("invalid selection must not allocate a native session"));
    provider.runtime = ClaudeCli::with_executable_reader(
        Rc::new(|| panic!("invalid selection must not consult the executable")),
        provider.logger.clone(),
    );
    let (_, mut resume) = fixture(root.path());
    request.context.model = "custom[99k]".into();
    resume.context.model = request.context.model.clone();
    let publish: AgentRuntimePublisher = Rc::new(|_| panic!("invalid selection must not publish"));
    let start = provider.start(request, publish.clone()).await.unwrap_err();
    let resume = provider
        .resume(
            AgentRuntimeResumeRequest {
                context: resume.context,
                agent_session_id: "synthetic-native-id".into(),
                native_session: None,
                prompt: resume.prompt,
                attachments: resume.attachments,
            },
            publish,
        )
        .await
        .unwrap_err();
    for failure in [start, resume] {
        assert_eq!(
            failure
                .downcast_ref::<AgentIntegrationError>()
                .unwrap()
                .code,
            AgentIntegrationErrorCode::INVALID_SETTINGS,
        );
    }
    assert!(provider.running_sessions().is_empty());
    assert!(
        tokio::fs::read_dir(root.path())
            .await
            .unwrap()
            .next_entry()
            .await
            .unwrap()
            .is_none()
    );
}

fn path_update_request(
    context: AgentRuntimeExecutionContext,
    target: &std::path::Path,
    agent_session_id: Option<String>,
    native_session: Option<AgentNativeSessionRef>,
) -> AgentProjectPathUpdateRequest {
    AgentProjectPathUpdateRequest {
        chat: AgentChatReference {
            chat_id: context.chat_id,
            agent_id: "claude".into(),
            agent_session_id,
            project_path: context.project_path,
            model: context.model,
            native_session,
            carry_over_revision: "synthetic-carry".into(),
            native_seed_receipt: None,
            settings: context.settings,
        },
        next_project_path: target.to_str().unwrap().into(),
        signal: CancellationToken::new(),
    }
}

#[tokio::test]
async fn returns_a_relocated_native_session_while_preserving_the_endpoint_binding() {
    let root = tempfile::tempdir().unwrap();
    let previous = root.path().join("project-a");
    let next = root.path().join("project-b");
    for path in [&previous, &next] {
        tokio::fs::create_dir(path).await.unwrap();
    }
    let (provider, mut request) = fixture(root.path());
    request.context.project_path = previous.to_str().unwrap().into();
    let config_dir = root.path().join("config");
    let id = "synthetic-native-id";
    let source = create_claude_native_path(
        &request.context.project_path,
        id,
        &ClaudeNativePathOptions {
            home_dir: root.path().to_str().unwrap(),
            config_home_dir: config_dir.to_str(),
            logger: None,
        },
    )
    .await
    .unwrap();
    tokio::fs::create_dir_all(std::path::Path::new(&source).parent().unwrap())
        .await
        .unwrap();
    tokio::fs::write(&source, "synthetic transcript\n")
        .await
        .unwrap();
    let encoded = provider.native_sessions.encode(PathNativeSessionValue {
        path: Some(source.clone()),
        agent_session_id: Some(id.into()),
        model_endpoint_id: Some("synthetic-endpoint".into()),
    });
    let prep = provider
        .prepare_project_path_update(path_update_request(
            request.context,
            &next,
            Some(id.into()),
            encoded,
        ))
        .await
        .unwrap()
        .unwrap();
    let envelope = prep.native_session();
    let native = provider
        .native_sessions
        .decode(envelope.as_option().copied())
        .unwrap();
    assert_eq!(native.agent_session_id.as_deref(), Some(id));
    assert_eq!(
        native.model_endpoint_id.as_deref(),
        Some("synthetic-endpoint")
    );
    let destination = native.path.unwrap();
    assert_ne!(destination, source);
    assert_eq!(
        tokio::fs::read_to_string(&destination).await.unwrap(),
        "synthetic transcript\n"
    );
    prep.rollback().await.unwrap();
    assert!(!tokio::fs::try_exists(&destination).await.unwrap());
    assert_eq!(
        tokio::fs::read_to_string(source).await.unwrap(),
        "synthetic transcript\n"
    );
}

#[tokio::test]
async fn does_not_require_a_native_transcript_for_an_unstarted_chat() {
    let root = tempfile::tempdir().unwrap();
    let (provider, request) = fixture(root.path());
    let result = provider
        .prepare_project_path_update(path_update_request(
            request.context,
            &root.path().join("next"),
            None,
            None,
        ))
        .await
        .unwrap();
    assert!(result.is_none());
    assert!(!root.path().join("config").exists());
}

#[cfg(unix)]
fn version_process(exit: oneshot::Receiver<i32>) -> crate::cli_process_transport::ClaudeSubprocess {
    crate::cli_process_transport::ClaudeSubprocess {
        stdin: None,
        stdout: Some(Box::pin(&b"2.1.238 (Claude Code)\n"[..])),
        stderr: None,
        exited: Box::pin(async move { Ok(exit.await.unwrap()) }),
        pid: None,
        kill: Rc::new(|_| panic!("fixture version probe should settle on its own")),
    }
}

#[cfg(unix)]
async fn assert_failed_start(
    events: &mut mpsc::UnboundedReceiver<AgentRuntimeEvent>,
    expected_run: &str,
    expected_message: &str,
) {
    let event = tokio::time::timeout(std::time::Duration::from_secs(2), events.recv())
        .await
        .unwrap()
        .unwrap();
    let AgentRuntimeEvent::RunEnded {
        run_id,
        outcome: ProviderRunOutcome::Failed { error: Some(error) },
        ..
    } = event
    else {
        panic!("expected exactly one failed run");
    };
    assert_eq!(run_id, expected_run);
    assert_eq!(error.code, "PROVIDER_FAILURE");
    assert_eq!(error.message.as_deref(), Some(expected_message));
    assert!(events.try_recv().is_err());
}

#[cfg(unix)]
#[tokio::test]
async fn start_registers_activates_and_publishes_before_it_returns() {
    use std::cell::Cell;

    use crate::cli_process_transport::override_subprocess_spawn;

    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let (mut provider, mut request) = fixture(root.path());
            request.context.project_path.clear();
            provider.runtime =
                ClaudeCli::new(Rc::new(|| "synthetic-cli".into()), provider.logger.clone());
            let (exit, exited) = oneshot::channel();
            let process = RefCell::new(Some(version_process(exited)));
            let probed = Rc::new(Cell::new(false));
            let _spawn = override_subprocess_spawn(Rc::new({
                let probed = probed.clone();
                move |options| {
                    assert_eq!(options.arguments, ["--version"]);
                    probed.set(true);
                    Ok(process.take().unwrap())
                }
            }));
            let (publish, mut events) = mpsc::unbounded_channel();
            let established = provider
                .start(request, Rc::new(move |event| publish.send(event).unwrap()))
                .await
                .unwrap();
            let running = provider.running_sessions();
            assert_eq!(running.len(), 1, "start has not registered the active turn");
            assert_eq!(running[0].agent_session_id, "synthetic-native-id");
            let AgentRuntimeEvent::Session { session } = events.try_recv().unwrap() else {
                panic!("start must publish its binding before yielding");
            };
            assert!(probed.get(), "compatibility probing has not started");
            assert_eq!(session, established);

            exit.send(5).unwrap();
            assert_failed_start(
                &mut events,
                "synthetic-run",
                "Claude CLI version probe exited with code 5",
            )
            .await;
            assert!(provider.running_sessions().is_empty());
            provider.runtime.shutdown().await.unwrap();
        })
        .await;
}

#[cfg(unix)]
#[tokio::test]
async fn start_after_a_cached_version_check_activates_before_it_launches() {
    use std::cell::Cell;

    use crate::cli_process_transport::override_subprocess_spawn;

    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let (mut provider, request) = fixture(root.path());
            provider.runtime =
                ClaudeCli::new(Rc::new(|| "synthetic-cli".into()), provider.logger.clone());
            let (exit, exited) = oneshot::channel();
            let version = RefCell::new(Some(version_process(exited)));
            let activated = Rc::new(Cell::new(false));
            let launched_after_activation = Rc::new(Cell::new(None));
            let _spawn = override_subprocess_spawn(Rc::new({
                let activated = activated.clone();
                let launched_after_activation = launched_after_activation.clone();
                move |options| {
                    if options.arguments == ["--version"] {
                        return Ok(version.take().unwrap());
                    }
                    launched_after_activation.set(Some(activated.get()));
                    Err(std::io::Error::other("synthetic session launch refusal"))
                }
            }));
            exit.send(0).unwrap();
            provider
                .runtime
                .version_probe
                .assert_compatible(std::ffi::OsStr::new("synthetic-cli"))
                .await
                .unwrap();

            let started = provider
                .runtime
                .start_claude_cli_session(ClaudeStartRequest {
                    agent_session_id: "synthetic-native-id".into(),
                    on_session_activated: Some(Rc::new({
                        let activated = activated.clone();
                        move || activated.set(true)
                    })),
                    native_fork: None,
                    execution: execution_fields(
                        Rc::new(garcon_interface::host::InheritProxy),
                        request.context,
                        request.prompt,
                        request.attachments,
                        None,
                        None,
                        Rc::new(|_| {}),
                    ),
                })
                .await;
            assert_eq!(
                started.unwrap_err().to_string(),
                "synthetic session launch refusal"
            );
            assert_eq!(launched_after_activation.get(), Some(true));
            provider.runtime.shutdown().await.unwrap();
        })
        .await;
}

#[cfg(unix)]
#[tokio::test]
async fn emits_an_exact_terminal_when_startup_admission_is_aborted_after_detachment() {
    use crate::cli_process_transport::override_subprocess_spawn;
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let (mut provider, mut request) = fixture(root.path());
            provider.runtime =
                ClaudeCli::new(Rc::new(|| "synthetic-cli".into()), provider.logger.clone());
            let cancelled = CancellationToken::new();
            request.context.admission = Rc::new(Admission(cancelled.clone()));
            let (exit, exited) = oneshot::channel();
            let process = RefCell::new(Some(version_process(exited)));
            let _spawn = override_subprocess_spawn(Rc::new(move |options| {
                assert_eq!(options.arguments, ["--version"]);
                Ok(process.take().unwrap())
            }));
            let (publish, mut events) = mpsc::unbounded_channel();
            let established = provider
                .start(request, Rc::new(move |event| publish.send(event).unwrap()))
                .await
                .unwrap();
            let Some(AgentRuntimeEvent::Session { session }) = events.recv().await else {
                panic!("expected native binding before abort");
            };
            assert_eq!(session, established);
            cancelled.cancel();
            exit.send(0).unwrap();
            assert_failed_start(&mut events, "synthetic-run", "The operation was aborted.").await;
            assert!(provider.running_sessions().is_empty());
            provider.runtime.shutdown().await.unwrap();
        })
        .await;
}

#[cfg(unix)]
#[tokio::test]
async fn tlv5_l07_07_claude_unit_01_keeps_a_delayed_failed_start_on_the_publisher_that_created_it()
{
    use crate::cli_process_transport::override_subprocess_spawn;
    use std::cell::Cell;

    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let (mut provider, first) = fixture(root.path());
            let (_, mut replacement) = fixture(root.path());
            let binaries = Cell::new(0);
            provider.runtime = ClaudeCli::new(
                Rc::new(move || {
                    binaries.set(binaries.get() + 1);
                    format!("synthetic-cli-{}", binaries.get()).into()
                }),
                provider.logger.clone(),
            );
            let sessions = Cell::new(0);
            provider.new_session_id = Rc::new(move || {
                sessions.set(sessions.get() + 1);
                format!("synthetic-native-{}", sessions.get())
            });
            replacement.context.run_id = "run-replacement".into();
            let (first_exit, first_exited) = oneshot::channel();
            let (replacement_exit, replacement_exited) = oneshot::channel();
            let processes = RefCell::new([
                Some(version_process(first_exited)),
                Some(version_process(replacement_exited)),
            ]);
            let _spawn = override_subprocess_spawn(Rc::new(move |options| {
                assert_eq!(options.arguments, ["--version"]);
                let index = if options.executable == "synthetic-cli-1" {
                    0
                } else {
                    1
                };
                Ok(processes.borrow_mut()[index].take().unwrap())
            }));
            let (publish_first, mut first_events) = mpsc::unbounded_channel();
            let (publish_replacement, mut replacement_events) = mpsc::unbounded_channel();
            provider
                .start(
                    first,
                    Rc::new(move |event| publish_first.send(event).unwrap()),
                )
                .await
                .unwrap();
            provider
                .start(
                    replacement,
                    Rc::new(move |event| publish_replacement.send(event).unwrap()),
                )
                .await
                .unwrap();
            assert!(matches!(
                first_events.recv().await,
                Some(AgentRuntimeEvent::Session { .. })
            ));
            assert!(matches!(
                replacement_events.recv().await,
                Some(AgentRuntimeEvent::Session { .. })
            ));

            first_exit.send(5).unwrap();
            assert_failed_start(
                &mut first_events,
                "synthetic-run",
                "Claude CLI version probe exited with code 5",
            )
            .await;
            assert!(replacement_events.try_recv().is_err());
            replacement_exit.send(6).unwrap();
            assert_failed_start(
                &mut replacement_events,
                "run-replacement",
                "Claude CLI version probe exited with code 6",
            )
            .await;
            assert!(first_events.try_recv().is_err());
            assert!(provider.running_sessions().is_empty());
            provider.runtime.shutdown().await.unwrap();
        })
        .await;
}
