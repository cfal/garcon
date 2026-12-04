//! Native counterparts to legacy/server/remote/transport/__tests__/session-replacement.test.ts.

use crate::{remote_fault_test, support::remote_faults};

use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    time::Duration,
};

use async_trait::async_trait;
use futures::{StreamExt, poll};
use garcon_agents_common::execution::runtime_events::AgentRuntimeEvent;
use garcon_base::{
    executor_disconnect::as_agent_call_error, log::Logger, subscription::Subscription,
};
use garcon_contract::{
    chat_types::ChatMessage, transcript_notice_details::is_publication_gap_notice_detail,
};
use garcon_executor::testing::WorkerFixtureRelayOptions;
use garcon_interface::{
    errors::{
        AgentCallError, AgentDeliveryOutcome, AgentIntegrationError, AgentIntegrationErrorCode,
    },
    execution::AgentRunningSession,
    execution_runtime::ExecutorAvailability,
    integration::AgentIntegration,
    native_history::AgentHistoryImportRequest,
    producer::{
        AgentLaunchOutcome, AgentProducerControlEvent as Control, AgentProducerEvent,
        AgentProducerNotification,
        AgentProducerNotificationEvent::{Control as ControlEvent, Provider as ProviderEvent},
    },
    resources::ExecutorResult,
    services::AgentLifecycle,
};
use garcon_js::json::parse;
use garcon_ledger::contracts::{LedgerNoticeDetail, LedgerRowData, RunOutcome};
use remote_faults::{
    Fixture, FixtureLimits, NativeProvider, StartPause, assert_unknown, assistant_row, cancelled,
    chat, context, in_both_directions, in_both_directions_with_limits,
    in_both_directions_with_logger, in_both_directions_with_provider, start,
    turns::{Turns, start_options},
};
use serde_json::json;
use tokio::sync::{mpsc, oneshot};
use tokio_util::sync::CancellationToken;

const RUN: &str = "synthetic-replaced-run";

async fn binding_count(fixture: &Fixture, expected: usize) {
    while fixture.relay_binding_count() != expected {
        tokio::time::sleep(Duration::from_millis(1)).await;
    }
}

fn watch(
    integration: &AgentIntegration,
) -> (
    mpsc::UnboundedReceiver<AgentProducerNotification>,
    Subscription,
) {
    let (send, receive) = mpsc::unbounded_channel();
    let subscription = Subscription::new(integration.producers.subscribe(Rc::new(move |note| {
        send.send(note).unwrap();
        Ok(())
    })));
    (receive, subscription)
}

fn durable_output(rows: &[LedgerRowData]) -> Vec<&str> {
    rows.iter()
        .filter_map(|row| match row {
            LedgerRowData::ProviderRow {
                message: ChatMessage::Assistant(message),
            } => Some(message.content.as_str()),
            LedgerRowData::Notice {
                detail: LedgerNoticeDetail::Other(detail),
                ..
            } if is_publication_gap_notice_detail(detail.as_value()) => Some("gap"),
            LedgerRowData::RunEnded {
                outcome: RunOutcome::Finished,
                ..
            } => Some("ended"),
            _ => None,
        })
        .collect()
}

async fn start_turn(fixture: &Fixture) -> Rc<AgentIntegration> {
    let integration = fixture.integration().await;
    let ctx = context(&integration, &fixture.project, RUN).await;
    integration.execution.start(start(ctx), None).await.unwrap();
    integration
}

remote_fault_test! {
async fn a_short_disconnect_resumes_one_binding_and_delivers_gap_output_once() {
    in_both_directions_with_provider(NativeProvider::install, async |fixture, native| {
        let turns = Turns::new(fixture).await;
        turns.start(start_options()).await.unwrap();
        let run = turns.run_id();
        let integration = fixture.integration().await;
        let (mut notes, _subscription) = watch(&integration);
        let changes = Rc::new(RefCell::new(Vec::new()));
        let observed = changes.clone();
        let _availability = Subscription::new(fixture.client.on_availability_changed(Rc::new(
            move |state| {
                observed.borrow_mut().push(state);
            },
        )));
        let publish = |text| {
            native.publish(
                0,
                AgentRuntimeEvent::Rows {
                    rows: vec![assistant_row(text)],
                },
            )
        };
        publish("before");
        fixture.round_trip().await;
        let mut descriptions = fixture.from_worker.hold("result", "executor.describe");
        let old = fixture.controller.current().unwrap();
        old.close(None);
        let description = descriptions.recv().await.unwrap();
        assert_eq!(
            fixture.client.availability(),
            ExecutorAvailability::Reconnecting
        );
        publish("during");
        description.release();
        fixture.ready_after(Some(&old.id)).await;
        publish("after");
        native.end(0, run.clone());
        fixture.round_trip().await;
        turns.wait_for_ends(1).await;
        assert_eq!(
            *changes.borrow(),
            [
                ExecutorAvailability::Reconnecting,
                ExecutorAvailability::Ready
            ]
        );
        let mut items = Vec::new();
        for note in std::iter::from_fn(|| notes.try_recv().ok()) {
            match note.event {
                ProviderEvent(AgentProducerEvent::Rows { rows }) => {
                    for row in rows {
                        let ChatMessage::Assistant(message) = row.message else {
                            panic!("expected assistant message");
                        };
                        items.push(message.content);
                    }
                }
                ProviderEvent(AgentProducerEvent::RunEnded { run_id, .. }) => {
                    assert_eq!(run_id, run);
                    items.push("ended".into());
                }
                note => panic!("unexpected event {note:?}"),
            }
        }
        assert_eq!(items, ["before", "during", "after", "ended"]);
        assert_eq!(durable_output(&turns.rows()), ["before", "during", "after", "ended"]);
        assert_eq!(native.publishers.borrow().len(), 1);
        assert_eq!(native.aborts.get(), 0);
    })
    .await;
}
}

