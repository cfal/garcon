mod managed_route;

use garcon_contract::{
    chat_command_contracts::{ChatStartOrigin, StartChatCommandRequest},
    chat_modes::{PermissionMode, ThinkingMode},
    error_codes::ErrorCode,
};
use garcon_execution::{
    command_ledger::command_ledger_key,
    command_validation_error::CommandValidationError,
    managed_operation::{
        ManagedAttemptFence, ManagedChatStart, ManagedDispatchError, ManagedStartKind,
        dispatch::classify_dispatch_failure,
    },
};
use garcon_interface::resources::ExecutorResult;
use garcon_stores::settings::SettingsStore;

use super::*;

const CHILD: &str = "1111111111111112";
const MISSING: &str = "1111111111111113";
const OVERSIZED: &str = "178372590000007231252";

#[tokio::test]
async fn scheduled_start_of_an_unknown_agent_creates_no_chat() {
    with_chat(async |f| {
        let commands = &f.controller.chats().execution.start_commands;
        let mut input: garcon_execution::start_commands::ChatStartInput =
            garcon_contract::strict_json::decode::<StartChatCommandRequest>(&f.start_input())
                .unwrap()
                .into();
        input.origin = ChatStartOrigin::Scheduled;
        input.agent_id = "unknown-agent".into();
        let failure = commands.submit_start(input).await.unwrap_err();
        assert!(failure.to_string().contains("Unsupported agent"));
        f.assert_child_not_created(CHILD);
    })
    .await;
}

#[tokio::test]
async fn managed_agent_start_refuses_command_mode_without_registering_or_starting_a_chat() {
    LocalSet::new()
        .run_until(async {
            let provider = Rc::new(Provider::default());
            provider.command_model.set(Some(MODEL));
            let f = Fixture::open_using(false, provider).await;
            let start = &f.controller.chats().execution.start_commands;
            let mut input: garcon_execution::start_commands::ChatStartInput =
                garcon_contract::strict_json::decode::<StartChatCommandRequest>(&f.start_input())
                    .unwrap()
                    .into();
            input.origin = ChatStartOrigin::Scheduled;
            let key = command_ledger_key("chat-start", &input.chat_id, &input.client_request_id);
            let error = start
                .submit_managed_start(ManagedChatStart {
                    approved_project_path: input.project_path.clone(),
                    script_profile: Default::default(),
                    script_permissions: None,
                    input,
                    turn_id: "synthetic-managed-start".into(),
                    kind: ManagedStartKind::Agent,
                    fence: ManagedAttemptFence::new(),
                })
                .await
                .unwrap_err();
            assert_eq!(
                error.downcast_ref::<CommandValidationError>().unwrap().code,
                ErrorCode::VALIDATION_FAILED
            );
            assert!(error.to_string().contains("literal command mode"));
            let record = start.ledger.get_record(&key).await;
            assert!(record.is_none());
            assert!(matches!(
                classify_dispatch_failure(record.as_ref(), error),
                ManagedDispatchError::Refused(_)
            ));
            f.assert_child_not_created(CHILD);
            assert_eq!(f.provider.start_count.get(), 0);
            f.close().await;
        })
        .await;
}

#[tokio::test]
async fn managed_start_rechecks_the_approved_alias_before_registering_a_chat() {
    with_chat(async |f| {
        let start = &f.controller.chats().execution.start_commands;
        let mut input: garcon_execution::start_commands::ChatStartInput =
            garcon_contract::strict_json::decode::<StartChatCommandRequest>(&f.start_input())
                .unwrap()
                .into();
        input.origin = ChatStartOrigin::Scheduled;
        input.project_path = "/alias".into();
        let key = command_ledger_key("chat-start", &input.chat_id, &input.client_request_id);
        f.provider
            .project_resolutions
            .borrow_mut()
            .extend(["/approved".into(), "/retargeted".into()]);
        let failure = start
            .submit_managed_start(ManagedChatStart {
                input,
                approved_project_path: "/approved".into(),
                script_profile: Default::default(),
                script_permissions: None,
                turn_id: "synthetic-project-start".into(),
                kind: ManagedStartKind::Agent,
                fence: ManagedAttemptFence::new(),
            })
            .await
            .unwrap_err();
        assert_eq!(
            failure
                .downcast_ref::<CommandValidationError>()
                .unwrap()
                .code,
            ErrorCode::PROJECT_PATH_CHANGED
        );
        let record = start.ledger.get_record(&key).await;
        assert!(record.is_some());
        assert!(matches!(
            classify_dispatch_failure(record.as_ref(), failure),
            ManagedDispatchError::Refused(_)
        ));
        assert!(f.provider.project_resolutions.borrow().is_empty());
        f.assert_child_not_created(CHILD);
        assert_eq!(f.provider.start_count.get(), 0);
    })
    .await;
}

impl Fixture {
    fn start_input(&self) -> Value {
        json!({"origin":"interactive","clientRequestId":"start-request","clientMessageId":"start-message",
            "chatId":CHILD,"agentId":AGENT,"projectPath":self._root.path(),"model":MODEL,
            "agentSettings":settings(),"title":"Synthetic child","command":"Initial prompt"})
    }

    fn startup_preferences(&self) -> Rc<SettingsStore> {
        self.controller
            .chats()
            .execution
            .start_commands
            .settings
            .clone()
    }

    fn assert_child_not_created(&self, chat: &str) {
        assert!(!self.controller.chats().registry().has_chat(chat));
        assert!(
            self.startup_preferences()
                .snapshot()
                .recent_agent_settings
                .is_empty()
        );
    }

    async fn reject_start(
        &self,
        input: Value,
        expected_status: u16,
        code: &str,
        message: Option<&str>,
    ) {
        let (status, _, body) = self.http("POST", "start", input).await;
        assert_eq!(status, expected_status, "{body}");
        assert_eq!(body["errorCode"], code);
        if let Some(message) = message {
            assert_eq!(body["error"], message);
        }
        self.assert_child_not_created(CHILD);
        assert_eq!(self.provider.start_count.get(), 0);
    }
}

async fn with_chat(check: impl AsyncFnOnce(&Fixture)) {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::open(false).await;
            check(&f).await;
            f.close().await;
        })
        .await;
}

