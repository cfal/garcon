use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use crate::{
    contracts::{
        LedgerNoticeDetail, LedgerRow, LedgerRowData, RunOrigin, RunOutcome, transcript_view_id,
    },
    errors::{LedgerError, TranscriptSinkClosedError},
    garcon_command_publication::GarconCommandDispatch,
    presentation::ledger_rows_to_messages,
    producer_lease::{ProducerLease, ProducerWrite},
    projection::message_for_conversation_row,
    service::{
        PermissionActionability, TranscriptCommitEvent, TranscriptCommitWork,
        TranscriptLedgerService, TranscriptLedgerServiceOptions,
    },
    store::{LedgerPin, StageViewInput, TranscriptLedgerStore},
};
use garcon_contract::{
    chat_command_contracts::PermissionDecisionPayload, chat_types::ChatMessage,
    transcript_seed::NativeSeedReceipt,
};
use garcon_interface::producer::{
    AgentEstablishedSession, AgentProducerEvent, AgentProducerPermission, AgentProducerSink,
    AgentRunFailureDetail, AgentRunOutcome, AgentTerminalPermission,
};
use garcon_js::{clock::ManualClock, date_parse::date_parse};
use serde_json::json;
use tokio::task::LocalSet;

use super::{
    AT, CHAT, INSTANCE, LATE_OCCURRENCE, OCCURRENCE, OWNER, RUN, VIEW, control, initialize,
    permission, rows, store,
};

const NEXT_RUN: &str = "next-run";
const START: &str = "<garcon-start-agent ref=\"task\" async=\"true\" agent=\"codex\" model=\"example\">Synthetic task.</garcon-start-agent>";
const RESUME: &str = "<garcon-resume-agent ref=\"followup\" chat-id=\"2000000000000000\">Continue.</garcon-resume-agent>";
const STOP: &str = "<garcon-stop-agent chat-id=\"2000000000000000\" remove=\"true\" />";
const SCHEDULE: &str = "<garcon-schedule every=\"5m\" />";

struct Fixture {
    service: Rc<TranscriptLedgerService>,
    sink: Rc<ProducerLease>,
    store: Rc<TranscriptLedgerStore>,
    pin: RefCell<Option<LedgerPin>>,
    root: tempfile::TempDir,
}

impl Fixture {
    async fn new() -> Self {
        Self::with_options(|_, _| {}).await
    }

    async fn with_options(
        configure: impl FnOnce(&Rc<TranscriptLedgerStore>, &mut TranscriptLedgerServiceOptions),
    ) -> Self {
        let root = tempfile::tempdir().unwrap();
        let store = store(root.path());
        let pin = initialize(&store, CHAT, VIEW, &[]).await;
        let mut options = TranscriptLedgerServiceOptions {
            server_instance_id: Some(INSTANCE.into()),
            clock: Some(Rc::new(ManualClock::new(date_parse(AT).unwrap()))),
            ..Default::default()
        };
        configure(&store, &mut options);
        let service = Rc::new(TranscriptLedgerService::new(store.clone(), options));
        let sink = service.open_producer(CHAT, OWNER).unwrap();
        Self {
            service,
            sink,
            store,
            pin: RefCell::new(Some(pin)),
            root,
        }
    }

    async fn close_chat(&self) {
        self.pin.take();
        self.service.close_managed_chat(CHAT).await.unwrap();
    }

    async fn reopen_chat(&self) {
        self.close_chat().await;
        self.pin
            .replace(Some(self.store.pin_chat_for_test(CHAT).await.unwrap()));
    }

    async fn shutdown(&self) {
        self.pin.take();
        self.service.drain_managed_for_shutdown().await.unwrap();
    }

    async fn delete_chat(&self) {
        self.pin.take();
        let key = self.store.capture_chat_key(CHAT).unwrap();
        self.service.delete_managed_chat(&key).await.unwrap();
    }

    async fn replace_view(&self, replacement: &str) {
        self.service.close_producer(CHAT).unwrap();
        self.pin.take();
        let mut staged = self
            .store
            .stage_view_for_test(
                CHAT,
                StageViewInput {
                    view_id: transcript_view_id(replacement).unwrap(),
                    content_start_ordinal: 1,
                    rows: &[],
                },
            )
            .await
            .unwrap();
        let pin = self.store.pin_chat_for_test(CHAT).await.unwrap();
        self.service
            .replace_managed_current_view(&mut staged, &pin)
            .unwrap();
        self.pin.replace(Some(pin));
    }

    fn begin(&self, run: &str) {
        self.service.begin_run(CHAT, Some(run)).unwrap();
    }

    fn terminal(&self, run: &str, outcome: AgentRunOutcome) {
        self.sink
            .publish(AgentProducerEvent::RunEnded {
                run_id: run.into(),
                outcome,
                working_directory: None,
            })
            .unwrap();
    }

    fn input(&self, content: &str) {
        use crate::{input_submission::input_detail, service::AppendInput};
        use garcon_contract::chat_types::UserMessage;

        let detail = input_detail(
            UserMessage {
                timestamp: AT.into(),
                content: content.into(),
                images: None,
                metadata: None,
                presentation: None,
            },
            vec![],
            Some(content.into()),
            false,
        );
        let appended = self
            .service
            .append_input_and_compose(
                CHAT,
                AppendInput {
                    view_id: &transcript_view_id(VIEW).unwrap(),
                    detail: &detail,
                    excluded_ordinals: None,
                    preamble_boundary: None,
                    preambles: &[],
                },
            )
            .unwrap();
        assert!(appended.inserted);
    }

    fn session(&self, id: &str) {
        self.sink
            .publish(AgentProducerEvent::Session {
                session: AgentEstablishedSession {
                    agent_session_id: id.into(),
                    native_session: None,
                    native_seed_receipt: None,
                },
            })
            .unwrap();
    }

    fn assert_session(&self, ordinal: u64, id: &str) {
        let session = self.store.current_session(CHAT).unwrap().unwrap();
        assert_eq!((session.view_id.as_str(), session.ordinal), (VIEW, ordinal));
        assert!(
            matches!(session.data, LedgerRowData::Session { detail } if detail.agent_session_id == id)
        );
    }

    fn assert_row_kinds(&self, kinds: &[&str]) -> Vec<LedgerRow> {
        let rows = self.store.current_rows(CHAT).unwrap();
        let addresses: Vec<_> = rows
            .iter()
            .map(|row| (row.view_id.as_str(), row.ordinal, row.data.kind()))
            .collect();
        let expected: Vec<_> = kinds
            .iter()
            .enumerate()
            .map(|(i, kind)| (VIEW, i as u64 + 1, *kind))
            .collect();
        assert_eq!(addresses, expected);
        rows
    }
}

