use std::future::ready;

use async_trait::async_trait;
use futures::future::{FutureExt, LocalBoxFuture};
use garcon_base::{KeyedLock, domain_error::as_domain_error, log::create_logger};
use garcon_contract::chat_row_contracts::parse_add_chat_row_request;
use garcon_js::ManualClock;
use garcon_ledger::{
    contracts::TranscriptView,
    errors::LedgerError,
    service::{TranscriptLedgerService, TranscriptLedgerServiceOptions},
    store::{InitializeViewInput, TranscriptLedgerStore, TranscriptReadSignal},
    view_reader::TranscriptViewAdoption,
};
use serde_json::json;

use super::*;
use garcon_chats::agent_ownership_journal::{
    OwnershipAgent, OwnershipAgentDirectory, OwnershipLedger,
};
use garcon_chats::chat_row_service::{ChatRowAdmission, ChatRowService};
use garcon_chats::store::{ChatRemovalReason, NewChatRegistryEntry};
use garcon_contract::{
    chat_row_contracts::{AddChatRowStatus, CHAT_ROW_CONTENT_MAX_BYTES},
    preambles::ChatPreambleSelection,
};
use tokio_util::sync::CancellationToken;

use super::row_workflow::{CHAT_LIMIT, CLI_ROW_VIEW_ID_MAX_BYTES, WORKSPACE_LIMIT};

mod return_authority;

const CHAT: &str = "1000000000000001";
const SERVER: &str = "synthetic-owner-server";

fn request_permission(
    lease: &Rc<garcon_ledger::producer_lease::ProducerLease>,
    run: &str,
    occurrence: &str,
) -> garcon_contract::chat_transient_feed::ChatTransientControlAction {
    lease
        .sink()
        .publish(
            serde_json::from_value(json!({
                "type":"permission","runId":run,
                "lifecycle":{
                    "kind":"requested","permissionOccurrenceId":occurrence,
                    "requestedTool":{"type":"bash-tool-use","timestamp":"2026-01-01T00:00:00.000Z",
                        "toolId":occurrence,"command":"pwd"},
                    "options":[],
                },
                "decision":{"permissionOccurrenceId":occurrence,"response":{
                    "executorId":"local","instanceId":"synthetic-executor","integrationId":"shell",
                    "kind":"permission-response","id":occurrence,
                }},
            }))
            .unwrap(),
        )
        .unwrap();
    garcon_contract::chat_transient_feed::ChatTransientControlAction {
        server_instance_id: SERVER.into(),
        chat_id: CHAT.into(),
        run_id: run.into(),
        permission_occurrence_id: occurrence.into(),
    }
}

fn allow_permission() -> garcon_contract::chat_command_contracts::PermissionDecisionPayload {
    garcon_contract::chat_command_contracts::PermissionDecisionPayload {
        allow: true,
        always_allow: None,
        response: None,
    }
}

fn session(id: &str) -> garcon_interface::producer::AgentProducerEvent {
    use garcon_interface::producer::{AgentEstablishedSession, AgentProducerEvent};
    AgentProducerEvent::Session {
        session: AgentEstablishedSession {
            agent_session_id: id.into(),
            native_session: None,
            native_seed_receipt: None,
        },
    }
}

#[tokio::test]
async fn remote_credit_allows_a_maximum_frame_after_same_id_recreation() {
    tokio::task::LocalSet::new()
        .run_until(async {
            use garcon_chats::store::ChatRemovalReason;
            use garcon_link::{
                limits::PRODUCER_RELAY_RETENTION_TARGET_BYTES,
                session_socket::SESSION_MESSAGE_BYTES,
            };
            let f = OwnerFixture::open().await;
            let chat = ChatId::parse_str(CHAT).unwrap();
            let budget = &f.supervisor.state.remote_budget;
            eprintln!(
                "remote producer entry: queue slot {}, owned frame {}, fixed charge {} bytes",
                transition::ready_entry_size::<OwnerPayloads>(),
                std::mem::size_of::<RemoteFrame>(),
                crate::remote_producer_budget::FRAME_OVERHEAD,
            );
            let original = f.supervisor.state.capture_incarnation(&chat).unwrap();
            let full = PRODUCER_RELAY_RETENTION_TARGET_BYTES
                - crate::remote_producer_budget::FRAME_OVERHEAD;
            let held = budget.reserve(original, full).unwrap();
            assert!(budget.reserve(original, 0).is_none());
            f.supervisor
                .state
                .registry
                .remove_chat(&chat, ChatRemovalReason::UserDeletion)
                .unwrap();
            f.add_chat(&chat);
            let successor = f.supervisor.state.capture_incarnation(&chat).unwrap();
            assert_ne!(original, successor);
            let legal = budget
                .reserve(successor, SESSION_MESSAGE_BYTES)
                .expect("older incarnation consumed the successor's budget");
            assert!(budget.reserve(successor, SESSION_MESSAGE_BYTES).is_none());
            drop(held);
            drop(legal);
            assert!(budget.reserve(successor, full).is_some());
            f.supervisor.seal_and_drain().await;
        })
        .await;
}

#[tokio::test]
async fn inline_session_and_an_unpolled_cli_row_use_the_same_settlement_order() {
    tokio::task::LocalSet::new()
        .run_until(async {
            for row_first in [true, false] {
                let f = OwnerFixture::open().await;
                let chat = ChatId::parse_str(CHAT).unwrap();
                let lease = f.supervisor.open_producer(CHAT, "shell").unwrap();
                let sink = lease.sink();
                let incarnation = f.supervisor.state.capture_incarnation(&chat).unwrap();
                let seen = Rc::new(RefCell::new(Vec::new()));
                let observed = seen.clone();
                let _listener = f.ledger.subscribe(Rc::new(move |event| {
                    use garcon_ledger::service::{TranscriptCommitEvent, TranscriptCommitWork};
                    let address = match event.as_ref() {
                        TranscriptCommitEvent::Rows { rows, .. } => (rows[0].ordinal, "notice"),
                        TranscriptCommitEvent::Session { row, .. } => (row.ordinal, "session"),
                        _ => panic!("unexpected commit"),
                    };
                    observed.borrow_mut().push(address);
                    TranscriptCommitWork::Complete(Ok(()))
                }));
                if !row_first {
                    sink.publish(session("session")).unwrap();
                }
                let row = f.offer(input(), incarnation).unwrap();
                if row_first {
                    assert!(
                        f.stored(&chat, "stable").is_none(),
                        "row was already polled"
                    );
                    sink.publish(session("session")).unwrap();
                    assert_eq!(f.stored(&chat, "stable").unwrap().0, 1);
                }
                let row = row.await.unwrap().unwrap();
                assert_eq!(row.ordinal, if row_first { 1 } else { 2 });
                f.ledger.drain_commit_notifications().await;
                let durable = f.store.current_rows(CHAT).unwrap();
                let order: Vec<_> = durable
                    .iter()
                    .map(|row| (row.ordinal, row.data.kind()))
                    .collect();
                let expected = if row_first {
                    [(1, "notice"), (2, "session")]
                } else {
                    [(1, "session"), (2, "notice")]
                };
                assert_eq!(order, expected);
                assert_eq!(*seen.borrow(), expected);
                f.workflow.seal_and_drain().await;
            }
        })
        .await;
}