remote_fault_test! {
async fn a_nested_unknown_start_error_rejects_definitely_without_a_late_outcome() {
    in_both_directions(async |fixture| {
        let integration = fixture.integration().await;
        let ctx = context(&integration, &fixture.project, RUN).await;
        let (mut notes, _subscription) = watch(&integration);
        let message = "Synthetic nested call outcome is unknown";
        fixture
            .provider
            .launch_error
            .set(Some(Box::new(AgentCallError::new(
                AgentDeliveryOutcome::Unknown,
                message,
            ))));
        let error = integration
            .execution
            .start(start(ctx), None)
            .await
            .unwrap_err();
        let error = as_agent_call_error(error.as_ref()).unwrap();
        assert_eq!(error.outcome, AgentDeliveryOutcome::Rejected);
        assert_eq!(error.message, message);
        fixture.round_trip().await;
        assert!(notes.try_recv().is_err());
        assert_eq!(fixture.provider.launches.get(), 1);
    })
    .await;
}
}

async fn next_outcome(
    notes: &mut mpsc::UnboundedReceiver<AgentProducerNotification>,
) -> AgentLaunchOutcome {
    loop {
        if let ControlEvent(Control::LaunchSettled { run_id, outcome }) =
            notes.recv().await.unwrap().event
        {
            assert_eq!(run_id, RUN);
            return outcome;
        }
    }
}

remote_fault_test! {
async fn a_start_in_flight_when_the_link_drops_keeps_running_and_reports_its_handle() {
    in_both_directions(async |fixture| {
        let integration = fixture.integration().await;
        let ctx = context(&integration, &fixture.project, RUN).await;
        let (mut notes, _subscription) = watch(&integration);
        let (entered, entry) = oneshot::channel();
        let (release, wait) = oneshot::channel();
        fixture.provider.launch_pause.set(Some((entered, wait)));
        let mut launch = Box::pin(integration.execution.start(start(ctx), None));
        assert!(poll!(&mut launch).is_pending());
        let admission = entry.await.unwrap();
        let old = fixture.controller.current().unwrap();
        old.close(None);
        assert_unknown(launch.await.unwrap_err().as_ref());
        fixture.ready_after(Some(&old.id)).await;
        assert!(!admission.is_cancelled());
        release.send(()).unwrap();
        let AgentLaunchOutcome::Started { handle } = next_outcome(&mut notes).await else {
            panic!("expected recovered handle");
        };
        assert!(integration.execution.abort(handle, None).await.unwrap());
        fixture.round_trip().await;
        assert!(notes.try_recv().is_err());
        assert_eq!(fixture.provider.launches.get(), 1);
        assert_eq!(fixture.provider.aborts.get(), 1);
    })
    .await;
}
}

remote_fault_test! {
async fn a_start_in_flight_recovers_its_handle_without_releasing_chat_admission() {
    in_both_directions_with_provider(NativeProvider::install, async |fixture, native| {
        let integration = fixture.integration().await;
        let ctx = context(&integration, &fixture.project, RUN).await;
        let (mut notes, _subscription) = watch(&integration);
        let (entered, entry) = oneshot::channel();
        let (release, wait) = oneshot::channel();
        native.start_pause.set(Some(StartPause {
            publish_session: false,
            entered,
            release: wait,
        }));
        let mut launch = Box::pin(integration.execution.start(start(ctx), None));
        assert!(poll!(&mut launch).is_pending());
        entry.await.unwrap();
        let old = fixture.controller.current().unwrap();
        old.close(None);
        assert_unknown(launch.await.unwrap_err().as_ref());
        fixture.ready_after(Some(&old.id)).await;
        let next = context(&integration, &fixture.project, "synthetic-second-start").await;
        let error = integration
            .execution
            .start(start(next), None)
            .await
            .unwrap_err();
        assert_eq!(
            as_agent_call_error(error.as_ref()).unwrap().code,
            AgentIntegrationErrorCode::SESSION_BUSY
        );
        release.send(()).unwrap();
        let mut session_published = false;
        let handle = loop {
            match notes.recv().await.unwrap().event {
                ProviderEvent(AgentProducerEvent::Session { .. }) => session_published = true,
                ControlEvent(Control::LaunchSettled {
                    run_id,
                    outcome: AgentLaunchOutcome::Started { handle },
                }) => {
                    assert_eq!(run_id, RUN);
                    assert!(session_published);
                    break handle;
                }
                ControlEvent(Control::LaunchSettled { .. }) => panic!("expected recovered handle"),
                _ => {}
            }
        };
        integration.execution.abort(handle, None).await.unwrap();
        assert_eq!(native.publishers.borrow().len(), 1);
        assert_eq!(native.aborts.get(), 1);
    })
    .await;
}
}