#[tokio::test]
async fn tlv5_l05_03_core_unit_01_commits_named_late_output_after_an_accepted_run_terminal() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new().await;
            fixture.begin(RUN);
            fixture.sink.publish(rows("before terminal")).unwrap();
            fixture.terminal(
                RUN,
                AgentRunOutcome::Finished {
                    final_response: None,
                },
            );
            fixture.sink.publish(rows("after terminal")).unwrap();
            fixture.session("late-session");

            assert_eq!(fixture.service.active_run_id(CHAT), None);
            let rows =
                fixture.assert_row_kinds(&["provider-row", "run-ended", "provider-row", "session"]);
            let conversation: Vec<_> = rows
                .iter()
                .filter_map(|row| match message_for_conversation_row(row) {
                    Some(ChatMessage::Assistant(message)) => Some((row.ordinal, message.content)),
                    other => {
                        assert!(other.is_none());
                        None
                    }
                })
                .collect();
            assert_eq!(
                conversation,
                [
                    (1, "before terminal".to_owned()),
                    (3, "after terminal".to_owned())
                ]
            );
            fixture.assert_session(4, "late-session");

            fixture.input("next input");
            fixture.begin(NEXT_RUN);
            fixture
                .sink
                .publish(super::rows("after the next input"))
                .unwrap();
            let extended = fixture.assert_row_kinds(&[
                "provider-row",
                "run-ended",
                "provider-row",
                "session",
                "user-input",
                "provider-row",
            ]);
            assert!(
                message_for_conversation_row(&extended[5]).is_some_and(|message| matches!(
                    message,
                    ChatMessage::Assistant(message) if message.content == "after the next input"
                ))
            );
            assert!(fixture.service.is_run_active(CHAT, Some(NEXT_RUN)));
        })
        .await;
}

#[tokio::test]
async fn reports_a_cache_listener_failure_without_rejecting_an_accepted_session() {
    LocalSet::new().run_until(async {
        let reported = Rc::new(RefCell::new(Vec::new()));
        let errors = reported.clone();
        let f = Fixture::with_options(|_, options| {
            options.on_listener_error = Some(Rc::new(move |error| errors.borrow_mut().push(error.to_string())));
        }).await;
        let _failed = f.service.subscribe_session_committed(Rc::new(|_| Err("synthetic cache unavailable".into())));
        let session = Rc::new(RefCell::new(None));
        let observed = session.clone();
        let store = f.store.clone();
        let _healthy = f.service.subscribe_session_committed(Rc::new(move |event| {
            let durable = store.current_session(CHAT)?.unwrap();
            assert_eq!(event.row, &durable);
            observed.replace(Some(durable));
            Ok(())
        }));
        let commits = Rc::new(RefCell::new(Vec::new()));
        let broadcast = commits.clone();
        let _broadcast = f.service.subscribe(Rc::new(move |event| {
            broadcast.borrow_mut().push(event);
            TranscriptCommitWork::Complete(Ok(()))
        }));

        f.session("session-one");
        f.assert_session(1, "session-one");
        assert_eq!(&*reported.borrow(), &["synthetic cache unavailable"]);
        assert_eq!(*session.borrow(), f.store.current_session(CHAT).unwrap());
        assert!(commits.borrow().is_empty());
        f.service.drain_commit_notifications().await;
        let commits = commits.borrow();
        assert_eq!(commits.len(), 1);
        assert!(matches!(commits[0].as_ref(), TranscriptCommitEvent::Session { row, .. } if Some(row.as_ref()) == session.borrow().as_ref()));
    }).await;
}

#[tokio::test]
async fn rejects_invalid_session_authority_before_committing_it() {
    LocalSet::new().run_until(async {
        let f = Fixture::new().await;
        for (data, message) in [
            (json!({"agentSessionId":"session-one", "nativeSession":{"ownerId":"other", "schemaVersion":1,"value":{}}, "nativeSeedReceipt":null}), format!("Native session owner mismatch for {CHAT}")),
            (json!({"agentSessionId":"session-one", "nativeSession":null, "nativeSeedReceipt":{
                "agentSessionId":"session-two", "placement":"user-prefix", "format":"v3-xml", "codeUnitLength":1, "sha256":"a".repeat(64)
            }}), "Stored native seed receipt session mismatch".into()),
        ] {
            let session = serde_json::from_value(data).unwrap();
            let error = f.sink.publish(AgentProducerEvent::Session { session }).unwrap_err();
            assert_eq!(error.to_string(), message);
            assert_eq!(f.store.high_watermark(CHAT).unwrap().ordinal, 0);
            assert!(f.store.current_session(CHAT).unwrap().is_none());
        }
        f.session("session-one");
        f.assert_session(1, "session-one");
    }).await;
}

#[tokio::test]
async fn keeps_the_recorded_seed_receipt_when_the_same_agent_session_is_published_again() {
    LocalSet::new().run_until(async {
        let f = Fixture::new().await;
        let receipt = |id: &str| {
            serde_json::from_value(json!({
                "agentSessionId": id, "placement":"user-prefix", "format":"v3-xml", "codeUnitLength":1, "sha256":"a".repeat(64)
            }))
            .unwrap()
        };
        let publish = |id: &str, native_seed_receipt: Option<NativeSeedReceipt>| {
            f.sink
                .publish(AgentProducerEvent::Session {
                    session: AgentEstablishedSession {
                        agent_session_id: id.into(),
                        native_session: None,
                        native_seed_receipt,
                    },
                })
                .unwrap();
        };
        let recorded = || {
            let LedgerRowData::Session { detail } = f.store.current_session(CHAT).unwrap().unwrap().data
            else {
                panic!("expected a session row");
            };
            detail
        };

        publish("session-one", Some(receipt("session-one")));
        publish("session-one", None);
        assert_eq!(recorded().native_seed_receipt, Some(receipt("session-one")));
        publish("session-two", None);
        assert_eq!(
            recorded(),
            AgentEstablishedSession {
                agent_session_id: "session-two".into(),
                native_session: None,
                native_seed_receipt: None,
            }
        );
        publish("session-two", Some(receipt("session-two")));
        publish("session-two", None);
        assert_eq!(recorded().native_seed_receipt, Some(receipt("session-two")));
        f.assert_session(5, "session-two");
    }).await;
}