#[tokio::test]
async fn delayed_deletion_settles_only_the_removed_chats_command_receipts() {
    use garcon_execution::command_ledger::{InterruptionReason, command_ledger_key};
    use garcon_interface::producer::AgentRunOutcome;

    with_chat(async |f| {
        timeout(WAIT, async {
            let surface = f.controller.chats();
            let wiring = surface.wiring_for_test();
            let commands = &surface.execution.start_commands.ledger;
            let finish = |run_id: String| {
                surface
                    .execution
                    .runtime
                    .registry
                    .runtime_sessions()
                    .producer(CHAT)
                    .unwrap()
                    .sink()
                    .publish(AgentProducerEvent::RunEnded {
                        run_id,
                        outcome: AgentRunOutcome::Finished {
                            final_response: None,
                        },
                        working_directory: None,
                    })
                    .unwrap();
            };
            let (entered, holding) = oneshot::channel();
            let (release, held) = oneshot::channel();
            wiring.schedule_chat_task_for_test(CHAT, async move {
                entered.send(()).unwrap();
                held.await.unwrap();
                Ok(())
            });
            holding.await.unwrap();

            let (old_entered, old_launch) = oneshot::channel();
            f.provider.start.set(Some(old_entered));
            let (status, _, old) = f
                .http(
                    "POST",
                    "run",
                    json!({
                        "chatId":CHAT,"transcriptViewId":f.view.as_str(),"command":"Old prompt",
                        "clientRequestId":"old-run-request","clientMessageId":"old-run-message",
                    }),
                )
                .await;
            assert_eq!(status, 202, "{old}");
            let old_run = old_launch.await.unwrap().run;
            assert_eq!(old["turnId"], old_run);
            let signal = CancellationToken::new();
            let mut old_receipt = std::pin::pin!(commands.wait_for_turn_terminal(
                CHAT,
                &old_run,
                &signal,
                || "old receipt cancelled",
            ));
            finish(old_run.clone());
            f.ledger.capture_after_commit_dispatch(CHAT, || ()).await;
            assert!(matches!(
                f.rows(CHAT).unwrap().last().unwrap().data,
                LedgerRowData::RunEnded {
                    outcome: RunOutcome::Finished,
                    ..
                }
            ));
            let mut old_fanout = std::pin::pin!(wiring.capture_commit_fanout(CHAT));
            assert!(futures::poll!(&mut old_fanout).is_pending());
            assert!(futures::poll!(&mut old_receipt).is_pending());

            let (status, _, deleted) = http_runs::request_response_at(
                &f.controller,
                "DELETE",
                "/fixture/api/v1/chats",
                &json!({"chatId":CHAT}).to_string(),
            )
            .await;
            assert_eq!(status, 200, "{deleted}");
            assert!(!surface.registry().has_chat(CHAT));
            surface.ownership.wait_for_provider_cleanup().await;
            assert!(!surface.ownership.has_pending(CHAT));
            assert!(futures::poll!(&mut old_receipt).is_pending());

            let (new_entered, new_launch) = oneshot::channel();
            f.provider.start.set(Some(new_entered));
            let mut input = f.start_input();
            input["chatId"] = json!(CHAT);
            input["title"] = json!("Replacement chat");
            let mut successor = std::pin::pin!(f.http("POST", "start", input));
            let new_run = tokio::select! {
                new = new_launch => new.unwrap().run,
                reply = &mut successor => panic!("start replied before provider entry: {reply:?}"),
            };
            assert_ne!(new_run, old_run);
            assert_eq!(
                f.ledger.active_run_id(CHAT).as_deref(),
                Some(new_run.as_str())
            );
            assert!(futures::poll!(&mut successor).is_pending());
            release.send(()).unwrap();
            let (status, _, reply) = successor.await;
            assert_eq!(status, 202, "{reply}");
            assert_eq!(reply["turnId"], new_run);
            old_fanout.await;
            wiring.capture_commit_fanout(CHAT).await;
            assert!(f.execution().owns_execution(CHAT));
            assert_eq!(
                f.ledger.active_run_id(CHAT).as_deref(),
                Some(new_run.as_str())
            );

            let old = old_receipt.await.unwrap().unwrap();
            assert_eq!(
                old.interruption_reason(),
                Some(&InterruptionReason::ChatDeleted)
            );
            let new = commands
                .get_record(&command_ledger_key("chat-start", CHAT, "start-request"))
                .await
                .unwrap();
            assert_eq!(new.turn_id.as_deref(), Some(new_run.as_str()));
            assert_eq!(
                new.interruption_reason(),
                None,
                "old deletion reached the live successor's receipt"
            );
            assert!(new.public_terminal_at().is_none());

            let new_receipt = commands.wait_for_turn_terminal(
                CHAT,
                &new_run,
                &signal,
                || "new receipt cancelled",
            );
            finish(new_run.clone());
            let settled = new_receipt.await.unwrap().unwrap();
            assert_eq!(settled.turn_id.as_deref(), Some(new_run.as_str()));
            assert_eq!(settled.status, CommandLedgerStatus::Finished);
            assert_eq!(settled.interruption_reason(), None);
            assert!(settled.public_terminal_at().is_some());
            assert_eq!(commands.get_turn_record(CHAT, &old_run).await.unwrap(), old);
        })
        .await
        .expect("same-ID recreation did not cross the held publication queue");
    })
    .await;
}

#[tokio::test]
async fn rejects_a_nonexistent_parent_before_creating_the_child() {
    with_chat(async |f| {
        let mut input = f.start_input();
        input["parentChatId"] = json!(MISSING);
        input["origin"] = json!("cli");
        f.reject_start(
            input,
            404,
            "SESSION_NOT_FOUND",
            Some(&format!("Parent chat not found: {MISSING}")),
        )
        .await;
        f.assert_no_view(CHILD);
    })
    .await;
}

#[tokio::test]
async fn rejects_missing_agents_instead_of_defaulting_to_claude() {
    with_chat(async |f| {
        let mut input = f.start_input();
        input.as_object_mut().unwrap().remove("agentId");
        f.reject_start(input, 400, "VALIDATION_FAILED", Some("agentId is required"))
            .await;
    })
    .await;
}

#[tokio::test]
async fn rejects_unsupported_agents_instead_of_defaulting_to_claude() {
    with_chat(async |f| {
        let mut input = f.start_input();
        input["agentId"] = json!("unknown-provider");
        input["agentSettings"]["ownerId"] = json!("unknown-provider");
        f.reject_start(
            input,
            400,
            "UNSUPPORTED_AGENT",
            Some("Unsupported agent: unknown-provider"),
        )
        .await;
    })
    .await;
}

#[tokio::test]
async fn rejects_the_removed_options_bag_instead_of_silently_dropping_it() {
    with_chat(async |f| {
        let mut input = f.start_input();
        input["options"] = json!({"images":[]});
        f.reject_start(
            input,
            400,
            "VALIDATION_FAILED",
            Some("options is not supported"),
        )
        .await;
    })
    .await;
}