#[tokio::test]
async fn session_callback_reenters_after_registration_while_fanout_is_pending() {
    tokio::task::LocalSet::new()
        .run_until(async {
            use garcon_ledger::service::{TranscriptCommitEvent, TranscriptCommitWork};
            let f = OwnerFixture::open().await;
            let lease = f.supervisor.open_producer(CHAT, "shell").unwrap();
            let sink = lease.sink();
            let (release, held) = oneshot::channel();
            let held = RefCell::new(Some(held));
            let seen = Rc::new(RefCell::new(Vec::new()));
            let _commits = f.ledger.subscribe(Rc::new({
                let seen = seen.clone();
                move |evt| {
                    let ordinal = match evt.as_ref() {
                        TranscriptCommitEvent::Session { row, .. } => row.ordinal,
                        TranscriptCommitEvent::Rows { rows, .. } => rows[0].ordinal,
                        _ => panic!("unexpected commit"),
                    };
                    seen.borrow_mut().push(ordinal);
                    match held.take() {
                        Some(held) => TranscriptCommitWork::Pending(
                            async move {
                                held.await.unwrap();
                                Ok(())
                            }
                            .boxed_local(),
                        ),
                        None => TranscriptCommitWork::Complete(Ok(())),
                    }
                }
            }));
            let nested = Rc::new(RefCell::new(None));
            let _hook = f.ledger.subscribe_session_committed(Rc::new({
                let nested = nested.clone();
                let ledger = f.ledger.clone();
                let supervisor = f.supervisor.clone();
                let workflow = f.workflow.clone();
                let store = f.store.clone();
                let chat = ChatId::parse_str(CHAT).unwrap();
                let incarnation = supervisor.state.capture_incarnation(&chat).unwrap();
                move |event| {
                    if event.row.ordinal == 1 {
                        let registered = ledger
                            .capture_after_commit_dispatch(CHAT, || true)
                            .now_or_never()
                            .is_none();
                        let row = input();
                        let credit = workflow.reserve_for_test(&row, incarnation).unwrap();
                        let reply = supervisor.offer(row, credit).unwrap();
                        let deferred = store.high_watermark(CHAT).unwrap().ordinal == 1;
                        nested.replace(Some((registered, deferred, reply)));
                    }
                    Ok(())
                }
            }));
            sink.publish(session("outer")).unwrap();
            let (registered, deferred, reply) = nested.take().expect("session hook did not run");
            assert!(registered, "post-commit hook ran before Q1 registration");
            assert!(deferred, "callback started a recursive settlement pump");
            let receipt = reply
                .now_or_never()
                .expect("same-poll offer did not settle")
                .unwrap()
                .unwrap();
            assert_eq!(receipt.ordinal, 2);
            let stored = f.store.current_rows(CHAT).unwrap();
            assert_eq!(
                stored.iter().map(|row| row.data.kind()).collect::<Vec<_>>(),
                ["session", "notice"]
            );
            assert!(
                seen.borrow().is_empty(),
                "Q1 fanout was unexpectedly polled inline"
            );
            f.ledger.capture_after_commit_dispatch(CHAT, || ()).await;
            assert_eq!(*seen.borrow(), [1, 2]);
            release.send(()).unwrap();
            f.ledger.drain_commit_notifications().await;
            assert_eq!(*seen.borrow(), [1, 2]);
            f.supervisor.seal_and_drain().await;
        })
        .await;
}

#[tokio::test]
async fn run_hooks_drain_older_work_and_never_reopen_a_stopped_run() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let f = OwnerFixture::open().await;
            let chat = ChatId::parse_str(CHAT).unwrap();
            let incarnation = f.supervisor.state.capture_incarnation(&chat).unwrap();
            let lease = f.supervisor.open_producer(CHAT, "shell").unwrap();
            f.supervisor.begin_producer_run(CHAT, "old").unwrap();
            let pending = f.offer(input(), incarnation).unwrap();
            let store = f.store.clone();
            let start_after = Rc::new(Cell::new(None));
            let observed_start = start_after.clone();
            f.supervisor
                .publish_run_hook(
                    CHAT,
                    &lease,
                    "old",
                    ProducerHookKind::Started,
                    Box::new(move |current| {
                        assert!(current);
                        observed_start.set(Some(store.high_watermark(CHAT)?.ordinal));
                        Ok(())
                    }),
                )
                .unwrap();
            assert_eq!(start_after.get(), Some(1));
            assert_eq!(pending.now_or_never().unwrap().unwrap().unwrap().ordinal, 1);

            let stopped = f
                .supervisor
                .stop_producer_run(CHAT, StopPosition::only_publish(Box::new(|| {})))
                .await
                .unwrap();
            assert!(stopped.interrupted);
            assert_eq!(stopped.run_id.as_deref(), Some("old"));
            f.supervisor.begin_producer_run(CHAT, "successor").unwrap();
            let observed = Rc::new(Cell::new(0));
            for run in ["old", "successor"] {
                let observed = observed.clone();
                f.supervisor
                    .publish_run_hook(
                        CHAT,
                        &lease,
                        run,
                        ProducerHookKind::Steerable,
                        Box::new(move |current| {
                            observed.set(observed.get() + usize::from(current));
                            Ok(())
                        }),
                    )
                    .unwrap();
            }
            assert_eq!(observed.get(), 1);
            assert_eq!(f.ledger.active_run_id(CHAT).as_deref(), Some("successor"));
            f.supervisor.seal_and_drain().await;
        })
        .await;
}

#[tokio::test]
async fn terminal_callback_error_preserves_the_commit() {
    tokio::task::LocalSet::new()
        .run_until(async {
            use garcon_interface::producer::{AgentProducerEvent, AgentRunOutcome};
            use garcon_ledger::service::{TranscriptCommitEvent, TranscriptCommitWork};
            let f = OwnerFixture::open().await;
            let lease = f.supervisor.open_producer(CHAT, "shell").unwrap();
            let sink = lease.sink();
            f.supervisor.begin_producer_run(CHAT, "run").unwrap();
            let published = Rc::new(Cell::new(0));
            let _observe = f.ledger.subscribe(Rc::new({
                let published = published.clone();
                move |event| {
                    assert!(matches!(
                        event.as_ref(),
                        TranscriptCommitEvent::RunEnded { .. }
                    ));
                    published.set(published.get() + 1);
                    TranscriptCommitWork::Complete(Ok(()))
                }
            }));
            let _listener = f.ledger.subscribe_run_ended_committed(Rc::new(|_| {
                Err("fixture terminal hook error".into())
            }));
            let terminal = || AgentProducerEvent::RunEnded {
                run_id: "run".into(),
                working_directory: None,
                outcome: AgentRunOutcome::Finished {
                    final_response: None,
                },
            };
            assert_eq!(
                sink.publish(terminal()).unwrap_err().to_string(),
                "fixture terminal hook error"
            );
            assert_eq!(f.store.high_watermark(CHAT).unwrap().ordinal, 1);
            assert!(f.ledger.active_run_id(CHAT).is_none());
            sink.publish(terminal()).unwrap();
            f.ledger.drain_commit_notifications().await;
            assert_eq!(published.get(), 1);
            assert_eq!(f.store.high_watermark(CHAT).unwrap().ordinal, 1);
            f.supervisor.seal_and_drain().await;
        })
        .await;
}

#[tokio::test]
async fn a_terminal_sql_error_fences_the_lease_without_publishing_success() {
    tokio::task::LocalSet::new()
        .run_until(async {
            use garcon_interface::producer::{AgentProducerEvent, AgentRunOutcome};
            use garcon_ledger::service::TranscriptCommitWork;
            let f = OwnerFixture::open().await;
            let lease = f.supervisor.open_producer(CHAT, "shell").unwrap();
            f.supervisor.begin_producer_run(CHAT, "run").unwrap();
            let published = Rc::new(Cell::new(0));
            let _listener = f.ledger.subscribe(Rc::new({
                let published = published.clone();
                move |_| {
                    published.set(published.get() + 1);
                    TranscriptCommitWork::Complete(Ok(()))
                }
            }));
            let db = rusqlite::Connection::open(f._directory.path().join("transcript-ledgers").join(CHAT).join("ledger.sqlite")).unwrap();
            db.execute_batch("CREATE TRIGGER reject_terminal BEFORE INSERT ON transcript_rows WHEN NEW.kind = 'run-ended' BEGIN SELECT RAISE(ABORT, 'fixture terminal SQL rejection'); END").unwrap();
            let error = lease.sink().publish(AgentProducerEvent::RunEnded {
                run_id: "run".into(),
                working_directory: None,
                outcome: AgentRunOutcome::Finished { final_response: None },
            }).unwrap_err();
            assert!(matches!(error.downcast_ref::<LedgerError>(), Some(LedgerError::Fenced { .. })), "{error}");
            assert!(lease.closed());
            assert!(f.ledger.active_run_id(CHAT).is_none());
            let durable: i64 = db
                .query_row("SELECT count(*) FROM transcript_rows", [], |row| row.get(0))
                .unwrap();
            assert_eq!(durable, 0);
            f.ledger.drain_commit_notifications().await;
            assert_eq!(published.get(), 0);
            f.supervisor.seal_and_drain().await;
        })
        .await;
}

