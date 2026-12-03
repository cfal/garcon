//! Native counterparts to server/legacy/server/remote/__tests__/producer-delivery.test.ts.

use crate::{remote_fault_test, support::remote_faults};

use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use garcon_agents_common::execution::runtime_events::{AgentRuntimeEvent, ProviderRunOutcome};
use garcon_base::{log::Logger, subscription::Subscription};
use garcon_contract::{chat_types::ChatMessage, command_output::CommandWorkingDirectory};
use garcon_interface::{
    execution_runtime::ExecutorAvailability,
    integration::AgentIntegration,
    producer::{
        AgentProducerControlEvent as Control, AgentProducerEvent as Event,
        AgentProducerNotificationEvent::{self as Notification, Control as ControlEvent, Provider},
    },
};
use remote_faults::{
    Fixture, NativeProvider, assistant_row, context, in_both_directions_with_logger,
    in_both_directions_with_provider, start,
};
use serde_json::{Value, json};
use tokio::sync::oneshot;

const RUN: &str = "synthetic-run";

#[derive(Default)]
struct Log {
    warnings: RefCell<Vec<String>>,
    errors: RefCell<Vec<String>>,
}

impl Logger for Log {
    fn debug(&self, _: &str) {}
    fn info(&self, _: &str) {}
    fn warn(&self, message: &str) {
        self.warnings.borrow_mut().push(message.into());
    }
    fn error(&self, message: &str) {
        self.errors.borrow_mut().push(message.into());
    }
}

async fn running(fixture: &Fixture) -> Rc<AgentIntegration> {
    let integration = fixture.integration().await;
    let ctx = context(&integration, &fixture.project, RUN).await;
    integration.execution.start(start(ctx), None).await.unwrap();
    integration
}

fn row(native: &NativeProvider, content: &str) {
    native.publish(
        0,
        AgentRuntimeEvent::Rows {
            rows: vec![assistant_row(content)],
        },
    );
}

fn collect(integration: &AgentIntegration) -> (Rc<RefCell<Vec<Notification>>>, Subscription) {
    let events = Rc::new(RefCell::new(Vec::new()));
    let received = events.clone();
    let subscription = Subscription::new(integration.producers.subscribe(Rc::new(move |event| {
        received.borrow_mut().push(event.event);
        Ok(())
    })));
    (events, subscription)
}

fn deliveries(events: &[Notification]) -> Vec<String> {
    events
        .iter()
        .filter_map(|event| match event {
            Provider(Event::Rows { rows }) => {
                let ChatMessage::Assistant(message) = &rows[0].message else {
                    panic!("expected assistant row");
                };
                Some(format!("rows:{}", message.content))
            }
            ControlEvent(Control::PublicationGap) => Some("gap".into()),
            ControlEvent(Control::PublicationFailed { .. }) => Some("failed".into()),
            _ => None,
        })
        .collect()
}

fn watch_sessions(fixture: &Fixture) -> (Rc<Cell<usize>>, Subscription) {
    let sessions = Rc::new(Cell::new(0));
    let seen = sessions.clone();
    let subscription = fixture
        .worker_link
        .on_session(Rc::new(move |_| {
            seen.set(seen.get() + 1);
            Ok(())
        }))
        .unwrap();
    (sessions, subscription)
}

remote_fault_test! {
async fn completion_preserves_the_executors_windows_cwd() {
    in_both_directions_with_provider(NativeProvider::install, async |fixture, native| {
        let integration = running(fixture).await;
        let (events, _sub) = collect(&integration);
        let working_directory = Some(CommandWorkingDirectory::Reported {
            path: "C:/workspace".into(),
        });
        native.publish(
            0,
            AgentRuntimeEvent::RunEnded {
                run_id: RUN.into(),
                outcome: ProviderRunOutcome::Finished {
                    final_response: None,
                },
                working_directory: working_directory.clone(),
            },
        );
        fixture.round_trip().await;
        assert_eq!(
            events
                .borrow()
                .iter()
                .filter(|event| matches!(
                    event,
                    Provider(Event::RunEnded { .. })
                        | ControlEvent(Control::PublicationFailed { .. })
                ))
                .cloned()
                .collect::<Vec<_>>(),
            [Provider(Event::RunEnded {
                run_id: RUN.into(),
                outcome: garcon_interface::producer::AgentRunOutcome::Finished {
                    final_response: None
                },
                working_directory,
            })]
        );
    })
    .await;
}
}