#[tokio::test]
async fn requires_request_and_message_identity() {
    with_chat(async |f| {
        for field in ["clientRequestId", "clientMessageId"] {
            let mut input = f.start_input();
            input.as_object_mut().unwrap().remove(field);
            f.reject_start(
                input,
                400,
                "VALIDATION_FAILED",
                Some(&format!("{field} is required")),
            )
            .await;
        }
    })
    .await;
}

#[tokio::test]
async fn rejects_oversized_numeric_chat_ids_before_persistence() {
    with_chat(async |f| {
        let mut input = f.start_input();
        input["chatId"] = json!(OVERSIZED);
        f.reject_start(input, 400, "VALIDATION_FAILED", None).await;
        f.assert_child_not_created(OVERSIZED);
    })
    .await;
}

#[tokio::test]
async fn rejects_image_attachments_when_the_selected_factory_model_does_not_support_images() {
    LocalSet::new().run_until(async {
        let root = tempfile::tempdir().unwrap();
        let base = root.path().to_str().unwrap().to_owned();
        let mut config = config(root.path());
        config.auth_disabled = true;
        config.project_base_path.clone_from(&base);
        let provider = Rc::new(Provider::default());
        provider.catalog_model.set(Some(("glm-5", false)));
        let controller = Controller::start_with_test_local(config, Rc::new(Local::for_agent(base, &provider, "factory")))
            .await.unwrap();
        let (status, _, body) = http_runs::request(&controller, "POST", "start", json!({
            "origin":"interactive", "clientRequestId":"start-request", "clientMessageId":"start-message",
            "chatId":CHILD, "agentId":"factory", "projectPath":root.path(), "model":"glm-5",
            "agentSettings":{"ownerId":"factory","schemaVersion":1,"values":{}},
            "command":"Review the synthetic diagram",
            "images":[{"data":"data:image/png;base64,abc","name":"diagram.png"}],
        })).await;
        assert_eq!(status, 422, "{body}");
        assert_eq!(body["errorCode"], "UNSUPPORTED_AGENT");
        assert_eq!(body["error"], "Attachments unsupported for agent: factory");
        assert!(!controller.chats().registry().has_chat(CHILD));
        assert_eq!(provider.start_count.get(), 0);
        controller.shutdown().await.unwrap();
    }).await;
}

#[tokio::test]
async fn accepts_a_scalar_parent_id_and_records_server_authored_delegation_parentage() {
    with_chat(async |f| {
        let mut input = f.start_input();
        input["parentChatId"] = json!(CHAT);
        input["origin"] = json!("cli");
        let (status, _, body) = f.http("POST", "start", input).await;
        assert_eq!(status, 202, "{body}");
        assert_eq!(body["chat"]["id"], CHILD);
        assert_eq!(body["chat"]["parentChatId"], CHAT);
        assert_eq!(body["chat"]["lineage"], Value::Null);
        let child = f.controller.chats().registry().get_chat(CHILD).unwrap();
        assert_eq!(
            child.parent_chat_id.as_ref().map(ChatId::as_str),
            Some(CHAT)
        );
        assert!(child.lineage.is_none());
    })
    .await;
}

#[tokio::test]
async fn records_startup_recents_after_the_agent_session_starts() {
    with_chat(async |f| {
        let preferences = f.startup_preferences();
        let during_launch = preferences.clone();
        let durable = f.store.clone();
        let project = f._root.path().to_str().unwrap().to_owned();
        f.provider.before_start.set(Some(Box::new(move |request| {
            assert!(during_launch.snapshot().recent_agent_settings.is_empty());
            assert_eq!(request.context.project_path, project);
            assert_eq!(request.context.chat_id, CHILD);
            assert_eq!(request.prompt, "Initial prompt");
            let rows = durable.current_rows(CHILD).unwrap();
            assert!(rows.iter().any(|row| matches!(&row.data,
                LedgerRowData::UserInput { detail }
                    if detail.client_message_id.as_deref() == Some("start-message")
                        && detail.message.content == "Initial prompt"
            )));
            Ok(())
        })));
        let (status, _, body) = f.http("POST", "start", f.start_input()).await;
        assert_eq!(status, 202, "{body}");
        assert_eq!(body["commandType"], "chat-start");
        assert_eq!(body["clientRequestId"], "start-request");
        assert_eq!(f.provider.start_count.get(), 1);
        let saved = preferences.snapshot();
        let [recent] = saved.recent_agent_settings.as_slice() else {
            panic!("expected one startup selection");
        };
        assert_eq!(recent.agent_id.as_str(), AGENT);
        assert_eq!(recent.model, MODEL);
        assert!(recent.api_provider_id.is_none());
        assert!(recent.model_endpoint_id.is_none());
        assert!(recent.model_protocol.is_none());
    })
    .await;
}

#[tokio::test]
async fn a_start_by_alias_can_be_retried_after_the_alias_changes() {
    with_chat(async |f| {
        let catalog = async |method: &str, body: Value| {
            let (status, _, reply) = http_runs::request_response_at(
                &f.controller,
                method,
                "/fixture/api/v1/preambles",
                &body.to_string(),
            )
            .await;
            assert!((200..300).contains(&status), "{status} {reply}");
            garcon_js::json::from_str::<Value>(&reply).unwrap()
        };
        let mut prompt = json!({"title":"Review","enabled":false,"snippetShortName":"review",
            "content":"Check {{arguments}} in {{project_path}} \\{{arguments}}",
            "defaultArguments":"the changes","scope":{"type":"global"}});
        let store = f
            .controller
            .chats()
            .execution
            .start_commands
            .preambles
            .store
            .clone();
        catalog(
            "POST",
            json!({"expectedRevision":store.revision(),"preamble":prompt}),
        )
        .await;
        let id = store.resolve_reference("review").unwrap();
        let project = f._root.path().display().to_string();
        f.provider.before_start.set(Some(Box::new(move |request| {
            let expected = format!("Check the changes in {project} {{{{arguments}}}}");
            assert!(request.prompt.contains(&expected), "{}", request.prompt);
            Ok(())
        })));
        let mut input = f.start_input();
        input["orderedPreambleIds"] = json!(["REVIEW"]);
        let (status, _, body) = f.http("POST", "start", input.clone()).await;
        assert_eq!(status, 202, "{body}");
        assert_eq!(
            f.controller
                .chats()
                .registry()
                .get_chat(CHILD)
                .unwrap()
                .preamble_selection
                .ordered_preamble_ids,
            [id.as_str()]
        );
        for renamed in [false, true] {
            if renamed {
                prompt["snippetShortName"] = json!("other");
                catalog(
                    "PUT",
                    json!({"expectedRevision":store.revision(),"id":id,"preamble":prompt}),
                )
                .await;
            }
            let (status, _, again) = f.http("POST", "start", input.clone()).await;
            assert_eq!(status, 202, "renamed {renamed}: {again}");
            assert_eq!(again["status"], "duplicate");
            assert_eq!(again["turnId"], body["turnId"]);
        }
        assert_eq!(f.provider.start_count.get(), 1);
    })
    .await;
}