#[tokio::test]
async fn stop_keeps_the_committed_abort_intent_when_a_terminal_hook_errors() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let f = OwnerFixture::open().await;
            f.supervisor.open_producer(CHAT, "shell").unwrap();
            f.supervisor.begin_producer_run(CHAT, "old").unwrap();
            let _listener = f.ledger.subscribe_run_ended_committed(Rc::new(|_| {
                Err("fixture Stop terminal hook error".into())
            }));
            let positions = Rc::new(Cell::new(0));
            let result = f
                .supervisor
                .stop_producer_run(
                    CHAT,
                    StopPosition::only_publish(Box::new({
                        let positions = positions.clone();
                        move || positions.set(positions.get() + 1)
                    })),
                )
                .await
                .unwrap();
            assert_eq!(positions.get(), 1);
            assert!(result.interrupted);
            assert_eq!(result.run_id.as_deref(), Some("old"));
            assert_eq!(f.store.high_watermark(CHAT).unwrap().ordinal, 1);
            f.supervisor.seal_and_drain().await;
        })
        .await;
}

#[tokio::test]
async fn stop_at_full_capacity_positions_its_terminal_before_a_younger_admitted_row() {
    use garcon_ledger::{
        contracts::{RunOrigin, RunOutcome},
        service::{TranscriptCommitEvent, TranscriptCommitWork},
    };

    tokio::task::LocalSet::new()
        .run_until(async {
            let f = OwnerFixture::open().await;
            let lease = f.supervisor.open_producer(CHAT, "shell").unwrap();
            f.supervisor
                .begin_producer_run(CHAT, "synthetic-run")
                .unwrap();
            let owner = f.supervisor.clone();
            let workflow = f.workflow.clone();
            let incarnation = owner.state.capture_incarnation(&input().chat_id).unwrap();
            let positioned = Rc::new(Cell::new(None));
            let younger = Rc::new(RefCell::new(None));
            let published = Rc::new(RefCell::new(Vec::new()));
            let _observe = f.ledger.subscribe(Rc::new({
                let published = published.clone();
                move |event| {
                    let ordinal = match event.as_ref() {
                        TranscriptCommitEvent::Rows { rows, .. } => rows[0].ordinal,
                        TranscriptCommitEvent::Session { row, .. }
                        | TranscriptCommitEvent::RunEnded { row, .. } => row.ordinal,
                        _ => panic!("unexpected commit"),
                    };
                    published.borrow_mut().push(ordinal);
                    TranscriptCommitWork::Complete(Ok(()))
                }
            }));
            let _hook = f.ledger.subscribe_session_committed(Rc::new({
                let (positioned, younger) = (positioned.clone(), younger.clone());
                let store = f.store.clone();
                move |_| {
                    for i in 0..CHAT_LIMIT.items {
                        let mut row = input();
                        row.client_request_id = format!("full-request-{i}");
                        row.client_message_id = format!("full-message-{i}");
                        let credit = workflow.reserve_for_test(&row, incarnation).unwrap();
                        drop(owner.offer(row, credit).unwrap());
                    }
                    assert!(matches!(
                        workflow.reserve_for_test(&input(), incarnation),
                        Err(RowRefusal::Full)
                    ));
                    let reply = owner.stop_producer_run(
                        CHAT,
                        StopPosition::only_publish(Box::new({
                            let (positioned, younger) = (positioned.clone(), younger.clone());
                            let (owner, workflow, store) =
                                (owner.clone(), workflow.clone(), store.clone());
                            move || {
                                positioned.set(Some(store.high_watermark(CHAT).unwrap().ordinal));
                                let row = input();
                                let credit = workflow.reserve_for_test(&row, incarnation).unwrap();
                                younger.replace(Some(owner.offer(row, credit).unwrap()));
                            }
                        })),
                    );
                    drop(reply);
                    Ok(())
                }
            }));

            lease.sink().publish(session("start")).unwrap();
            let stop_at = u64::try_from(CHAT_LIMIT.items).unwrap() + 2;
            assert_eq!(
                positioned.get(),
                Some(stop_at),
                "Stop did not position itself at its committed prefix"
            );
            let rows = f.store.current_rows(CHAT).unwrap();
            assert_eq!(rows.len() as u64, stop_at + 1);
            assert!(matches!(
                &rows[stop_at as usize - 1].data,
                garcon_ledger::contracts::LedgerRowData::RunEnded {
                    outcome: RunOutcome::Interrupted,
                    origin: RunOrigin::Core,
                    ..
                }
            ));
            let younger = younger.take().unwrap().await.unwrap().unwrap();
            assert_eq!(younger.ordinal, stop_at + 1);
            f.ledger.drain_commit_notifications().await;
            assert!(published.borrow().iter().copied().eq(1..=stop_at + 1));
            f.supervisor.seal_and_drain().await;
        })
        .await;
}

