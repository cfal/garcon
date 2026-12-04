//! Native counterpart to integration-tests/tests/server/executor-permission-reconnect.test.ts.

use crate::{
    remote_fault_test,
    support::remote_faults::{self, turns},
};

use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    time::Duration,
};

use async_trait::async_trait;
use garcon_agents_common::execution::runtime_events::{
    AgentRuntimeEvent, RuntimePermissionResponse,
};
use garcon_base::{
    executor_disconnect::as_agent_call_error, interactive_deadline::interactive_deadline,
    subscription::Subscription,
};
use garcon_chats::chat_transient_feed::{ChatTransientFeedStore, PermissionControl};
use garcon_contract::{
    chat_command_contracts::PermissionDecisionPayload,
    chat_transient_feed::ChatTransientControlAction, chat_types::ChatMessage,
    transcript_notice_details::is_publication_gap_notice_detail,
};
use garcon_execution::session_commands::PermissionCommandRouter;
use garcon_interface::{
    errors::{AgentDeliveryOutcome, AgentIntegrationErrorCode},
    execution_runtime::ExecutorAvailability,
    producer::{
        AgentPermissionRespondRequest, AgentProducerControlEvent, AgentProducerEvent,
        AgentProducerNotificationEvent, AgentProducerPermission, AgentProviderPermissionLifecycle,
        AgentRequestedPermission, AgentTerminalPermission,
    },
    resources::ExecutorResult,
};
use garcon_ledger::{
    contracts::{LedgerNoticeDetail, LedgerRowData, RunOutcome},
    errors::LedgerError,
    service::{TranscriptCommitWork, TranscriptLedgerServiceOptions},
};
use remote_faults::{
    Fixture, FrozenTime, NativeProvider, assert_unknown, assistant_row, cancelled, context,
    context_for_chat, in_both_directions_with_grace, in_both_directions_with_provider,
    in_both_directions_with_restarts, mark, start,
};
use serde_json::json;
use tokio::{
    sync::{Notify, mpsc, oneshot},
    time::{Instant, advance, sleep_until, timeout},
};
use tokio_util::sync::CancellationToken;

const CHAT: &str = "1783725900000000";
const RUN: &str = "synthetic-run";
const OCCURRENCE: &str = "11111111-1111-4111-8111-111111111111";
const SERVER: &str = "synthetic-server";

#[derive(Default)]
struct Decision {
    uncertain: bool,
    occurrence: Option<String>,
    calls: RefCell<Vec<bool>>,
    done: Notify,
    return_wait: Cell<Option<oneshot::Receiver<()>>>,
}

#[async_trait(?Send)]
impl RuntimePermissionResponse for Decision {
    fn permission_occurrence_id(&self) -> &str {
        self.occurrence.as_deref().unwrap_or(OCCURRENCE)
    }
    async fn respond(&self, decision: PermissionDecisionPayload) -> ExecutorResult<()> {
        self.calls.borrow_mut().push(decision.allow);
        self.done.notify_one();
        if let Some(release) = self.return_wait.take() {
            release.await.unwrap();
        }
        if self.uncertain {
            Err("Synthetic uncertain permission response".into())
        } else {
            Ok(())
        }
    }
}

fn publish_request(native: &NativeProvider, index: usize, run: &str, decision: Rc<Decision>) {
    let requested = serde_json::from_value::<AgentRequestedPermission>(json!({
        "kind":"requested", "permissionOccurrenceId":OCCURRENCE,
        "requestedTool":{"type":"bash-tool-use","timestamp":"2026-01-01T00:00:00.000Z",
            "toolId":"synthetic-tool","command":"pwd"},
        "options":[]
    }))
    .unwrap();
    native.publish(
        index,
        AgentRuntimeEvent::Permission {
            run_id: run.into(),
            lifecycle: AgentProviderPermissionLifecycle::Requested(requested),
            decision: Some(decision),
        },
    );
}