#[tokio::test]
async fn rejects_malformed_producer_rows_before_they_reach_sqlite() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::new().await;
            let AgentProducerEvent::Rows { rows: mut invalid } = rows("invalid") else {
                unreachable!()
            };
            let ChatMessage::Assistant(message) = &mut invalid[0].message else {
                unreachable!()
            };
            message.timestamp.clear();
            let error = f
                .sink
                .publish(AgentProducerEvent::Rows { rows: invalid })
                .unwrap_err();
            assert_eq!(
                error.to_string(),
                "row timestamp must be a non-empty string"
            );
            f.assert_row_kinds(&[]);
            f.sink.publish(rows("valid")).unwrap();
            f.assert_row_kinds(&["provider-row"]);
        })
        .await;
}

#[tokio::test]
async fn keeps_a_deleted_chat_sink_fenced_when_the_same_chat_id_is_recreated() {
    LocalSet::new().run_until(async {
        let f = Fixture::new().await;
        f.sink.publish(rows("deleted output")).unwrap();
        f.delete_chat().await;
        let _pin = initialize(&f.store, CHAT, VIEW, &[]).await;
        let replacement = f.service.open_producer(CHAT, OWNER).unwrap().sink();

        assert!(f.sink.publish(rows("stale output")).unwrap_err().is::<TranscriptSinkClosedError>());
        replacement.publish(rows("replacement output")).unwrap();
        let durable = f.assert_row_kinds(&["provider-row"]);
        assert!(matches!(&durable[0].data, LedgerRowData::ProviderRow { message: ChatMessage::Assistant(message) } if message.content == "replacement output"));
    }).await;
}

#[tokio::test]
async fn tlv5_l05_04_core_unit_01_ignores_stale_terminals_while_retaining_late_content_and_session_facts()
 {
    for late_before_input in [true, false] {
        LocalSet::new()
            .run_until(async {
                let fixture = Fixture::new().await;
                assert!(fixture.service.interrupt_run(CHAT).unwrap().is_none());
                fixture.begin(RUN);
                let terminal = fixture.service.interrupt_run(CHAT).unwrap().unwrap();
                assert_eq!(fixture.service.active_run_id(CHAT), None);
                assert_eq!((terminal.view_id.as_str(), terminal.ordinal), (VIEW, 1));
                assert!(matches!(
                    terminal.data,
                    LedgerRowData::RunEnded {
                        outcome: RunOutcome::Interrupted,
                        origin: RunOrigin::Core,
                        ..
                    }
                ));
                let next = || {
                    fixture.input("recovery input");
                    fixture.begin(NEXT_RUN);
                };
                let late = || {
                    fixture.sink.publish(rows("late provider output")).unwrap();
                    assert_eq!(
                        fixture.service.active_run_id(CHAT).as_deref(),
                        (!late_before_input).then_some(NEXT_RUN)
                    );
                };
                if late_before_input {
                    late();
                    next();
                } else {
                    next();
                    late();
                }
                fixture.terminal(
                    RUN,
                    AgentRunOutcome::Finished {
                        final_response: None,
                    },
                );
                fixture
                    .sink
                    .publish(AgentProducerEvent::Notice {
                        run_id: RUN.into(),
                        content: "late interrupted notice".into(),
                        title: None,
                    })
                    .unwrap();
                fixture.session("late-session");

                assert!(fixture.service.is_run_active(CHAT, Some(NEXT_RUN)));
                let (kinds, late_index): (&[&str], usize) = if late_before_input {
                    (&["run-ended", "provider-row", "user-input", "session"], 1)
                } else {
                    (&["run-ended", "user-input", "provider-row", "session"], 2)
                };
                let stored = fixture.assert_row_kinds(kinds);
                let late_row = serde_json::to_value(&stored[late_index]).unwrap();
                assert_eq!(late_row["message"]["content"], "late provider output");
                assert!(late_row.get("runId").is_none());
                fixture.assert_session(4, "late-session");
            })
            .await;
    }
}

#[tokio::test]
async fn records_a_core_failure_once_and_ignores_the_later_provider_end() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new().await;
            fixture.begin(RUN);
            let cause = AgentRunFailureDetail {
                code: "PROVIDER_FAILURE".into(),
                message: Some("launch failed".into()),
            };
            fixture
                .service
                .fail_run(CHAT, RUN, Some(cause.clone()))
                .unwrap()
                .unwrap();
            fixture.terminal(RUN, AgentRunOutcome::Failed { error: None });
            let rows = fixture.assert_row_kinds(&["run-ended"]);
            assert!(matches!(&rows[0].data, LedgerRowData::RunEnded {
            outcome: RunOutcome::Failed, origin: RunOrigin::Core, error: Some(error), ..
        } if error == &cause));
        })
        .await;
}

#[tokio::test]
async fn tlv5_l06_07_core_unit_01_accepts_only_active_run_nonblank_notices_as_durable_display_only_rows()
 {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new().await;
            fixture.begin(NEXT_RUN);
            let commits = Rc::new(RefCell::new(Vec::new()));
            let observer = commits.clone();
            let _subscription = fixture.service.subscribe(Rc::new(move |event| {
                let TranscriptCommitEvent::Rows {
                    chat_id,
                    view_id,
                    rows,
                    ..
                } = &*event
                else {
                    panic!("expected a rows commit");
                };
                assert_eq!((chat_id.as_str(), view_id.as_str()), (CHAT, VIEW));
                observer
                    .borrow_mut()
                    .extend(rows.iter().map(|row| row.ordinal));
                TranscriptCommitWork::Complete(Ok(()))
            }));
            for (run, content, title) in [
                (RUN, "stale", None),
                (NEXT_RUN, "   ", None),
                (NEXT_RUN, "Synthetic retry", Some("Provider retry")),
            ] {
                fixture
                    .sink
                    .publish(AgentProducerEvent::Notice {
                        run_id: run.into(),
                        content: content.into(),
                        title: title.map(str::to_owned),
                    })
                    .unwrap();
            }
            let rows = fixture.assert_row_kinds(&["notice"]);
            let wire = serde_json::to_value(&rows[0]).unwrap();
            assert_eq!(wire["message"], "Synthetic retry");
            assert_eq!(wire["detail"], json!({"title": "Provider retry"}));
            assert!(wire.get("runId").is_none());
            assert!(message_for_conversation_row(&rows[0]).is_none());
            fixture.service.drain_commit_notifications().await;
            assert_eq!(*commits.borrow(), [1]);
        })
        .await;
}