#[tokio::test]
async fn reserved_permission_return_settles_at_full_capacity_after_requester_drops() {
    use crate::command_support::CommandSupport;
    use garcon_ledger::{
        contracts::LedgerPermissionLifecycle,
        service::{TranscriptCommitEvent, TranscriptCommitWork},
    };

    tokio::task::LocalSet::new()
        .run_until(async {
            let f = OwnerFixture::open().await;
            let lease = f.supervisor.open_producer(CHAT, "shell").unwrap();
            f.supervisor.begin_producer_run(CHAT, "run").unwrap();
            let control = request_permission(&lease, "run", "held-permission");
            let other = request_permission(&lease, "run", "other-permission");
            let support = CommandSupport {
                chats: f.supervisor.state.registry.clone(),
                adoption: f.adoption.clone(),
                chat_mutation_lock: f.lock.clone(),
                now: Rc::new(|| 1000.0),
                tasks: TaskTracker::new(),
            };
            let seen = Rc::new(RefCell::new(Vec::new()));
            let _subscription = f.ledger.subscribe(Rc::new({
                let seen = seen.clone();
                move |event| {
                    let row = match event.as_ref() {
                        TranscriptCommitEvent::Rows { rows, .. } => &rows[0],
                        TranscriptCommitEvent::Permission { row, .. } => row.as_ref(),
                        _ => panic!("unexpected commit"),
                    };
                    seen.borrow_mut().push(row.clone());
                    TranscriptCommitWork::Complete(Ok(()))
                }
            }));
            let chat = ChatId::parse_str(CHAT).unwrap();
            let incarnation = f.supervisor.state.capture_incarnation(&chat).unwrap();
            let (release, response) = oneshot::channel();
            let (replies, receipts) = oneshot::channel();
            let mut request = Box::pin(support.with_chat_mutation_lock(chat, {
                let (owner, workflow, store) =
                    (f.supervisor.clone(), f.workflow.clone(), f.store.clone());
                move |_| async move {
                    let claim = owner.claim_permission(&control).unwrap();
                    assert_eq!(claim.response().id, "held-permission");
                    // The return is reserved before the external response can complete.
                    response.await.unwrap();
                    let before = store.high_watermark(CHAT).unwrap().ordinal;
                    let mut rows = Vec::new();
                    for i in 0..CHAT_LIMIT.items {
                        let mut row = input();
                        row.client_request_id = format!("permission-prefix-request-{i}");
                        row.client_message_id = format!("permission-prefix-message-{i}");
                        let credit = workflow.reserve_for_test(&row, incarnation).unwrap();
                        let receipt = owner.offer(row.clone(), credit).unwrap();
                        rows.push((row, receipt));
                    }
                    assert!(matches!(
                        workflow.reserve_for_test(&input(), incarnation),
                        Err(RowRefusal::Full)
                    ));
                    let slot = owner.state.slots.borrow()[&input().chat_id].clone();
                    assert_eq!(slot.order.borrow().pending_rows(), CHAT_LIMIT.items);
                    assert_eq!(store.high_watermark(CHAT).unwrap().ordinal, before);
                    claim
                        .complete(allow_permission())
                        .expect("reserved permission return lost to full ordinary capacity");
                    replies.send((before, rows)).unwrap();
                    Ok(())
                }
            }));
            assert!(futures::poll!(&mut request).is_pending());
            drop(request);
            assert!(matches!(
                f.supervisor
                    .claim_permission(&other)
                    .err()
                    .and_then(|error| error.downcast::<LedgerError>().ok())
                    .as_deref(),
                Some(LedgerError::PermissionNotActionable)
            ));
            release.send(()).unwrap();
            let (before, receipts) = tokio::time::timeout(
                std::time::Duration::from_secs(2),
                receipts,
            )
            .await
            .unwrap()
            .unwrap();
            support.drain().await;
            let offset = before as usize;
            let durable = f.store.current_rows(CHAT).unwrap();
            let settled = offset + CHAT_LIMIT.items;
            assert_eq!(durable.len(), settled + 1);
            for (i, (input, receipt)) in receipts.into_iter().enumerate() {
                let receipt = receipt.now_or_never().unwrap().unwrap().unwrap();
                assert_eq!(receipt.client_request_id, input.client_request_id);
                assert_eq!(receipt.client_message_id, input.client_message_id);
                let row = &durable[offset + i];
                assert_eq!(
                    f.stored(&input.chat_id, &input.client_message_id),
                    Some((row.ordinal, row.at.clone()))
                );
                assert_eq!(receipt.ordinal, row.ordinal);
                assert_eq!(receipt.timestamp, row.at);
            }
            assert!(matches!(
                &durable[settled].data,
                garcon_ledger::contracts::LedgerRowData::PermissionResolved {
                    lifecycle: LedgerPermissionLifecycle::Resolved { permission_occurrence_id, decision },
                } if permission_occurrence_id == "held-permission" && decision.allow
            ));
            f.ledger.drain_commit_notifications().await;
            assert_eq!(&seen.borrow()[offset..], &durable[offset..]);
            assert_eq!(f.workflow.budget_for_test(Some(incarnation)), (0, 0));
            f.supervisor.claim_permission(&other).unwrap().abandon().unwrap();
            assert_eq!(f.ledger.active_run_id(CHAT).as_deref(), Some("run"));
            lease.sink().publish(garcon_interface::producer::AgentProducerEvent::RunEnded {
                run_id: "run".into(),
                outcome: garcon_interface::producer::AgentRunOutcome::Finished { final_response: None },
                working_directory: None,
            }).unwrap();
            let finished = f.store.current_rows(CHAT).unwrap();
            assert_eq!(&finished[..durable.len()], &durable);
            assert!(matches!(
                &finished[durable.len()..],
                [row] if matches!(
                    row.data,
                    garcon_ledger::contracts::LedgerRowData::RunEnded {
                        outcome: garcon_ledger::contracts::RunOutcome::Finished,
                        ..
                    }
                )
            ));
            f.supervisor.seal_and_drain().await;
        })
        .await;
}

#[tokio::test]
async fn old_permission_dispositions_cannot_admit_against_a_live_successor_claim() {
    tokio::task::LocalSet::new()
        .run_until(async {
            for disposition in ["complete", "abandon", "retire"] {
                let f = OwnerFixture::open().await;
                let owners = &f.supervisor;
                let old = owners.open_producer(CHAT, "shell").unwrap();
                owners.begin_producer_run(CHAT, "old").unwrap();
                let old_control = request_permission(&old, "old", "reused-occurrence");
                let old_claim = owners.claim_permission(&old_control).unwrap();
                let stop = owners
                    .stop_producer_run(CHAT, StopPosition::only_publish(Box::new(|| {})))
                    .await
                    .unwrap();
                assert_eq!(stop.run_id.as_deref(), Some("old"));
                old.close().unwrap();

                let successor = owners.open_producer(CHAT, "shell").unwrap();
                owners.begin_producer_run(CHAT, "successor").unwrap();
                let new_control = request_permission(&successor, "successor", "reused-occurrence");
                let new_claim = owners.claim_permission(&new_control).unwrap();
                let durable = f.store.current_rows(CHAT).unwrap();
                let slot = owners.state.slots.borrow()[&input().chat_id].clone();
                let disposed = slot.order.borrow().disposed();

                let result = match disposition {
                    "complete" => old_claim.complete(allow_permission()),
                    "abandon" => old_claim.abandon(),
                    "retire" => old_claim.retire(),
                    _ => unreachable!(),
                };
                if disposition == "complete" {
                    assert!(matches!(
                        result.unwrap_err().downcast_ref::<LedgerError>(),
                        Some(LedgerError::PermissionNotActionable)
                    ));
                } else {
                    result.unwrap();
                }
                assert_eq!(
                    slot.order.borrow().disposed(),
                    disposed,
                    "stale {disposition} was admitted against the successor",
                );
                assert_eq!(f.store.current_rows(CHAT).unwrap(), durable);
                assert!(owners.claim_permission(&new_control).is_err());
                new_claim.complete(allow_permission()).unwrap();
                let settled = f.store.current_rows(CHAT).unwrap();
                assert_eq!(&settled[..durable.len()], &durable);
                assert_eq!(settled.len(), durable.len() + 1);
                assert_eq!(settled.last().unwrap().data.kind(), "permission-resolved");
                owners.seal_and_drain().await;
            }
        })
        .await;
}

#[tokio::test]
async fn stopped_binding_facts_stay_historical_alongside_a_live_successor() {
    use garcon_interface::producer::{AgentProducerEvent, AgentRunOutcome};
    use garcon_ledger::service::{TranscriptCommitEvent, TranscriptCommitWork};

    tokio::task::LocalSet::new()
        .run_until(async {
            let f = OwnerFixture::open().await;
            let owners = &f.supervisor;
            let lease = owners.open_producer(CHAT, "shell").unwrap();
            let sink = lease.sink();
            owners.begin_producer_run(CHAT, "old").unwrap();
            let stop = owners
                .stop_producer_run(CHAT, StopPosition::only_publish(Box::new(|| {})))
                .await
                .unwrap();
            assert_eq!(stop.run_id.as_deref(), Some("old"));
            owners.begin_producer_run(CHAT, "successor").unwrap();

            let permissions = Rc::new(RefCell::new(Vec::new()));
            let _observe = f.ledger.subscribe(Rc::new({
                let permissions = permissions.clone();
                move |commit| {
                    if let TranscriptCommitEvent::Permission { run_id, row, .. } = commit.as_ref() {
                        permissions.borrow_mut().push((row.ordinal, run_id.clone()));
                    }
                    TranscriptCommitWork::Complete(Ok(()))
                }
            }));
            let late_rows = serde_json::from_value(json!({
                "type":"rows","rows":[{"message":{"type":"assistant-message",
                    "timestamp":"2026-01-01T00:00:00.000Z","content":"Synthetic late row"}}]
            })).unwrap();
            sink.publish(late_rows).unwrap();
            let late_session = serde_json::from_value(json!({
                "type":"session","session":{
                    "agentSessionId":"synthetic-late-session",
                    "nativeSession":{"ownerId":"shell","schemaVersion":1,"value":{"id":"late-native"}},
                    "nativeSeedReceipt":null
                }
            })).unwrap();
            sink.publish(late_session).unwrap();
            let historical = request_permission(&lease, "old", "late-permission");
            sink.publish(AgentProducerEvent::RunEnded {
                run_id: "old".into(),
                outcome: AgentRunOutcome::Finished { final_response: None },
                working_directory: None,
            }).unwrap();
            sink.publish(AgentProducerEvent::Notice {
                run_id: "old".into(),
                content: "Synthetic stale notice".into(),
                title: None,
            }).unwrap();
            assert!(owners.claim_permission(&historical).is_err());
            let current = request_permission(&lease, "successor", "late-permission");
            owners.claim_permission(&current).unwrap().abandon().unwrap();
            assert_eq!(f.ledger.active_run_id(CHAT).as_deref(), Some("successor"));
            let durable = f.store.current_rows(CHAT).unwrap();
            assert_eq!(durable.iter().map(|row| (row.ordinal, row.data.kind())).collect::<Vec<_>>(), [
                (1, "run-ended"), (2, "provider-row"), (3, "session"),
                (4, "permission-requested"), (5, "permission-requested"),
            ]);
            assert!(matches!(&durable[2].data,
                garcon_ledger::contracts::LedgerRowData::Session { detail }
                if detail.agent_session_id == "synthetic-late-session"
                    && detail.native_session.as_ref().is_some_and(|native| native.value.as_value() == &json!({"id":"late-native"}))
            ));
            f.ledger.drain_commit_notifications().await;
            assert_eq!(*permissions.borrow(), [(4, None), (5, Some("successor".into()))]);
            owners.seal_and_drain().await;
        })
        .await;
}