remote_fault_test! {
async fn a_binding_closed_before_start_disconnect_is_not_cancelled_through_the_replacement() {
    in_both_directions(async |fixture| {
        let integration = fixture.integration().await;
        let ctx = context(&integration, &fixture.project, RUN).await;
        let binding = ctx.producer_binding.clone();
        let (entered, entry) = oneshot::channel();
        let (release, wait) = oneshot::channel();
        fixture.provider.launch_pause.set(Some((entered, wait)));
        let stop = CancellationToken::new();
        let mut launch = Box::pin(integration.execution.start(start(ctx), cancelled(&stop)));
        assert!(poll!(&mut launch).is_pending());
        entry.await.unwrap();
        integration.producers.close(binding, None).await.unwrap();
        let mut cancels = fixture
            .from_controller
            .observe("request", "producers.cancelLaunch");
        let old = fixture.controller.current().unwrap();
        old.close(None);
        assert_unknown(launch.await.unwrap_err().as_ref());
        fixture.ready_after(Some(&old.id)).await;
        stop.cancel();
        release.send(()).unwrap();
        fixture.round_trip().await;
        assert!(cancels.try_recv().is_err());
    })
    .await;
}
}

fn refuse_launch_reply(fixture: &Fixture, failure: Option<&'static str>) -> Rc<Cell<bool>> {
    let refused = Rc::new(Cell::new(false));
    fixture
        .worker_link
        .current()
        .unwrap()
        .channel
        .refuse_test_admission_once(Rc::new({
            let refused = refused.clone();
            move |encoded| {
                let frame = parse(encoded).unwrap();
                let matches = match failure {
                    Some(reason) => frame["type"] == "error" && frame["error"]["message"] == reason,
                    None => frame["type"] == "result" && frame["value"]["kind"] == "execution",
                };
                if matches {
                    refused.set(true);
                }
                matches
            }
        }));
    refused
}

remote_fault_test! {
async fn an_undeliverable_start_reply_reports_its_handle_on_the_live_session() {
    in_both_directions(async |fixture| {
        let integration = fixture.integration().await;
        let ctx = context(&integration, &fixture.project, RUN).await;
        let (mut notes, _subscription) = watch(&integration);
        let old = fixture.controller.current().unwrap();
        let refused = refuse_launch_reply(fixture, None);
        let error = integration
            .execution
            .start(start(ctx), None)
            .await
            .unwrap_err();
        assert_unknown(error.as_ref());
        assert_eq!(
            error.to_string(),
            "The executor's reply could not be delivered, so the outcome is unknown."
        );
        assert!(refused.get());
        let AgentLaunchOutcome::Started { handle } = next_outcome(&mut notes).await else {
            panic!("expected recovered handle");
        };
        assert!(integration.execution.abort(handle, None).await.unwrap());
        fixture.round_trip().await;
        assert_eq!(fixture.controller.current().unwrap().id, old.id);
        assert!(notes.try_recv().is_err());
        assert_eq!(fixture.provider.launches.get(), 1);
        assert_eq!(fixture.provider.aborts.get(), 1);
    })
    .await;
}
}