#[tokio::test]
async fn tlv5_perm_04_core_unit_01_keeps_distinct_permission_occurrences_separately_actionable() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new().await;
            fixture.begin(RUN);
            for (occurrence, response) in [
                (OCCURRENCE, "first-response"),
                (LATE_OCCURRENCE, "second-response"),
            ] {
                let mut event = permission(occurrence, occurrence);
                let AgentProducerEvent::Permission {
                    permission: AgentProducerPermission::Requested { decision, .. },
                    ..
                } = &mut event
                else {
                    panic!("expected a permission request");
                };
                decision.response.id = response.into();
                fixture.sink.publish(event).unwrap();
            }
            let first = fixture
                .service
                .claim_permission_resolution(&control(OCCURRENCE))
                .unwrap();
            let resolved = fixture
                .service
                .complete_permission_resolution(
                    &first,
                    PermissionDecisionPayload {
                        allow: false,
                        always_allow: None,
                        response: None,
                    },
                )
                .unwrap();
            let second = fixture
                .service
                .claim_permission_resolution(&control(LATE_OCCURRENCE))
                .unwrap();
            assert_eq!((resolved.view_id.as_str(), resolved.ordinal), (VIEW, 3));
            assert_eq!(
                (
                    first.permission_occurrence_id.as_str(),
                    first.decision.response.id.as_str()
                ),
                (OCCURRENCE, "first-response")
            );
            assert_eq!(
                (
                    second.permission_occurrence_id.as_str(),
                    second.decision.response.id.as_str()
                ),
                (LATE_OCCURRENCE, "second-response")
            );
            fixture.assert_row_kinds(&[
                "permission-requested",
                "permission-requested",
                "permission-resolved",
            ]);
        })
        .await;
}

#[tokio::test]
async fn rejects_reserved_script_permission_requests_before_committing() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new().await;
            fixture.begin(RUN);
            let reserved_tool_id = "garcon-script:41a9eae5-d032-4acd-97d9-411408afc8ae";
            for requested_tool in [
                json!({
                    "type": "garcon-script-tool-use",
                    "timestamp": AT,
                    "toolId": reserved_tool_id,
                    "source": {"code": "return 1"},
                    "kind": "ordinary",
                }),
                json!({
                    "type": "bash-tool-use",
                    "timestamp": AT,
                    "toolId": reserved_tool_id,
                    "command": "true",
                }),
            ] {
                let event: AgentProducerEvent = serde_json::from_value(json!({
                    "type": "permission",
                    "runId": RUN,
                    "lifecycle": {
                        "kind": "requested",
                        "permissionOccurrenceId": OCCURRENCE,
                        "requestedTool": requested_tool,
                        "options": [{"id": "allow", "label": "Allow"}],
                    },
                    "decision": {
                        "permissionOccurrenceId": OCCURRENCE,
                        "response": {
                            "executorId": "local",
                            "instanceId": "synthetic-executor",
                            "integrationId": OWNER,
                            "kind": "permission-response",
                            "id": "synthetic-response",
                        },
                    },
                }))
                .unwrap();
                let error = fixture.sink.publish(event).unwrap_err();
                assert!(
                    error
                        .to_string()
                        .contains("Reserved Garcon Script evidence"),
                    "{error}"
                );
                assert_eq!(fixture.store.high_watermark(CHAT).unwrap().ordinal, 0);
            }
        })
        .await;
}

#[tokio::test]
async fn tlv5_perm_05_core_unit_01_applies_a_delayed_cancellation_only_to_its_exact_reused_occurrence()
 {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new().await;
            fixture.begin(RUN);
            fixture
                .sink
                .publish(permission(OCCURRENCE, OCCURRENCE))
                .unwrap();
            let mut second = permission(LATE_OCCURRENCE, LATE_OCCURRENCE);
            let AgentProducerEvent::Permission {
                permission: AgentProducerPermission::Requested { decision, .. },
                ..
            } = &mut second
            else {
                panic!("expected a permission request");
            };
            decision.response.id = "second-response".into();
            let expected = decision.clone();
            fixture.sink.publish(second).unwrap();
            fixture
                .sink
                .publish(AgentProducerEvent::Permission {
                    run_id: RUN.into(),
                    permission: AgentProducerPermission::Terminal {
                        lifecycle: AgentTerminalPermission::Cancelled {
                            permission_occurrence_id: OCCURRENCE.into(),
                            reason: None,
                        },
                    },
                })
                .unwrap();
            assert!(matches!(
                fixture
                    .service
                    .claim_permission_resolution(&control(OCCURRENCE))
                    .unwrap_err()
                    .downcast_ref(),
                Some(LedgerError::PermissionNotActionable)
            ));
            let surviving = fixture
                .service
                .claim_permission_resolution(&control(LATE_OCCURRENCE))
                .unwrap();
            assert_eq!(surviving.decision, expected);
            fixture.assert_row_kinds(&[
                "permission-requested",
                "permission-requested",
                "permission-cancelled",
            ]);
        })
        .await;
}

#[tokio::test]
async fn tlv5_perm_10_restores_a_claimed_permission_after_a_failed_forward_only_while_its_run_remains_active()
 {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new().await;
            let restored = Rc::new(RefCell::new(Vec::new()));
            let seen = restored.clone();
            let _subscription =
                fixture
                    .service
                    .subscribe_permission_actionability_changed(Rc::new(move |event| {
                        if matches!(event.actionability, PermissionActionability::Actionable) {
                            seen.borrow_mut()
                                .push(event.control.permission_occurrence_id.clone());
                        }
                        Ok(())
                    }));
            fixture.begin(RUN);
            fixture
                .sink
                .publish(permission(OCCURRENCE, OCCURRENCE))
                .unwrap();
            fixture
                .sink
                .publish(permission(LATE_OCCURRENCE, LATE_OCCURRENCE))
                .unwrap();
            let claim = fixture
                .service
                .claim_permission_resolution(&control(OCCURRENCE))
                .unwrap();
            let other = fixture
                .service
                .claim_permission_resolution(&control(LATE_OCCURRENCE))
                .unwrap();

            fixture
                .service
                .abandon_permission_resolution(&claim)
                .unwrap();
            assert_eq!(&*restored.borrow(), &[OCCURRENCE]);
            fixture.assert_row_kinds(&["permission-requested", "permission-requested"]);
            assert!(matches!(
                fixture
                    .service
                    .claim_permission_resolution(&control(LATE_OCCURRENCE))
                    .unwrap_err()
                    .downcast_ref(),
                Some(LedgerError::PermissionNotActionable)
            ));
            let retry = fixture
                .service
                .claim_permission_resolution(&control(OCCURRENCE))
                .unwrap();
            assert_eq!(retry.decision, claim.decision);
            assert_ne!(retry.claim_id, claim.claim_id);
            fixture
                .service
                .abandon_permission_resolution(&claim)
                .unwrap();
            let result = fixture
                .service
                .complete_permission_resolution(
                    &retry,
                    PermissionDecisionPayload {
                        allow: true,
                        always_allow: None,
                        response: None,
                    },
                )
                .unwrap();
            assert_eq!(result.ordinal, 3);

            fixture.terminal(RUN, AgentRunOutcome::Interrupted);
            fixture
                .service
                .abandon_permission_resolution(&other)
                .unwrap();
            assert_eq!(&*restored.borrow(), &[OCCURRENCE]);
            assert!(matches!(
                fixture
                    .service
                    .claim_permission_resolution(&control(LATE_OCCURRENCE))
                    .unwrap_err()
                    .downcast_ref(),
                Some(LedgerError::PermissionNotActionable)
            ));
            fixture.assert_row_kinds(&[
                "permission-requested",
                "permission-requested",
                "permission-resolved",
                "run-ended",
            ]);
        })
        .await;
}