#[tokio::test]
async fn binding_failure_closes_only_its_lease_after_the_admitted_prefix() {
    tokio::task::LocalSet::new()
        .run_until(async {
            use garcon_interface::producer::AgentRunFailureDetail;
            use garcon_ledger::contracts::RunOutcome;
            let f = OwnerFixture::open().await;
            let chat = ChatId::parse_str(CHAT).unwrap();
            let incarnation = f.supervisor.state.capture_incarnation(&chat).unwrap();
            let old = f.supervisor.open_producer(CHAT, "shell").unwrap();
            f.supervisor.begin_producer_run(CHAT, "old").unwrap();
            let row = f.offer(input(), incarnation).unwrap();
            let failure = || Some(("old".into(), AgentRunFailureDetail {
                code: "OUTCOME_UNKNOWN".into(),
                message: Some("Synthetic lost binding".into()),
            }));
            f.supervisor.fail_producer_binding(CHAT, &old, failure(), None).unwrap();
            assert!(old.closed());
            assert_eq!(row.now_or_never().unwrap().unwrap().unwrap().ordinal, 1);
            let stored = f.store.current_rows(CHAT).unwrap();
            assert_eq!(stored.len(), 2);
            assert!(matches!(&stored[1].data, LedgerRowData::RunEnded { outcome: RunOutcome::Failed, error: Some(error), .. } if error.code == "OUTCOME_UNKNOWN"));
            let successor = f.supervisor.open_producer(CHAT, "shell").unwrap();
            f.supervisor.begin_producer_run(CHAT, "successor").unwrap();
            f.supervisor.fail_producer_binding(CHAT, &old, failure(), None).unwrap();
            assert!(!successor.closed());
            assert_eq!(f.ledger.active_run_id(CHAT).as_deref(), Some("successor"));
            assert_eq!(f.store.high_watermark(CHAT).unwrap().ordinal, 2);
            f.supervisor.seal_and_drain().await;
        })
        .await;
}

#[tokio::test]
async fn final_owner_seal_cancels_no_admitted_row_and_retires_every_attempt_phase() {
    tokio::task::LocalSet::new()
        .run_until(async {
            for phase in ["unbound", "preparing", "running", "terminal"] {
                let f = OwnerFixture::open().await;
                let lease = (phase != "unbound")
                    .then(|| f.supervisor.open_producer(CHAT, "shell").unwrap());
                let sink = lease.as_ref().map(|lease| lease.sink());
                let chat = ChatId::parse_str(CHAT).unwrap();
                let incarnation = f.supervisor.state.capture_incarnation(&chat).unwrap();
                let attempt = Rc::new(crate::execution_attempt::QueueExecutionAttempt::new(
                    crate::turn_identity::TurnIdentity {
                        turn_id: Some("run".into()),
                        client_request_id: None,
                    },
                    None,
                ));
                f.supervisor.reserve_preparing(CHAT, &attempt).unwrap();
                if matches!(phase, "running" | "terminal") {
                    f.supervisor.begin_producer_run(CHAT, "run").unwrap();
                }
                if phase == "terminal" {
                    sink.as_ref()
                        .unwrap()
                        .publish(garcon_interface::producer::AgentProducerEvent::RunEnded {
                            run_id: "run".into(),
                            working_directory: None,
                            outcome: garcon_interface::producer::AgentRunOutcome::Finished {
                                final_response: None,
                            },
                        })
                        .unwrap();
                }
                let slot = f.supervisor.state.slots.borrow()[&chat].clone();
                let mut return_token = None;
                if phase == "running" {
                    let epoch = slot.producer.borrow().as_ref().unwrap().epoch;
                    let turn = slot.attempt.borrow().as_ref().unwrap().generation;
                    return_token = Some(
                        slot.order
                            .borrow_mut()
                            .reserve_permission(incarnation, turn, epoch)
                            .unwrap(),
                    );
                }
                let row = f.offer(input(), incarnation).unwrap();
                f.supervisor.seal_producer_ingress();
                if let Some(sink) = sink {
                    assert!(sink.publish(session("past fence")).is_err());
                }
                tokio::time::timeout(
                    std::time::Duration::from_secs(2),
                    f.supervisor.seal_and_drain(),
                )
                .await
                .unwrap();
                assert!(row.await.unwrap().unwrap().success);
                if let Some(lease) = lease {
                    assert!(lease.closed());
                }
                assert!(f.supervisor.state.slots.borrow().is_empty());
                assert!(slot.order.borrow().can_retire(slot.identity));
                assert!(slot.attempt.borrow().is_none());
                if let Some(token) = return_token {
                    assert!(!slot.order.borrow_mut().release_reservation(token));
                }
            }
        })
        .await;
}

struct ExistingFixtureView(TranscriptView);

impl TranscriptViewAdoption for ExistingFixtureView {
    fn ensure<'a>(
        &'a self,
        _chat_id: &'a str,
        _signal: Option<TranscriptReadSignal<'a>>,
    ) -> LocalBoxFuture<'a, ExecutorResult<TranscriptView>> {
        ready(Ok(self.0.clone())).boxed_local()
    }
}

struct UnusedOwnershipPorts;

impl OwnershipAgentDirectory for UnusedOwnershipPorts {
    fn get(&self, _: &str, _: Option<&str>) -> Option<OwnershipAgent> {
        panic!("appending a row must not reach an executor");
    }
}

#[async_trait(?Send)]
impl OwnershipLedger for UnusedOwnershipPorts {
    async fn delete_chat(&self, _: &str) -> ExecutorResult<()> {
        panic!("appending a row must not delete its ledger");
    }
}

struct OwnerFixture {
    supervisor: Rc<ChatSupervisor>,
    workflow: Rc<ChatRowWorkflow>,
    lock: Rc<KeyedLock>,
    adoption: Rc<dyn TranscriptViewAdoption>,
    store: Rc<TranscriptLedgerStore>,
    ledger: Rc<TranscriptLedgerService>,
    clock: Rc<ManualClock>,
    _directory: tempfile::TempDir,
}