remote_fault_test! {
async fn malformed_and_inherited_message_types_remain_publication_gaps() {
    in_both_directions_with_provider(NativeProvider::install, async |fixture, native| {
        let integration = running(fixture).await;
        let (events, _sub) = collect(&integration);
        let mut held = fixture.from_worker.hold("producer", "rows");
        let mut expected = Vec::new();
        for (index, message) in [
            Value::Null,
            json!(42),
            json!([]),
            json!({"type":"constructor"}),
            json!({"type":"toString"}),
            json!({"type":"__proto__"}),
            json!({"type":"unknown-type"}),
        ]
        .into_iter()
        .enumerate()
        {
            row(&native, "synthetic malformed row");
            held.recv().await.unwrap().release_edited(|frame| {
                frame["notification"]["event"]["rows"][0]["message"] = message;
            });
            let content = format!("valid-{index}");
            row(&native, &content);
            held.recv().await.unwrap().release();
            expected.extend(["gap".to_owned(), format!("rows:{content}")]);
        }
        fixture.round_trip().await;
        assert_eq!(deliveries(&events.borrow()), expected);
        assert_eq!(fixture.client.availability(), ExecutorAvailability::Ready);
    })
    .await;
}
}

remote_fault_test! {
async fn a_steerable_run_reaches_the_controller_with_its_run_id() {
    in_both_directions_with_provider(NativeProvider::install, async |fixture, native| {
        let integration = running(fixture).await;
        let (events, _sub) = collect(&integration);
        native.publish(0, AgentRuntimeEvent::Steerable);
        fixture.round_trip().await;
        assert_eq!(
            events
                .borrow()
                .iter()
                .filter_map(|event| match event {
                    ControlEvent(Control::Steerable { run_id }) => Some(run_id.as_str()),
                    _ => None,
                })
                .collect::<Vec<_>>(),
            [RUN]
        );
    })
    .await;
}
}

remote_fault_test! {
async fn unreadable_row_batches_deliver_one_gap_per_streak_and_keep_the_session() {
    let log = Rc::new(Log::default());
    in_both_directions_with_logger(log.clone(), NativeProvider::install, async |fixture, native| {
        let integration = running(fixture).await;
        let (events, _sub) = collect(&integration);
        let (sessions, _sessions) = watch_sessions(fixture);
        let mut held = fixture.from_worker.hold("producer", "rows");
        log.warnings.borrow_mut().clear();
        for (index, content) in ["unreadable", "unreadable", "after", "unreadable"].into_iter().enumerate() {
            row(&native, content);
            let frame = held.recv().await.unwrap();
            if index == 2 {
                frame.release();
            } else {
                frame.release_edited(|frame| {
                    frame["notification"]["event"]["rows"][0]["message"]["type"] = json!("synthetic-unknown-message");
                });
            }
        }
        fixture.round_trip().await;
        assert_eq!(deliveries(&events.borrow()), ["gap", "rows:after", "gap"]);
        assert_eq!(sessions.get(), 1);
        assert_eq!(fixture.client.availability(), ExecutorAvailability::Ready);
        let warnings = log.warnings.borrow();
        assert_eq!(warnings.len(), 3);
        for warning in warnings.iter() {
            assert!(warning.contains("Executor producer event could not be decoded (fixture, binding=binding-synthetic-run, seq="), "{warning}");
            assert!(warning.contains("type=rows"), "{warning}");
        }
    }).await;
}
}

remote_fault_test! {
async fn an_unreadable_control_fails_only_its_binding_as_unknown() {
    in_both_directions_with_provider(NativeProvider::install, async |fixture, native| {
        let integration = fixture.integration().await;
        let (sessions, _sessions) = watch_sessions(fixture);
        for unreadable in [
            json!({"type":"publication-failed", "error":{"code":42}}),
            json!({"type":"permission", "runId":RUN, "lifecycle":{
                "kind":"requested", "permissionOccurrenceId":"11111111-1111-4111-8111-111111111111",
                "options":[], "requestedTool":{"type":"synthetic-unknown-tool","timestamp":"2026-01-01T00:00:00Z"}
            }}),
            json!({"type":"launch-settled", "runId":42}),
        ] {
            let index = native.publishers.borrow().len();
            let ctx = context(&integration, &fixture.project, &format!("unreadable-{index}")).await;
            let binding = ctx.producer_binding.clone();
            integration.execution.start(start(ctx), None).await.unwrap();
            let (events, _sub) = collect(&integration);
            let mut held = fixture.from_worker.hold("producer", "rows");
            native.publish(index, AgentRuntimeEvent::Rows { rows: vec![assistant_row("malformed")] });
            held.recv().await.unwrap().release_edited(|frame| frame["notification"]["event"] = unreadable);
            native.publish(index, AgentRuntimeEvent::Rows { rows: vec![assistant_row("after failure")] });
            held.recv().await.unwrap().release();
            fixture.round_trip().await;
            assert_eq!(deliveries(&events.borrow()), ["failed"]);
            {
                let events = events.borrow();
                let error = events.iter().find_map(|event| match event {
                    ControlEvent(Control::PublicationFailed { error }) => Some(error),
                    _ => None,
                }).unwrap();
                assert_eq!(error.code, "OUTCOME_UNKNOWN");
                assert_eq!(error.message.as_deref(), Some("An event from the executor could not be read, so this turn's outcome is unknown. Native history may contain additional output."));
            }
            integration.producers.close(binding, None).await.unwrap();
        }
        assert_eq!(sessions.get(), 1);
        assert_eq!(fixture.client.availability(), ExecutorAvailability::Ready);
    }).await;
}
}