// Mirrors legacy/server/remote/__tests__/resource-lifecycle.test.ts.
remote_fault_test! {
async fn a_lost_permission_reply_cannot_make_the_native_response_callable_twice() {
    in_both_directions_with_provider(NativeProvider::install, async |fixture, native| {
        let integration = fixture.integration().await;
        let ctx = context(&integration, &fixture.project, RUN).await;
        integration.execution.start(start(ctx), None).await.unwrap();
        let (send, delivered) = oneshot::channel();
        let send = RefCell::new(Some(send));
        let _listener =
            Subscription::new(integration.producers.subscribe(Rc::new(move |notice| {
                if let AgentProducerNotificationEvent::Provider(AgentProducerEvent::Permission {
                    permission: AgentProducerPermission::Requested { decision, .. },
                    ..
                }) = notice.event
                    && let Some(send) = send.borrow_mut().take()
                {
                    send.send(decision.response).unwrap();
                }
                Ok(())
            })));
        let decision = Rc::new(Decision::default());
        let request = serde_json::from_value::<AgentRequestedPermission>(json!({
            "kind":"requested", "permissionOccurrenceId":OCCURRENCE,
            "requestedTool":{"type":"bash-tool-use","timestamp":"2026-01-01T00:00:00.000Z",
                "toolId":"synthetic-tool","command":"pwd"},
            "options":[]
        }))
        .unwrap();
        native.publish(
            0,
            AgentRuntimeEvent::Permission {
                run_id: RUN.into(),
                lifecycle: AgentProviderPermissionLifecycle::Requested(request),
                decision: Some(decision.clone()),
            },
        );
        let response = delivered.await.unwrap();
        let request = AgentPermissionRespondRequest {
            response,
            decision: PermissionDecisionPayload {
                allow: true,
                always_allow: None,
                response: None,
            },
        };
        let signal = CancellationToken::new();
        let mut lost = fixture
            .from_worker
            .disconnect_once("result", "permissions.respond");
        let mut responding = Box::pin(
            integration
                .permissions
                .respond(request.clone(), cancelled(&signal)),
        );
        assert!(futures::poll!(&mut responding).is_pending());
        let old = lost.recv().await.unwrap();
        assert_eq!(*decision.calls.borrow(), [true]);
        signal.cancel();
        assert_unknown(responding.await.unwrap_err().as_ref());
        fixture.ready_after(Some(&old.session.id)).await;
        let failure = integration
            .permissions
            .respond(request, None)
            .await
            .unwrap_err();
        let failure = as_agent_call_error(failure.as_ref()).unwrap();
        assert_eq!(failure.code, AgentIntegrationErrorCode::STALE_RESOURCE);
        assert_eq!(*decision.calls.borrow(), [true]);
    })
    .await;
}
}

struct Permission {
    turns: Rc<turns::Turns>,
    changes: Rc<Notify>,
    feed: Rc<ChatTransientFeedStore>,
    decision: Rc<Decision>,
    control: ChatTransientControlAction,
    gaps: Rc<RefCell<Vec<AgentProducerControlEvent>>>,
    _subscriptions: Vec<Subscription>,
}

impl Permission {
    async fn pending(fixture: &Fixture, native: &NativeProvider, uncertain: bool) -> Self {
        let integration = fixture.integration().await;
        let turns = turns::Turns::with_ledger_options(
            fixture,
            TranscriptLedgerServiceOptions {
                server_instance_id: Some(SERVER.into()),
                ..Default::default()
            },
        )
        .await;
        let ledger = turns.ledger();
        let feed = Rc::new(ChatTransientFeedStore::new(SERVER.into()).unwrap());
        let changes = Rc::new(Notify::new());
        let mut subscriptions = vec![
            ledger.subscribe(Rc::new({
                let (feed, changes) = (feed.clone(), changes.clone());
                move |event| {
                    feed.apply_commit(&event).unwrap();
                    changes.notify_one();
                    TranscriptCommitWork::Complete(Ok(()))
                }
            })),
            ledger.subscribe_permission_retired(Rc::new({
                let (feed, changes) = (feed.clone(), changes.clone());
                move |control| {
                    feed.retire_permission(&PermissionControl {
                        chat_id: &control.chat_id,
                        view_id: control.view_id.as_str(),
                        run_id: &control.run_id,
                        occurrence_id: &control.permission_occurrence_id,
                    });
                    changes.notify_one();
                    Ok(())
                }
            })),
        ];
        let gaps = Rc::new(RefCell::new(Vec::new()));
        subscriptions.push(Subscription::new(integration.producers.subscribe(Rc::new(
            {
                let gaps = gaps.clone();
                move |notification| {
                    if let AgentProducerNotificationEvent::Control(
                        gap @ AgentProducerControlEvent::PublicationGap,
                    ) = notification.event
                    {
                        gaps.borrow_mut().push(gap);
                    }
                    Ok(())
                }
            },
        ))));
        turns.start(turns::start_options()).await.unwrap();
        let run_id = turns.run_id();
        let decision = Rc::new(Decision {
            uncertain,
            ..Default::default()
        });
        publish_request(native, 0, &run_id, decision.clone());
        let control = ChatTransientControlAction {
            server_instance_id: SERVER.into(),
            chat_id: CHAT.into(),
            run_id,
            permission_occurrence_id: OCCURRENCE.into(),
        };
        while feed.validate_action(&control).is_err() {
            changes.notified().await;
        }
        Self {
            turns,
            changes,
            feed,
            decision,
            control,
            gaps,
            _subscriptions: subscriptions,
        }
    }