#[tokio::test]
async fn publishes_session_creation_before_start_releases_its_reservation() {
    with_chat(async |f| {
        use super::transcript_publication::Browser;

        timeout(WAIT, async {
            let mut browser = Browser::connect(&f.controller).await;
            browser
                .send(json!({"type":"ws-ping","clientRequestId":"ready","sentAt":0}))
                .await;
            browser.next_matching(&["ws-pong"]).await;
            let (entered, launching) = oneshot::channel();
            let (release, held) = oneshot::channel();
            f.provider.start.set(Some(entered));
            f.provider.start_release.set(Some(held));
            let watch = async {
                let mut frames = Vec::new();
                assert_eq!(launching.await.unwrap().chat, CHILD);
                release.send(()).unwrap();
                while frames.len() < 5 {
                    let frame = browser
                        .next_matching(&[
                            "chat-messages",
                            "chat-session-created",
                            "chat-processing-updated",
                        ])
                        .await;
                    if frame["chatId"] == CHILD {
                        if frame["type"] == "chat-processing-updated" {
                            assert_eq!(frame["phase"], "running");
                        }
                        frames.push(frame);
                    }
                }
                assert_eq!(
                    frames
                        .iter()
                        .map(|frame| frame["type"].as_str().unwrap())
                        .collect::<Vec<_>>(),
                    [
                        "chat-processing-updated",
                        "chat-messages",
                        "chat-messages",
                        "chat-session-created",
                        "chat-processing-updated",
                    ],
                    "session creation must precede reservation release processing",
                );
                assert_eq!(frames[1]["firstOrdinal"], 1);
                assert_eq!(frames[2]["firstOrdinal"], 2);
            };
            let ((status, _, body), ()) =
                tokio::join!(f.http("POST", "start", f.start_input()), watch);
            assert_eq!(status, 202, "{body}");
        })
        .await
        .unwrap();
    })
    .await;
}

#[tokio::test]
async fn keeps_a_successfully_started_chat_when_startup_preference_recording_fails() {
    with_chat(async |f| {
        let destination = f._root.path().join("workspace/project-settings.json");
        let backup = destination.with_extension("backup");
        let file = destination.clone();
        let saved = backup.clone();
        f.provider.before_start.set(Some(Box::new(move |_| {
            if file.is_file() {
                std::fs::rename(&file, &saved).unwrap();
            }
            std::fs::create_dir(file).unwrap();
            Ok(())
        })));
        let (status, _, body) = f.http("POST", "start", f.start_input()).await;
        std::fs::remove_dir(&destination).unwrap();
        if backup.is_file() {
            std::fs::rename(backup, destination).unwrap();
        }
        assert_eq!(status, 202, "{body}");
        assert_eq!(body["success"], true);
        assert!(f.controller.chats().registry().has_chat(CHILD));
        assert!(
            f.startup_preferences()
                .snapshot()
                .recent_agent_settings
                .is_empty()
        );
        assert_eq!(f.provider.start_count.get(), 1);
    })
    .await;
}

#[tokio::test]
async fn returns_a_start_receipt_location_under_the_incoming_http_mount() {
    with_chat(async |f| {
        let (status, headers, body) = f.http("POST", "start", f.start_input()).await;
        assert_eq!(status, 202, "{body}");
        let turn = body["turnId"].as_str().unwrap();
        assert_eq!(
            http_runs::location(&headers),
            format!(
                "{}/turn-receipt?chatId={CHILD}&turnId={turn}",
                http_runs::ROUTES
            )
        );
    })
    .await;
}

#[tokio::test]
async fn discards_the_attempted_defaults_when_agent_startup_fails() {
    with_chat(async |f| {
        let preferences = f.startup_preferences();
        let before = preferences.snapshot().execution_defaults.clone();
        f.provider
            .before_start
            .set(Some(Box::new(|_| Err("synthetic launch failure".into()))));
        let (status, _, body) = f.http("POST", "start", f.start_input()).await;
        assert_eq!(status, 500, "{body}");
        assert_eq!(body["error"], "Internal server error");
        assert_eq!(f.provider.start_count.get(), 1);
        f.assert_child_not_created(CHILD);
        let saved = preferences.snapshot();
        assert_eq!(saved.execution_defaults, before);
        assert!(!saved.normal_chat_ids.iter().any(|chat| chat == CHILD));
        let record = f
            .controller
            .chats()
            .execution
            .runtime
            .command_ledger
            .get_record(&format!("chat-start:{CHILD}:start-request"))
            .await
            .unwrap();
        assert_eq!(record.status, CommandLedgerStatus::Failed);
        let database = f
            ._root
            .path()
            .join("workspace/transcript-ledgers")
            .join(CHILD)
            .join("ledger-v4.sqlite");
        if database.try_exists().unwrap() {
            let connection = rusqlite::Connection::open_with_flags(
                database,
                rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
            )
            .unwrap();
            let sessions: i64 = connection
                .query_row(
                    "SELECT count(*) FROM transcript_rows WHERE kind = 'session'",
                    [],
                    |row| row.get(0),
                )
                .unwrap();
            assert_eq!(sessions, 0);
        }
    })
    .await;
}