#[tokio::test]
async fn commits_late_permission_facts_without_making_them_actionable() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new().await;
            fixture.begin(RUN);
            fixture.terminal(
                RUN,
                AgentRunOutcome::Finished {
                    final_response: None,
                },
            );
            fixture.service.drain_commit_notifications().await;
            let durable = Rc::new(RefCell::new(Vec::new()));
            let observe = durable.clone();
            let _subscription = fixture.service.subscribe(Rc::new(move |event| {
                let TranscriptCommitEvent::Permission { row, run_id, .. } = &*event else {
                    panic!("expected late permission history");
                };
                assert!(
                    run_id.is_none(),
                    "late history must not install a live control"
                );
                observe.borrow_mut().push(row.ordinal);
                TranscriptCommitWork::Complete(Ok(()))
            }));
            fixture
                .sink
                .publish(permission(OCCURRENCE, OCCURRENCE))
                .unwrap();
            fixture.assert_row_kinds(&["run-ended", "permission-requested"]);
            assert!(matches!(
                fixture
                    .service
                    .claim_permission_resolution(&control(OCCURRENCE))
                    .unwrap_err()
                    .downcast_ref(),
                Some(LedgerError::PermissionNotActionable)
            ));
            fixture.service.drain_commit_notifications().await;
            assert_eq!(*durable.borrow(), [2]);
        })
        .await;
}

#[tokio::test]
async fn commits_a_hidden_row_before_dispatching_a_marker_only_request() {
    LocalSet::new()
        .run_until(async {
            let dispatches = Rc::new(RefCell::new(Vec::new()));
            let record = dispatches.clone();
            let fixture = Fixture::with_options(|store, options| {
                let store = store.clone();
                options.command_sink = Some(Rc::new(move |command| {
                    let GarconCommandDispatch::ChatIdRequest {
                        chat_id,
                        view_id,
                        run_id,
                        at,
                        request_ordinal,
                    } = command
                    else {
                        panic!("expected a chat ID request");
                    };
                    assert_eq!(
                        (chat_id, view_id.as_str(), run_id, at),
                        (CHAT, VIEW, None, AT)
                    );
                    let head = store.high_watermark(chat_id)?;
                    assert_eq!((&head.view_id, head.ordinal), (view_id, request_ordinal));
                    assert_eq!(request_ordinal, 1);
                    record.borrow_mut().push(head.ordinal);
                    Ok(())
                }));
            })
            .await;
            fixture
                .sink
                .publish(rows("<garcon-get-chat-id />\n\n"))
                .unwrap();
            assert_eq!(*dispatches.borrow(), [1]);
            let rows = fixture.assert_row_kinds(&["notice"]);
            let wire = serde_json::to_value(&rows[0]).unwrap();
            assert_eq!(wire["detail"], json!({"type":"chat-id-request"}));
            assert_eq!(wire["message"], "Agent requested chat ID");
            assert_eq!(wire["at"], AT);
            assert!(rows[0].provider_meta.is_none());
            assert!(ledger_rows_to_messages(CHAT, &rows).is_empty());
            assert!(message_for_conversation_row(&rows[0]).is_none());
        })
        .await;
}

#[tokio::test]
async fn commits_mixed_visible_private_drafts_before_dispatch_with_each_actual_request_ordinal() {
    LocalSet::new()
        .run_until(async {
            let dispatches = Rc::new(RefCell::new(Vec::new()));
            let observed = dispatches.clone();
            let fixture = Fixture::with_options(|store, options| {
                let store = store.clone();
                options.command_sink = Some(Rc::new(move |event| {
                    let GarconCommandDispatch::Request { source, command } = event else {
                        panic!("expected a committed command request");
                    };
                    assert_eq!((source.chat_id, source.view_id.as_str(), source.run_id, source.at),
                        (CHAT, VIEW, Some(RUN), AT));
                    let committed = store.current_rows(CHAT)?;
                    assert_eq!(committed.len(), 6);
                    let row = &committed[source.request_ordinal as usize - 1];
                    let LedgerRowData::Notice { detail: LedgerNoticeDetail::Other(detail), .. } = &row.data else {
                        panic!("expected command evidence");
                    };
                    let command = garcon_js::json::Opaque::from_value(serde_json::to_value(command)?);
                    assert_eq!(row.ordinal, source.request_ordinal);
                    assert_eq!(&detail["command"], command.as_value());
                    observed.borrow_mut().push((row.ordinal, command["type"].as_str().unwrap().to_owned()));
                    Ok(())
                }));
            }).await;
            fixture.begin(RUN);
            let AgentProducerEvent::Rows { rows: mut batch } = rows(&format!("{START}\nRetained\n{SCHEDULE}")) else {
                unreachable!();
            };
            let AgentProducerEvent::Rows { rows: second } = rows(&format!("{SCHEDULE}\n{START}\n{RESUME}")) else {
                unreachable!();
            };
            batch.extend(second);
            fixture.sink.publish(AgentProducerEvent::Rows { rows: batch }).unwrap();
            assert_eq!(dispatches.borrow().iter().map(|(ordinal, kind)| (*ordinal, kind.as_str())).collect::<Vec<_>>(),
                [(2, "start-agent"), (3, "schedule"), (4, "schedule"), (5, "start-agent"), (6, "resume-agent")]);
            let committed = fixture.store.current_rows(CHAT).unwrap();
            let visible = crate::presentation::ledger_rows_to_transcript_messages(CHAT, &committed);
            assert_eq!(visible.len(), 1);
            assert_eq!(visible[0].ordinal.0, 1.0);
            assert!(matches!(&visible[0].message, ChatMessage::Assistant(message) if message.content == "Retained"));
            fixture.reopen_chat().await;
            assert_eq!(fixture.store.current_rows(CHAT).unwrap(), committed);
        })
        .await;
}