    async fn answer(&self) -> ExecutorResult<()> {
        self.answer_by(interactive_deadline()).await
    }

    async fn answer_by(&self, deadline: f64) -> ExecutorResult<()> {
        Self::answer_control(&self.turns, &self.control, deadline).await
    }

    async fn answer_control(
        turns: &turns::Turns,
        control: &ChatTransientControlAction,
        deadline: f64,
    ) -> ExecutorResult<()> {
        turns
            .registry()
            .resolve_permission(
                CHAT,
                OCCURRENCE,
                PermissionDecisionPayload {
                    allow: true,
                    always_allow: None,
                    response: None,
                },
                control,
                deadline,
            )
            .await
    }

    fn rows(&self) -> Vec<LedgerRowData> {
        self.turns.rows()
    }

    fn is_active(&self) -> bool {
        self.turns
            .ledger()
            .is_run_active(CHAT, Some(&self.control.run_id))
    }

    fn permissions(&self) -> Vec<&'static str> {
        self.rows()
            .iter()
            .map(LedgerRowData::kind)
            .filter(|kind| kind.starts_with("permission-"))
            .collect()
    }

    fn assert_retired(&self, error: &(dyn std::error::Error + 'static)) {
        assert!(matches!(
            error.downcast_ref::<LedgerError>(),
            Some(LedgerError::PermissionNotActionable)
        ));
    }
}

async fn old_permission_return_against_live_successor(uncertain: bool) {
    in_both_directions_with_provider(NativeProvider::install, async |fixture, native| {
        let permission = Permission::pending(fixture, &native, uncertain).await;
        let (release, held) = oneshot::channel();
        permission.decision.return_wait.set(Some(held));
        let mut old = Box::pin(permission.answer());
        assert!(futures::poll!(&mut old).is_pending());
        permission.decision.done.notified().await;
        assert_eq!(*permission.decision.calls.borrow(), [true]);
        let competitor = timeout(Duration::from_secs(2), permission.answer())
            .await
            .expect("a competing answer must not wait or dispatch")
            .unwrap_err();
        permission.assert_retired(competitor.as_ref());
        assert_eq!(*permission.decision.calls.borrow(), [true]);

        let mut aborted = fixture.from_worker.observe("result", "execution.abort");
        permission.turns.stop().await;
        aborted.recv().await.unwrap();
        permission.turns.drain_commits().await;
        permission.turns.reopen_producer();
        permission
            .turns
            .start(turns::start_options())
            .await
            .unwrap();
        let run = permission.turns.run_id();
        assert_ne!(run, permission.control.run_id);
        let successor = ChatTransientControlAction {
            run_id: run.clone(),
            ..permission.control.clone()
        };
        let next = Rc::new(Decision::default());
        publish_request(&native, 1, &run, next.clone());
        while permission.feed.validate_action(&successor).is_err() {
            permission.changes.notified().await;
        }
        release.send(()).unwrap();
        let error = old.await.unwrap_err();
        if uncertain {
            assert_eq!(
                error.to_string(),
                "Synthetic uncertain permission response",
                "stale cleanup masked the provider's uncertain reply"
            );
        } else {
            permission.assert_retired(error.as_ref());
        }
        assert!(permission.feed.validate_action(&successor).is_ok());
        assert!(next.calls.borrow().is_empty());
        assert_eq!(*permission.decision.calls.borrow(), [true]);
        assert_eq!(
            permission.permissions(),
            ["permission-requested", "permission-requested"]
        );
        Permission::answer_control(&permission.turns, &successor, interactive_deadline())
            .await
            .unwrap();
        assert_eq!(*next.calls.borrow(), [true]);
        assert_eq!(
            permission.permissions(),
            [
                "permission-requested",
                "permission-requested",
                "permission-resolved",
            ]
        );
    })
    .await;
}