impl OwnerFixture {
    async fn open() -> Self {
        let directory = tempfile::tempdir().unwrap();
        let session = json!({
            "agentId":"shell","agentOwnershipEpoch":"fixture-epoch","agentSettingsById":{},
            "projectPath":"/srv/seeded-project","carryOverSegments":[],"nativeSeedReceipt":null,
            "carryOverMigrationQuarantine":null,"parentChatId":null,"lineage":null,
        });
        std::fs::write(
            directory.path().join("chats.json"),
            json!({"version":6,"sessions":{(CHAT):session}}).to_string(),
        )
        .unwrap();
        let registry = ChatRegistry::open(directory.path()).await.unwrap();
        let store = Rc::new(
            TranscriptLedgerStore::new(
                &directory
                    .path()
                    .join("transcript-ledgers")
                    .to_string_lossy(),
                Default::default(),
            )
            .unwrap(),
        );
        let view = store
            .initialize_current_view(
                CHAT,
                InitializeViewInput {
                    view_id: Some(transcript_view_id("fixture-view").unwrap()),
                    content_start_ordinal: 1,
                    rows: &[],
                },
            )
            .unwrap();
        let clock = Rc::new(ManualClock::new(1000));
        let journal = AgentOwnershipJournal::open(
            directory.path(),
            registry.clone(),
            Rc::new(UnusedOwnershipPorts),
            Rc::new(UnusedOwnershipPorts),
            Rc::new(|_| true),
            Default::default(),
        )
        .await
        .unwrap();
        let ledger = Rc::new(TranscriptLedgerService::new(
            store.clone(),
            TranscriptLedgerServiceOptions {
                clock: Some(clock.clone()),
                server_instance_id: Some(SERVER.into()),
                ..Default::default()
            },
        ));
        let supervisor = Rc::new(ChatSupervisor::new(
            registry,
            journal,
            ledger.take_ledger_writer().unwrap(),
        ));
        let adoption: Rc<dyn TranscriptViewAdoption> = Rc::new(ExistingFixtureView(view));
        let lock = Rc::new(KeyedLock::new());
        let workflow = Rc::new(ChatRowWorkflow::new(
            supervisor.clone(),
            adoption.clone(),
            lock.clone(),
        ));
        Self {
            supervisor,
            workflow,
            lock,
            adoption,
            store,
            ledger,
            clock,
            _directory: directory,
        }
    }

    fn offer(
        &self,
        input: AddChatRowRequest,
        incarnation: ChatIncarnation,
    ) -> Result<oneshot::Receiver<ExecutorResult<AddChatRowResponse>>, RowRefusal> {
        let credit = self.workflow.reserve_for_test(&input, incarnation)?;
        self.supervisor.offer(input, credit)
    }

    fn add_chat(&self, id: &ChatId) {
        self.supervisor
            .state
            .registry
            .add_chat(NewChatRegistryEntry::new(
                id.clone(),
                "shell".into(),
                "fixture".into(),
                self._directory.path().to_string_lossy().into_owned(),
                ChatPreambleSelection {
                    revision: 0,
                    ordered_preamble_ids: vec![],
                },
            ))
            .unwrap();
    }

    fn stored(&self, chat: &ChatId, id: &str) -> Option<(u64, String)> {
        let db = rusqlite::Connection::open_with_flags(
            self._directory
                .path()
                .join("transcript-ledgers")
                .join(chat.as_str())
                .join("ledger.sqlite"),
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        )
        .unwrap();
        use rusqlite::OptionalExtension;
        db.query_row(
            "SELECT ordinal, at FROM transcript_rows WHERE client_message_id = ?",
            [id],
            |row| Ok((row.get::<_, i64>(0)? as u64, row.get(1)?)),
        )
        .optional()
        .unwrap()
    }
}

fn input() -> AddChatRowRequest {
    parse_add_chat_row_request(&json!({
        "chatId":CHAT,"transcriptViewId":"fixture-view","clientRequestId":"first",
        "clientMessageId":"stable","presentation":{"style":"notice"},
        "format":"plain","disclosure":"expanded","content":"Synthetic row",
    }))
    .unwrap()
}

#[tokio::test]
async fn an_overlong_view_is_refused_before_admission() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let f = OwnerFixture::open().await;
            let mut request = input();
            let chat = request.chat_id.clone();
            let (release, holder) = hold_lock(&f, &chat).await;
            let signal = CancellationToken::new();
            request.transcript_view_id = "\u{e9}".repeat(CLI_ROW_VIEW_ID_MAX_BYTES / 2);
            let mut at_limit = f.workflow.add_row(request.clone(), &signal);
            assert!(futures::poll!(&mut at_limit).is_pending());
            assert_eq!(f.workflow.budget_for_test(None).0, 1);

            request.transcript_view_id.push('x');
            let result = std::time::Duration::from_secs(5);
            let error = tokio::time::timeout(result, f.workflow.add_row(request, &signal))
                .await
                .expect("overlong view reached the owner's blocked mailbox")
                .unwrap_err();
            assert!(matches!(
                error.downcast_ref::<LedgerError>(),
                Some(LedgerError::StaleView { .. })
            ));
            assert_eq!(f.workflow.budget_for_test(None).0, 1);
            release.send(()).unwrap();
            holder.await.unwrap();
            assert!(matches!(
                at_limit.await.unwrap_err().downcast_ref::<LedgerError>(),
                Some(LedgerError::StaleView { .. })
            ));
            assert!(f.stored(&chat, "stable").is_none());
        })
        .await;
}

#[tokio::test]
async fn duplicate_rows_reuse_the_durable_ordinal_and_stale_or_conflicting_writes_do_not_append() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let fixture = OwnerFixture::open().await;
            let supervisor = &fixture.supervisor;
            let service = ChatRowService {
                registry: supervisor.state.registry.clone(),
                adoption: fixture.adoption.clone(),
                admission: fixture.workflow.clone(),
                logger: Rc::new(create_logger("chat-row-test")),
            };
            let signal = CancellationToken::new();
            assert_eq!(
                service
                    .target(CHAT, &signal)
                    .await
                    .unwrap()
                    .transcript_view_id,
                "fixture-view"
            );
            let input = input();
            let first = service.add(input.clone(), &signal).await.unwrap();
            assert_eq!(first.status, AddChatRowStatus::Appended);
            assert_eq!(first.ordinal, 1);
            fixture.clock.advance(1000);
            let mut next = input.clone();
            next.client_request_id = "duplicate".into();
            let second = service.add(next.clone(), &signal).await.unwrap();
            assert_eq!(second.status, AddChatRowStatus::Duplicate);
            assert_eq!(second.client_request_id, "duplicate");
            assert_eq!(second.ordinal, first.ordinal);
            assert_eq!(second.timestamp, first.timestamp);
            next.content = "Different row".into();
            let conflict = service.add(next, &signal).await.unwrap_err();
            let conflict = as_domain_error(conflict.as_ref()).unwrap();
            assert_eq!(conflict.code, ErrorCode::IDEMPOTENCY_CONFLICT);
            assert_eq!(
                conflict.message,
                "The row identity was already used for different content."
            );
            let mut stale = input.clone();
            stale.transcript_view_id = "stale".into();
            let error = service.add(stale, &signal).await.unwrap_err();
            let stale = as_domain_error(error.as_ref()).unwrap();
            assert_eq!(stale.code, ErrorCode::STALE_TRANSCRIPT_VIEW);
            assert_eq!(
                stale.message,
                "The transcript changed before the row was added."
            );
            signal.cancel();
            let mut cancelled = input;
            cancelled.client_message_id = "would-append".into();
            assert!(
                service
                    .add(cancelled, &signal)
                    .await
                    .unwrap_err()
                    .is::<LockAborted>()
            );
            assert_eq!(fixture.store.high_watermark(CHAT).unwrap().ordinal, 1);
        })
        .await;
}

#[tokio::test]
async fn an_empty_nonretirable_slot_survives_owner_exit() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let fixture = OwnerFixture::open().await;
            let state = &fixture.supervisor.state;
            let chat = ChatId::parse_str(CHAT).unwrap();
            let incarnation = state.capture_incarnation(&chat).unwrap();
            let lease = fixture.supervisor.open_producer(CHAT, "shell").unwrap();
            let slot = state.slots.borrow()[&chat].clone();
            tokio::task::yield_now().await;
            assert_eq!(
                slot.order.borrow().idle_decision(slot.identity),
                IdleDecision::Park
            );
            assert!(Rc::ptr_eq(&state.slots.borrow()[&chat], &slot));
            lease.close().unwrap();
            fixture.workflow.seal_and_drain().await;
            assert!(state.slots.borrow().is_empty());
            assert!(matches!(
                fixture.offer(input(), incarnation),
                Err(RowRefusal::ShuttingDown)
            ));
        })
        .await;
}

