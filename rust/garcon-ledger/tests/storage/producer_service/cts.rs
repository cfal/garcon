use std::{cell::RefCell, rc::Rc};

use garcon_contract::{chat_command_contracts::PermissionDecisionPayload, chat_types::ChatMessage};
use garcon_interface::producer::{
    AgentEstablishedSession, AgentProducerEvent, AgentProducerPermission, AgentProducerSink,
    AgentRunFailureDetail, AgentRunOutcome,
};
use garcon_js::{clock::ManualClock, date_parse::date_parse};
use garcon_ledger::{
    contracts::{LedgerRow, LedgerRowData, RunOrigin, RunOutcome},
    errors::LedgerError,
    garcon_command_publication::GarconCommandDispatch,
    presentation::ledger_rows_to_messages,
    projection::message_for_conversation_row,
    service::{
        TranscriptCommitEvent, TranscriptCommitWork, TranscriptLedgerService,
        TranscriptLedgerServiceOptions,
    },
    store::TranscriptLedgerStore,
};
use serde_json::json;
use tokio::task::LocalSet;

use super::{
    AT, CHAT, INSTANCE, LATE_OCCURRENCE, OCCURRENCE, OWNER, RUN, VIEW, control, initialize,
    permission, rows, store,
};

const NEXT_RUN: &str = "next-run";

struct Fixture {
    service: Rc<TranscriptLedgerService>,
    sink: Rc<dyn AgentProducerSink>,
    store: Rc<TranscriptLedgerStore>,
    _root: tempfile::TempDir,
}

impl Fixture {
    fn new() -> Self {
        Self::with_options(|_, _| {})
    }

    fn with_options(
        configure: impl FnOnce(&Rc<TranscriptLedgerStore>, &mut TranscriptLedgerServiceOptions),
    ) -> Self {
        let root = tempfile::tempdir().unwrap();
        let store = store(root.path());
        initialize(&store, CHAT, VIEW, &[]);
        let mut options = TranscriptLedgerServiceOptions {
            server_instance_id: Some(INSTANCE.into()),
            clock: Some(Rc::new(ManualClock::new(date_parse(AT).unwrap()))),
            ..Default::default()
        };
        configure(&store, &mut options);
        let service = Rc::new(TranscriptLedgerService::new(store.clone(), options));
        let sink = service.open_producer(CHAT, OWNER).unwrap().sink();
        Self {
            service,
            sink,
            store,
            _root: root,
        }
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
            let fixture = Fixture::new();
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
        })
        .await;
}

#[tokio::test]
async fn tlv5_l05_04_core_unit_01_ignores_stale_terminals_while_retaining_late_content_and_session_facts()
 {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new();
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
            fixture.begin(NEXT_RUN);
            fixture.terminal(
                RUN,
                AgentRunOutcome::Finished {
                    final_response: None,
                },
            );
            fixture.sink.publish(rows("late provider output")).unwrap();
            fixture.session("late-session");

            assert!(fixture.service.is_run_active(CHAT, Some(NEXT_RUN)));
            fixture.assert_row_kinds(&["run-ended", "provider-row", "session"]);
            fixture.assert_session(3, "late-session");
        })
        .await;
}

#[tokio::test]
async fn records_a_core_failure_once_and_ignores_the_later_provider_end() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new();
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
            let fixture = Fixture::new();
            fixture.begin(NEXT_RUN);
            let commits = Rc::new(RefCell::new(Vec::new()));
            let observer = commits.clone();
            let _subscription = fixture.service.subscribe(Rc::new(move |event| {
                let TranscriptCommitEvent::Rows {
                    chat_id,
                    view_id,
                    rows,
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
            let fixture = Fixture::new();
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
async fn commits_late_permission_facts_without_making_them_actionable() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new();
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
                    } = command
                    else {
                        panic!("expected a chat ID request");
                    };
                    assert_eq!(
                        (chat_id, view_id.as_str(), run_id, at),
                        (CHAT, VIEW, None, AT)
                    );
                    let head = store.high_watermark(chat_id)?;
                    assert_eq!((&head.view_id, head.ordinal), (view_id, 1));
                    record.borrow_mut().push(head.ordinal);
                    Ok(())
                }));
            });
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