remote_fault_test! {
async fn a_reserved_permission_return_cannot_settle_its_successors_reused_occurrence() {
    old_permission_return_against_live_successor(false).await;
}
}

remote_fault_test! {
async fn a_stale_permission_cleanup_preserves_an_uncertain_reply_after_stop() {
    old_permission_return_against_live_successor(true).await;
}
}

remote_fault_test! {
async fn a_delivered_permission_stays_uncertain_across_worker_replacement() {
    remote_faults::in_both_directions_with_restarts(NativeProvider::install, async |fixture, native| {
        let permission = Permission::pending(fixture, &native, false).await;
        let (finish_original, original_reply) = oneshot::channel();
        permission.decision.return_wait.set(Some(original_reply));
        let mut old = Box::pin(permission.answer());
        assert!(futures::poll!(&mut old).is_pending());
        permission.decision.done.notified().await;
        assert_eq!(*permission.decision.calls.borrow(), [true]);
        let retired = fixture.controller.current().unwrap().id.clone();
        let mut launches = fixture.from_controller.observe("request", "execution.start");
        let fresh = RefCell::new(None);
        fixture.stop_worker_for_restart().await;
        let worker = fixture.start_replacement_worker(|scope, integration| {
            fresh.replace(Some(NativeProvider::install(scope, integration)));
        }).await;
        fixture.ready_after(Some(&retired)).await;
        permission.turns.wait_for_ends(1).await;
        permission.turns.drain_commits().await;
        assert!(launches.try_recv().is_err(), "old launch replayed onto the replacement");
        assert!(permission.feed.validate_action(&permission.control).is_err());

        permission.turns.start(turns::start_options()).await.unwrap();
        let fresh = fresh.into_inner().unwrap();
        let run_id = permission.turns.run_id();
        let request = launches.recv().await.unwrap();
        assert_eq!(request.body["request"]["runId"], run_id);
        assert_ne!(request.session.id, retired);
        assert_ne!(run_id, permission.control.run_id);
        let replacement = ChatTransientControlAction { run_id, ..permission.control.clone() };
        let decision = Rc::new(Decision::default());
        publish_request(&fresh, 0, &replacement.run_id, decision.clone());
        while permission.feed.validate_action(&replacement).is_err() {
            permission.changes.notified().await;
        }
        let _ = finish_original.send(());
        let failure = old.await.unwrap_err();
        assert_eq!(
            as_agent_call_error(failure.as_ref()).map(|call| call.outcome),
            Some(AgentDeliveryOutcome::Unknown),
            "a delivered permission cannot become a definitive rejection on worker replacement: {failure}",
        );
        assert!(permission.feed.validate_action(&replacement).is_ok());
        assert!(decision.calls.borrow().is_empty());
        assert_eq!(permission.permissions(), ["permission-requested", "permission-requested"]);
        Permission::answer_control(&permission.turns, &replacement, interactive_deadline()).await.unwrap();
        assert_eq!(*decision.calls.borrow(), [true]);
        assert_eq!(*permission.decision.calls.borrow(), [true]);
        assert_eq!(permission.permissions(), ["permission-requested", "permission-requested", "permission-resolved"]);
        assert_eq!(fresh.publishers.borrow().len(), 1);
        assert!(launches.try_recv().is_err());
        worker.dispose().await;
    }).await;
}
}