async fn hold_lock(
    f: &OwnerFixture,
    chat: &ChatId,
) -> (oneshot::Sender<()>, tokio::task::JoinHandle<()>) {
    let lock = f.lock.clone();
    let key = format!("chat:{chat}");
    let (entered, locked) = oneshot::channel();
    let (release, pending) = oneshot::channel();
    let holder = tokio::task::spawn_local(async move {
        lock.run_exclusive(
            &key,
            || async {
                entered.send(()).unwrap();
                let _ = pending.await;
            },
            None,
        )
        .await
        .unwrap();
    });
    locked.await.unwrap();
    (release, holder)
}

#[tokio::test]
async fn a_dropped_waiter_does_not_free_capacity_or_discard_an_admitted_row() {
    use garcon_ledger::service::{TranscriptCommitEvent, TranscriptCommitWork};
    tokio::task::LocalSet::new()
        .run_until(async {
            let f = OwnerFixture::open().await;
            let mut first = input();
            let chat = first.chat_id.clone();
            let signal = CancellationToken::new();
            let seen = Rc::new(Cell::new(0));
            let _observer = f.ledger.subscribe(Rc::new({
                let seen = seen.clone();
                move |event| {
                    if let TranscriptCommitEvent::Rows { rows, .. } = event.as_ref()
                        && rows.iter().any(|row| {
                            matches!(&row.data, LedgerRowData::Notice {
                        detail: LedgerNoticeDetail::CliRow(detail), ..
                    } if detail.client_message_id == "stable")
                        })
                    {
                        seen.set(seen.get() + 1);
                        return TranscriptCommitWork::Complete(Err(std::io::Error::other(
                            "fixture observer error",
                        )
                        .into()));
                    }
                    TranscriptCommitWork::Complete(Ok(()))
                }
            }));
            let mut pending = f.workflow.add_row(first.clone(), &signal);
            assert!(futures::poll!(&mut pending).is_pending());
            assert_eq!(
                f.supervisor.state.slots.borrow()[&chat]
                    .order
                    .borrow()
                    .pending_rows(),
                1
            );
            drop(pending);
            signal.cancel();
            assert!(f.stored(&chat, "stable").is_none());
            assert_eq!(f.workflow.budget_for_test(None).0, 1);
            assert_eq!(f.lock.contenders_for_test(&format!("chat:{chat}")), 1);
            first.client_request_id = "explicit-retry".into();
            let reply = f
                .workflow
                .add_row(first, &CancellationToken::new())
                .await
                .unwrap();
            let (ordinal, timestamp) = f.stored(&chat, "stable").expect("detached row committed");
            assert_eq!(
                (reply.status, reply.ordinal, reply.timestamp),
                (AddChatRowStatus::Duplicate, ordinal, timestamp)
            );
            f.ledger
                .capture_after_commit_dispatch(chat.as_str(), || ())
                .await;
            assert_eq!(seen.get(), 1);
            assert_eq!(f.workflow.budget_count_for_test(), 0);
        })
        .await;
}

#[tokio::test]
async fn workflow_shutdown_refuses_lock_waits_before_admission_without_waiting_for_the_holder() {
    use garcon_ledger::service::{TranscriptCommitEvent, TranscriptCommitWork};

    tokio::task::LocalSet::new()
        .run_until(async {
            let f = OwnerFixture::open().await;
            let row = input();
            let chat = row.chat_id.clone();
            let incarnation = f.supervisor.state.capture_incarnation(&chat).unwrap();
            let (release, holder) = hold_lock(&f, &chat).await;
            let signal = CancellationToken::new();
            let seen = Rc::new(Cell::new(0));
            let _listener = f.ledger.subscribe(Rc::new({
                let seen = seen.clone();
                move |event| {
                    if matches!(event.as_ref(), TranscriptCommitEvent::Rows { .. }) {
                        seen.set(seen.get() + 1);
                    }
                    TranscriptCommitWork::Complete(Ok(()))
                }
            }));
            let mut pending = f.workflow.add_row(row.clone(), &signal);
            assert!(futures::poll!(&mut pending).is_pending());
            let mut queued = row.clone();
            queued.client_request_id = "queued-before-seal".into();
            queued.client_message_id = "queued-before-seal-row".into();
            let mut next = f.workflow.add_row(queued.clone(), &signal);
            assert!(futures::poll!(&mut next).is_pending());
            assert_eq!(f.lock.contenders_for_test(&format!("chat:{chat}")), 3);
            assert!(f.supervisor.state.slots.borrow().is_empty());
            assert_eq!(
                f.workflow.budget_for_test(Some(incarnation)),
                (2, 2 * row.content.len())
            );

            f.workflow.seal_offers();
            let mut late = row.clone();
            late.client_request_id = "offered-after-seal".into();
            late.client_message_id = "offered-after-seal-row".into();
            let late_result = f.workflow.add_row(late.clone(), &signal).await;
            tokio::time::timeout(
                std::time::Duration::from_secs(5),
                f.workflow.seal_and_drain(),
            )
            .await
            .unwrap();
            for (request, result) in [
                (&row, pending.await),
                (&queued, next.await),
                (&late, late_result),
            ] {
                let error = result.unwrap_err();
                let domain = as_domain_error(error.as_ref()).unwrap();
                assert_eq!(
                    (domain.status, domain.code, domain.retryable),
                    (503, ErrorCode::SERVER_SHUTTING_DOWN, true),
                    "unexpected disposition for {}",
                    request.client_request_id
                );
            }
            assert_eq!(f.workflow.budget_for_test(None), (0, 0));
            assert_eq!(f.workflow.budget_count_for_test(), 0);
            f.ledger.drain_commit_notifications().await;
            assert_eq!(seen.get(), 0, "a rejected row registered publication");
            f.ledger.close_for_shutdown().unwrap();
            for request in [row, queued, late] {
                assert!(
                    f.stored(&chat, &request.client_message_id).is_none(),
                    "{}",
                    request.client_message_id
                );
            }
            assert!(!holder.is_finished());
            release.send(()).unwrap();
            holder.await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn cancelling_or_dropping_a_key_waiter_releases_precharge_before_the_key() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let f = OwnerFixture::open().await;
            let row = input();
            let chat = &row.chat_id;
            let (release, holder) = hold_lock(&f, chat).await;
            let dropped_signal = CancellationToken::new();
            let mut dropped = f.workflow.add_row(row.clone(), &dropped_signal);
            let cancelled_signal = CancellationToken::new();
            let mut cancelled = f.workflow.add_row(row.clone(), &cancelled_signal);
            assert!(futures::poll!(&mut dropped).is_pending());
            assert!(futures::poll!(&mut cancelled).is_pending());
            assert_eq!(f.workflow.budget_for_test(None), (2, 2 * row.content.len()));
            assert!(f.supervisor.state.slots.borrow().is_empty());
            assert_eq!(f.lock.contenders_for_test(&format!("chat:{chat}")), 3);
            drop(dropped);
            assert!(!dropped_signal.is_cancelled());
            cancelled_signal.cancel();
            tokio::time::timeout(std::time::Duration::from_secs(5), async {
                assert!(cancelled.await.unwrap_err().is::<LockAborted>());
                while f.workflow.budget_count_for_test() != 0 {
                    tokio::task::yield_now().await;
                }
            })
            .await
            .expect("cancelled precharges did not return while the key was held");
            assert_eq!(f.workflow.budget_for_test(None), (0, 0));
            assert_eq!(f.lock.contenders_for_test(&format!("chat:{chat}")), 1);
            assert!(f.supervisor.state.slots.borrow().is_empty());
            assert!(f.stored(chat, &row.client_message_id).is_none());
            release.send(()).unwrap();
            holder.await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn an_admitted_old_command_cannot_write_or_erase_a_live_successor() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let f = OwnerFixture::open().await;
            let old = input();
            let chat = old.chat_id.clone();
            let registry = &f.supervisor.state.registry;
            let incarnation = f.supervisor.state.capture_incarnation(&chat).unwrap();
            let pending = f.offer(old.clone(), incarnation).unwrap();
            let old_slot = f.supervisor.state.slots.borrow()[&chat].clone();
            let stale_credit = f.workflow.reserve_for_test(&old, incarnation).unwrap();
            registry
                .remove_chat(&chat, ChatRemovalReason::UserDeletion)
                .unwrap();
            f.add_chat(&chat);
            let successor = f.supervisor.state.capture_incarnation(&chat).unwrap();
            assert_ne!(incarnation, successor);
            assert!(matches!(
                f.supervisor.offer(old.clone(), stale_credit),
                Err(RowRefusal::NotFound)
            ));
            // Keep the identical view so only the incarnation check can reject the old row.
            let mut new = old;
            new.client_message_id = "successor".into();
            let fresh = f.offer(new, successor).unwrap();
            let successor_slot = f.supervisor.state.slots.borrow()[&chat].clone();
            assert_eq!(f.workflow.budget_for_test(Some(incarnation)).0, 1);
            assert_eq!(f.workflow.budget_for_test(Some(successor)).0, 1);
            // Exercise late cleanup while the successor is still in the map.
            f.supervisor.state.retire_slot(&chat, &old_slot);
            assert!(Rc::ptr_eq(
                &f.supervisor.state.slots.borrow()[&chat],
                &successor_slot
            ));
            assert_eq!(old_slot.order.borrow().pending_rows(), 1);
            let error = pending.await.unwrap().unwrap_err();
            assert_eq!(
                as_domain_error(error.as_ref()).unwrap().code,
                ErrorCode::SESSION_NOT_FOUND
            );
            assert_eq!(fresh.await.unwrap().unwrap().ordinal, 1);
            assert!(f.stored(&chat, "stable").is_none());
            assert_eq!(
                f.supervisor.state.capture_incarnation(&chat).unwrap(),
                successor
            );
        })
        .await;
}

