#[cfg(unix)]
mod store_parity;
pub(crate) mod support;

use std::{
    cell::{Cell, RefCell},
    path::PathBuf,
    rc::Rc,
    time::Duration,
};

use crate::{
    ShellIntegration, native_store::testing as store_testing, output::COMMAND_OUTPUT_BYTES,
};
use futures::{FutureExt, TryStreamExt};
use garcon_base::errors::abort_error;
use garcon_base::panic_containment::test_fault;
use garcon_base::subscription::Subscription;
use garcon_contract::{
    agent_execution::{AgentAttachment, AgentAttachmentKind},
    chat_message_coercion::{ChatContentMode, ChatMessageMetadata},
    chat_types::{
        ChatMessage, CommandOutputChannel, CommandOutputFormat, CommandOutputMessage, UserMessage,
    },
    cli_presentation::CliPresentation,
    command_output::{CommandCapture, CommandOutcomeKind, CommandWorkingDirectory},
    input_format::InputFormat,
    user_message_presentation::UserMessagePresentation,
};
use garcon_interface::host::AgentHost;
use garcon_interface::{
    errors::AgentIntegrationErrorCode,
    execution::{
        AgentExecutionContext, AgentExecutionResumeRequest, AgentExecutionStartRequest,
        AgentExecutionSubmission, AgentPrepareProjectPathUpdateRequest, WorkflowInputJson,
    },
    integration::{AgentIntegration, AgentIntegrationDefinition},
    native_history::{AgentHistoryImportRequest, AgentImportedTranscriptRow},
    producer::{
        AgentFinalResponse, AgentProducerBindRequest, AgentProducerEvent,
        AgentProducerNotification, AgentProducerNotificationEvent, AgentRunFailureDetail,
        AgentRunOutcome,
    },
    resources::{
        AgentProducerBinding, AgentProducerBindingKind, ExecutorCallOptions, ExecutorResult,
        create_agent_resource_ref,
    },
    services::AgentCatalogRequest,
    testing::{AgentIntegrationConformanceOptions, validate_agent_integration},
    transcript::{AgentChatReference, AgentNativeSessionRef},
};
use garcon_js::{Clock, SystemClock, date_parse::date_parse};
use support::{entries, host, integration_error, store};
use tokio::{fs, task::LocalSet};
use tokio_util::sync::CancellationToken;

const CHAT_ID: &str = "1783725900000000";

struct Fixture {
    _directory: tempfile::TempDir,
    root: PathBuf,
    host: Rc<support::Host>,
    agent_host: AgentHost,
    io: store_testing::ObservedIo,
    integration: AgentIntegration,
    events: Rc<RefCell<Vec<AgentProducerNotificationEvent>>>,
    request: AgentExecutionStartRequest,
    producer_binding: AgentProducerBinding,
    _unsubscribe: Subscription,
}

impl Fixture {
    async fn new() -> Self {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path().to_path_buf();
        let (agent_host, host) = host(&root);
        let io = store_testing::ObservedIo::default();
        let clock = Rc::new(garcon_js::SystemClock);
        let integration = ShellIntegration::create_with_store(
            agent_host.clone(),
            crate::native_store::ShellNativeStore::with_io(
                agent_host.agent_id.clone(),
                agent_host.storage.clone(),
                clock.clone(),
                io.clone(),
            ),
            clock,
        );
        let events = Rc::new(RefCell::new(Vec::new()));
        let unsubscribe = integration.producers.subscribe({
            let events = events.clone();
            Rc::new(move |notification: AgentProducerNotification| {
                events.borrow_mut().push(notification.event);
                Ok(())
            })
        });
        let producer_binding = create_agent_resource_ref(
            integration.producers.scope().unwrap(),
            AgentProducerBindingKind::Producer,
            || "synthetic-producer".to_owned(),
        );
        integration
            .producers
            .bind(
                AgentProducerBindRequest {
                    binding: producer_binding.clone(),
                    chat_id: CHAT_ID.to_owned(),
                },
                None,
            )
            .await
            .unwrap();
        let request = AgentExecutionStartRequest {
            context: AgentExecutionContext {
                chat_id: CHAT_ID.to_owned(),
                project_path: root.to_str().unwrap().to_owned(),
                model: "sh".to_owned(),
                permission_mode: garcon_contract::chat_modes::PermissionMode::Default,
                thinking_mode: garcon_contract::chat_modes::ThinkingMode::None,
                settings: integration.settings.defaults().unwrap(),
                endpoint: None,
                run_id: "run-1".to_owned(),
                producer_binding: producer_binding.clone(),
                submission: Some(AgentExecutionSubmission {
                    client_message_id: Some("input-1".to_owned()),
                    timestamp: "2026-01-01T00:00:00.000Z".to_owned(),
                    presentation: None,
                    question_reply: None,
                    workflow_input_json: None,
                }),
            },
            prompt: "true".to_owned(),
            attachments: Vec::new(),
            carried_context: None,
            native_fork: None,
        };
        Self {
            _directory: directory,
            root,
            host,
            agent_host,
            io,
            integration,
            events,
            request,
            producer_binding,
            _unsubscribe: unsubscribe,
        }
    }

