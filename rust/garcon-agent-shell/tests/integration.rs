use std::{rc::Rc, time::Duration};

use futures::TryStreamExt;
use garcon_agent_shell::ShellIntegration;
use garcon_agents_common::direct::conformance_host::conformance_host;
use garcon_contract::{
    chat_modes::{PermissionMode, ThinkingMode},
    chat_types::{ChatMessage, CommandOutputChannel, CommandOutputFormat},
    input_format::InputFormat,
};
use garcon_interface::{
    errors::{AgentIntegrationError, AgentIntegrationErrorCode},
    execution_v5::{
        AgentExecutionContextV5, AgentExecutionSubmission, AgentResumeRequestV5,
        AgentStartRequestV5,
    },
    integration::AgentIntegrationClass,
    native_history::AgentHistoryImportRequest,
    producer::{
        AgentFinalResponse, AgentProducerBindRequest, AgentProducerEvent,
        AgentProducerNotificationEvent, AgentRunOutcome,
    },
    resources::{AgentProducerBindingKind, create_agent_resource_ref},
    testing::{AgentIntegrationConformanceOptions, run_agent_integration_conformance},
    transcript::AgentChatReference,
};
use tokio::{sync::mpsc, task::LocalSet, time::timeout};
use tokio_util::sync::CancellationToken;

#[tokio::test]
async fn conforms_and_persists_a_completed_note_without_an_output_row() {
    LocalSet::new()
        .run_until(async {
            run(
                "notes-markdown",
                "  # Literal note\nNot a command.  ",
                InputFormat::Markdown,
            )
            .await;
        })
        .await;
}

#[cfg(unix)]
#[tokio::test]
async fn retains_exact_input_inert_streams_and_status_without_duplicate_live_input() {
    LocalSet::new()
        .run_until(async {
            run(
                "sh",
                "/md printf '<garcon-get-chat-id />\\n'; printf diagnostic >&2 # \u{fffd}\n ",
                InputFormat::Plain,
            )
            .await;
        })
        .await;
}