remote_fault_test! {
async fn an_uncertain_response_retires_permission_actionability_without_recording_success() {
    in_both_directions_with_provider(NativeProvider::install, async |fixture, native| {
        let permission = Permission::pending(fixture, &native, true).await;
        let old = fixture.controller.current().unwrap().id.clone();
        assert_eq!(
            permission.answer().await.unwrap_err().to_string(),
            "Synthetic uncertain permission response"
        );
        assert_eq!(fixture.controller.current().unwrap().id, old);
        assert!(permission.is_active());
        permission.assert_retired(permission.answer().await.unwrap_err().as_ref());
        while permission.feed.validate_action(&permission.control).is_ok() {
            permission.changes.notified().await;
        }
        assert_eq!(permission.decision.calls.borrow().as_slice(), [true]);
        assert_eq!(permission.permissions(), ["permission-requested"]);
        native.publish(
            0,
            AgentRuntimeEvent::Permission {
                run_id: permission.control.run_id.clone(),
                lifecycle: AgentProviderPermissionLifecycle::Terminal(
                    AgentTerminalPermission::Cancelled {
                        permission_occurrence_id: OCCURRENCE.into(),
                        reason: None,
                    },
                ),
                decision: None,
            },
        );
        fixture.round_trip().await;
        while permission.permissions().len() < 2 {
            permission.changes.notified().await;
        }
        assert_eq!(
            permission.permissions(),
            ["permission-requested", "permission-cancelled"]
        );
    })
    .await;
}
}

remote_fault_test! {
async fn a_short_disconnect_keeps_permission_pending_and_delivers_the_later_answer_once() {
    in_both_directions_with_provider(NativeProvider::install, async |fixture, native| {
        let permission = Permission::pending(fixture, &native, false).await;
        let mut hold = fixture.from_worker.hold("result", "executor.describe");
        let old = fixture.controller.current().unwrap();
        old.close(None);
        let setup = hold.recv().await.unwrap();
        let unavailable = permission.answer_by(garcon_js::performance_now_ms()).await.unwrap_err();
        let error = as_agent_call_error(unavailable.as_ref()).unwrap();
        assert_eq!(error.code, AgentIntegrationErrorCode::UNAVAILABLE);
        assert_eq!(error.outcome, AgentDeliveryOutcome::NotDispatched);
        assert!(permission.decision.calls.borrow().is_empty());
        assert!(permission.feed.validate_action(&permission.control).is_ok());
        setup.release();
        fixture.ready_after(Some(&old.id)).await;
        assert!(permission.is_active());
        permission.answer().await.unwrap();
        assert_eq!(
            permission.permissions(),
            ["permission-requested", "permission-resolved"]
        );
        permission.assert_retired(permission.answer().await.unwrap_err().as_ref());
        assert_eq!(permission.decision.calls.borrow().as_slice(), [true]);
    })
    .await;
}
}

async fn replay_output(corrupt_rows: usize) {
    in_both_directions_with_provider(NativeProvider::install, async |fixture, native| {
        let permission = Permission::pending(fixture, &native, false).await;
        let mut hold = fixture.from_worker.hold("result", "executor.describe");
        let old = fixture.controller.current().unwrap();
        old.close(None);
        let setup = hold.recv().await.unwrap();
        let replacement = setup.session.id.clone();
        let mut replay = fixture.from_worker.hold("producer", "rows");
        for _ in 0..corrupt_rows {
            native.publish(
                0,
                AgentRuntimeEvent::Rows {
                    rows: vec![assistant_row("Synthetic unreadable output")],
                },
            );
        }
        native.publish(
            0,
            AgentRuntimeEvent::Rows {
                rows: vec![assistant_row("Synthetic output after reconnect")],
            },
        );
        setup.release();
        for _ in 0..corrupt_rows {
            replay.recv().await.unwrap().release_edited(|body| {
                body["notification"]["event"]["rows"][0]["message"]["type"] =
                    json!("synthetic-unknown-message");
            });
        }
        replay.recv().await.unwrap().release();
        fixture.ready_after(Some(&old.id)).await;
        fixture.round_trip().await;
        let rows = loop {
            let rows = permission.rows();
            if rows.iter().any(|row| {
                matches!(row, LedgerRowData::ProviderRow {
                message: ChatMessage::Assistant(message),
            } if message.content == "Synthetic output after reconnect")
            }) {
                break rows;
            }
            permission.changes.notified().await;
        };
        assert_eq!(fixture.controller.current().unwrap().id, replacement);
        assert_eq!(
            permission.gaps.borrow().len(),
            usize::from(corrupt_rows > 0)
        );
        let messages: Vec<_> = rows
            .into_iter()
            .filter_map(|row| match row {
                LedgerRowData::ProviderRow {
                    message: ChatMessage::Assistant(message),
                } => Some(message.content),
                LedgerRowData::Notice {
                    detail: LedgerNoticeDetail::Other(detail),
                    ..
                } if is_publication_gap_notice_detail(detail.as_value()) => Some("gap".into()),
                _ => None,
            })
            .collect();
        if corrupt_rows == 0 {
            assert_eq!(messages, ["Synthetic output after reconnect"]);
        } else {
            assert_eq!(messages, ["gap", "Synthetic output after reconnect"]);
        }
    })
    .await;
}