#[tokio::test]
async fn reports_registered_rows_even_when_their_command_dispatch_fails() {
    LocalSet::new()
        .run_until(async {
            let settled = Rc::new(Cell::new(false));
            let observed = settled.clone();
            let fixture = Fixture::with_options(|_, options| {
                options.command_sink = Some(Rc::new(move |_| {
                    assert!(observed.get());
                    Err("synthetic command dispatch failure".into())
                }));
            })
            .await;
            let published = Rc::new(RefCell::new(Vec::new()));
            let observed = published.clone();
            let _subscription = fixture.service.subscribe(Rc::new(move |event| {
                if let TranscriptCommitEvent::Rows { rows, .. } = event.as_ref() {
                    observed.borrow_mut().extend(rows.iter().cloned());
                }
                TranscriptCommitWork::Complete(Ok(()))
            }));
            let error = fixture
                .sink
                .publish_with_disposition(rows(&format!("Retained\n{START}")), &mut |result| {
                    assert!(matches!(result, ProducerWrite::Registered));
                    assert!(!settled.replace(true));
                })
                .unwrap_err();
            assert_eq!(error.to_string(), "synthetic command dispatch failure");
            fixture.service.drain_commit_notifications().await;
            let committed = fixture.store.current_rows(CHAT).unwrap();
            assert_eq!(committed.len(), 2);
            assert_eq!(*published.borrow(), committed);
        })
        .await;
}

#[tokio::test]
async fn does_not_invoke_either_action_when_the_atomic_append_fails() {
    LocalSet::new()
        .run_until(async {
            let dispatches = Rc::new(Cell::new(0));
            let observed = dispatches.clone();
            let fixture = Fixture::with_options(|_, options| {
                options.command_sink = Some(Rc::new(move |_| {
                    observed.set(observed.get() + 1);
                    Ok(())
                }));
            }).await;
            let db = rusqlite::Connection::open(fixture.root.path().join(CHAT).join("ledger-v4.sqlite")).unwrap();
            db.execute_batch("CREATE TRIGGER fail_command_write BEFORE INSERT ON transcript_rows
                WHEN NEW.ordinal = 2 BEGIN SELECT RAISE(FAIL, 'synthetic command append failure'); END").unwrap();
            db.close().unwrap();
            let error = fixture.sink.publish(rows(&format!("Retained\n{START}\n{RESUME}\n{STOP}\n{SCHEDULE}"))).unwrap_err();
            assert!(matches!(error.downcast_ref(), Some(LedgerError::Fenced { .. })));
            assert_eq!(dispatches.get(), 0);
            assert!(fixture.store.current_rows(CHAT).unwrap().is_empty());
            assert_eq!(fixture.store.high_watermark(CHAT).unwrap().ordinal, 0);
        })
        .await;
}

async fn reopen_without_in_memory_state(
    fixture: Fixture,
) -> (
    LedgerPin,
    tempfile::TempDir,
    Rc<TranscriptLedgerStore>,
    TranscriptLedgerService,
) {
    fixture.shutdown().await;
    let Fixture {
        service,
        sink,
        store: first_store,
        root,
        ..
    } = fixture;
    drop((service, sink, first_store));
    let store = store(root.path());
    let pin = store.pin_chat_for_test(CHAT).await.unwrap();
    let service = TranscriptLedgerService::new(
        store.clone(),
        TranscriptLedgerServiceOptions {
            server_instance_id: Some(INSTANCE.into()),
            ..Default::default()
        },
    );
    (pin, root, store, service)
}

#[tokio::test]
async fn tlv5_test_07_repeated_lease_retirement_releases_permission_claims_and_keeps_history() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new().await;
            fixture.service.close_producer(CHAT).unwrap();
            let mut previous = None;
            for generation in 0..32 {
                let lease = fixture.service.open_producer(CHAT, OWNER).unwrap();
                let weak_lease = Rc::downgrade(&lease);
                fixture.begin(RUN);
                if let Some(old) = previous.take() {
                    assert!(matches!(
                        fixture
                            .service
                            .claim_permission_resolution(&old)
                            .unwrap_err()
                            .downcast_ref(),
                        Some(LedgerError::PermissionNotActionable)
                    ));
                }
                let occurrence = format!("11111111-1111-4111-8111-{generation:012x}");
                let action = control(&occurrence);
                let sink = lease.sink();
                sink.publish(permission(&occurrence, &occurrence)).unwrap();
                let claim = fixture
                    .service
                    .claim_permission_resolution(&action)
                    .unwrap();
                let weak_claim = Rc::downgrade(&claim);
                drop(claim);
                assert!(
                    weak_claim.upgrade().is_some(),
                    "the active lease keeps its exact claim"
                );

                lease.close().unwrap();
                assert!(
                    weak_claim.upgrade().is_none(),
                    "closed lease retained a claim"
                );
                assert!(
                    sink.publish(rows("after close"))
                        .unwrap_err()
                        .is::<TranscriptSinkClosedError>()
                );
                drop((lease, sink));
                assert!(
                    weak_lease.upgrade().is_none(),
                    "closed lease stayed in the service"
                );
                previous = Some(action);
            }
            fixture.assert_row_kinds(&["permission-requested"; 32]);
        })
        .await;
}

#[tokio::test]
async fn tlv5_l07_02_and_perm_07_closing_chat_or_service_fences_sinks_and_permission_controls() {
    LocalSet::new()
        .run_until(async {
            for shutdown in [false, true] {
                let fixture = Fixture::new().await;
                fixture.begin(RUN);
                fixture
                    .sink
                    .publish(permission(OCCURRENCE, OCCURRENCE))
                    .unwrap();
                let durable = fixture.assert_row_kinds(&["permission-requested"]);
                let action = control(OCCURRENCE);
                let claim = fixture
                    .service
                    .claim_permission_resolution(&action)
                    .unwrap();
                fixture
                    .service
                    .abandon_permission_resolution(&claim)
                    .unwrap();
                if shutdown {
                    fixture.shutdown().await;
                } else {
                    fixture.close_chat().await;
                }
                assert!(
                    fixture
                        .sink
                        .publish(rows("stale publication"))
                        .unwrap_err()
                        .is::<TranscriptSinkClosedError>()
                );
                assert!(matches!(
                    fixture
                        .service
                        .claim_permission_resolution(&action)
                        .unwrap_err()
                        .downcast_ref(),
                    Some(LedgerError::PermissionNotActionable)
                ));
                let (_pin, _root, reopened, _) = reopen_without_in_memory_state(fixture).await;
                assert_eq!(reopened.current_rows(CHAT).unwrap(), durable);
            }
        })
        .await;
}