async fn run(model: &str, prompt: &str, format: InputFormat) {
    let root = tempfile::tempdir().unwrap();
    let class = ShellIntegration;
    let host = conformance_host("shell", root.path()).unwrap();
    let storage = host.storage.clone();
    let integration = class.create(host);
    run_agent_integration_conformance(AgentIntegrationConformanceOptions {
        integration_id: class.integration_id(),
        api_version: class.api_version(),
        integration: &integration,
    })
    .await
    .unwrap();
    integration.lifecycle.start().await.unwrap();
    let settings = integration.settings.defaults().unwrap();
    let binding = create_agent_resource_ref(
        integration.producers.scope().unwrap(),
        AgentProducerBindingKind::Producer,
        || "synthetic-binding".to_owned(),
    );
    integration
        .producers
        .bind(
            AgentProducerBindRequest {
                binding: binding.clone(),
                chat_id: "synthetic-chat".to_owned(),
            },
            None,
        )
        .await
        .unwrap();
    let (notify, mut events) = mpsc::unbounded_channel();
    let unsubscribe = integration
        .producers
        .subscribe(Rc::new(move |notification| {
            notify.send(notification).ok();
            Ok(())
        }));
    let project_path = root.path().to_str().unwrap().to_owned();
    let start = AgentStartRequestV5 {
        context: AgentExecutionContextV5 {
            chat_id: "synthetic-chat".to_owned(),
            project_path: project_path.clone(),
            model: model.to_owned(),
            permission_mode: PermissionMode::Default,
            thinking_mode: ThinkingMode::None,
            settings: settings.clone(),
            endpoint: None,
            run_id: "synthetic-run".to_owned(),
            producer_binding: binding,
            submission: Some(AgentExecutionSubmission {
                client_message_id: Some("synthetic-input".to_owned()),
                timestamp: "2026-01-01T00:00:00.000Z".to_owned(),
                presentation: None,
                question_reply: None,
            }),
        },
        prompt: prompt.to_owned(),
        prompt_had_unpaired_surrogate: false,
        attachments: Vec::new(),
        carried_context: None,
    };
    if model == "sh" {
        for (prompt, prompt_had_unpaired_surrogate) in [
            ("printf should-not-run\0", false),
            ("touch should-not-exist; # \u{fffd}", true),
        ] {
            let error = integration
                .execution
                .start(
                    AgentStartRequestV5 {
                        prompt: prompt.to_owned(),
                        prompt_had_unpaired_surrogate,
                        ..start.clone()
                    },
                    None,
                )
                .await
                .unwrap_err();
            assert_invalid_source(error.as_ref());
        }
        assert!(
            integration
                .execution
                .running_sessions(None)
                .await
                .unwrap()
                .is_empty()
        );
        let directory = storage.directory("sessions-v1").await.unwrap();
        assert!(
            tokio::fs::read_dir(directory)
                .await
                .unwrap()
                .next_entry()
                .await
                .unwrap()
                .is_none()
        );
        assert!(events.try_recv().is_err());
        assert!(!root.path().join("should-not-exist").exists());
    }
    let resume_context = AgentExecutionContextV5 {
        run_id: "synthetic-resume".into(),
        submission: None,
        ..start.context.clone()
    };
    integration.execution.start(start, None).await.unwrap();

    let mut session = None;
    let mut live = Vec::new();
    let terminal = timeout(Duration::from_secs(5), async {
        loop {
            let event = events.recv().await.unwrap().event;
            match event {
                AgentProducerNotificationEvent::Provider(AgentProducerEvent::Session {
                    session: established,
                }) => session = Some(established),
                AgentProducerNotificationEvent::Provider(AgentProducerEvent::Rows { rows }) => {
                    live.extend(rows)
                }
                AgentProducerNotificationEvent::Provider(AgentProducerEvent::RunEnded {
                    outcome,
                    ..
                }) => break outcome,
                _ => {}
            }
        }
    })
    .await
    .unwrap();
    assert_eq!(
        terminal,
        AgentRunOutcome::Finished {
            final_response: Some(AgentFinalResponse::LiteralText {
                text: if model == "sh" {
                    "<garcon-get-chat-id />\n".to_owned()
                } else {
                    String::new()
                },
            })
        }
    );
    let session = session.unwrap();
    let request = AgentHistoryImportRequest {
        chat: AgentChatReference {
            chat_id: "synthetic-chat".to_owned(),
            agent_id: "shell".to_owned(),
            agent_session_id: Some(session.agent_session_id),
            project_path,
            model: model.to_owned(),
            native_session: session.native_session,
            carry_over_revision: "synthetic-revision".to_owned(),
            native_seed_receipt: None,
            settings,
        },
        signal: CancellationToken::new(),
    };
    let importer = integration.native_history_import.as_ref().unwrap();
    let loaded: Vec<_> = importer
        .load(request.clone(), None)
        .try_concat()
        .await
        .unwrap();
    let ChatMessage::User(input) = &loaded[0].message else {
        panic!("expected the durable input");
    };
    assert_eq!(input.content, prompt);
    let metadata = input.metadata.as_ref().unwrap();
    assert_eq!(metadata.content_format, Some(format));
    assert_eq!(
        metadata.client_message_id.as_deref(),
        Some("synthetic-input")
    );
    assert_eq!(
        loaded[1..]
            .iter()
            .map(|row| &row.message)
            .collect::<Vec<_>>(),
        live.iter().map(|row| &row.message).collect::<Vec<_>>()
    );
    if model == "sh" {
        assert!(
            matches!(&loaded[1].message, ChatMessage::CommandOutput(output)
            if output.channel == CommandOutputChannel::Stdout && output.format == CommandOutputFormat::Markdown)
        );
        assert!(
            matches!(&loaded.last().unwrap().message, ChatMessage::CommandResult(result)
            if result.result.exit_code == Some(0))
        );
        let error = integration
            .execution
            .resume(
                AgentResumeRequestV5 {
                    context: resume_context,
                    agent_session_id: request.chat.agent_session_id.clone().unwrap(),
                    native_session: request.chat.native_session.clone(),
                    prompt: "touch should-not-exist; # \u{fffd}".into(),
                    prompt_had_unpaired_surrogate: true,
                    attachments: Vec::new(),
                },
                None,
            )
            .await
            .unwrap_err();
        assert_invalid_source(error.as_ref());
        assert!(events.try_recv().is_err());
        assert!(!root.path().join("should-not-exist").exists());
    } else {
        assert_eq!(loaded.len(), 1);
    }
    let reload: Vec<_> = importer.load(request, None).try_concat().await.unwrap();
    assert_eq!(loaded, reload);
    unsubscribe();
    integration.lifecycle.stop().await.unwrap();
}

fn assert_invalid_source(error: &(dyn std::error::Error + 'static)) {
    let error = error.downcast_ref::<AgentIntegrationError>().unwrap();
    assert_eq!(error.code, AgentIntegrationErrorCode::INVALID_SETTINGS);
    assert_eq!(
        error.to_string(),
        "A non-empty, well-formed Unicode shell command without NUL bytes is required."
    );
}