remote_fault_test! {
async fn output_produced_during_a_short_disconnect_reaches_the_transcript_once() {
    replay_output(0).await;
}
}

remote_fault_test! {
async fn unreadable_output_during_a_short_disconnect_reports_one_gap_without_another_reconnect() {
    replay_output(2).await;
}
}

remote_fault_test! {
async fn output_the_controller_cannot_decode_during_a_short_disconnect_becomes_one_notice_without_another_reconnect() {
    in_both_directions_with_provider(NativeProvider::install, async |fixture, native| {
        let turns = turns::Turns::new(fixture).await;
        turns.start(turns::start_options()).await.unwrap();
        let mut setup = fixture.from_worker.hold("result", "executor.describe");
        let old = fixture.controller.current().unwrap();
        old.close(None);
        let description = setup.recv().await.unwrap();
        let replacement = description.session.id.clone();
        let mut replay = fixture.from_worker.hold("producer", "rows");
        for text in [
            "Synthetic corrupt one",
            "Synthetic corrupt two",
            "Synthetic valid output",
        ] {
            native.publish(
                0,
                AgentRuntimeEvent::Rows {
                    rows: vec![assistant_row(text)],
                },
            );
        }
        description.release();
        for _ in 0..2 {
            replay.recv().await.unwrap().release_edited(|body| {
                body["notification"]["event"]["rows"][0]["message"]["type"] =
                    json!("synthetic-unknown-message");
            });
        }
        replay.recv().await.unwrap().release();
        fixture.ready_after(Some(&old.id)).await;
        fixture.round_trip().await;
        let rows = turns.rows();
        let messages: Vec<_> = rows
            .iter()
            .filter_map(|row| match row {
                LedgerRowData::ProviderRow {
                    message: ChatMessage::Assistant(message),
                } => Some(message.content.as_str()),
                _ => None,
            })
            .collect();
        let notices: Vec<_> = rows
            .iter()
            .filter_map(|row| match row {
                LedgerRowData::Notice { message, .. } => Some(message.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(messages, ["Synthetic valid output"]);
        assert_eq!(notices.len(), 1);
        assert!(notices[0].contains("Reload from native history"));
        assert_eq!(fixture.controller.current().unwrap().id, replacement);
        assert!(turns.running());
    })
    .await;
}
}

remote_fault_test! {
async fn expired_reconnect_grace_denies_the_permission_and_fails_the_run_as_disconnected() {
    in_both_directions_with_grace(Some(100), NativeProvider::install, async |fixture, native| {
        let permission = Permission::pending(fixture, &native, false).await;
        let mut hold = fixture.from_worker.hold("result", "executor.describe");
        let old = fixture.controller.current().unwrap();
        let offline = Rc::new(Notify::new());
        let _off = Subscription::new(fixture.client.on_availability_changed(Rc::new({
            let offline = offline.clone();
            move |available| {
                if available == ExecutorAvailability::Offline { offline.notify_one(); }
            }
        })));
        old.close(None);
        permission.decision.done.notified().await;
        offline.notified().await;
        permission.turns.wait_for_ends(1).await;
        assert_eq!(permission.decision.calls.borrow().as_slice(), [false]);
        let setup = hold.recv().await.unwrap();
        drop(hold);
        setup.release();
        fixture.ready_after(Some(&old.id)).await;
        permission.assert_retired(permission.answer().await.unwrap_err().as_ref());
        assert_eq!(permission.permissions(), ["permission-requested"]);
        assert!(permission.rows().iter().any(|row| matches!(row,
            LedgerRowData::RunEnded { outcome: RunOutcome::Failed, error: Some(error), .. }
                if error.code == "OUTCOME_UNKNOWN" && error.message.as_deref().is_some_and(|text| text.contains("Reload from native history")))));
        let fenced = permission.rows();
        native.publish(0, AgentRuntimeEvent::Rows {
            rows: vec![assistant_row("Synthetic output from an expired binding")],
        });
        native.end(0, permission.control.run_id.clone());
        fixture.round_trip().await;
        assert_eq!(permission.rows(), fenced);
    }).await;
}
}

remote_fault_test! {
async fn production_reconnect_grace_keeps_permission_pending_until_three_hours() {
    in_both_directions_with_restarts(NativeProvider::install, async |fixture, native| {
        let permission = Permission::pending(fixture, &native, false).await;
        let initial = permission.rows();
        let old = fixture.controller.current().unwrap();
        let worker_session = fixture.worker_link.current().unwrap().id.clone();
        let worker_closed = Rc::new(Notify::new());
        let _worker = fixture.worker_link.on_closure(Rc::new({
            let worker_closed = worker_closed.clone();
            move |closure| {
                if closure.session_id == worker_session { worker_closed.notify_one(); }
            }
        }));
        let reconnecting = Rc::new(Notify::new());
        let offline = Rc::new(Notify::new());
        let _client = Subscription::new(fixture.client.on_availability_changed(Rc::new({
            let (reconnecting, offline) = (reconnecting.clone(), offline.clone());
            move |availability| match availability {
                ExecutorAvailability::Reconnecting => reconnecting.notify_one(),
                ExecutorAvailability::Offline => offline.notify_one(),
                _ => {}
            }
        })));
        let held = fixture.hold_redials();
        {
            let _time = FrozenTime::new();
            let disconnected_at = Instant::now();
            old.close(None);
            mark("waiting for both primary disconnect callbacks");
            tokio::join!(reconnecting.notified(), worker_closed.notified());
            // Both disconnect callbacks queued their timers on this LocalSet.
            tokio::task::spawn_local(async {}).await.unwrap();

            let just_before = disconnected_at + Duration::from_secs(3 * 60 * 60 - 1);
            // Wait for the time driver and queued timer callbacks before inspecting state.
            tokio::join!(
                sleep_until(just_before - Duration::from_millis(1)),
                advance(just_before - Instant::now()),
            );
            tokio::task::spawn_local(async {}).await.unwrap();
            assert!(fixture.controller.current().is_none());
            assert_eq!(fixture.client.availability(), ExecutorAvailability::Reconnecting);
            assert!(permission.is_active());
            assert!(permission.feed.validate_action(&permission.control).is_ok());
            assert!(permission.decision.calls.borrow().is_empty());
            assert_eq!(permission.rows(), initial);

            advance(Duration::from_secs(2)).await;
            mark("waiting for production grace expiry on controller and worker");
            tokio::join!(offline.notified(), permission.decision.done.notified());
            permission.turns.wait_for_ends(1).await;
            assert_eq!(fixture.client.availability(), ExecutorAvailability::Offline);
            assert_eq!(fixture.relay_binding_count(), 0);
            assert_eq!(permission.decision.calls.borrow().as_slice(), [false]);
            assert_eq!(permission.permissions(), ["permission-requested"]);
            assert!(!permission.is_active());
            let rows = permission.rows();
            assert!(rows.starts_with(&initial));
            assert!(matches!(&rows[initial.len()..], [LedgerRowData::RunEnded {
                outcome: RunOutcome::Failed, error: Some(error), ..
            }] if error.code == "OUTCOME_UNKNOWN" && error.message.as_deref().is_some_and(|message| message.contains("Reload from native history"))));
        }

        drop(held);
        fixture.ready_after(Some(&old.id)).await;
        permission.assert_retired(permission.answer().await.unwrap_err().as_ref());
        let fenced = permission.rows();
        native.publish(0, AgentRuntimeEvent::Rows {
            rows: vec![assistant_row("Synthetic output after production grace expired")],
        });
        native.end(0, permission.control.run_id.clone());
        fixture.round_trip().await;
        assert_eq!(permission.rows(), fenced);
    }).await;
}
}

remote_fault_test! {
async fn repeated_remote_retirement_releases_permissions_and_bindings_without_disturbing_a_peer() {
    in_both_directions_with_provider(NativeProvider::install, async |fixture, native| {
        let integration = fixture.integration().await;
        let (send_permissions, mut permissions) = mpsc::unbounded_channel();
        let (send_rows, mut row_batches) = mpsc::unbounded_channel();
        let _observe = Subscription::new(integration.producers.subscribe(Rc::new(move |note| {
            match note.event {
                AgentProducerNotificationEvent::Provider(AgentProducerEvent::Permission {
                    run_id, permission: AgentProducerPermission::Requested { decision, .. },
                }) => send_permissions.send((note.binding, run_id, decision.response)).unwrap(),
                AgentProducerNotificationEvent::Provider(AgentProducerEvent::Rows { rows }) => {
                    send_rows.send((note.binding, rows)).unwrap();
                }
                _ => {}
            }
            Ok(())
        })));
        let request = serde_json::from_value::<AgentRequestedPermission>(json!({
            "kind":"requested", "permissionOccurrenceId":OCCURRENCE,
            "requestedTool":{"type":"bash-tool-use","timestamp":"2026-01-01T00:00:00.000Z",
                "toolId":"synthetic-tool","command":"pwd"}, "options":[],
        })).unwrap();
        let offer = |index, run: &str, decision: Rc<Decision>| {
            let mut request = request.clone();
            let AgentRequestedPermission::Requested { permission_occurrence_id, .. } = &mut request;
            *permission_occurrence_id = decision.permission_occurrence_id().into();
            native.publish(index, AgentRuntimeEvent::Permission {
                run_id: run.into(),
                lifecycle: AgentProviderPermissionLifecycle::Requested(request),
                decision: Some(decision),
            });
        };
        let allow = |response| AgentPermissionRespondRequest {
            response,
            decision: PermissionDecisionPayload { allow: true, always_allow: None, response: None },
        };

        let peer = context_for_chat(&integration, &fixture.project, CHAT, RUN).await;
        let peer_binding = peer.producer_binding.clone();
        integration.execution.start(start(peer), None).await.unwrap();
        let peer_decision = Rc::new(Decision::default());
        offer(0, RUN, peer_decision.clone());
        let (binding, run, peer_response) = permissions.recv().await.unwrap();
        assert_eq!(binding, peer_binding);
        assert_eq!(run, RUN);
        assert_eq!(fixture.relay_binding_count(), 1);

        for index in 1..=16 {
            mark(format!("retiring remote source {index} of 16"));
            let run = format!("synthetic-retired-run-{index}");
            let chat = (1_783_725_900_000_000_u64 + index as u64).to_string();
            let context = context_for_chat(&integration, &fixture.project, &chat, &run).await;
            let binding = context.producer_binding.clone();
            integration.execution.start(start(context), None).await.unwrap();
            let decision = Rc::new(Decision {
                occurrence: Some(format!("11111111-1111-4111-8111-{index:012}")),
                ..Default::default()
            });
            let callback = Rc::downgrade(&decision);
            offer(index, &run, decision.clone());
            let (observed, observed_run, response) = permissions.recv().await.unwrap();
            assert_eq!(observed, binding);
            assert_eq!(observed_run, run);
            assert_eq!(fixture.relay_binding_count(), 2);
            drop(decision);
            assert!(callback.upgrade().is_some());

            integration.producers.close(binding, None).await.unwrap();
            assert_eq!(fixture.relay_binding_count(), 1);
            assert!(callback.upgrade().is_none());
            let stale = integration.permissions.respond(allow(response), None).await.unwrap_err();
            assert_eq!(as_agent_call_error(stale.as_ref()).unwrap().code, AgentIntegrationErrorCode::STALE_RESOURCE);
            native.publish(index, AgentRuntimeEvent::Rows { rows: vec![assistant_row("Synthetic retired source")] });
            fixture.round_trip().await;
            assert!(row_batches.try_recv().is_err());
            assert!(peer_decision.calls.borrow().is_empty());
            assert_eq!(native.aborts.get(), index);
        }

        integration.permissions.respond(allow(peer_response), None).await.unwrap();
        assert_eq!(peer_decision.calls.borrow().as_slice(), [true]);
        let expected = vec![assistant_row("Synthetic surviving source")];
        native.publish(0, AgentRuntimeEvent::Rows { rows: expected.clone() });
        assert_eq!(row_batches.recv().await.unwrap(), (peer_binding.clone(), expected));
        native.end(0, RUN.into());
        integration.producers.close(peer_binding, None).await.unwrap();
        assert_eq!(fixture.relay_binding_count(), 0);
        assert_eq!(native.aborts.get(), 16);
    }).await;
}
}