#[tokio::test]
async fn tlv5_perm_07_core_restart_01_keeps_permission_history_but_restores_no_actionability_after_restart()
 {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new().await;
            fixture.begin(RUN);
            fixture
                .sink
                .publish(permission(OCCURRENCE, OCCURRENCE))
                .unwrap();
            let durable = fixture.assert_row_kinds(&["permission-requested"]);
            assert!(
                fixture
                    .service
                    .claim_permission_resolution(&control(OCCURRENCE))
                    .is_ok()
            );
            fixture.shutdown().await;

            let (_pin, _root, reopened, service) = reopen_without_in_memory_state(fixture).await;
            assert!(service.active_run_id(CHAT).is_none());
            assert!(matches!(
                service
                    .claim_permission_resolution(&control(OCCURRENCE))
                    .unwrap_err()
                    .downcast_ref(),
                Some(LedgerError::PermissionNotActionable)
            ));
            assert_eq!(reopened.current_rows(CHAT).unwrap(), durable);
        })
        .await;
}

#[derive(Clone, Copy, Debug)]
enum PermissionFence {
    ProducerReplacement,
    ViewReplacement,
    ChatDeletion,
    RunEnded,
    Cancelled,
    Expired,
    LedgerClose,
}

#[tokio::test]
async fn tlv5_perm_07_rejects_held_permission_completions_after_every_lifecycle_fence() {
    LocalSet::new()
        .run_until(async {
            for fence in [
                PermissionFence::ProducerReplacement,
                PermissionFence::ViewReplacement,
                PermissionFence::ChatDeletion,
                PermissionFence::RunEnded,
                PermissionFence::Cancelled,
                PermissionFence::Expired,
                PermissionFence::LedgerClose,
            ] {
                assert_permission_fenced(fence).await;
            }
        })
        .await;
}

async fn assert_permission_fenced(fence: PermissionFence) {
    let fixture = Fixture::new().await;
    fixture.begin(RUN);
    fixture
        .sink
        .publish(permission(OCCURRENCE, OCCURRENCE))
        .unwrap();
    let durable = fixture.assert_row_kinds(&["permission-requested"]);
    let action = control(OCCURRENCE);
    let claim = fixture
        .service
        .claim_permission_resolution(&action)
        .unwrap();
    let expected: &[&str] = match fence {
        PermissionFence::ProducerReplacement => {
            fixture.service.close_producer(CHAT).unwrap();
            fixture.service.open_producer(CHAT, OWNER).unwrap();
            fixture.begin(NEXT_RUN);
            &["permission-requested"]
        }
        PermissionFence::ViewReplacement => {
            fixture.replace_view("replacement").await;
            &[]
        }
        PermissionFence::ChatDeletion => {
            fixture.delete_chat().await;
            &[]
        }
        PermissionFence::RunEnded => {
            fixture.terminal(
                RUN,
                AgentRunOutcome::Finished {
                    final_response: None,
                },
            );
            &["permission-requested", "run-ended"]
        }
        PermissionFence::Cancelled | PermissionFence::Expired => {
            let (lifecycle, expected) = if matches!(fence, PermissionFence::Cancelled) {
                (
                    AgentTerminalPermission::Cancelled {
                        permission_occurrence_id: OCCURRENCE.into(),
                        reason: None,
                    },
                    &["permission-requested", "permission-cancelled"][..],
                )
            } else {
                (
                    AgentTerminalPermission::Expired {
                        permission_occurrence_id: OCCURRENCE.into(),
                    },
                    &["permission-requested", "permission-expired"][..],
                )
            };
            fixture
                .sink
                .publish(AgentProducerEvent::Permission {
                    run_id: RUN.into(),
                    permission: AgentProducerPermission::Terminal { lifecycle },
                })
                .unwrap();
            expected
        }
        PermissionFence::LedgerClose => {
            fixture.shutdown().await;
            &["permission-requested"]
        }
    };
    let decision = PermissionDecisionPayload {
        allow: true,
        always_allow: None,
        response: None,
    };
    let rejected = fixture
        .service
        .complete_permission_resolution(&claim, decision)
        .unwrap_err();
    assert!(
        matches!(
            rejected.downcast_ref(),
            Some(LedgerError::PermissionNotActionable)
        ),
        "{fence:?}: {rejected}"
    );
    fixture
        .service
        .abandon_permission_resolution(&claim)
        .unwrap();
    let reclaimed = fixture
        .service
        .claim_permission_resolution(&action)
        .unwrap_err();
    assert!(
        matches!(
            reclaimed.downcast_ref(),
            Some(LedgerError::PermissionNotActionable)
        ),
        "{fence:?}: {reclaimed}"
    );

    if matches!(fence, PermissionFence::ChatDeletion) {
        assert!(!fixture.root.path().join(CHAT).exists());
    } else {
        let reader = if matches!(fence, PermissionFence::LedgerClose) {
            store(fixture.root.path())
        } else {
            fixture.store.clone()
        };
        let pin = reader.pin_chat_for_test(CHAT).await.unwrap();
        let rows = reader.current_rows(CHAT).unwrap();
        assert_eq!(
            rows.iter().map(|row| row.data.kind()).collect::<Vec<_>>(),
            expected,
            "{fence:?}"
        );
        if !expected.is_empty() {
            assert_eq!(rows[0], durable[0], "{fence:?}");
        }
        drop(pin);
        if matches!(fence, PermissionFence::LedgerClose) {
            reader.close_for_test().await.unwrap();
        }
    }
    fixture.service.drain_commit_notifications().await;
    fixture.shutdown().await;
}

#[tokio::test]
async fn tlv5_l05_05_core_restart_01_does_not_synthesize_a_run_ended_row_for_a_run_lost_with_the_process()
 {
    use crate::{
        contracts::transcript_view_id, input_submission::input_detail, service::AppendInput,
    };
    use garcon_contract::chat_types::UserMessage;

    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new().await;
            let detail = input_detail(
                UserMessage {
                    timestamp: AT.into(),
                    content: "accepted before crash".into(),
                    images: None,
                    metadata: None,
                    presentation: None,
                },
                vec![],
                Some("message-1".into()),
                false,
            );
            let accepted = fixture
                .service
                .append_input_and_compose(
                    CHAT,
                    AppendInput {
                        view_id: &transcript_view_id(VIEW).unwrap(),
                        detail: &detail,
                        excluded_ordinals: None,
                        preamble_boundary: None,
                        preambles: &[],
                    },
                )
                .unwrap();
            assert!(accepted.inserted);
            fixture.begin(RUN);
            assert!(fixture.service.is_run_active(CHAT, Some(RUN)));

            let (_pin, _root, store, restarted) = reopen_without_in_memory_state(fixture).await;
            assert_eq!(restarted.active_run_id(CHAT), None);
            assert!(
                restarted
                    .take_prepared_input(CHAT, Some("message-1"))
                    .is_none()
            );
            let expected = std::slice::from_ref(&accepted.input);
            assert_eq!(store.current_rows(CHAT).unwrap(), expected);
            assert_eq!(store.resend_candidates(CHAT).unwrap(), expected);
        })
        .await;
}