#[tokio::test]
async fn managed_definite_start_rejection_retires_the_writer_before_same_id_reuse() {
    use super::transcript_publication::Browser;
    use garcon_chats::store::ChatRegistry;
    use garcon_execution::listener_dispatch::ListenerWork;
    use garcon_ledger::{
        service::TranscriptCommitEvent,
        storage_gate::{IoKind, Recorder},
        store::{LedgerAdmissionError, LedgerKeyError},
    };
    use rusqlite::{Connection, OpenFlags};

    LocalSet::new().run_until(async {
        let root = tempfile::tempdir().unwrap();
        let recorder = Recorder::install(root.path());
        let _loop_marker = recorder.mark_controller_loop();
        let resources = ControllerResources::default();
        let f = Fixture::open_with_resources(root, false,
            Rc::new(Provider::default()), None, None, resources).await;
        let surface = f.controller.chats();
        let runtime = surface.execution.runtime.registry.clone();
        let registry = surface.registry();
        let path = f.db.parent().unwrap().with_file_name(CHILD).join("ledger-v4.sqlite");
        let mut browser = Browser::connect(&f.controller).await;
        browser.send(json!({"type":"ws-ping","clientRequestId":"managed-start-ready","sentAt":0})).await;
        assert_eq!(timeout(WAIT, browser.next_matching(&["ws-pong"])).await.unwrap()["clientRequestId"], "managed-start-ready");
        let mut close = f.store.hold_next_physical_close_for_test(CHILD).unwrap();
        let (starting, begun) = oneshot::channel();
        f.provider.before_start.set(Some(Box::new({
            let ledger = f.ledger.clone();
            let store = f.store.clone();
            let runtime = runtime.clone();
            move |request| {
                let run = &request.context.run_id;
                assert_eq!(request.context.chat_id, CHILD);
                assert_eq!(ledger.active_run_id(CHILD).as_ref(), Some(run));
                let producer = runtime.runtime_sessions().producer(CHILD).unwrap();
                assert!(!producer.closed());
                let key = store.capture_chat_key(CHILD).unwrap();
                let view = store.existing_current_view(CHILD).unwrap().unwrap().view_id;
                starting.send((run.clone(), key, view, producer)).ok().unwrap();
                Err("synthetic definite managed launch rejection".into())
            }
        })));
        let (entered, committed) = oneshot::channel();
        let (release, held) = oneshot::channel();
        let (settled, listener_released) = oneshot::channel();
        let gate = Cell::new(Some((entered, held, settled)));
        let _listener = runtime.subscribe_transcript_commits(Rc::new(move |event| {
            if let TranscriptCommitEvent::RunEnded { chat_id, run_id, row, .. } = event.as_ref()
                && chat_id == CHILD
                && let Some((entered, held, settled)) = gate.take()
            {
                assert!(matches!(row.data, LedgerRowData::RunEnded { outcome: RunOutcome::Failed, .. }));
                entered.send((run_id.clone(), row.ordinal)).unwrap();
                return ListenerWork::Pending(Box::pin(async move {
                    held.await?;
                    settled.send(()).unwrap();
                    Ok(())
                }));
            }
            ListenerWork::Synchronous(Ok(()))
        }));

        let replied = Cell::new(false);
        let (reply, (turn, key, old_view, stalled)) = tokio::join!(async {
            let reply = f.http("POST", "start", f.start_input()).await;
            replied.set(true);
            reply
        }, async {
            let (turn, key, view, producer) = timeout(WAIT, begun).await.expect("provider did not observe begin_run").unwrap();
            let (failed, ordinal) = timeout(WAIT, committed).await.expect("rejection did not commit its terminal row").unwrap();
            assert_eq!(failed, turn);
            let read = Connection::open_with_flags(&path, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
            garcon_ledger::ledger_inspection::attach_tail_rows(&read).unwrap();
            let outcome: String = read.query_row("SELECT json_extract(payload_json, '$.value.outcome') FROM ledger_rows WHERE view_id = ? AND ordinal = ? AND kind = 'run-ended'",
                (view.as_str(), i64::try_from(ordinal).unwrap()), |row| row.get(0)).unwrap();
            assert_eq!(outcome, "failed");
            read.close().unwrap();
            timeout(WAIT, async {
                loop {
                    let event = browser.next_matching(&["chat-messages", "chat-session-deleted", "agent-run-failed"]).await;
                    if event["chatId"] != CHILD { continue; }
                    assert_eq!(event["type"], "chat-messages", "terminal or deletion overtook its row: {event}");
                    if event["turnId"] == turn && event["lastOrdinal"] == ordinal { break; }
                }
            }).await.expect("the committed terminal row did not fan out");
            timeout(WAIT, async {
                loop {
                    let event = browser.next_matching(&["chat-session-deleted", "agent-run-failed"]).await;
                    if event["chatId"] == CHILD {
                        assert_eq!(event["type"], "chat-session-deleted", "failure overtook registry removal: {event}");
                        break;
                    }
                }
            }).await.expect("registry removal did not follow the terminal row");
            release.send(()).unwrap();
            timeout(WAIT, listener_released).await.expect("commit listener did not resume").unwrap();
            timeout(WAIT, async {
                loop {
                    match f.store.capture_chat_key(CHILD) {
                        Err(LedgerKeyError::Admission(LedgerAdmissionError::Retired)) => break,
                        Ok(found) => assert_eq!(found, key),
                        Err(error) => panic!("Unexpected key state before physical retirement: {error}"),
                    }
                    tokio::task::yield_now().await;
                }
            }).await.expect("compensation did not reach keyed retirement");
            assert!(!registry.has_chat(CHILD));
            let disk = ChatRegistry::open(registry.path().parent().unwrap()).await.unwrap();
            assert!(!disk.has_chat(CHILD), "removal had not committed to the registry on disk");
            assert!(path.is_file());
            assert!(!replied.get());
            eprintln!("begin_run, definite rejection, committed terminal, listener released, durable removal and Retired key witnessed");

            let stalled = match timeout(Duration::from_secs(2), close.entered()).await {
                Ok(entered) => {
                    entered.unwrap();
                    assert!(producer.closed(), "physical close began before the failed lease retired");
                    assert!(!replied.get());
                    close.release();
                    false
                }
                Err(_) => {
                    assert!(!producer.closed(), "physical close stalled after the producer already retired");
                    assert!(!replied.get());
                    assert!(recorder.take_io().is_empty());
                    drop(close);
                    producer.close().unwrap();
                    true
                }
            };
            (turn, key, view, stalled)
        });
        assert_eq!(reply.0, 500, "{}", reply.2);
        if stalled {
            f.close().await;
            panic!("compensation waited on its own live producer after durable removal; explicitly closing that lease unblocked the HTTP 500");
        }
        let receipts = recorder.take_io();
        let [receipt] = receipts.as_slice() else { panic!("expected one physical close receipt") };
        assert_eq!(receipt.kind, IoKind::PhysicalClose);
        assert!(receipt.success && !receipt.entered_on_loop);
        assert!(!path.parent().unwrap().exists());
        let record = surface.execution.start_commands.ledger.get_record(&format!("chat-start:{CHILD}:start-request")).await.unwrap();
        assert_eq!(record.status, CommandLedgerStatus::Failed);
        assert_eq!(record.turn_id.as_deref(), Some(turn.as_str()));

        f.ledger.drain_commit_notifications().await;
        browser.send(json!({"type":"ws-ping","clientRequestId":"managed-start-finished","sentAt":0})).await;
        let mut tail = Vec::new();
        timeout(WAIT, async {
            loop {
                let event = browser.next_matching(&["chat-processing-updated", "chat-activity-updated", "agent-run-failed", "agent-run-finished", "ws-pong"]).await;
                if event["type"] == "ws-pong" {
                    assert_eq!(event["clientRequestId"], "managed-start-finished");
                    break;
                }
                if event["chatId"] == CHILD { tail.push(event); }
            }
        }).await.expect("terminal delivery did not settle");
        let [idle, failure] = tail.as_slice() else { panic!("expected idle followed by exactly one terminal: {tail:?}") };
        assert_eq!(idle["type"], "chat-processing-updated");
        assert_eq!(idle["phase"], Value::Null);
        assert_eq!(failure["type"], "agent-run-failed");
        assert_eq!(failure["turnId"], turn);
        assert_eq!(failure["clientRequestId"], "start-request");
        assert_eq!(failure["error"], "synthetic definite managed launch rejection");

        let (started, launched) = oneshot::channel();
        f.provider.start.set(Some(started));
        let mut next = f.start_input();
        next["clientRequestId"] = json!("same-id-request");
        next["clientMessageId"] = json!("same-id-message");
        next["command"] = json!("Synthetic clean successor");
        let (status, _, reply) = f.http("POST", "start", next).await;
        assert_eq!(status, 202, "{reply}");
        assert_eq!(timeout(WAIT, launched).await.unwrap().unwrap().chat, CHILD);
        let successor = f.store.capture_chat_key(CHILD).unwrap();
        assert_ne!(key, successor);
        let pin = f.store.pin_installed(&successor).unwrap();
        let new_view = f.store.current_view_for_pin(&successor, &pin).unwrap().unwrap().view_id;
        assert_ne!(old_view, new_view);
        let db = Connection::open_with_flags(&path, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
        garcon_ledger::ledger_inspection::attach_tail_rows(&db).unwrap();
        let evidence: (i64, i64) = db.query_row("SELECT count(*) FILTER (WHERE view_id = ? AND client_message_id = 'same-id-message'), count(*) FILTER (WHERE view_id = ? OR kind = 'run-ended') FROM ledger_rows",
            (new_view.as_str(), old_view.as_str()), |row| Ok((row.get(0)?, row.get(1)?))).unwrap();
        assert_eq!(evidence, (1, 0));
        db.close().unwrap();
        drop(pin);
        f.close().await;
    }).await;
}

#[tokio::test]
async fn definite_start_rejection_publishes_one_terminal_after_compensation() {
    use super::transcript_publication::Browser;
    use garcon_execution::listener_dispatch::ListenerWork;
    use garcon_ledger::service::TranscriptCommitEvent;

    with_chat(async |f| {
        let mut browser = Browser::connect(&f.controller).await;
        browser
            .send(json!({"type":"ws-ping","clientRequestId":"ready","sentAt":0}))
            .await;
        browser.next_matching(&["ws-pong"]).await;

        let mut other = Browser::connect(&f.controller).await;
        let (entered, committed) = oneshot::channel();
        let (release, held) = oneshot::channel();
        let gate = Cell::new(Some((entered, held)));
        let _hold = f
            .controller
            .chats()
            .execution
            .runtime
            .registry
            .subscribe_transcript_commits(Rc::new(move |event| {
                if let TranscriptCommitEvent::RunEnded {
                    chat_id,
                    run_id,
                    row,
                    ..
                } = event.as_ref()
                    && chat_id == CHILD
                    && let Some((entered, held)) = gate.take()
                {
                    assert!(matches!(
                        row.data,
                        LedgerRowData::RunEnded {
                            outcome: RunOutcome::Failed,
                            ..
                        }
                    ));
                    entered.send(run_id.clone()).unwrap();
                    return ListenerWork::Pending(Box::pin(async move {
                        held.await?;
                        Ok(())
                    }));
                }
                ListenerWork::Synchronous(Ok(()))
            }));
        f.provider.before_start.set(Some(Box::new(|_| {
            Err("synthetic definite launch rejection".into())
        })));

        timeout(WAIT, async {
            let (reply, turn) = tokio::join!(f.http("POST", "start", f.start_input()), async {
                let turn = committed.await.unwrap();
                let mut activity = Vec::new();
                let mut saw_terminal_row = false;
                loop {
                    let event = browser
                        .next_matching(&[
                            "chat-messages",
                            "chat-activity-updated",
                            "chat-session-deleted",
                            "agent-run-failed",
                            "agent-run-finished",
                        ])
                        .await;
                    if event["chatId"] != CHILD {
                        continue;
                    }
                    match event["type"].as_str().unwrap() {
                        "chat-messages" if event["turnId"] == turn => {
                            saw_terminal_row = true;
                            other.send(json!({"type":"ws-ping","clientRequestId":"during-compensation","sentAt":0})).await;
                            let pong = other.next_matching(&["ws-pong"]).await;
                            assert_eq!(pong["clientRequestId"], "during-compensation");
                            let unrelated = super::super::ticket_exchange(f.controller.address, "GET", "/tickets/bootstrap", "").await;
                            assert!(unrelated.starts_with("HTTP/1.1 200 "), "{unrelated}");
                        },
                        "chat-messages" => {}
                        "chat-activity-updated" => activity.push(event["activityStatus"].clone()),
                        "chat-session-deleted" => break,
                        _ => panic!("terminal preceded compensation: {event}"),
                    }
                }
                activity.dedup();
                assert_eq!(activity, [json!("working")]);
                assert!(saw_terminal_row, "compensation overtook the committed row");
                assert!(!f.controller.chats().registry().has_chat(CHILD));
                release.send(()).unwrap();
                turn
            });
            assert_eq!(reply.0, 500, "{}", reply.2);
            f.ledger.drain_commit_notifications().await;
            browser
                .send(json!({"type":"ws-ping","clientRequestId":"after-failure","sentAt":0}))
                .await;
            let mut tail = Vec::new();
            loop {
                let event = browser
                    .next_matching(&[
                        "chat-processing-updated",
                        "chat-activity-updated",
                        "agent-run-failed",
                        "agent-run-finished",
                        "ws-pong",
                    ])
                    .await;
                if event["type"] == "ws-pong" {
                    break;
                }
                if event["chatId"] == CHILD {
                    tail.push(event);
                }
            }
            assert_eq!(
                tail.len(),
                2,
                "expected idle and one committed failure, with no activity for a deleted chat: {tail:?}"
            );
            assert_eq!(tail[0]["type"], "chat-processing-updated");
            assert_eq!(tail[0]["phase"], Value::Null);
            assert_eq!(tail[1]["type"], "agent-run-failed");
            assert_eq!(tail[1]["turnId"], turn);
            assert_eq!(tail[1]["clientRequestId"], "start-request");
            assert_eq!(tail[1]["error"], "synthetic definite launch rejection");
        })
        .await
        .unwrap();
    })
    .await;
}

#[tokio::test]
async fn a_late_start_rejection_keeps_the_committed_completion_after_compensation() {
    use super::transcript_publication::Browser;
    use garcon_execution::listener_dispatch::ListenerWork;
    use garcon_interface::producer::AgentRunOutcome;
    use garcon_ledger::service::TranscriptCommitEvent;

    for (provider_outcome, stored_outcome, expected) in [
        (
            AgentRunOutcome::Finished {
                final_response: None,
            },
            RunOutcome::Finished,
            "finished",
        ),
        (
            AgentRunOutcome::Interrupted,
            RunOutcome::Interrupted,
            "interrupted",
        ),
    ] {
        with_chat(async |f| {
            timeout(WAIT, async {
                let mut browser = Browser::connect(&f.controller).await;
                browser
                    .send(json!({"type":"ws-ping","clientRequestId":"ready","sentAt":0}))
                    .await;
                browser.next_matching(&["ws-pong"]).await;

                let (reject_launch, launch_reply) = oneshot::channel();
                f.provider
                    .start_reply_after_terminal
                    .set(Some(launch_reply));
                f.provider
                    .start_terminal_outcome
                    .set(Some(provider_outcome));
                let (entered, committed) = oneshot::channel();
                let (release, held) = oneshot::channel();
                let gate = Cell::new(Some((entered, held)));
                let _pause = f
                    .controller
                    .chats()
                    .execution
                    .runtime
                    .registry
                    .subscribe_transcript_commits(Rc::new(move |event| {
                        if let TranscriptCommitEvent::RunEnded {
                            chat_id,
                            run_id,
                            row,
                            ..
                        } = event.as_ref()
                            && chat_id == CHILD
                            && let Some((entered, held)) = gate.take()
                        {
                            assert!(matches!(&row.data, LedgerRowData::RunEnded { outcome, .. }
                                if *outcome == stored_outcome));
                            entered.send(run_id.clone()).unwrap();
                            return ListenerWork::Pending(Box::pin(async move {
                                held.await?;
                                Ok(())
                            }));
                        }
                        ListenerWork::Synchronous(Ok(()))
                    }));

                let ((status, _, reply), turn) =
                    tokio::join!(f.http("POST", "start", f.start_input()), async {
                        let turn = committed.await.unwrap();
                        reject_launch
                            .send(Err("Synthetic late startup rejection".into()))
                            .unwrap();
                        turn
                    });
                assert_eq!(status, 500, "{reply}");
                assert!(!f.controller.chats().registry().has_chat(CHILD));
                release.send(()).unwrap();
                f.ledger.drain_commit_notifications().await;

                browser
                    .send(json!({"type":"ws-ping","clientRequestId":"after-terminal","sentAt":0}))
                    .await;
                let mut observed = Vec::new();
                loop {
                    let event = browser
                        .next_matching(&[
                            "chat-messages",
                            "chat-session-deleted",
                            "chat-processing-updated",
                            "chat-activity-updated",
                            "agent-run-finished",
                            "agent-run-failed",
                            "ws-pong",
                        ])
                        .await;
                    if event["type"] == "ws-pong" {
                        break;
                    }
                    if event["chatId"] != CHILD {
                        continue;
                    }
                    match event["type"].as_str().unwrap() {
                        "chat-messages" if event["turnId"] == turn => observed.push("row"),
                        "chat-session-deleted" => observed.push("deleted"),
                        "chat-processing-updated" if event["phase"].is_null() => {
                            observed.push("idle")
                        }
                        "chat-activity-updated" if observed.contains(&"deleted") => {
                            panic!("activity published for the removed chat: {event}");
                        }
                        "agent-run-finished" => {
                            assert_eq!(event["turnId"], turn);
                            assert_eq!(event["clientRequestId"], "start-request");
                            assert_eq!(event["outcome"], expected);
                            observed.push("terminal");
                        }
                        "agent-run-failed" => {
                            panic!("launch rejection replaced the committed outcome: {event}")
                        }
                        _ => {}
                    }
                }
                assert_eq!(
                    observed,
                    ["row", "deleted", "idle", "terminal"],
                    "{expected}"
                );
            })
            .await
            .unwrap();
        })
        .await;
    }
}

#[tokio::test]
async fn refused_scheduled_start_publishes_the_committed_terminal_row_before_compensation() {
    with_chat(async |f| {
        use super::transcript_publication::Browser;

        let mut browser = Browser::connect(&f.controller).await;
        browser
            .send(json!({"type":"ws-ping","clientRequestId":"ready","sentAt":0}))
            .await;
        browser.next_matching(&["ws-pong"]).await;
        f.provider
            .before_start
            .set(Some(Box::new(|_| Err("synthetic launch refusal".into()))));
        let commands = &f.controller.chats().execution.start_commands;
        let mut input: garcon_execution::start_commands::ChatStartInput =
            garcon_contract::strict_json::decode::<StartChatCommandRequest>(&f.start_input())
                .unwrap()
                .into();
        input.origin = ChatStartOrigin::Scheduled;
        assert!(commands.submit_start(input).await.is_err());
        f.assert_child_not_created(CHILD);

        let mut activity = Vec::new();
        let mut rows = Vec::new();
        loop {
            let event = browser
                .next_matching(&[
                    "chat-activity-updated",
                    "chat-messages",
                    "chat-session-deleted",
                ])
                .await;
            if event["chatId"] != CHILD {
                continue;
            }
            match event["type"].as_str().unwrap() {
                "chat-activity-updated" => activity.push(event["activityStatus"].clone()),
                "chat-messages" => rows.push(event),
                "chat-session-deleted" => break,
                _ => unreachable!(),
            }
        }
        let [first, terminal] = rows.as_slice() else {
            panic!("expected input and terminal fanout before removal, got {rows:?}");
        };
        assert_eq!(first["firstOrdinal"], 1);
        assert_eq!(terminal["firstOrdinal"], 2);
        assert_eq!(terminal["messages"], json!([]));
        assert!(terminal["turnId"].as_str().is_some_and(|id| !id.is_empty()));
        assert_eq!(activity, [json!("working"), json!("working")]);
    })
    .await;
}

#[tokio::test]
async fn normalizes_invalid_universal_modes_without_altering_integration_settings() {
    with_chat(async |f| {
        let mut input = f.start_input();
        input["permissionMode"] = json!("bogus");
        input["thinkingMode"] = json!("very-hard");
        input["agentSettings"]["values"]["vendorOption"] = json!("sometimes");
        let expected = input["agentSettings"].clone();
        f.provider.before_start.set(Some(Box::new(move |request| {
            assert_eq!(request.context.permission_mode, PermissionMode::Default);
            assert_eq!(request.context.thinking_mode, ThinkingMode::None);
            assert_eq!(request.context.settings.values["vendorOption"], "sometimes");
            Ok(())
        })));
        let (status, _, body) = f.http("POST", "start", input).await;
        assert_eq!(status, 202, "{body}");
        let chat = f.controller.chats().registry().get_chat(CHILD).unwrap();
        assert_eq!(chat.permission_mode, PermissionMode::Default);
        assert_eq!(chat.thinking_mode, ThinkingMode::None);
        assert_eq!(
            serde_json::to_value(&chat.agent_settings_by_id[AGENT]).unwrap(),
            expected
        );
        let preferences = f.startup_preferences();
        let snapshot = preferences.snapshot();
        let defaults = &snapshot.execution_defaults.by_agent[AGENT];
        assert_eq!(defaults.permission_mode, Some(PermissionMode::Default));
        assert_eq!(defaults.thinking_mode, Some(ThinkingMode::None));
        assert_eq!(
            serde_json::to_value(&defaults.agent_settings_by_id.as_ref().unwrap()[AGENT]).unwrap(),
            expected
        );
    })
    .await;
}

#[derive(Default)]
pub(super) struct HeldRelease {
    pub(super) entered: tokio::sync::Notify,
    pub(super) proceed: tokio::sync::Notify,
    released: std::cell::Cell<usize>,
}

#[async_trait::async_trait(?Send)]
impl garcon_interface::native_history::AgentNativeSessionAccess for HeldRelease {
    async fn resolve_native_session(
        &self,
        request: garcon_interface::native_history::AgentHistoryImportRequest,
    ) -> ExecutorResult<Option<garcon_interface::transcript::AgentNativeSessionRef>> {
        Ok(request.chat.native_session)
    }

    async fn describe_source(
        &self,
        _: garcon_interface::native_history::AgentHistoryImportRequest,
    ) -> ExecutorResult<Option<garcon_interface::transcript::AgentTranscriptSourceLocation>> {
        Ok(None)
    }

    async fn release(
        &self,
        _: garcon_interface::native_history::AgentNativeSessionReleaseRequest,
    ) -> ExecutorResult<()> {
        self.entered.notify_one();
        self.proceed.notified().await;
        self.released.set(self.released.get() + 1);
        Ok(())
    }
}

#[tokio::test]
async fn a_same_id_start_is_refused_until_the_deleted_chats_provider_release_settles() {
    use super::transcript_publication::Browser;

    LocalSet::new()
        .run_until(async {
            let provider = Rc::new(Provider::default());
            let release = Rc::new(HeldRelease::default());
            provider.native_sessions.replace(Some(release.clone()));
            let f = Fixture::open_using(true, provider).await;
            let surface = f.controller.chats();
            let mut browser = Browser::connect(&f.controller).await;

            let (status, _, deleted) = http_runs::request_response_at(
                &f.controller,
                "DELETE",
                "/fixture/api/v1/chats",
                &json!({"chatId": CHAT}).to_string(),
            )
            .await;
            assert_eq!(status, 200, "{deleted}");
            timeout(WAIT, release.entered.notified()).await.unwrap();
            let event = timeout(WAIT, async {
                loop {
                    let event = browser.next_matching(&["chat-session-deleted"]).await;
                    if event["chatId"] == CHAT {
                        return event;
                    }
                }
            })
            .await
            .unwrap();
            assert_eq!(event["type"], "chat-session-deleted");
            assert!(!surface.registry().has_chat(CHAT));
            assert!(surface.ownership.has_pending(CHAT));

            let mut input = f.start_input();
            input["chatId"] = json!(CHAT);
            input["title"] = json!("Replacement chat");
            let (status, _, refused) = f.http("POST", "start", input.clone()).await;
            assert_eq!(status, 409, "{refused}");
            assert_eq!(refused["errorCode"], "OWNERSHIP_TRANSFER_PENDING");
            assert_eq!(refused["retryable"], true);
            assert!(!surface.registry().has_chat(CHAT));
            assert_eq!(release.released.get(), 0);

            release.proceed.notify_one();
            timeout(WAIT, surface.ownership.wait_for_provider_cleanup())
                .await
                .unwrap();
            assert_eq!(release.released.get(), 1);
            assert!(!surface.ownership.has_pending(CHAT));
            let (status, _, admitted) = f.http("POST", "start", input).await;
            assert_eq!(status, 202, "{admitted}");
            assert_eq!(admitted["chatId"], CHAT);
            assert!(surface.registry().has_chat(CHAT));
            f.close().await;
        })
        .await;
}

#[tokio::test]
async fn start_refusals_preserve_precedence_and_the_origin_envelope_before_admission() {
    with_chat(async |f| {
        let mut input =
            json!({"origin":"scheduled","options":null,"executorId":false,"questionReply":null});
        for (field, message) in [
            (
                "questionReply",
                "Question replies require direct run or steer admission",
            ),
            ("executorId", "executorId is invalid"),
            ("options", "options is not supported"),
            ("origin", "origin must be interactive or cli"),
        ] {
            f.reject_start(input.clone(), 400, "VALIDATION_FAILED", Some(message))
                .await;
            input.as_object_mut().unwrap().remove(field);
        }
        f.reject_start(
            input,
            400,
            "VALIDATION_FAILED",
            Some("origin must be interactive or cli"),
        )
        .await;
        f.reject_start(
            json!([]),
            400,
            "VALIDATION_FAILED",
            Some("request body must be an object"),
        )
        .await;
    })
    .await;
}

#[tokio::test]
async fn refuses_a_model_its_endpoint_does_not_expose_with_the_selection_reply() {
    use super::http_runs::request_response;

    LocalSet::new()
        .run_until(async {
            let f = Fixture::open_using(true, http_settings::persistent_provider()).await;
            let mut input = f.start_input();
            input["model"] = json!("unexposed-model");
            input["apiProviderId"] = json!(http_settings::PROFILE);
            input["modelEndpointId"] = json!(http_settings::ENDPOINT);
            input["modelProtocol"] = json!("openai-compatible");
            let (status, _, body) =
                request_response(&f.controller, "POST", "start", &input.to_string()).await;
            assert_eq!(
                (status, body.as_str()),
                (
                    422,
                    r#"{"success":false,"error":"Model is not exposed by endpoint fixture_endpoint: unexposed-model","errorCode":"MODEL_SELECTION_ERROR","retryable":false}"#
                )
            );
            f.assert_child_not_created(CHILD);
            assert_eq!(f.provider.start_count.get(), 0);
            f.close().await;
        })
        .await;
}