#[tokio::test]
async fn an_unconfirmed_commit_fences_without_success_publication() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let f = OwnerFixture::open().await;
            let row = input();
            let published = Rc::new(Cell::new(0));
            let _observer = f.ledger.subscribe(Rc::new({
                let published = published.clone();
                move |_| {
                    published.set(published.get() + 1);
                    garcon_ledger::service::TranscriptCommitWork::Complete(Ok(()))
                }
            }));
            let fault =
                garcon_base::panic_containment::test_fault::arm_once("ledger.cli_row.after_commit");
            let signal = CancellationToken::new();
            let error = f.workflow.add_row(row.clone(), &signal).await.unwrap_err();
            assert!(matches!(
                error.downcast_ref::<garcon_ledger::errors::LedgerError>(),
                Some(garcon_ledger::errors::LedgerError::Fenced { .. })
            ));
            drop(fault);
            assert_eq!(f.stored(&row.chat_id, &row.client_message_id).unwrap().0, 1);
            assert!(f.workflow.add_row(row, &signal).await.is_err());
            f.ledger.drain_commit_notifications().await;
            assert_eq!(published.get(), 0);
        })
        .await;
}

async fn check_budget(workspace: bool, bytes: bool) {
    use garcon_ledger::service::{TranscriptCommitEvent, TranscriptCommitWork};

    let f = OwnerFixture::open().await;
    let signal = CancellationToken::new();
    let mut chats = vec![input().chat_id];
    if workspace {
        for i in 2..=17 {
            let chat = ChatId::parse_str(&format!("10000000000000{i:02}")).unwrap();
            f.add_chat(&chat);
            f.store
                .initialize_current_view(
                    chat.as_str(),
                    InitializeViewInput {
                        view_id: Some(transcript_view_id("fixture-view").unwrap()),
                        content_start_ordinal: 1,
                        rows: &[],
                    },
                )
                .unwrap();
            chats.push(chat);
        }
    }
    let limit = if workspace {
        WORKSPACE_LIMIT
    } else {
        CHAT_LIMIT
    };
    let mut holds = Vec::new();
    for chat in &chats {
        holds.push(hold_lock(&f, chat).await);
    }
    let make_row = |chat: &ChatId, i: usize| {
        let mut row = input();
        row.chat_id = chat.clone();
        row.client_message_id = format!("message-{i}");
        row.client_request_id = format!("request-{i}");
        if bytes {
            row.content = "x".repeat(CHAT_ROW_CONTENT_MAX_BYTES);
        }
        row
    };
    let offer = |row: AddChatRowRequest| f.workflow.add_row(row, &signal);
    let mut waiting = Vec::new();
    for i in 0..limit.items - usize::from(bytes) {
        let chat = &chats[i / CHAT_LIMIT.items];
        let row = make_row(chat, i);
        let mut reply = offer(row.clone());
        assert!(futures::poll!(&mut reply).is_pending());
        waiting.push((row, reply));
    }
    let target = chats.last().unwrap();
    let mut excess = make_row(target, limit.items);
    let publications = Rc::new(Cell::new(0));
    let _observer = f.ledger.subscribe(Rc::new({
        let id = excess.client_message_id.clone();
        let publications = publications.clone();
        move |event| {
            if let TranscriptCommitEvent::Rows { rows, .. } = event.as_ref() {
                for row in rows {
                    if matches!(&row.data, LedgerRowData::Notice {
                        detail: LedgerNoticeDetail::CliRow(detail), ..
                    } if detail.client_message_id == id)
                    {
                        publications.set(publications.get() + 1);
                    }
                }
            }
            TranscriptCommitWork::Complete(Ok(()))
        }
    }));
    if bytes {
        excess.title = Some("X".into());
        let mut reply = offer(excess.clone());
        let std::task::Poll::Ready(Err(error)) = futures::poll!(&mut reply) else {
            panic!("bytes alone did not reject a legal row before its key wait");
        };
        assert_eq!(
            as_domain_error(error.as_ref()).unwrap().code,
            ErrorCode::TRANSCRIPT_WORK_BUSY
        );
        let row = make_row(target, limit.items - 1);
        let mut reply = offer(row.clone());
        assert!(futures::poll!(&mut reply).is_pending());
        waiting.push((row, reply));
    }
    let mut excess_reply = offer(excess.clone());
    let std::task::Poll::Ready(Err(error)) = futures::poll!(&mut excess_reply) else {
        panic!("reserved one row over capacity");
    };
    let domain = as_domain_error(error.as_ref()).unwrap();
    assert_eq!(
        (domain.status, domain.code, domain.retryable),
        (503, ErrorCode::TRANSCRIPT_WORK_BUSY, true)
    );
    let (items, charged_bytes) = f.workflow.budget_for_test(None);
    assert_eq!(items, limit.items);
    if bytes {
        assert_eq!(charged_bytes, limit.bytes);
    }
    assert!(f.supervisor.state.slots.borrow().is_empty());
    assert!(f.stored(target, &excess.client_message_id).is_none());
    f.ledger.drain_commit_notifications().await;
    assert_eq!(publications.get(), 0, "refused work registered publication");
    for (release, holder) in holds {
        release.send(()).unwrap();
        holder.await.unwrap();
    }
    for (row, reply) in waiting {
        let reply = reply.await.unwrap();
        assert_eq!(reply.client_request_id, row.client_request_id);
        assert_eq!(reply.client_message_id, row.client_message_id);
        assert_eq!(
            f.stored(&row.chat_id, &row.client_message_id),
            Some((reply.ordinal, reply.timestamp))
        );
    }
    assert!(f.stored(target, &excess.client_message_id).is_none());
    excess.client_request_id = "explicit-retry".into();
    assert_eq!(
        offer(excess.clone()).await.unwrap().status,
        AddChatRowStatus::Appended
    );
    assert!(f.stored(target, &excess.client_message_id).is_some());
    assert_eq!(
        offer(excess).await.unwrap().status,
        AddChatRowStatus::Duplicate
    );
    f.ledger.drain_commit_notifications().await;
    assert_eq!(publications.get(), 1, "retry did not register exactly once");
    assert_eq!(f.workflow.budget_for_test(None), (0, 0));
    assert_eq!(f.workflow.budget_count_for_test(), 0);
}

#[tokio::test]
async fn native_row_admission_enforces_exact_count_and_content_title_limits_at_both_scopes() {
    tokio::task::LocalSet::new()
        .run_until(async {
            for workspace in [false, true] {
                for bytes in [false, true] {
                    check_budget(workspace, bytes).await;
                }
            }
        })
        .await;
}