#[tokio::test]
async fn restores_a_failed_run_detail_exactly_without_restoring_an_active_run() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new().await;
            fixture.begin(RUN);
            let error = AgentRunFailureDetail {
                code: "PROVIDER_FAILURE".into(),
                message: Some("provider failed: \u{1f642}\nsecond line".into()),
            };
            fixture.terminal(
                RUN,
                AgentRunOutcome::Failed {
                    error: Some(error.clone()),
                },
            );
            fixture.shutdown().await;
            let (_pin, _root, store, restarted) = reopen_without_in_memory_state(fixture).await;

            assert_eq!(restarted.active_run_id(CHAT), None);
            let committed = store.current_rows(CHAT).unwrap();
            assert_eq!(committed.len(), 1);
            let row = &committed[0];
            assert_eq!(
                (row.view_id.as_str(), row.ordinal, row.at.as_str()),
                (VIEW, 1, AT)
            );
            assert!(row.provider_meta.is_none());
            assert_eq!(
                row.data,
                LedgerRowData::RunEnded {
                    origin: RunOrigin::Provider,
                    outcome: RunOutcome::Failed,
                    error: Some(error),
                }
            );
        })
        .await;
}

enum FailedWrite {
    Rows,
    ProviderTerminal,
    Interrupt,
    DispatchFailure,
}

async fn assert_abandons_only_the_affected_run_after_a_write_failure(operation: FailedWrite) {
    use crate::errors::TranscriptSinkClosedError;

    LocalSet::new()
        .run_until(async {
            const FAILED: &str = "failed-chat";
            const HEALTHY: &str = "healthy-chat";
            const FAILED_RUN: &str = "failed-run";
            const HEALTHY_RUN: &str = "healthy-run";
            let root = tempfile::tempdir().unwrap();
            let store = store(root.path());
            let _failed_pin = initialize(&store, FAILED, "failed-view", &[]).await;
            let _healthy_pin = initialize(&store, HEALTHY, "healthy-view", &[]).await;
            let service = Rc::new(TranscriptLedgerService::new(
                store.clone(),
                Default::default(),
            ));
            let failed = service.open_producer(FAILED, OWNER).unwrap();
            let healthy = service.open_producer(HEALTHY, OWNER).unwrap();
            service.begin_run(FAILED, Some(FAILED_RUN)).unwrap();
            service.begin_run(HEALTHY, Some(HEALTHY_RUN)).unwrap();

            let abandoned = Rc::new(RefCell::new(Vec::new()));
            let observed = abandoned.clone();
            let _abandoned = service.subscribe_run_abandoned(Rc::new(move |event| {
                observed
                    .borrow_mut()
                    .push((event.chat_id.clone(), event.run_id.clone()));
                TranscriptCommitWork::Complete(Ok(()))
            }));
            let commits = Rc::new(RefCell::new(Vec::new()));
            let observed = commits.clone();
            let _commits = service.subscribe(Rc::new(move |event| {
                let TranscriptCommitEvent::RunEnded {
                    chat_id,
                    run_id,
                    row,
                    ..
                } = &*event
                else {
                    panic!("unexpected commit: {event:?}");
                };
                observed.borrow_mut().push((
                    chat_id.clone(),
                    run_id.clone(),
                    row.view_id.to_string(),
                    row.ordinal,
                ));
                TranscriptCommitWork::Complete(Ok(()))
            }));
            let db = rusqlite::Connection::open(root.path().join(FAILED).join("ledger-v4.sqlite"))
                .unwrap();
            db.execute_batch(
                "CREATE TRIGGER fail_write BEFORE INSERT ON transcript_rows BEGIN
             SELECT RAISE(FAIL, 'synthetic write failure');
           END",
            )
            .unwrap();
            drop(db);
            let terminal = |run_id: &str| AgentProducerEvent::RunEnded {
                run_id: run_id.into(),
                outcome: AgentRunOutcome::Finished {
                    final_response: None,
                },
                working_directory: None,
            };
            let result = match operation {
                FailedWrite::Rows => failed.sink().publish(rows("Undelivered response")),
                FailedWrite::ProviderTerminal => failed.sink().publish(terminal(FAILED_RUN)),
                FailedWrite::Interrupt => service.interrupt_run(FAILED).map(drop),
                FailedWrite::DispatchFailure => {
                    service.fail_run(FAILED, FAILED_RUN, None).map(drop)
                }
            };
            assert!(matches!(
                result.unwrap_err().downcast_ref(),
                Some(LedgerError::Fenced { .. })
            ));
            service.drain_commit_notifications().await;
            let expected = [(FAILED.to_owned(), FAILED_RUN.to_owned())];
            assert_eq!(*abandoned.borrow(), expected);
            assert!(!service.is_run_active(FAILED, None));
            assert!(failed.closed());
            assert!(store.current_rows(FAILED).unwrap().is_empty());
            assert!(
                service
                    .fail_run(FAILED, FAILED_RUN, None)
                    .unwrap()
                    .is_none()
            );
            assert!(
                failed
                    .sink()
                    .publish(terminal(FAILED_RUN))
                    .unwrap_err()
                    .is::<TranscriptSinkClosedError>()
            );
            service.drain_commit_notifications().await;
            assert!(commits.borrow().is_empty());

            assert!(service.is_run_active(HEALTHY, Some(HEALTHY_RUN)));
            healthy.sink().publish(terminal(HEALTHY_RUN)).unwrap();
            service.drain_commit_notifications().await;
            assert_eq!(
                *commits.borrow(),
                [(
                    HEALTHY.to_owned(),
                    HEALTHY_RUN.to_owned(),
                    "healthy-view".into(),
                    1
                )]
            );
            assert_eq!(*abandoned.borrow(), expected);
        })
        .await;
}

#[tokio::test]
async fn abandons_only_the_affected_run_after_a_rows_write_failure() {
    assert_abandons_only_the_affected_run_after_a_write_failure(FailedWrite::Rows).await;
}

#[tokio::test]
async fn abandons_only_the_affected_run_after_a_provider_terminal_write_failure() {
    assert_abandons_only_the_affected_run_after_a_write_failure(FailedWrite::ProviderTerminal)
        .await;
}

#[tokio::test]
async fn abandons_only_the_affected_run_after_an_interrupt_write_failure() {
    assert_abandons_only_the_affected_run_after_a_write_failure(FailedWrite::Interrupt).await;
}

#[tokio::test]
async fn abandons_only_the_affected_run_after_a_dispatch_failure_write_failure() {
    assert_abandons_only_the_affected_run_after_a_write_failure(FailedWrite::DispatchFailure).await;
}