remote_fault_test! {
async fn failed_and_owner_closed_bindings_close_through_the_installing_session() {
    for unreadable in [false, true] {
        in_both_directions_with_provider(NativeProvider::install, async |fixture, native| {
            let integration = running(fixture).await;
            let prior = fixture.controller.current().unwrap();
            let mut suspended = fixture.from_worker.hold("result", "executor.describe");
            let mut resume = fixture.from_worker.hold("result", "producers.resume");
            let mut replay = fixture.from_worker.hold("producer", "rows");
            let mut closes = fixture
                .from_controller
                .observe("request", "producers.close");
            let (closed, result) = oneshot::channel();
            let closed = RefCell::new(Some(closed));
            let handler = integration.clone();
            let _sub = Subscription::new(integration.producers.subscribe(Rc::new(move |note| {
                if (matches!(note.event, ControlEvent(Control::PublicationFailed { .. }))
                    && unreadable
                    || matches!(note.event, Provider(Event::Rows { .. })) && !unreadable)
                    && let Some(closed) = closed.borrow_mut().take()
                {
                    let handler = handler.clone();
                    tokio::task::spawn_local(async move {
                        closed
                            .send(handler.producers.close(note.binding, None).await)
                            .unwrap();
                    });
                }
                Ok(())
            })));
            prior.close(None);
            let description = suspended.recv().await.unwrap();
            row(&native, "during the gap");
            description.release();
            let report = resume.recv().await.unwrap();
            let row = replay.recv().await.unwrap();
            if unreadable {
                row.release_edited(|frame| {
                    frame["notification"]["event"] = json!({"type":"permission","runId":42});
                });
            } else {
                row.release();
            }
            let close = closes.recv().await.unwrap();
            assert_eq!(close.session.id, report.session.id);
            assert_eq!(
                fixture.client.availability(),
                ExecutorAvailability::Reconnecting
            );
            report.release();
            result.await.unwrap().unwrap();
            fixture.ready_after(Some(&prior.id)).await;
            assert_eq!(native.aborts.get(), 1);
            assert!(closes.try_recv().is_err());
        })
        .await;
    }
}
}

remote_fault_test! {
async fn a_listener_error_neither_retires_the_session_nor_starves_later_listeners() {
    let log = Rc::new(Log::default());
    in_both_directions_with_logger(log.clone(), NativeProvider::install, async |fixture, native| {
        let integration = running(fixture).await;
        let (sessions, _sessions) = watch_sessions(fixture);
        let _broken = Subscription::new(integration.producers.subscribe(Rc::new(|_| Err("Synthetic listener failure".into()))));
        let (events, _sub) = collect(&integration);
        log.errors.borrow_mut().clear();
        row(&native, "one");
        row(&native, "two");
        fixture.round_trip().await;
        assert_eq!(deliveries(&events.borrow()), ["rows:one", "rows:two"]);
        assert_eq!(sessions.get(), 1);
        assert_eq!(*log.errors.borrow(), [
            "Executor producer listener failed (fixture, binding=binding-synthetic-run): Synthetic listener failure";
            2
        ]);
    }).await;
}
}

remote_fault_test! {
async fn a_listener_error_while_installing_does_not_retire_the_replacement_session() {
    in_both_directions_with_provider(NativeProvider::install, async |fixture, native| {
        let integration = running(fixture).await;
        let (sessions, _sessions) = watch_sessions(fixture);
        let (events, _sub) = collect(&integration);
        let mut suspended = fixture.from_worker.hold("result", "executor.describe");
        let prior = fixture.controller.current().unwrap();
        prior.close(None);
        let description = suspended.recv().await.unwrap();
        let _broken = Subscription::new(
            integration
                .producers
                .subscribe(Rc::new(|_| Err("Synthetic listener failure".into()))),
        );
        for content in ["gap-0", "gap-1", "gap-2"] {
            row(&native, content);
        }
        description.release();
        fixture.ready_after(Some(&prior.id)).await;
        fixture.round_trip().await;
        assert_eq!(
            deliveries(&events.borrow()),
            ["rows:gap-0", "rows:gap-1", "rows:gap-2"]
        );
        assert_eq!(sessions.get(), 2);
    })
    .await;
}
}