remote_fault_test! {
async fn an_undeliverable_start_error_reports_the_sanitized_provider_failure() {
    for parse_failure in [false, true] {
        in_both_directions(async |fixture| {
            let integration = fixture.integration().await;
            let ctx = context(&integration, &fixture.project, RUN).await;
            let (mut notes, _subscription) = watch(&integration);
            let expected = if parse_failure {
                fixture.provider.launch_error.set(Some(Box::new(
                    parse(r#"{"run": SYNTHETIC_SENTINEL}"#).unwrap_err(),
                )));
                "Malformed data"
            } else {
                fixture
                    .provider
                    .launch_error
                    .set(Some("Synthetic start failure".into()));
                "Synthetic start failure"
            };
            let refused = refuse_launch_reply(fixture, Some(expected));
            let error = integration
                .execution
                .start(start(ctx), None)
                .await
                .unwrap_err();
            assert_unknown(error.as_ref());
            assert!(refused.get());
            let AgentLaunchOutcome::Failed { error } = next_outcome(&mut notes).await else {
                panic!("expected provider failure");
            };
            assert_eq!(error.code, "PROVIDER_FAILURE");
            assert_eq!(error.message.as_deref(), Some(expected));
            fixture.round_trip().await;
            assert!(notes.try_recv().is_err());
            assert_eq!(fixture.client.availability(), ExecutorAvailability::Ready);
        })
        .await;
    }
}
}

remote_fault_test! {
async fn a_cancelled_start_recovers_one_handle_after_an_undeliverable_or_lost_reply() {
    for disconnect in [false, true] {
        in_both_directions(async |fixture| {
            let integration = fixture.integration().await;
            let ctx = context(&integration, &fixture.project, RUN).await;
            let (mut notes, _subscription) = watch(&integration);
            let stop = CancellationToken::new();
            let (entered, entry) = oneshot::channel();
            let (release, wait) = oneshot::channel();
            fixture.provider.launch_pause.set(Some((entered, wait)));
            fixture.provider.ignore_launch_cancellation.set(true);
            let mut launch = Box::pin(integration.execution.start(start(ctx), cancelled(&stop)));
            assert!(poll!(&mut launch).is_pending());
            entry.await.unwrap();
            stop.cancel();
            assert_unknown(launch.await.unwrap_err().as_ref());
            let old = fixture.controller.current().unwrap();
            let mut lost = disconnect.then(|| {
                fixture
                    .from_worker
                    .disconnect_once("result", "execution.start")
            });
            let refused = (!disconnect).then(|| refuse_launch_reply(fixture, None));
            release.send(()).unwrap();
            if let Some(lost) = lost.as_mut() {
                lost.recv().await.unwrap();
                fixture.ready_after(Some(&old.id)).await;
            }
            let AgentLaunchOutcome::Started { handle } = next_outcome(&mut notes).await else {
                panic!("expected late handle");
            };
            assert!(refused.is_none_or(|refused| refused.get()));
            fixture.round_trip().await;
            assert!(notes.try_recv().is_err());
            assert_eq!(fixture.provider.launches.get(), 1);
            assert_eq!(fixture.provider.aborts.get(), 0);
            assert!(integration.execution.abort(handle, None).await.unwrap());
        })
        .await;
    }
}
}

remote_fault_test! {
async fn a_cancelled_start_that_fails_on_the_live_session_has_no_late_settlement() {
    in_both_directions(async |fixture| {
        let integration = fixture.integration().await;
        let ctx = context(&integration, &fixture.project, RUN).await;
        let (mut notes, _subscription) = watch(&integration);
        let stop = CancellationToken::new();
        let (entered, entry) = oneshot::channel();
        let (release, wait) = oneshot::channel();
        fixture.provider.launch_pause.set(Some((entered, wait)));
        fixture
            .provider
            .launch_error
            .set(Some("Synthetic start failure".into()));
        let mut error_reply = fixture.from_worker.observe("error", "execution.start");
        let mut launch = Box::pin(integration.execution.start(start(ctx), cancelled(&stop)));
        assert!(poll!(&mut launch).is_pending());
        entry.await.unwrap();
        stop.cancel();
        assert_unknown(launch.await.unwrap_err().as_ref());
        release.send(()).unwrap();
        error_reply.recv().await.unwrap();
        fixture.round_trip().await;
        let old = fixture.controller.current().unwrap();
        old.close(None);
        fixture.ready_after(Some(&old.id)).await;
        fixture.round_trip().await;
        assert!(notes.try_recv().is_err());
    })
    .await;
}
}

#[derive(Default)]
struct Warnings(RefCell<Vec<String>>);

impl Logger for Warnings {
    fn debug(&self, _: &str) {}
    fn info(&self, _: &str) {}
    fn warn(&self, message: &str) {
        self.0.borrow_mut().push(message.to_owned());
    }
    fn error(&self, _: &str) {}
}

remote_fault_test! {
async fn a_replacement_lost_while_resuming_logs_its_own_reason() {
    let log = Rc::new(Warnings::default());
    in_both_directions_with_logger(log.clone(), |_, _| (), async |fixture, ()| {
        let _integration = start_turn(fixture).await;
        log.0.borrow_mut().clear();
        let mut resumes = fixture.from_controller.hold("request", "producers.resume");
        fixture.controller.current().unwrap().close(None);
        let failed = resumes.recv().await.unwrap();
        drop(resumes);
        failed.session.close(Some(Rc::new(std::io::Error::other("Synthetic replacement connection loss"))));
        fixture.ready_after(Some(&failed.session.id)).await;
        let logs = log.0.borrow();
        let [warning] = logs.as_slice() else { panic!("expected a setup warning, got {logs:?}"); };
        assert!(warning.contains(&format!("stage=resume-bindings, lane=primary, session={}): Synthetic replacement connection loss", failed.session.id)), "{warning}");
    }).await;
}
}

#[derive(Default)]
struct LifecycleFailure(Cell<Option<Box<dyn std::error::Error>>>);

#[async_trait(?Send)]
impl AgentLifecycle for LifecycleFailure {
    async fn start(&self) -> ExecutorResult<()> {
        self.0.take().map_or(Ok(()), Err)
    }
    async fn stop(&self) -> ExecutorResult<()> {
        Ok(())
    }
    async fn migrate_owned_storage(&self) -> ExecutorResult<()> {
        Ok(())
    }
}

remote_fault_test! {
async fn a_replacement_that_cannot_start_integrations_logs_the_stage_and_safe_reason() {
    for parse_error in [false, true] {
        let log = Rc::new(Warnings::default());
        in_both_directions_with_logger(
            log.clone(),
            |_, integration| {
                let lifecycle = Rc::new(LifecycleFailure::default());
                integration.lifecycle = lifecycle.clone();
                lifecycle
            },
            async |fixture, lifecycle| {
                let expected = if parse_error {
                    lifecycle.0.set(Some(Box::new(
                        parse(r#"{"run": SYNTHETIC_SENTINEL}"#).unwrap_err(),
                    )));
                    "Malformed data"
                } else {
                    lifecycle.0.set(Some(
                        AgentIntegrationError::new(
                            AgentIntegrationErrorCode::UNAVAILABLE,
                            "Synthetic provider start failure",
                            false,
                            None,
                        )
                        .into(),
                    ));
                    "Synthetic provider start failure"
                };
                log.0.borrow_mut().clear();
                let mut failures = fixture.from_worker.observe("error", "lifecycle.start");
                fixture.controller.current().unwrap().close(None);
                let failed = failures.recv().await.unwrap();
                assert_eq!(failed.body["error"]["message"], expected);
                fixture.ready_after(Some(&failed.session.id)).await;
                let logs = log.0.borrow();
                let [warning] = logs.as_slice() else {
                    panic!("expected a setup warning, got {logs:?}");
                };
                assert!(
                    warning.contains(&format!(
                        "stage=start-integrations, lane=primary, session={}): {expected}",
                        failed.session.id
                    )),
                    "{warning}"
                );
                assert!(!warning.contains("SYNTHETIC_SENTINEL"));
            },
        )
        .await;
    }
}
}

remote_fault_test! {
async fn an_unreadable_resume_report_fails_its_binding_without_retiring_the_session() {
    let log = Rc::new(Warnings::default());
    in_both_directions_with_logger(log.clone(), NativeProvider::install, async |fixture, native| {
        let integration = fixture.integration().await;
        let ctx = context(&integration, &fixture.project, RUN).await;
        let binding = ctx.producer_binding.clone();
        integration.execution.start(start(ctx), None).await.unwrap();
        let idle = context(&integration, &fixture.project, "synthetic-idle").await;
        let (mut notes, _subscription) = watch(&integration);
        let mut resumed = fixture.from_worker.hold("result", "producers.resume");
        let mut closes = fixture.from_controller.observe("request", "producers.close");
        let old = fixture.controller.current().unwrap();
        log.0.borrow_mut().clear();
        old.close(None);
        let report = resumed.recv().await.unwrap();
        let replacement = report.session.id.clone();
        report.release_edited(|frame| {
            let bad = frame["value"]["resumed"].as_array_mut().unwrap().iter_mut()
                .find(|state| state["bindingId"] == binding.id).unwrap();
            assert_eq!(bad["launch"]["handle"]["kind"], "execution");
            bad["launch"]["handle"]["kind"] = json!("synthetic-unreadable");
        });
        let note = notes.recv().await.unwrap();
        assert_eq!(note.binding, binding);
        let ControlEvent(Control::PublicationFailed { error }) = note.event else {
            panic!("expected the unreadable report to fail its binding");
        };
        assert_eq!(error.code, "OUTCOME_UNKNOWN");
        assert!(error.message.unwrap().contains("could not be read"));
        integration.producers.close(binding.clone(), None).await.unwrap();
        assert_eq!(closes.recv().await.unwrap().session.id, replacement);
        fixture.ready_after(Some(&old.id)).await;
        integration.producers.close(idle.producer_binding, None).await.unwrap();
        assert_eq!(native.aborts.get(), 1);
        assert_eq!(fixture.controller.current().unwrap().id, replacement);
        assert!(notes.try_recv().is_err());
        let logs = log.0.borrow();
        let [warning] = logs.as_slice() else { panic!("expected a resume warning, got {logs:?}"); };
        assert!(warning.contains(&format!("Executor producer resume report could not be read (fixture, binding=Some(\"{}\"))", binding.id)), "{warning}");
    }).await;
}
}

remote_fault_test! {
async fn a_lost_relaunch_settles_once_after_its_earlier_replay_is_replaced() {
    in_both_directions_with_provider(NativeProvider::install, async |fixture, native| {
        let integration = fixture.integration().await;
        let mut ctx = context(&integration, &fixture.project, "synthetic-first").await;
        integration
            .execution
            .start(start(ctx.clone()), None)
            .await
            .unwrap();
        native.end(0, ctx.run_id.clone());
        fixture.round_trip().await;
        let hold = Rc::new(Cell::new(true));
        let gate = hold.clone();
        let _worker_session = fixture
            .worker_link
            .on_session(Rc::new(move |session| {
                let gate = gate.clone();
                session.channel.set_test_offer_hook(Rc::new(move |body| {
                    gate.get() && parse(body).unwrap()["type"] == "producer"
                }));
                Ok(())
            }))
            .unwrap();
        native.publish(
            0,
            AgentRuntimeEvent::Rows {
                rows: vec![assistant_row("retained")],
            },
        );
        ctx.run_id = RUN.into();
        let (mut notes, _notes) = watch(&integration);
        let mut drops = fixture
            .from_controller
            .disconnect_once("request", "execution.start");
        let failure = integration
            .execution
            .start(start(ctx), None)
            .await
            .unwrap_err();
        assert_unknown(failure.as_ref());
        let old = drops.recv().await.unwrap();
        fixture.ready_after(Some(&old.session.id)).await;
        fixture.round_trip().await;
        assert!(notes.try_recv().is_err());
        assert_eq!(native.publishers.borrow().len(), 1);
        hold.set(false);
        let second = fixture.controller.current().unwrap();
        second.close(None);
        fixture.ready_after(Some(&second.id)).await;
        assert!(matches!(
            next_outcome(&mut notes).await,
            AgentLaunchOutcome::Started { .. }
        ));
        fixture.round_trip().await;
        assert_eq!(native.publishers.borrow().len(), 2);
        assert!(
            !std::iter::from_fn(|| notes.try_recv().ok())
                .any(|note| matches!(note.event, ControlEvent(Control::LaunchSettled { .. })))
        );
    })
    .await;
}
}

remote_fault_test! {
async fn a_restarted_worker_reports_old_bindings_lost_before_publishing_ready() {
    remote_faults::in_both_directions_with_restarts(|_, _| (), async |fixture, ()| {
        let integration = start_turn(fixture).await;
        let old_instance = integration.producers.scope().unwrap().instance_id;
        let old = fixture.controller.current().unwrap();
        let changes = Rc::new(RefCell::new(Vec::new()));
        let observed = changes.clone();
        let _sub = Subscription::new(fixture.client.on_availability_changed(Rc::new(
            move |state| {
                observed.borrow_mut().push(state);
            },
        )));
        let mut resumes = fixture
            .from_controller
            .observe("request", "producers.resume");
        fixture.stop_worker_for_restart().await;
        let replacement = fixture.start_replacement_worker(|_, _| {}).await;
        fixture.ready_after(Some(&old.id)).await;
        assert_eq!(
            *changes.borrow(),
            [
                ExecutorAvailability::Reconnecting,
                ExecutorAvailability::Offline,
                ExecutorAvailability::Ready
            ]
        );
        assert_ne!(
            integration.producers.scope().unwrap().instance_id,
            old_instance
        );
        assert!(resumes.try_recv().is_err());
        drop(_sub);
        replacement.dispose().await;
    })
    .await;
}
}

remote_fault_test! {
async fn a_close_held_or_parked_across_a_restart_never_reaches_the_new_worker() {
    for parked in [false, true] {
        remote_faults::in_both_directions_with_restarts(|_, _| (), async |fixture, ()| {
            let integration = fixture.integration().await;
            let ctx = context(&integration, &fixture.project, RUN).await;
            let binding = ctx.producer_binding.clone();
            integration.execution.start(start(ctx), None).await.unwrap();
            let old = fixture.controller.current().unwrap();
            let (send, mut availability) = mpsc::unbounded_channel();
            let _availability = Subscription::new(fixture.client.on_availability_changed(Rc::new(
                move |value| {
                    send.send(value).unwrap();
                },
            )));
            let mut attempts = fixture
                .from_controller
                .observe("request", "producers.close");
            let mut lost = parked.then(|| {
                fixture
                    .from_controller
                    .disconnect_once("request", "producers.close")
            });
            if !parked {
                fixture.stop_worker_for_restart().await;
                assert_eq!(
                    availability.recv().await.unwrap(),
                    ExecutorAvailability::Reconnecting
                );
            }
            let mut close = Box::pin(integration.producers.close(binding, None));
            assert!(poll!(&mut close).is_pending());
            if let Some(lost) = lost.as_mut() {
                let request = lost.recv().await.unwrap();
                assert_eq!(request.session.id, old.id);
                assert_eq!(attempts.recv().await.unwrap().session.id, old.id);
                fixture.stop_worker_for_restart().await;
            }
            let replacement = fixture.start_replacement_worker(|_, _| {}).await;
            fixture.ready_after(Some(&old.id)).await;
            let error = close.await.unwrap_err();
            assert_eq!(
                as_agent_call_error(error.as_ref()).unwrap().outcome,
                if parked {
                    AgentDeliveryOutcome::Unknown
                } else {
                    AgentDeliveryOutcome::NotDispatched
                }
            );
            fixture.round_trip().await;
            assert!(attempts.try_recv().is_err());
            replacement.dispose().await;
        })
        .await;
    }
}
}

remote_fault_test! {
async fn output_beyond_retention_arrives_as_one_gap_before_the_newest_rows() {
    replay_backlog(true).await;
}
}

remote_fault_test! {
async fn output_beyond_the_session_queue_replays_in_order_without_replacing_the_link() {
    replay_backlog(false).await;
}
}

async fn replay_backlog(bounded_retention: bool) {
    let limits = FixtureLimits {
        // The original gives the unbounded replay twice its ordinary test budget.
        timeout: if bounded_retention {
            Duration::ZERO
        } else {
            remote_faults::LIMIT * 2
        },
        relay: WorkerFixtureRelayOptions {
            retained_bytes: bounded_retention.then_some(4096),
            ..Default::default()
        },
        ..Default::default()
    };
    in_both_directions_with_limits(limits, NativeProvider::install, async |fixture, native| {
        let (integration, turns, run) = if bounded_retention {
            let turns = Turns::new(fixture).await;
            turns.start(start_options()).await.unwrap();
            let run = turns.run_id();
            (fixture.integration().await, Some(turns), run)
        } else {
            // The large burst stresses session queue and relay replay, not SQLite throughput.
            (start_turn(fixture).await, None, RUN.into())
        };
        let old = fixture.controller.current().unwrap();
        let worker = fixture.worker_link.current().unwrap();
        let (mut notes, _subscription) = watch(&integration);
        let _closures = [
            ("controller", &fixture.controller),
            ("worker", &fixture.worker_link),
        ].map(|(side, link)| {
            let prior = old.id.clone();
            link.on_closure(Rc::new(move |closure| {
                if closure.primary_session_id != prior {
                    eprintln!("{side} replay link closure: {closure:?}");
                }
            }))
        });
        let (sessions, mut replacements) = mpsc::unbounded_channel();
        let _sessions = fixture.controller.on_session(Rc::new({
            let prior = old.id.clone();
            move |session| {
                if session.id != prior {
                    sessions.send(session).unwrap();
                }
                Ok(())
            }
        })).unwrap();
        // Suspend both peers before publishing, without keeping a replacement link idle.
        old.close(None);
        worker.close(None);
        let count = if bounded_retention { 8 } else { 20_000 };
        let padding = "x".repeat(if bounded_retention { 1000 } else { 900 });
        remote_faults::mark(format!("retaining {count} rows while disconnected"));
        for index in 0..count {
            native.publish(
                0,
                AgentRuntimeEvent::Rows {
                    rows: vec![assistant_row(&format!("{index}:{padding}"))],
                },
            );
        }
        native.end(0, run.clone());
        let started = std::time::Instant::now();
        let replay = async {
            remote_faults::mark("waiting for the first replacement primary session");
            let replacement = replacements.recv().await.unwrap();
            let (failure, failed) = oneshot::channel();
            let failure = Cell::new(Some(failure));
            let _on_failure = replacement.on_failure(Rc::new(move |error| {
                if let Some(failure) = failure.take() {
                    let _ = failure.send(error);
                }
            }));
            let drain = async {
                if bounded_retention {
                    fixture.ready_after(Some(&old.id)).await;
                } else {
                    fixture.primary_ready_after(&old.id).await;
                }
                remote_faults::mark(format!(
                    "replacement ready after {:.3}s; waiting for the retained producer run to finish",
                    started.elapsed().as_secs_f64()
                ));
                if bounded_retention {
                    assert!(matches!(
                        notes.recv().await.unwrap().event,
                        ControlEvent(Control::PublicationGap)
                    ));
                }
                replayed_indices(&mut notes, &run).await
            };
            let indices = tokio::select! {
                biased;
                error = failed => panic!("replacement {} retired before replay completed: {}", replacement.id, error.unwrap()),
                indices = drain => indices,
            };
            (replacement.id.clone(), indices)
        };
        let (replacement, indices) = if !bounded_retention && !cfg!(debug_assertions) {
            // The reference allows 30 seconds for the replay to drain.
            tokio::time::timeout(Duration::from_secs(30), replay)
                .await
                .expect("20,000-row replay did not finish within 30 seconds")
        } else {
            replay.await
        };
        remote_faults::mark(format!("received {} replayed rows in {:.3}s", indices.len(), started.elapsed().as_secs_f64()));
        if bounded_retention {
            assert!(!indices.is_empty() && indices.len() < count);
        } else {
            assert_eq!(indices.len(), count);
        }
        assert!(indices.iter().copied().eq(count - indices.len()..count));
        if let Some(turns) = turns {
            turns.wait_for_ends(1).await;
            let rows = turns.rows();
            let output = durable_output(&rows);
            let ["gap", bodies @ .., "ended"] = output.as_slice() else {
                panic!("expected a durable gap, retained rows, then terminal");
            };
            assert!(bodies.iter().copied().eq(indices.iter().map(|index| {
                format!("{index}:{padding}")
            })));
        }
        assert_eq!(fixture.controller.current().unwrap().id, replacement);
        assert!(replacements.try_recv().is_err());
        assert!(notes.try_recv().is_err());
    })
    .await;
}

async fn replayed_indices(
    notes: &mut mpsc::UnboundedReceiver<AgentProducerNotification>,
    expected_run: &str,
) -> Vec<usize> {
    let mut indices = Vec::new();
    loop {
        match notes.recv().await.unwrap().event {
            ProviderEvent(AgentProducerEvent::RunEnded { run_id, .. }) => {
                assert_eq!(run_id, expected_run);
                return indices;
            }
            ProviderEvent(AgentProducerEvent::Rows { rows }) => {
                for row in rows {
                    let ChatMessage::Assistant(message) = row.message else {
                        panic!("expected assistant row");
                    };
                    indices.push(message.content.split_once(':').unwrap().0.parse().unwrap());
                }
            }
            other => panic!("unexpected event: {other:?}"),
        }
    }
}

remote_fault_test! {
async fn a_worker_released_binding_fails_only_its_publication_and_keeps_native_busy_guards() {
    let limits = FixtureLimits {
        relay: WorkerFixtureRelayOptions {
            grace_ms: Some(1),
            ..Default::default()
        },
        ..Default::default()
    };
    in_both_directions_with_limits(limits, NativeProvider::install, async |fixture, native| {
        let integration = start_turn(fixture).await;
        let (mut notes, _subscription) = watch(&integration);
        let mut descriptions = fixture.from_worker.hold("result", "executor.describe");
        let old = fixture.controller.current().unwrap();
        old.close(None);
        let description = descriptions.recv().await.unwrap();
        binding_count(fixture, 0).await;
        description.release();
        fixture.ready_after(Some(&old.id)).await;
        let ControlEvent(Control::PublicationFailed { error }) = notes.recv().await.unwrap().event
        else {
            panic!("expected the released binding to fail");
        };
        assert_eq!(error.code, "OUTCOME_UNKNOWN");
        native.publish(
            0,
            AgentRuntimeEvent::Rows {
                rows: vec![assistant_row("detached output")],
            },
        );
        fixture.round_trip().await;
        assert!(notes.try_recv().is_err());
        let next = context(&integration, &fixture.project, "start-after-detach").await;
        let error = integration
            .execution
            .start(start(next.clone()), None)
            .await
            .unwrap_err();
        assert_eq!(
            as_agent_call_error(error.as_ref()).unwrap().code,
            AgentIntegrationErrorCode::SESSION_BUSY
        );
        let mut request = chat(&fixture.project);
        let native_id = "synthetic-session-0".to_owned();
        request.agent_session_id = Some(native_id.clone());
        native.running.borrow_mut().push(AgentRunningSession {
            agent_session_id: native_id,
            status: None,
            started_at: None,
        });
        let history = integration.native_history_import.as_ref().unwrap();
        let mut rows = history.load(
            AgentHistoryImportRequest {
                chat: request,
                signal: CancellationToken::new(),
            },
            None,
        );
        let error = rows.next().await.unwrap().unwrap_err();
        assert_eq!(
            as_agent_call_error(error.as_ref()).unwrap().code,
            AgentIntegrationErrorCode::SESSION_BUSY
        );
        assert_eq!(fixture.provider.imports.get(), 0);
        native.end(0, RUN.into());
        integration
            .execution
            .start(start(next), None)
            .await
            .unwrap();
        assert_eq!(native.publishers.borrow().len(), 2);
    })
    .await;
}
}

remote_fault_test! {
async fn the_controller_abandons_bindings_at_its_own_grace_before_the_worker_expires_them() {
    let limits = FixtureLimits {
        reconnect_grace_ms: Some(5),
        relay: WorkerFixtureRelayOptions {
            grace_ms: Some(1_000),
            superseded_grace_ms: Some(1_000),
            ..Default::default()
        },
        ..Default::default()
    };
    in_both_directions_with_limits(limits, NativeProvider::install, async |fixture, native| {
        let integration = fixture.integration().await;
        let ctx = context(&integration, &fixture.project, RUN).await;
        let binding = ctx.producer_binding.clone();
        integration.execution.start(start(ctx), None).await.unwrap();
        let (mut notes, _subscription) = watch(&integration);
        let (send, mut changes) = mpsc::unbounded_channel();
        let _availability = Subscription::new(fixture.client.on_availability_changed(Rc::new(
            move |state| {
                send.send(state).unwrap();
            },
        )));
        let mut descriptions = fixture.from_worker.hold("result", "executor.describe");
        let old = fixture.controller.current().unwrap();
        old.close(None);
        assert_eq!(
            changes.recv().await.unwrap(),
            ExecutorAvailability::Reconnecting
        );
        assert_eq!(changes.recv().await.unwrap(), ExecutorAvailability::Offline);
        assert_eq!(fixture.relay_binding_count(), 1);
        descriptions.recv().await.unwrap().release();
        assert_eq!(changes.recv().await.unwrap(), ExecutorAvailability::Ready);
        native.publish(
            0,
            AgentRuntimeEvent::Rows {
                rows: vec![assistant_row("abandoned output")],
            },
        );
        fixture.round_trip().await;
        assert!(notes.try_recv().is_err());
        binding_count(fixture, 0).await;
        let error = integration
            .producers
            .close(binding, None)
            .await
            .unwrap_err();
        assert_eq!(
            as_agent_call_error(error.as_ref()).unwrap().code,
            AgentIntegrationErrorCode::STALE_RESOURCE
        );
    })
    .await;
}
}

remote_fault_test! {
async fn bindings_a_restarted_controller_cannot_resume_expire_after_the_short_grace() {
    let limits = FixtureLimits {
        restartable_listener: true,
        relay: WorkerFixtureRelayOptions {
            grace_ms: Some(60_000),
            superseded_grace_ms: Some(20),
            ..Default::default()
        },
        ..Default::default()
    };
    in_both_directions_with_limits(limits, NativeProvider::install, async |fixture, _native| {
        start_turn(fixture).await;
        assert_eq!(fixture.relay_binding_count(), 1);
        let (client, link) = fixture.restart_controller().await;
        binding_count(fixture, 0).await;
        client.dispose().await.unwrap();
        link.dispose().await;
    })
    .await;
}
}