    fn kinds(&self) -> Vec<&'static str> {
        self.events
            .borrow()
            .iter()
            .map(|event| match event {
                AgentProducerNotificationEvent::Provider(event) => match event {
                    AgentProducerEvent::Rows { .. } => "rows",
                    AgentProducerEvent::Session { .. } => "session",
                    AgentProducerEvent::Permission { .. } => "permission",
                    AgentProducerEvent::Notice { .. } => "notice",
                    AgentProducerEvent::RunEnded { .. } => "run-ended",
                },
                AgentProducerNotificationEvent::Control(
                    garcon_interface::producer::AgentProducerControlEvent::Started { .. },
                ) => "started",
                AgentProducerNotificationEvent::Control(_) => "control",
            })
            .collect()
    }

    fn ended(&self, run_id: &str) -> Option<AgentRunOutcome> {
        self.events.borrow().iter().find_map(|event| match event {
            AgentProducerNotificationEvent::Provider(AgentProducerEvent::RunEnded {
                run_id: id,
                outcome,
                ..
            }) if id == run_id => Some(outcome.clone()),
            _ => None,
        })
    }

    async fn terminal(&self, run_id: &str) -> (AgentRunOutcome, Option<CommandWorkingDirectory>) {
        wait_for(|| self.ended(run_id).is_some()).await;
        self.events
            .borrow()
            .iter()
            .find_map(|event| match event {
                AgentProducerNotificationEvent::Provider(AgentProducerEvent::RunEnded {
                    run_id: id,
                    outcome,
                    working_directory,
                }) if id == run_id => Some((outcome.clone(), working_directory.clone())),
                _ => None,
            })
            .unwrap()
    }

    fn session(&self, run_id: Option<&str>) -> (String, Option<AgentNativeSessionRef>) {
        let mut first = None;
        let mut latest = None;
        for event in self.events.borrow().iter() {
            let published = match event {
                AgentProducerNotificationEvent::Provider(AgentProducerEvent::Session {
                    session,
                }) => Some((
                    session.agent_session_id.clone(),
                    session.native_session.clone(),
                )),
                AgentProducerNotificationEvent::Control(
                    garcon_interface::producer::AgentProducerControlEvent::Started { run_id: id },
                ) if Some(id.as_str()) == run_id => return latest.expect("Session not published"),
                _ => None,
            };
            if let Some(published) = published {
                first.get_or_insert_with(|| published.clone());
                latest = Some(published);
            }
        }
        if run_id.is_some() {
            panic!("the run did not start");
        }
        first.expect("Session not published")
    }

    fn chat(&self) -> AgentChatReference {
        self.chat_of(None)
    }

    fn chat_of(&self, run_id: Option<&str>) -> AgentChatReference {
        let (session_id, native_session) = self.session(run_id);
        AgentChatReference {
            chat_id: CHAT_ID.to_owned(),
            agent_id: "shell".to_owned(),
            agent_session_id: Some(session_id),
            project_path: self.request.context.project_path.clone(),
            model: self.request.context.model.clone(),
            native_session,
            carry_over_revision: String::new(),
            native_seed_receipt: None,
            settings: self.request.context.settings.clone(),
        }
    }

    fn resume(&self, run_id: &str, prompt: &str) -> AgentExecutionResumeRequest {
        let chat = self.chat();
        AgentExecutionResumeRequest {
            context: AgentExecutionContext {
                run_id: run_id.to_owned(),
                ..self.request.context.clone()
            },
            agent_session_id: chat.agent_session_id.unwrap(),
            native_session: chat.native_session,
            prompt: prompt.to_owned(),
            attachments: Vec::new(),
        }
    }

    async fn history(&self) -> ExecutorResult<Vec<ChatMessage>> {
        self.history_of(None).await
    }

    async fn history_of(&self, run_id: Option<&str>) -> ExecutorResult<Vec<ChatMessage>> {
        let importer = self.integration.native_history_import.as_ref().unwrap();
        let rows: Vec<AgentImportedTranscriptRow> = importer
            .load(
                AgentHistoryImportRequest {
                    chat: self.chat_of(run_id),
                    signal: CancellationToken::new(),
                },
                None,
            )
            .try_concat()
            .await?;
        Ok(rows.into_iter().map(|row| row.message).collect())
    }

    fn live(&self) -> Vec<ChatMessage> {
        self.events
            .borrow()
            .iter()
            .filter_map(|event| match event {
                AgentProducerNotificationEvent::Provider(AgentProducerEvent::Rows { rows }) => {
                    Some(
                        rows.iter()
                            .map(|row| row.message.clone())
                            .collect::<Vec<_>>(),
                    )
                }
                _ => None,
            })
            .flatten()
            .collect()
    }

    async fn wait_for_file(&self, path: &str) {
        let path = self.root.join(path);
        wait_for(|| path.exists()).await;
    }

    async fn wait_until_no_running_sessions(&self) {
        for _ in 0..2_000 {
            if self
                .integration
                .execution
                .running_sessions(None)
                .await
                .unwrap()
                .is_empty()
            {
                return;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        panic!("The command did not finish");
    }

    async fn session_path(&self) -> String {
        store(&self.agent_host)
            .path(&self.session(None).0)
            .await
            .unwrap()
    }
}

async fn with_fixture<F, Fut>(body: F)
where
    F: FnOnce(Fixture) -> Fut,
    Fut: Future<Output = Fixture>,
{
    let fixture = Fixture::new().await;
    let fixture = body(fixture).await;
    fixture.integration.lifecycle.stop().await.unwrap();
}

macro_rules! shell_test {
    ($name:ident, |$fixture:ident| $body:expr) => {
        #[tokio::test]
        async fn $name() {
            LocalSet::new()
                .run_until(with_fixture(|$fixture| async move {
                    $body;
                    $fixture
                }))
                .await;
        }
    };
}

fn finished(text: &str) -> AgentRunOutcome {
    AgentRunOutcome::Finished {
        final_response: Some(AgentFinalResponse::LiteralText {
            text: text.to_owned(),
        }),
    }
}

fn is_finished(outcome: &AgentRunOutcome) -> bool {
    matches!(outcome, AgentRunOutcome::Finished { .. })
}

fn failure_message(outcome: &AgentRunOutcome) -> &str {
    match outcome {
        AgentRunOutcome::Failed {
            error: Some(AgentRunFailureDetail { message, .. }),
        } => message.as_deref().unwrap_or_default(),
        _ => panic!("expected a failed run"),
    }
}

fn literal_metadata(format: InputFormat, client_message_id: Option<&str>) -> ChatMessageMetadata {
    let mut metadata = ChatMessageMetadata::default();
    metadata.content_mode = Some(ChatContentMode::Literal);
    metadata.content_format = Some(format);
    metadata.client_message_id = client_message_id.map(str::to_owned);
    metadata
}

fn user_messages(rows: &[ChatMessage]) -> Vec<&UserMessage> {
    rows.iter()
        .filter_map(|row| match row {
            ChatMessage::User(user) => Some(user),
            _ => None,
        })
        .collect()
}

fn output_rows(rows: &[ChatMessage]) -> Vec<&CommandOutputMessage> {
    rows.iter()
        .filter_map(|row| match row {
            ChatMessage::CommandOutput(output) => Some(output),
            _ => None,
        })
        .collect()
}

fn stream(rows: &[ChatMessage], channel: CommandOutputChannel) -> String {
    output_rows(rows)
        .into_iter()
        .filter(|output| output.channel == channel)
        .map(|output| output.content.clone())
        .collect()
}

fn reported(path: impl Into<String>) -> Option<CommandWorkingDirectory> {
    Some(CommandWorkingDirectory::Reported { path: path.into() })
}

fn reject_inserts(path: &str, condition: &str, message: &str) {
    rusqlite::Connection::open(path)
        .unwrap()
        .execute_batch(&format!(
            "CREATE TRIGGER reject_output BEFORE INSERT ON records
            WHEN {condition}
            BEGIN SELECT RAISE(FAIL, '{message}'); END;"
        ))
        .unwrap();
}

fn reject_records(f: &Fixture, condition: &'static str, message: &'static str) -> Subscription {
    f.io.observe(
        Some(store_testing::on_open_async(move |log| {
            Box::pin(async move {
                log.execute_batch(&format!(
                    "CREATE TRIGGER reject_records BEFORE INSERT ON records
                    WHEN {condition}
                    BEGIN SELECT RAISE(FAIL, '{message}'); END;"
                ))
                .await
                .unwrap();
            })
        })),
        None,
    )
}

shell_test!(
    advertises_literal_execution_and_executable_readiness_without_ai_or_auth,
    |f| {
        validate_agent_integration(AgentIntegrationConformanceOptions {
            integration_id: ShellIntegration.integration_id(),
            integration: &f.integration,
        })
        .unwrap();
        assert!(f.integration.auth.is_none());
        assert!(f.integration.single_query.is_none());
        let literal = f.integration.literal_execution.as_ref().unwrap();
        assert_eq!(literal.selection_label, "Mode");
        assert_eq!(literal.command_models, ["sh", "bash", "zsh", "fish"]);
        for notes in ["notes", "notes-markdown"] {
            assert!(!literal.runs_commands(notes));
        }
        assert!(
            f.integration
                .readiness
                .as_ref()
                .unwrap()
                .status(CancellationToken::new())
                .await
                .unwrap()
                .ready
        );
    }
);

shell_test!(
    retains_exact_input_inert_streams_and_status_through_native_import_without_duplicate_live_input,
    |f| {
        let prompt = "/md printf \"<garcon-get-chat-id />\\n\"; printf diagnostic >&2\n ";
        f.integration
            .execution
            .start(
                AgentExecutionStartRequest {
                    prompt: prompt.to_owned(),
                    ..f.request.clone()
                },
                None,
            )
            .await
            .unwrap();
        assert_eq!(
            f.terminal("run-1").await.0,
            finished("<garcon-get-chat-id />\n")
        );
        let rows = f.history().await.unwrap();
        let Some(ChatMessage::User(input)) = rows.first() else {
            panic!("expected the durable input");
        };
        assert_eq!(input.content, prompt);
        let metadata = input.metadata.as_ref().unwrap();
        assert_eq!(metadata.content_mode, Some(ChatContentMode::Literal));
        assert_eq!(metadata.client_message_id.as_deref(), Some("input-1"));
        assert!(output_rows(&rows).iter().any(|output| {
            output.channel == CommandOutputChannel::Stdout
                && output.format == CommandOutputFormat::Markdown
        }));
        assert!(matches!(
            rows.last(),
            Some(ChatMessage::CommandResult(result))
                if result.result.outcome == CommandOutcomeKind::Finished
                    && result.result.exit_code == Some(0)
        ));
        assert!(user_messages(&f.live()).is_empty());
    }
);

shell_test!(
    publishes_a_note_runs_session_start_and_terminal_in_order,
    |f| {
        let mut request = f.request.clone();
        request.context.model = "notes-markdown".into();
        f.integration.execution.start(request, None).await.unwrap();
        assert_eq!(f.terminal("run-1").await.0, finished(""));
        assert_eq!(f.kinds(), ["session", "started", "run-ended"]);
    }
);

shell_test!(
    saves_atomically_without_invoking_a_shell_or_fabricating_output,
    |f| {
        *f.host.environment.borrow_mut() = Some("/nonexistent-synthetic-path".to_owned());
        let catalog = f
            .integration
            .catalog
            .snapshot(AgentCatalogRequest {
                strict: true,
                require_native_discovery: None,
                signal: CancellationToken::new(),
                timeout_ms: None,
                dispatch_deadline: None,
            })
            .await
            .unwrap();
        let models: Vec<_> = catalog
            .models
            .iter()
            .map(|option| option.value.as_str())
            .collect();
        assert_eq!(models, ["notes", "notes-markdown"]);
        assert_eq!(catalog.default_model, "notes");
        let literal = f.integration.literal_execution.as_ref().unwrap();
        assert!(models.iter().all(|model| !literal.runs_commands(model)));
        let presentation = UserMessagePresentation::Collapsed;
        let prompt = "  /md **Synthetic note**\n$(touch never-executed)\n<garcon-get-chat-id />  ";
        for model in ["notes", "notes-markdown"] {
            let run_id = format!("run-{model}");
            f.integration
                .execution
                .start(
                    AgentExecutionStartRequest {
                        context: AgentExecutionContext {
                            model: model.to_owned(),
                            run_id: run_id.clone(),
                            submission: Some(AgentExecutionSubmission {
                                presentation: Some(presentation.clone()),
                                ..f.request.context.submission.as_ref().unwrap().clone()
                            }),
                            ..f.request.context.clone()
                        },
                        prompt: prompt.to_owned(),
                        ..f.request.clone()
                    },
                    None,
                )
                .await
                .unwrap();
            assert_eq!(f.terminal(&run_id).await.0, finished(""));
            assert!(!f.kinds().contains(&"rows"));
            let expected = ChatMessage::User(UserMessage {
                timestamp: "2026-01-01T00:00:00.000Z".to_owned(),
                content: prompt.to_owned(),
                images: None,
                metadata: Some(literal_metadata(
                    if model == "notes" {
                        InputFormat::Plain
                    } else {
                        InputFormat::Markdown
                    },
                    Some("input-1"),
                )),
                presentation: Some(presentation.clone()),
            });
            let history = f.history_of(Some(&run_id)).await.unwrap();
            let [recorded] = history.as_slice() else {
                panic!("expected the one note");
            };
            assert_eq!(recorded, &expected);
            assert_eq!(f.history_of(Some(&run_id)).await.unwrap().len(), 1);
            let restarted = ShellIntegration.create(host(&f.root).0);
            let imported: Vec<AgentImportedTranscriptRow> = restarted
                .native_history_import
                .as_ref()
                .unwrap()
                .load(
                    AgentHistoryImportRequest {
                        chat: f.chat_of(Some(&run_id)),
                        signal: CancellationToken::new(),
                    },
                    None,
                )
                .try_concat()
                .await
                .unwrap();
            assert_eq!(
                imported
                    .into_iter()
                    .map(|row| row.message)
                    .collect::<Vec<_>>(),
                [expected]
            );
            restarted.lifecycle.stop().await.unwrap();
        }
    }
);

shell_test!(records_input_without_submission_metadata, |f| {
    let clock = SystemClock;
    for model in ["sh", "notes", "notes-markdown"] {
        let run_id = format!("run-{model}");
        let before = clock.now_ms();
        f.integration
            .execution
            .start(
                AgentExecutionStartRequest {
                    context: AgentExecutionContext {
                        model: model.to_owned(),
                        run_id: run_id.clone(),
                        submission: None,
                        ..f.request.context.clone()
                    },
                    ..f.request.clone()
                },
                None,
            )
            .await
            .unwrap();
        assert!(is_finished(&f.terminal(&run_id).await.0));
        let after = clock.now_ms();
        let rows = f.history_of(Some(&run_id)).await.unwrap();
        let Some(ChatMessage::User(input)) = rows.first() else {
            panic!("Expected the durable user input");
        };
        let recorded = date_parse(&input.timestamp).unwrap();
        assert!(recorded >= before && recorded <= after);
        assert_eq!(
            input,
            &UserMessage {
                timestamp: input.timestamp.clone(),
                content: f.request.prompt.clone(),
                images: None,
                metadata: Some(literal_metadata(
                    if model == "notes-markdown" {
                        InputFormat::Markdown
                    } else {
                        InputFormat::Plain
                    },
                    None,
                )),
                presentation: None,
            }
        );
    }
});

shell_test!(
    does_not_report_success_or_retain_a_new_note_session_when_native_persistence_fails,
    |f| {
        let _reset = reject_records(&f, "1", "Synthetic storage failure");
        f.integration
            .execution
            .start(
                AgentExecutionStartRequest {
                    context: AgentExecutionContext {
                        model: "notes".to_owned(),
                        ..f.request.context.clone()
                    },
                    prompt: "Synthetic note".to_owned(),
                    ..f.request.clone()
                },
                None,
            )
            .await
            .unwrap();
        assert!(matches!(
            f.terminal("run-1").await.0,
            AgentRunOutcome::Failed { .. }
        ));
        assert!(!f.kinds().contains(&"session"));
        assert_eq!(entries(f.root.join("sessions-v1")), Vec::<String>::new());
    }
);

shell_test!(
    keeps_the_recorded_format_when_switching_modes_in_one_native_session,
    |f| {
        f.integration
            .execution
            .start(
                AgentExecutionStartRequest {
                    context: AgentExecutionContext {
                        model: "notes-markdown".to_owned(),
                        ..f.request.context.clone()
                    },
                    prompt: "**First note**".to_owned(),
                    ..f.request.clone()
                },
                None,
            )
            .await
            .unwrap();
        assert!(is_finished(&f.terminal("run-1").await.0));
        for (index, (model, prompt)) in [
            ("notes", "/markdown is note text"),
            ("sh", "printf command"),
        ]
        .into_iter()
        .enumerate()
        {
            let run_id = format!("continuation-{index}");
            let request = f.resume(&run_id, prompt);
            f.integration
                .execution
                .resume(
                    AgentExecutionResumeRequest {
                        context: AgentExecutionContext {
                            model: model.to_owned(),
                            submission: Some(AgentExecutionSubmission {
                                client_message_id: Some(format!("input-{}", index + 2)),
                                ..f.request.context.submission.as_ref().unwrap().clone()
                            }),
                            ..request.context
                        },
                        ..request
                    },
                    None,
                )
                .await
                .unwrap();
            assert!(is_finished(&f.terminal(&run_id).await.0));
        }
        let formats: Vec<_> = user_messages(&f.history().await.unwrap())
            .into_iter()
            .map(|user| {
                user.metadata
                    .as_ref()
                    .and_then(|metadata| metadata.content_format)
            })
            .collect();
        assert_eq!(
            formats,
            [
                Some(InputFormat::Markdown),
                Some(InputFormat::Plain),
                Some(InputFormat::Plain)
            ]
        );
    }
);

shell_test!(
    does_not_retain_native_preparations_for_repeated_project_path_updates,
    |f| {
        f.integration
            .execution
            .start(f.request.clone(), None)
            .await
            .unwrap();
        assert!(is_finished(&f.terminal("run-1").await.0));
        let reference = f.chat();
        let updates = f.integration.project_path_updates.as_ref().unwrap();
        let prepare = || AgentPrepareProjectPathUpdateRequest {
            chat: reference.clone(),
            next_project_path: f.root.to_str().unwrap().to_owned(),
        };
        for _ in 0..65 {
            assert!(updates.prepare(prepare(), None).await.unwrap().is_none());
        }
        let cancelled = CancellationToken::new();
        cancelled.cancel();
        let error = updates
            .prepare(
                prepare(),
                Some(ExecutorCallOptions {
                    signal: Some(cancelled),
                    timeout_ms: None,
                    dispatch_deadline: None,
                }),
            )
            .await
            .err()
            .unwrap_or_else(|| panic!("a cancelled preparation fails"));
        assert_eq!(error.to_string(), abort_error().to_string());
    }
);

shell_test!(
    reports_failed_cwd_changes_and_starts_a_fresh_process_on_resume,
    |f| {
        let next = f.root.join("next");
        fs::create_dir(&next).await.unwrap();
        let next_path = next.to_str().unwrap();
        f.integration
            .execution
            .start(
                AgentExecutionStartRequest {
                    prompt: "export PRIVATE_VALUE=old; cd next; false".to_owned(),
                    ..f.request.clone()
                },
                None,
            )
            .await
            .unwrap();
        let (outcome, working_directory) = f.terminal("run-1").await;
        assert!(matches!(outcome, AgentRunOutcome::Failed { .. }));
        assert_eq!(working_directory, reported(next_path));
        let mut request = f.resume("run-2", "printf \"%s\" \"${PRIVATE_VALUE-fresh}\"");
        request.context.project_path = next_path.to_owned();
        f.integration.execution.resume(request, None).await.unwrap();
        let (outcome, working_directory) = f.terminal("run-2").await;
        assert_eq!(outcome, finished("fresh"));
        assert_eq!(working_directory, reported(next_path));
        assert_eq!(user_messages(&f.history().await.unwrap()).len(), 2);
    }
);

shell_test!(
    retains_admitted_presentation_for_both_initial_and_resumed_submissions,
    |f| {
        let initial = UserMessagePresentation::Styled {
            presentation: CliPresentation::Notice,
            title: Some("Synthetic command".to_owned()),
            collapsed: true,
        };
        let resumed = UserMessagePresentation::Collapsed;
        f.integration
            .execution
            .start(
                AgentExecutionStartRequest {
                    context: AgentExecutionContext {
                        submission: Some(AgentExecutionSubmission {
                            presentation: Some(initial.clone()),
                            ..f.request.context.submission.as_ref().unwrap().clone()
                        }),
                        ..f.request.context.clone()
                    },
                    ..f.request.clone()
                },
                None,
            )
            .await
            .unwrap();
        assert!(is_finished(&f.terminal("run-1").await.0));
        let mut request = f.resume("run-2", "true");
        request.context.submission = Some(AgentExecutionSubmission {
            client_message_id: Some("input-2".to_owned()),
            presentation: Some(resumed.clone()),
            ..f.request.context.submission.as_ref().unwrap().clone()
        });
        f.integration.execution.resume(request, None).await.unwrap();
        assert!(is_finished(&f.terminal("run-2").await.0));
        let presentations: Vec<_> = user_messages(&f.history().await.unwrap())
            .into_iter()
            .map(|user| user.presentation.clone())
            .collect();
        assert_eq!(presentations, [Some(initial), Some(resumed)]);
    }
);

shell_test!(
    fails_invalid_cwd_capture_without_losing_process_exit_or_output_evidence,
    |f| {
        f.integration
            .execution
            .start(
                AgentExecutionStartRequest {
                    context: AgentExecutionContext {
                        model: "bash".to_owned(),
                        ..f.request.context.clone()
                    },
                    prompt: "printf retained; report=\"$(dirname \"${BASH_SOURCE[0]}\")/cwd\"; rm \"$report\"; mkfifo \"$report\"; exit 0"
                        .to_owned(),
                    ..f.request.clone()
                },
                None,
            )
            .await
            .unwrap();
        let (outcome, working_directory) = f.terminal("run-1").await;
        assert!(matches!(outcome, AgentRunOutcome::Failed { .. }));
        assert!(matches!(
            working_directory,
            Some(CommandWorkingDirectory::Unavailable { .. })
        ));
        let message = failure_message(&outcome);
        assert!(message.contains("working directory report is invalid"));
        let rows = f.history().await.unwrap();
        assert!(
            output_rows(&rows)
                .iter()
                .any(|output| output.content == "retained")
        );
        let Some(ChatMessage::CommandResult(result)) = rows.last() else {
            panic!("Expected the durable command result");
        };
        assert_eq!(result.result.outcome, CommandOutcomeKind::Failed);
        assert_eq!(result.result.exit_code, Some(0));
        assert_eq!(result.result.capture, CommandCapture::Complete);
        assert_eq!(message, result.content);
    }
);

shell_test!(
    does_not_publish_or_retain_a_native_session_when_the_first_input_cannot_be_stored,
    |f| {
        let _reset = reject_records(
            &f,
            "json_extract(NEW.message, '$.type') = 'user-message'",
            "Synthetic input write failure",
        );
        f.integration
            .execution
            .start(f.request.clone(), None)
            .await
            .unwrap();
        assert!(matches!(
            f.terminal("run-1").await.0,
            AgentRunOutcome::Failed { .. }
        ));
        assert_eq!(f.kinds(), ["run-ended"]);
        assert_eq!(entries(f.root.join("sessions-v1")), Vec::<String>::new());
    }
);

shell_test!(
    removes_a_newly_created_session_when_admission_is_cancelled_before_publication,
    |f| {
        let cancellation = CancellationToken::new();
        let cancelled = cancellation.clone();
        let _reset = f.io.observe(
            Some(store_testing::on_open(move |_| cancelled.cancel())),
            None,
        );
        f.integration
            .execution
            .start(
                f.request.clone(),
                Some(ExecutorCallOptions {
                    signal: Some(cancellation),
                    timeout_ms: None,
                    dispatch_deadline: None,
                }),
            )
            .await
            .unwrap();
        assert_eq!(f.terminal("run-1").await.0, AgentRunOutcome::Interrupted);
        assert_eq!(f.kinds(), ["run-ended"]);
        assert_eq!(entries(f.root.join("sessions-v1")), Vec::<String>::new());
    }
);

shell_test!(
    rejects_an_undurable_storage_hierarchy_and_retries_initialization_on_the_next_start,
    |f| {
        let failing = f.root.to_string_lossy().into_owned();
        let reset = f.io.observe(
            None,
            Some(Rc::new(move |directory: &str| {
                if directory == failing {
                    Err("Synthetic ancestor sync failure".to_owned())
                } else {
                    Ok(())
                }
            })),
        );
        f.integration
            .execution
            .start(f.request.clone(), None)
            .await
            .unwrap();
        assert!(matches!(
            f.terminal("run-1").await.0,
            AgentRunOutcome::Failed { .. }
        ));
        assert_eq!(f.kinds(), ["run-ended"]);
        assert_eq!(entries(f.root.join("sessions-v1")), Vec::<String>::new());
        drop(reset);
        f.integration
            .execution
            .start(
                AgentExecutionStartRequest {
                    context: AgentExecutionContext {
                        run_id: "run-2".to_owned(),
                        ..f.request.context.clone()
                    },
                    ..f.request.clone()
                },
                None,
            )
            .await
            .unwrap();
        assert!(is_finished(&f.terminal("run-2").await.0));
    }
);

shell_test!(
    blocks_overlapping_starts_and_reload_until_stop_has_settled,
    |f| {
        let handle = f
            .integration
            .execution
            .start(
                AgentExecutionStartRequest {
                    prompt: "cat".to_owned(),
                    ..f.request.clone()
                },
                None,
            )
            .await
            .unwrap();
        let error = f
            .integration
            .execution
            .start(
                AgentExecutionStartRequest {
                    context: AgentExecutionContext {
                        run_id: "run-2".to_owned(),
                        ..f.request.context.clone()
                    },
                    ..f.request.clone()
                },
                None,
            )
            .await
            .err()
            .unwrap_or_else(|| panic!("an overlapping start is refused"));
        assert_eq!(
            integration_error(error.as_ref()).code,
            AgentIntegrationErrorCode::SESSION_BUSY
        );
        wait_for(|| f.kinds().contains(&"started")).await;
        let error = f
            .history()
            .await
            .err()
            .unwrap_or_else(|| panic!("Reload is refused while the command runs"));
        assert_eq!(
            integration_error(error.as_ref()).code,
            AgentIntegrationErrorCode::SESSION_BUSY
        );
        f.integration.execution.abort(handle, None).await.unwrap();
        assert_eq!(f.terminal("run-1").await.0, AgentRunOutcome::Interrupted);
        assert!(matches!(
            f.history().await.unwrap().pop(),
            Some(ChatMessage::CommandResult(result))
                if result.result.outcome == CommandOutcomeKind::Interrupted
        ));
    }
);

shell_test!(
    settlement_preserves_a_binding_replaced_by_the_terminal_listener,
    |f| {
        let producers = f.integration.producers.clone();
        let replaced = Rc::new(Cell::new(false));
        let unsubscribe = producers.subscribe({
            let producers = producers.clone();
            let replaced = replaced.clone();
            Rc::new(move |notice: AgentProducerNotification| {
                if matches!(
                    notice.event,
                    AgentProducerNotificationEvent::Provider(AgentProducerEvent::RunEnded { .. })
                ) {
                    producers.detach(notice.binding.clone());
                    producers
                        .bind(
                            AgentProducerBindRequest {
                                binding: notice.binding,
                                chat_id: CHAT_ID.to_owned(),
                            },
                            None,
                        )
                        .now_or_never()
                        .expect("binding is synchronous")?;
                    replaced.set(true);
                }
                Ok(())
            })
        });
        f.integration
            .execution
            .start(f.request.clone(), None)
            .await
            .unwrap();
        assert!(is_finished(&f.terminal("run-1").await.0));
        drop(unsubscribe);
        assert!(replaced.get());
        producers
            .close(f.producer_binding.clone(), None)
            .await
            .expect("settlement must not retire the replacement binding");
    }
);

shell_test!(continues_native_logging_when_publication_is_detached, |f| {
    f.integration
        .execution
        .start(
            AgentExecutionStartRequest {
                prompt: "touch ready; while [ ! -e release ]; do sleep 0.01; done; printf retained"
                    .to_owned(),
                ..f.request.clone()
            },
            None,
        )
        .await
        .unwrap();
    f.wait_for_file("ready").await;
    f.integration.producers.detach(f.producer_binding.clone());
    fs::write(f.root.join("release"), "").await.unwrap();
    f.wait_until_no_running_sessions().await;
    assert!(!f.kinds().contains(&"run-ended"));
    assert!(
        output_rows(&f.history().await.unwrap())
            .iter()
            .any(|output| output.content == "retained")
    );
    f.integration.producers.detach(f.producer_binding.clone());
    f.integration
        .producers
        .bind(
            AgentProducerBindRequest {
                binding: f.producer_binding.clone(),
                chat_id: CHAT_ID.to_owned(),
            },
            None,
        )
        .await
        .unwrap();
});

shell_test!(
    runs_detached_work_but_removes_a_fresh_session_that_was_never_published,
    |f| {
        let producers = f.integration.producers.clone();
        let binding = f.producer_binding.clone();
        let _reset = f.io.observe(
            Some(store_testing::on_open(move |_| {
                producers.detach(binding.clone())
            })),
            None,
        );
        f.integration
            .execution
            .start(
                AgentExecutionStartRequest {
                    prompt: "touch completed-detached".to_owned(),
                    ..f.request.clone()
                },
                None,
            )
            .await
            .unwrap();
        f.wait_until_no_running_sessions().await;
        assert!(f.events.borrow().is_empty());
        assert!(f.root.join("completed-detached").exists());
        assert_eq!(entries(f.root.join("sessions-v1")), Vec::<String>::new());
    }
);

shell_test!(
    retires_idle_detached_bindings_and_tolerates_stale_detach,
    |f| {
        f.integration.producers.detach(f.producer_binding.clone());
        f.integration.producers.detach(f.producer_binding.clone());
        f.integration
            .producers
            .bind(
                AgentProducerBindRequest {
                    binding: f.producer_binding.clone(),
                    chat_id: CHAT_ID.to_owned(),
                },
                None,
            )
            .await
            .unwrap();
    }
);

shell_test!(
    waits_for_cancelled_invocation_cleanup_before_admitting_its_replacement,
    |f| {
        let handle = f
            .integration
            .execution
            .start(
                AgentExecutionStartRequest {
                    prompt: "trap '' TERM; touch ready; sleep 60".to_owned(),
                    ..f.request.clone()
                },
                None,
            )
            .await
            .unwrap();
        f.wait_for_file("ready").await;
        let request = f.resume("run-2", "printf replacement");
        let stopping = f.integration.execution.abort(handle, None);
        tokio::pin!(stopping);
        assert!(stopping.as_mut().now_or_never().is_none());
        let (resumed, stopped) =
            tokio::join!(f.integration.execution.resume(request, None), &mut stopping);
        resumed.unwrap();
        stopped.unwrap();
        assert_eq!(f.terminal("run-2").await.0, finished("replacement"));
    }
);

shell_test!(
    fresh_launch_publishes_the_durable_session_before_returning_the_handle,
    |f| {
        let command = "while [ ! -e release ]; do sleep 0.01; done; printf settled";
        f.integration
            .execution
            .start(
                AgentExecutionStartRequest {
                    prompt: command.to_owned(),
                    ..f.request.clone()
                },
                None,
            )
            .await
            .unwrap();
        assert_eq!(f.kinds(), ["session", "started"]);
        let db = rusqlite::Connection::open(f.session_path().await).unwrap();
        let content: String = db
            .query_row(
                "SELECT json_extract(message, '$.content') FROM records WHERE seq = 1",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(content, command);
        db.close().unwrap();
        fs::write(f.root.join("release"), "").await.unwrap();
        assert_eq!(f.terminal("run-1").await.0, finished("settled"));
    }
);

shell_test!(
    publishes_both_captured_streams_only_after_the_process_exits,
    |f| {
        f.integration
            .execution
            .start(
                AgentExecutionStartRequest {
                    prompt: "printf first; printf diagnostic >&2; touch ready; while [ ! -e release ]; do sleep 0.01; done; printf second"
                        .to_owned(),
                    ..f.request.clone()
                },
                None,
            )
            .await
            .unwrap();
        f.wait_for_file("ready").await;
        assert!(!f.kinds().contains(&"rows"));
        fs::write(f.root.join("release"), "").await.unwrap();
        assert_eq!(f.terminal("run-1").await.0, finished("firstsecond"));
        let live = f.live();
        let output = output_rows(&live);
        assert_eq!(stream(&live, CommandOutputChannel::Stdout), "firstsecond");
        assert_eq!(output.len(), 2);
        assert!(matches!(
            output.last(),
            Some(output) if output.channel == CommandOutputChannel::Stderr
                && output.content.contains("diagnostic")
        ));
        assert!(matches!(live.last(), Some(ChatMessage::CommandResult(_))));
        assert_eq!(f.history().await.unwrap()[1..], live[..]);
    }
);

shell_test!(
    retains_the_terminal_failure_when_native_storage_cannot_retain_its_result,
    |f| {
        f.integration
            .execution
            .start(
                AgentExecutionStartRequest {
                    prompt: "touch ready; while [ ! -e release ]; do sleep 0.01; done; exit 7"
                        .to_owned(),
                    ..f.request.clone()
                },
                None,
            )
            .await
            .unwrap();
        f.wait_for_file("ready").await;
        reject_inserts(
            &f.session_path().await,
            "json_extract(NEW.message, '$.type') = 'command-result'",
            "Synthetic result persistence failure",
        );
        fs::write(f.root.join("release"), "").await.unwrap();
        let (outcome, _) = f.terminal("run-1").await;
        assert!(matches!(outcome, AgentRunOutcome::Failed { .. }));
        assert!(failure_message(&outcome).contains("Synthetic result persistence failure"));
        assert!(
            f.live()
                .iter()
                .all(|row| !matches!(row, ChatMessage::CommandResult(_)))
        );
    }
);

shell_test!(
    returns_explicitly_empty_final_stdout_for_silent_success_and_rejects_executable_context,
    |f| {
        f.integration
            .execution
            .start(f.request.clone(), None)
            .await
            .unwrap();
        assert_eq!(f.terminal("run-1").await.0, finished(""));
        let error = f
            .integration
            .execution
            .start(
                AgentExecutionStartRequest {
                    prompt: "true".to_owned(),
                    attachments: vec![AgentAttachment {
                        kind: AgentAttachmentKind::Image,
                        name: Some("file".to_owned()),
                        mime_type: "image/png".to_owned(),
                        data: "c291cmNl".to_owned(),
                    }],
                    ..f.request.clone()
                },
                None,
            )
            .await
            .err()
            .unwrap_or_else(|| panic!("executable context is refused"));
        assert_eq!(
            integration_error(error.as_ref()).code,
            AgentIntegrationErrorCode::INVALID_SETTINGS
        );
    }
);

shell_test!(
    retains_only_the_combined_output_tail_without_interrupting_the_command,
    |f| {
        f.integration
            .execution
            .start(
                AgentExecutionStartRequest {
                    prompt: "/md head -c 17825792 /dev/zero | tr \"\\0\" x; printf tail; printf diagnostic >&2; touch completed"
                        .to_owned(),
                    ..f.request.clone()
                },
                None,
            )
            .await
            .unwrap();
        let (outcome, _) = f.terminal("run-1").await;
        assert!(matches!(
            outcome,
            AgentRunOutcome::Finished {
                final_response: Some(AgentFinalResponse::LiteralText { .. })
            }
        ));
        assert!(f.root.join("completed").exists());
        let rows = f.history().await.unwrap();
        let output = output_rows(&rows);
        let size: usize = output.iter().map(|row| row.content.len()).sum();
        assert_eq!(size, COMMAND_OUTPUT_BYTES);
        assert!(
            output
                .iter()
                .all(|row| row.format == CommandOutputFormat::Plain)
        );
        let stdout = stream(&rows, CommandOutputChannel::Stdout);
        assert!(stdout.ends_with("tail"));
        assert_eq!(
            outcome,
            finished(&format!(
                "[Output truncated to the last 64 KiB across stdout and stderr]\n{stdout}"
            ))
        );
        assert!(stream(&rows, CommandOutputChannel::Stderr).contains("diagnostic"));
        assert!(matches!(
            rows.last(),
            Some(ChatMessage::CommandResult(result))
                if result.result.outcome == CommandOutcomeKind::Finished
                    && result.result.exit_code == Some(0)
                    && result.result.capture == CommandCapture::Truncated
        ));
        assert_eq!(rows[1..], f.live()[..]);
    }
);

fn with_workflow_input(
    request: &AgentExecutionStartRequest,
    record: &str,
) -> AgentExecutionStartRequest {
    let mut request = request.clone();
    request
        .context
        .submission
        .as_mut()
        .unwrap()
        .workflow_input_json = Some(WorkflowInputJson::parse(record).unwrap());
    request
}

shell_test!(
    supplies_workflow_input_to_a_literal_command_only_as_environment_data,
    |f| {
        let record = r#"{"topic":"$(touch substituted); `touch backquoted`"}"#;
        let prompt = r#"printf '%s' "$GARCON_WORKFLOW_INPUT_JSON""#;
        let mut request = with_workflow_input(&f.request, record);
        request.prompt = prompt.to_owned();
        f.integration.execution.start(request, None).await.unwrap();
        assert_eq!(f.terminal("run-1").await.0, finished(record));
        let rows = f.history().await.unwrap();
        let inputs = user_messages(&rows);
        assert_eq!(inputs.len(), 1);
        assert_eq!(inputs[0].content, prompt);
        assert_eq!(stream(&rows, CommandOutputChannel::Stdout), record);
        for marker in ["substituted", "backquoted"] {
            assert!(!f.root.join(marker).exists(), "ran {marker}");
        }
    }
);

shell_test!(an_ordinary_command_has_no_workflow_input_variable, |f| {
    f.integration
        .execution
        .start(
            AgentExecutionStartRequest {
                prompt: "printenv GARCON_WORKFLOW_INPUT_JSON || printf unset".to_owned(),
                ..f.request.clone()
            },
            None,
        )
        .await
        .unwrap();
    assert_eq!(f.terminal("run-1").await.0, finished("unset"));
});

shell_test!(
    refuses_workflow_input_for_notes_before_recording_or_running_anything,
    |f| {
        for model in ["notes", "notes-markdown"] {
            let mut request = with_workflow_input(&f.request, r#"{"topic":"synthetic"}"#);
            request.context.model = model.to_owned();
            request.prompt = "touch noted".to_owned();
            let error = f
                .integration
                .execution
                .start(request, None)
                .await
                .err()
                .unwrap_or_else(|| panic!("{model} refuses workflow input"));
            let error = integration_error(error.as_ref());
            assert_eq!(error.code, AgentIntegrationErrorCode::INVALID_SETTINGS);
            assert_eq!(
                error.message,
                "Notes do not accept workflow input data; select a shell mode."
            );
        }
        assert!(f.events.borrow().is_empty());
        assert!(!f.root.join("noted").exists());
        let mut note = f.request.clone();
        note.context.model = "notes".to_owned();
        f.integration.execution.start(note, None).await.unwrap();
        assert_eq!(f.terminal("run-1").await.0, finished(""));
    }
);

#[tokio::test]
async fn fences_shell_admission_while_shutdown_drains_a_native_invocation() {
    LocalSet::new()
        .run_until(with_fixture(|f| async move {
            f.integration.lifecycle.start().await.unwrap();
            let binding = create_agent_resource_ref(
                f.integration.producers.scope().unwrap(),
                AgentProducerBindingKind::Producer,
                || "late-producer".to_owned(),
            );
            let mut late = f.request.clone();
            late.context.chat_id = "1783725900000001".to_owned();
            late.context.run_id = "late-run".to_owned();
            late.context.model = "notes".to_owned();
            late.context.producer_binding = binding.clone();
            f.integration
                .producers
                .bind(
                    AgentProducerBindRequest {
                        binding,
                        chat_id: late.context.chat_id.clone(),
                    },
                    None,
                )
                .await
                .unwrap();
            let mut initial = f.request.clone();
            initial.context.model = "notes".to_owned();
            let mut launching = Box::pin(f.integration.execution.start(initial, None));
            assert!(futures::poll!(&mut launching).is_pending());
            assert_eq!(
                f.integration
                    .execution
                    .running_sessions(None)
                    .await
                    .unwrap()
                    .len(),
                1
            );
            {
                let mut stop = std::pin::pin!(f.integration.lifecycle.stop());
                assert!(futures::poll!(&mut stop).is_pending());

                let error = f.integration.execution.start(late, None).await.unwrap_err();
                assert_eq!(error.to_string(), "Shell execution has shut down");
                stop.await.unwrap();
            }
            launching.await.unwrap();
            assert_eq!(f.ended("run-1"), Some(AgentRunOutcome::Interrupted));
            assert!(f.ended("late-run").is_none());
            assert!(entries(f.root.join("sessions-v1")).is_empty());
            f
        }))
        .await;
}

#[tokio::test]
async fn retains_producer_subscriptions_across_failed_start_and_stop_start() {
    LocalSet::new()
        .run_until(async {
            for failed_start in [true, false] {
                with_fixture(|f| async move {
                    if failed_start {
                        f.host.storage_failure.set(true);
                        assert!(f.integration.lifecycle.start().await.is_err());
                    } else {
                        f.integration.lifecycle.start().await.unwrap();
                        f.integration.lifecycle.stop().await.unwrap();
                    }
                    f.integration.lifecycle.start().await.unwrap();
                    f.integration
                        .producers
                        .bind(
                            AgentProducerBindRequest {
                                binding: f.producer_binding.clone(),
                                chat_id: CHAT_ID.to_owned(),
                            },
                            None,
                        )
                        .await
                        .unwrap();
                    f.integration
                        .execution
                        .start(f.request.clone(), None)
                        .await
                        .unwrap();
                    assert!(is_finished(&f.terminal("run-1").await.0));
                    assert!(f.kinds().contains(&"session"));
                    assert!(matches!(
                        f.history().await.unwrap().first(),
                        Some(ChatMessage::User(user)) if user.content == f.request.prompt
                    ));
                    f
                })
                .await;
            }
        })
        .await;
}

#[tokio::test]
async fn fails_settlement_without_retrying_output_when_native_storage_rejects_stdout_or_stderr() {
    LocalSet::new()
        .run_until(async {
            for (channel, retains_stdout) in [("stderr", true), ("stdout", false)] {
                with_fixture(|f| async move {
                        f.integration
                            .execution
                            .start(
                                AgentExecutionStartRequest {
                                    prompt: "touch ready; while [ ! -e release ]; do sleep 0.01; done; printf output; printf diagnostic >&2"
                                        .to_owned(),
                                    ..f.request.clone()
                                },
                                None,
                            )
                            .await
                            .unwrap();
                        f.wait_for_file("ready").await;
                        reject_inserts(
                            &f.session_path().await,
                            &format!(
                                "json_extract(NEW.message, '$.type') = 'command-output'
                                AND json_extract(NEW.message, '$.channel') = '{channel}'"
                            ),
                            "Synthetic output persistence failure",
                        );
                        fs::write(f.root.join("release"), "").await.unwrap();
                        let (outcome, _) = f.terminal("run-1").await;
                        assert!(matches!(outcome, AgentRunOutcome::Failed { .. }));
                        assert!(
                            failure_message(&outcome)
                                .contains("Synthetic output persistence failure")
                        );
                        let live = f.live();
                        assert_eq!(live.len(), if retains_stdout { 2 } else { 1 });
                        if retains_stdout {
                            assert!(matches!(
                                live.first(),
                                Some(ChatMessage::CommandOutput(output))
                                    if output.channel == CommandOutputChannel::Stdout
                                        && output.content == "output"
                            ));
                        }
                        let Some(ChatMessage::CommandResult(result)) = live.last() else {
                            panic!("Expected the published command result");
                        };
                        assert_eq!(result.result.outcome, CommandOutcomeKind::Failed);
                        assert_eq!(result.result.capture, CommandCapture::Incomplete);
                        assert_eq!(failure_message(&outcome), result.content);
                        assert_eq!(f.history().await.unwrap()[1..], live[..]);
                        f
                })
                .await;
            }
        })
        .await;
}

#[tokio::test]
async fn a_panicking_run_fails_the_run_and_settles_the_chat() {
    LocalSet::new()
        .run_until(with_fixture(|f| async move {
            f.integration.lifecycle.start().await.unwrap();
            let rows_seen = Rc::new(Cell::new(0));
            let _panicking_listener = f.integration.producers.subscribe({
                let rows_seen = rows_seen.clone();
                Rc::new(move |notification: AgentProducerNotification| {
                    if matches!(
                        notification.event,
                        AgentProducerNotificationEvent::Provider(AgentProducerEvent::Rows { .. })
                    ) {
                        rows_seen.set(rows_seen.get() + 1);
                        test_fault::maybe_panic("shell_test.listener");
                    }
                    Ok(())
                })
            });
            let fault = test_fault::arm_once("shell_execution.output");
            f.integration
                .execution
                .start(
                    AgentExecutionStartRequest {
                        prompt: "printf first".to_owned(),
                        ..f.request.clone()
                    },
                    None,
                )
                .await
                .unwrap();
            let (outcome, _) = f.terminal("run-1").await;
            drop(fault);
            assert_eq!(
                failure_message(&outcome),
                "shell_execution.run panicked: test fault at shell_execution.output"
            );

            let _listener_fault = test_fault::arm_times("shell_test.listener", usize::MAX);
            f.integration
                .execution
                .resume(f.resume("run-2", "printf second"), None)
                .await
                .unwrap();
            assert!(is_finished(&f.terminal("run-2").await.0));
            assert!(rows_seen.get() > 0);
            assert!(f.live().iter().any(|row| matches!(
                row,
                ChatMessage::CommandOutput(output) if output.content == "second"
            )));
            f
        }))
        .await;
}

#[tokio::test]
async fn a_panic_before_terminal_delivery_still_settles_the_invocation() {
    LocalSet::new()
        .run_until(with_fixture(|f| async move {
            f.integration.lifecycle.start().await.unwrap();
            let fault = test_fault::arm_once("shell_execution.settle");
            f.integration
                .execution
                .start(
                    AgentExecutionStartRequest {
                        prompt: "printf first".to_owned(),
                        ..f.request.clone()
                    },
                    None,
                )
                .await
                .unwrap();
            tokio::time::timeout(Duration::from_secs(10), f.integration.lifecycle.stop())
                .await
                .expect("the unwound task left its invocation unsettled")
                .unwrap();
            drop(fault);
            assert!(f.ended("run-1").is_none());
            f
        }))
        .await;
}

#[tokio::test]
async fn a_launch_task_dropped_before_its_first_poll_still_releases_and_settles() {
    let local = LocalSet::new();
    let fixture = local.run_until(Fixture::new()).await;
    local
        .run_until(fixture.integration.lifecycle.start())
        .await
        .unwrap();
    let mut request = fixture.request.clone();
    request.context.model = "notes".to_owned();
    let launching = LocalSet::new();
    launching
        .run_until(async {
            let mut start = std::pin::pin!(fixture.integration.execution.start(request, None));
            assert!(futures::poll!(&mut start).is_pending());
            assert_eq!(
                fixture
                    .integration
                    .execution
                    .running_sessions(None)
                    .await
                    .unwrap()
                    .len(),
                1
            );
        })
        .await;
    drop(launching);
    assert!(fixture.ended("run-1").is_none());
    local
        .run_until(async {
            tokio::time::timeout(
                Duration::from_secs(10),
                fixture.integration.lifecycle.stop(),
            )
            .await
            .expect("the dropped task left its invocation unsettled")
            .unwrap();
        })
        .await;
}

async fn wait_for(mut condition: impl FnMut() -> bool) {
    for _ in 0..2_000 {
        if condition() {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    }
    panic!("The command did not reach the expected state");
}
