use std::collections::VecDeque;
use std::time::Duration;

use async_trait::async_trait;

use garcon_contract::chat_modes::PermissionMode;
use garcon_interface::{execution::AgentExecutionAdmission, producer::AgentRunFailureDetail};
use tokio::sync::{mpsc, oneshot};
use tokio::task::LocalSet;

use garcon_base::errors::NamedError;
use garcon_base::panic_containment::test_fault;

use super::*;
use crate::runtime_types::DirectEndpointRuntime;
use crate::session_store::tests::Fixture;
use garcon_agents_common::execution::runtime_events::runtime_event_type;

enum Completion {
    Ready(&'static str),
    WaitForAbort,
    Deferred(oneshot::Receiver<&'static str>),
}

#[derive(Default)]
struct Observation {
    transcripts: RefCell<Vec<Vec<String>>>,
    efforts: RefCell<Vec<ThinkingMode>>,
    completions: RefCell<VecDeque<Completion>>,
    cancel_while_projecting: RefCell<Option<CancellationToken>>,
}

struct Protocol(Rc<Observation>);

impl DirectChatProtocol for Protocol {
    type Message = String;

    fn build_user_message(&self, command: &str, _: &[AgentAttachment]) -> String {
        if command == "admitted then stopped"
            && let Some(token) = self.0.cancel_while_projecting.take()
        {
            token.cancel();
        }
        format!("user: {command}")
    }

    fn build_assistant_message(&self, content: &str) -> String {
        format!("assistant: {content}")
    }

    async fn stream_session(
        &self,
        session: DirectStreamSession<Self::Message>,
    ) -> ExecutorResult<DirectTurnCompletion> {
        self.0.efforts.borrow_mut().push(session.thinking_mode);
        self.0
            .transcripts
            .borrow_mut()
            .push(session.messages.to_vec());
        let completion = self
            .0
            .completions
            .borrow_mut()
            .pop_front()
            .expect("test turn has a completion");
        match completion {
            Completion::Ready(content) => Ok(DirectTurnCompletion {
                content: content.into(),
                checkpoint: None,
            }),
            Completion::WaitForAbort => {
                session.signal.cancelled().await;
                Err("cancelled request".into())
            }
            Completion::Deferred(content) => Ok(DirectTurnCompletion {
                content: content.await?.into(),
                checkpoint: None,
            }),
        }
    }
}

#[tokio::test]
async fn captures_effort_before_initial_provider_work() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new();
            let (observed, runtime) =
                runtime(fixture.store.clone(), [Completion::Ready("answer")], 5);
            let (sink, mut events) = mpsc::unbounded_channel();
            let mut execution = request("run-start", "first message", sink);
            execution.thinking_mode = ThinkingMode::High;
            runtime
                .start_session(DirectStartRequest {
                    execution,
                    on_session_activated: None,
                })
                .await
                .unwrap();
            assert!(matches!(
                next_events(&mut events).await.1,
                ProviderRunOutcome::Finished { .. }
            ));
            assert_eq!(*observed.efforts.borrow(), [ThinkingMode::High]);
            assert_eq!(
                *observed.transcripts.borrow(),
                [vec!["user: first message"]]
            );
        })
        .await;
}

#[tokio::test]
async fn shutdown_waits_for_a_finalizing_assistant_append() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new();
            let (answer, response) = oneshot::channel();
            let (_, runtime) = runtime(fixture.store.clone(), [Completion::Deferred(response)], 5);
            let (sink, mut events) = mpsc::unbounded_channel();
            let start = runtime
                .start_session(DirectStartRequest {
                    execution: request("run-start", "first message", sink),
                    on_session_activated: None,
                })
                .await
                .unwrap();
            let (locked, wait_locked) = oneshot::channel();
            let (release, wait_release) = oneshot::channel();
            let hold = spawn_local(Fixture::hold_session(
                fixture.store.clone(),
                start.agent_session_id.clone(),
                locked,
                wait_release,
            ));
            wait_locked.await.unwrap();
            answer.send("answer").unwrap();
            tokio::time::timeout(Duration::from_secs(5), async {
                while !runtime.0.sessions.borrow()[&start.agent_session_id]
                    .borrow()
                    .is_finalizing
                {
                    tokio::task::yield_now().await;
                }
            })
            .await
            .expect("the assistant append entered finalization");

            let mut shutdown = std::pin::pin!(runtime.shutdown());
            assert!(futures::poll!(&mut shutdown).is_pending());
            assert!(events.try_recv().is_err());
            release.send(()).unwrap();
            hold.await.unwrap();
            tokio::time::timeout(Duration::from_secs(5), shutdown)
                .await
                .expect("shutdown completed after the append settled");

            let event = events
                .try_recv()
                .expect("assistant row published before shutdown returned");
            assert!(matches!(event, AgentRuntimeEvent::Rows { .. }));
            assert!(matches!(
                events.try_recv().unwrap(),
                AgentRuntimeEvent::RunEnded {
                    outcome: ProviderRunOutcome::Finished { .. },
                    ..
                }
            ));
            let snapshot = fixture.store.load(&start.agent_session_id).await.unwrap();
            assert!(matches!(
                snapshot.records.as_slice(),
                [DirectSessionRecordV1::User(_), DirectSessionRecordV1::Assistant(assistant)]
                    if assistant.content == "answer"
            ));
            let settled = tokio::fs::read(&snapshot.path).await.unwrap();
            tokio::task::yield_now().await;
            assert_eq!(tokio::fs::read(&snapshot.path).await.unwrap(), settled);
            assert!(events.try_recv().is_err());
        })
        .await;
}

#[tokio::test]
async fn activates_a_durable_session_before_starting_provider_work() {
    LocalSet::new()
        .run_until(async {
            let fixture = Rc::new(Fixture::new());
            let (observed, runtime) =
                runtime(fixture.store.clone(), [Completion::Ready("answer")], 5);
            let (sink, mut events) = mpsc::unbounded_channel();
            let activated = Rc::new(RefCell::new(None));
            let started = runtime
                .start_session(DirectStartRequest {
                    execution: request("run-start", "first message", sink),
                    on_session_activated: Some(Rc::new({
                        let activated = activated.clone();
                        let observed = observed.clone();
                        let fixture = fixture.clone();
                        move |started: &DirectStartedSession| {
                            assert!(observed.efforts.borrow().is_empty());
                            let raw = std::fs::read_to_string(
                                fixture.path_for(&started.agent_session_id),
                            )
                            .unwrap();
                            assert!(raw.contains("first message"));
                            activated.replace(Some((
                                started.agent_session_id.clone(),
                                started.native_session.clone(),
                            )));
                            Ok(())
                        }
                    })),
                })
                .await
                .unwrap();
            assert!(matches!(
                next_events(&mut events).await.1,
                ProviderRunOutcome::Finished { .. }
            ));
            assert_eq!(
                activated.take(),
                Some((started.agent_session_id, started.native_session))
            );
            assert_eq!(observed.efforts.borrow().len(), 1);
        })
        .await;
}

#[tokio::test]
async fn replaces_effort_on_every_in_memory_resume_including_default() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new();
            let (observed, runtime) = runtime(
                fixture.store.clone(),
                (0..3).map(|_| Completion::Ready("OK")),
                5,
            );
            let (sink, mut events) = mpsc::unbounded_channel();
            let mut first = request("run-first", "first message", sink.clone());
            first.thinking_mode = ThinkingMode::High;
            let started = runtime
                .start_session(DirectStartRequest {
                    execution: first,
                    on_session_activated: None,
                })
                .await
                .unwrap();
            assert!(matches!(
                next_events(&mut events).await.1,
                ProviderRunOutcome::Finished { .. }
            ));
            for (run, input, effort) in [
                ("run-second", "second message", ThinkingMode::Low),
                ("run-third", "third message", ThinkingMode::None),
            ] {
                let mut execution = request(run, input, sink.clone());
                execution.thinking_mode = effort;
                runtime
                    .run_turn(DirectResumeRequest {
                        execution,
                        agent_session_id: started.agent_session_id.clone(),
                        native_session: Some(started.native_session.clone()),
                    })
                    .await
                    .unwrap();
                assert!(matches!(
                    next_events(&mut events).await.1,
                    ProviderRunOutcome::Finished { .. }
                ));
            }
            assert_eq!(
                *observed.efforts.borrow(),
                [ThinkingMode::High, ThinkingMode::Low, ThinkingMode::None]
            );
            assert_eq!(
                observed.transcripts.borrow()[2],
                [
                    "user: first message",
                    "assistant: OK",
                    "user: second message",
                    "assistant: OK",
                    "user: third message"
                ]
            );
        })
        .await;
}

#[tokio::test]
async fn uses_the_current_resume_effort_with_persisted_native_history() {
    use crate::{
        session_store::{DirectAssistantInput, DirectUserInput},
        test_runtime::SESSION_ID,
    };
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new();
            fixture
                .store
                .create(DirectUserInput {
                    session_id: SESSION_ID.into(),
                    run_id: "seed".into(),
                    content: "first message".into(),
                    attachments: vec![],
                })
                .await
                .unwrap();
            fixture
                .store
                .append_assistant(DirectAssistantInput {
                    session_id: SESSION_ID.into(),
                    run_id: "seed".into(),
                    content: "first response".into(),
                    checkpoint: None,
                })
                .await
                .unwrap();
            let (observed, runtime) = runtime(fixture.store.clone(), [Completion::Ready("OK")], 5);
            let (sink, mut events) = mpsc::unbounded_channel();
            let mut execution = request("resumed", "resumed message", sink);
            execution.thinking_mode = ThinkingMode::Max;
            runtime
                .run_turn(DirectResumeRequest {
                    execution,
                    agent_session_id: SESSION_ID.into(),
                    native_session: Some(fixture.store.native_reference(SESSION_ID).unwrap()),
                })
                .await
                .unwrap();
            assert!(matches!(
                next_events(&mut events).await.1,
                ProviderRunOutcome::Finished { .. }
            ));
            assert_eq!(*observed.efforts.borrow(), [ThinkingMode::Max]);
            assert_eq!(
                observed.transcripts.borrow()[0],
                [
                    "user: first message",
                    "assistant: first response",
                    "user: resumed message"
                ]
            );
        })
        .await;
}

#[tokio::test]
async fn retains_the_first_seeded_input_when_bounding_provider_request_history() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new();
            let (observed, runtime) = runtime(
                fixture.store.clone(),
                (0..3).map(|_| Completion::Ready("OK")),
                3,
            );
            let (sink, mut events) = mpsc::unbounded_channel();
            let seed = "<carried-context>seed</carried-context>\n\nfirst message";
            let started = runtime
                .start_session(DirectStartRequest {
                    execution: request("run-first", seed, sink.clone()),
                    on_session_activated: None,
                })
                .await
                .unwrap();
            assert!(matches!(
                next_events(&mut events).await.1,
                ProviderRunOutcome::Finished { .. }
            ));
            for (run, input) in [
                ("run-second", "second message"),
                ("run-third", "third message"),
            ] {
                runtime
                    .run_turn(DirectResumeRequest {
                        execution: request(run, input, sink.clone()),
                        agent_session_id: started.agent_session_id.clone(),
                        native_session: Some(started.native_session.clone()),
                    })
                    .await
                    .unwrap();
                assert!(matches!(
                    next_events(&mut events).await.1,
                    ProviderRunOutcome::Finished { .. }
                ));
            }
            assert_eq!(
                observed.transcripts.borrow()[2],
                [
                    format!("user: {seed}"),
                    "assistant: OK".into(),
                    "user: third message".into()
                ]
            );
            assert_eq!(
                fixture
                    .store
                    .load(&started.agent_session_id)
                    .await
                    .unwrap()
                    .records
                    .len(),
                6
            );
        })
        .await;
}

fn runtime(
    store: DirectSessionStore,
    completions: impl IntoIterator<Item = Completion>,
    limit: usize,
) -> (Rc<Observation>, Rc<DirectChatRuntimeBase<Protocol>>) {
    let observation = Rc::new(Observation {
        completions: RefCell::new(completions.into_iter().collect()),
        ..Default::default()
    });
    let runtime = DirectChatRuntimeBase::new(
        DirectChatRuntimeBaseConfig {
            runtime_label: "Synthetic direct".into(),
            default_model: "model".into(),
            sessions: store,
            max_messages_per_session: Some(limit),
        },
        Protocol(observation.clone()),
    )
    .unwrap();
    (observation, Rc::new(runtime))
}

fn request(
    run_id: &str,
    prompt: &str,
    sink: mpsc::UnboundedSender<AgentRuntimeEvent>,
) -> DirectExecutionRequest {
    let endpoint = DirectEndpointRuntime {
        selection: garcon_js::json::from_str(
            r#"{
            "proxy":{"mode":"inherit"},"apiProviderId":"provider","endpointId":"endpoint","providerLabel":"Synthetic",
            "protocol":"openai-compatible","baseUrl":"http://localhost/v1","model":"model",
            "isLocal":true,"capabilities":null,"headers":{},"credential":null
        }"#,
        )
        .unwrap(),
        credential: None,
        private_headers: Default::default(),
    };
    DirectExecutionRequest {
        chat_id: "chat".into(),
        project_path: "/synthetic".into(),
        model: "model".into(),
        permission_mode: PermissionMode::Default,
        thinking_mode: ThinkingMode::None,
        execution_admission: None,
        command: prompt.into(),
        images: None,
        endpoint,
        operation: AgentRuntimeOperation {
            run_id: run_id.into(),
            publish: Rc::new(move |event| {
                assert!(sink.send(event).is_ok());
            }),
        },
    }
}

async fn next_events(
    receiver: &mut mpsc::UnboundedReceiver<AgentRuntimeEvent>,
) -> (usize, ProviderRunOutcome) {
    tokio::time::timeout(Duration::from_secs(5), async {
        let mut rows = 0;
        loop {
            match receiver.recv().await.unwrap() {
                AgentRuntimeEvent::Rows { rows: batch } => rows += batch.len(),
                AgentRuntimeEvent::RunEnded { outcome, .. } => return (rows, outcome),
                _ => panic!("unexpected direct runtime event"),
            }
        }
    })
    .await
    .unwrap()
}

#[tokio::test]
async fn persists_turns_but_only_projects_the_first_row_and_latest_window() {
    LocalSet::new().run_until(async {
        let fixture = Fixture::new();
        let (observed, runtime) = runtime(fixture.store.clone(), [Completion::Ready("answer one"), Completion::Ready("answer two")], 2);
        let (sink, mut events) = mpsc::unbounded_channel();
        let activated = Rc::new(RefCell::new(None));
        let start = runtime.start_session(DirectStartRequest {
            execution: request("run-1", "first", sink.clone()),
            on_session_activated: Some(Rc::new({ let activated = activated.clone(); move |session| {
                activated.replace(Some(session.agent_session_id.clone()));
                Ok(())
            }})),
        }).await.unwrap();
        assert_eq!(activated.borrow().as_deref(), Some(start.agent_session_id.as_str()));
        let (count, outcome) = next_events(&mut events).await;
        assert_eq!(count, 1);
        assert!(matches!(outcome, ProviderRunOutcome::Finished { final_response: Some(AgentFinalResponse::Text { text }) } if text == "answer one"));
        let session_id = start.agent_session_id.clone();
        runtime.run_turn(DirectResumeRequest {
            execution: request("run-2", "second", sink), agent_session_id: start.agent_session_id,
            native_session: Some(start.native_session),
        }).await.unwrap();
        assert_eq!(next_events(&mut events).await.0, 1);
        assert_eq!(*observed.transcripts.borrow(), [vec!["user: first"], vec!["user: first", "user: second"]]);
        assert_eq!(fixture.store.load(&session_id).await.unwrap().records.len(), 4);
        assert!(!runtime.is_running(&session_id));
    }).await;
}

#[tokio::test]
async fn marks_an_aborted_run_finished_without_publishing_or_storing_an_answer() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new();
            let (_, runtime) = runtime(fixture.store.clone(), [Completion::WaitForAbort], 4);
            let (sink, mut events) = mpsc::unbounded_channel();
            let start = runtime
                .start_session(DirectStartRequest {
                    execution: request("run-1", "first", sink),
                    on_session_activated: None,
                })
                .await
                .unwrap();
            assert!(runtime.is_running(&start.agent_session_id));
            assert_eq!(runtime.get_running_sessions().len(), 1);
            assert!(runtime.abort(&start.agent_session_id));
            assert!(!runtime.abort(&start.agent_session_id));
            assert!(matches!(
                next_events(&mut events).await,
                (
                    0,
                    ProviderRunOutcome::Finished {
                        final_response: None
                    }
                )
            ));
            assert_eq!(
                fixture
                    .store
                    .load(&start.agent_session_id)
                    .await
                    .unwrap()
                    .records
                    .len(),
                1
            );
        })
        .await;
}

#[tokio::test]
async fn refuses_abort_during_durable_answer_publication_and_rejects_empty_provider_output() {
    LocalSet::new().run_until(async {
        let fixture = Fixture::new();
        let (_, runtime) = runtime(fixture.store.clone(), [Completion::Ready("answer"), Completion::Ready("  ")], 4);
        let (sink, mut events) = mpsc::unbounded_channel();
        let activated = Rc::new(RefCell::new(String::new()));
        let mut execution = request("run-1", "first", sink.clone());
        let publish = execution.operation.publish.clone();
        execution.operation.publish = Rc::new({
            let runtime = Rc::downgrade(&runtime);
            let activated = activated.clone();
            move |event| {
                if matches!(event, AgentRuntimeEvent::Rows { .. }) {
                    let runtime = runtime.upgrade().unwrap();
                    assert!(runtime.is_running(&activated.borrow()));
                    assert!(!runtime.abort(&activated.borrow()));
                }
                publish(event);
            }
        });
        let start = runtime.start_session(DirectStartRequest {
            execution,
            on_session_activated: Some(Rc::new(move |session| { activated.replace(session.agent_session_id.clone()); Ok(()) })),
        }).await.unwrap();
        assert_eq!(next_events(&mut events).await.0, 1);
        let id = start.agent_session_id.clone();
        runtime.run_turn(DirectResumeRequest { execution: request("run-2", "second", sink), agent_session_id: start.agent_session_id, native_session: Some(start.native_session) }).await.unwrap();
        assert!(matches!(next_events(&mut events).await, (0, ProviderRunOutcome::Failed { error: Some(AgentRunFailureDetail { code, message }) }) if code == "PROVIDER_FAILURE" && message.as_deref() == Some("Empty response from Synthetic direct")));
        assert_eq!(fixture.store.load(&id).await.unwrap().records.len(), 3);
    }).await;
}

#[tokio::test]
async fn tlv5_l05_03_direct_unit_01_admits_a_successor_after_abort_and_refreshes_it_after_late_output()
 {
    LocalSet::new().run_until(async {
        let fixture = Fixture::new();
        let (reply, deferred) = oneshot::channel();
        let (observed, runtime) = runtime(fixture.store.clone(), [Completion::Deferred(deferred), Completion::Ready("second answer"), Completion::Ready("third answer")], 8);
        let (first_sink, mut first_events) = mpsc::unbounded_channel();
        let (next_sink, mut next_events_rx) = mpsc::unbounded_channel();
        let started = runtime.start_session(DirectStartRequest {
            execution: request("run-1", "first", first_sink), on_session_activated: None,
        }).await.unwrap();
        assert!(runtime.abort(&started.agent_session_id));
        runtime.run_turn(DirectResumeRequest {
            execution: request("run-2", "second", next_sink.clone()), agent_session_id: started.agent_session_id.clone(),
            native_session: Some(started.native_session.clone()),
        }).await.unwrap();
        assert!(matches!(published_response(&mut next_events_rx, "run-2", "second answer").await, ProviderRunOutcome::Finished { final_response: Some(AgentFinalResponse::Text { text }) } if text == "second answer"));
        reply.send("late first answer").unwrap();
        assert!(matches!(published_response(&mut first_events, "run-1", "late first answer").await, ProviderRunOutcome::Finished { final_response: None }));
        runtime.run_turn(DirectResumeRequest {
            execution: request("run-3", "third", next_sink), agent_session_id: started.agent_session_id,
            native_session: Some(started.native_session),
        }).await.unwrap();
        assert_eq!(observed.transcripts.borrow()[2], ["user: first", "user: second", "assistant: second answer", "assistant: late first answer", "user: third"]);
    }).await;
}

#[tokio::test]
async fn publishes_no_assistant_row_when_durable_assistant_storage_fails() {
    LocalSet::new().run_until(async {
        let fixture = Fixture::new();
        let (reply, deferred) = oneshot::channel();
        let (_, runtime) = runtime(fixture.store.clone(), [Completion::Deferred(deferred)], 4);
        let (sink, mut events) = mpsc::unbounded_channel();
        let started = runtime.start_session(DirectStartRequest {
            execution: request("run-1", "first", sink), on_session_activated: None,
        }).await.unwrap();
        fixture.store.delete(&started.agent_session_id).await.unwrap();
        reply.send("orphan answer").unwrap();
        assert!(matches!(next_events(&mut events).await, (0, ProviderRunOutcome::Failed { error: Some(AgentRunFailureDetail { code, message }) }) if code == "TRANSCRIPT_UNAVAILABLE" && message.as_deref() == Some("This conversation cannot be loaded because its Direct history is unavailable.")));
    }).await;
}

#[tokio::test]
async fn a_panicking_publisher_fails_or_settles_its_run_and_leaves_the_session_reusable() {
    LocalSet::new().run_until(async {
        let fixture = Fixture::new();
        let (_, runtime) = runtime(fixture.store.clone(), [Completion::Ready("first"), Completion::Ready("second"), Completion::Ready("third")], 8);
        let (sink, mut events) = mpsc::unbounded_channel();
        let faulting = |run_id: &str| {
            let mut execution = request(run_id, run_id, sink.clone());
            let publish = execution.operation.publish.clone();
            execution.operation.publish = Rc::new(move |event| {
                test_fault::maybe_panic(runtime_event_type(&event));
                publish(event);
            });
            execution
        };

        let fault = test_fault::arm_once("rows");
        let started = runtime.start_session(DirectStartRequest { execution: faulting("run-1"), on_session_activated: None }).await.unwrap();
        let id = started.agent_session_id.clone();
        assert!(matches!(next_events(&mut events).await, (0, ProviderRunOutcome::Failed { error: Some(AgentRunFailureDetail { code, message }) }) if code == "PROVIDER_FAILURE" && message.as_deref() == Some("direct_chat_runtime.turn panicked: test fault at rows")));
        drop(fault);
        assert!(!runtime.is_running(&id));

        let fault = test_fault::arm_once("run-ended");
        runtime.run_turn(DirectResumeRequest { execution: faulting("run-2"), agent_session_id: id.clone(), native_session: Some(started.native_session.clone()) }).await.unwrap();
        drop(fault);
        assert!(matches!(events.try_recv(), Ok(AgentRuntimeEvent::Rows { .. })));
        assert!(events.try_recv().is_err());
        assert!(!runtime.is_running(&id));

        runtime.run_turn(DirectResumeRequest { execution: faulting("run-3"), agent_session_id: id, native_session: Some(started.native_session) }).await.unwrap();
        assert!(matches!(published_response(&mut events, "run-3", "third").await, ProviderRunOutcome::Finished { final_response: Some(AgentFinalResponse::Text { text }) } if text == "third"));
    }).await;
}

#[tokio::test]
async fn a_panic_after_the_contained_turn_still_settles_the_session() {
    LocalSet::new().run_until(async {
        let fixture = Fixture::new();
        let (abandoned, failing) = oneshot::channel();
        let (_, runtime) = runtime(fixture.store.clone(), [Completion::Deferred(failing), Completion::Ready("second")], 8);
        let (sink, mut events) = mpsc::unbounded_channel();
        let fault = test_fault::arm_once("direct_chat_runtime.settle");
        let started = runtime.start_session(DirectStartRequest { execution: request("run-1", "first", sink.clone()), on_session_activated: None }).await.unwrap();
        let id = started.agent_session_id.clone();
        assert!(runtime.is_running(&id));
        drop(abandoned);
        tokio::time::timeout(Duration::from_secs(5), async {
            while runtime.is_running(&id) {
                tokio::task::yield_now().await;
            }
        }).await.expect("the unwound turn left its session running");
        drop(fault);
        assert!(events.try_recv().is_err());

        runtime.run_turn(DirectResumeRequest { execution: request("run-2", "second", sink), agent_session_id: id, native_session: Some(started.native_session) }).await.unwrap();
        assert!(matches!(published_response(&mut events, "run-2", "second").await, ProviderRunOutcome::Finished { final_response: Some(AgentFinalResponse::Text { text }) } if text == "second"));
    }).await;
}

#[tokio::test]
async fn a_panic_before_a_resumed_turn_starts_leaves_the_session_idle() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new();
            let (_, runtime) = runtime(
                fixture.store.clone(),
                [Completion::Ready("first"), Completion::Ready("second")],
                8,
            );
            let (sink, mut events) = mpsc::unbounded_channel();
            let started = runtime
                .start_session(DirectStartRequest {
                    execution: request("run-1", "first", sink.clone()),
                    on_session_activated: None,
                })
                .await
                .unwrap();
            let id = started.agent_session_id.clone();
            assert!(matches!(
                published_response(&mut events, "run-1", "first").await,
                ProviderRunOutcome::Finished { .. }
            ));

            let fault = test_fault::arm_once("direct_chat_runtime.resume");
            let unwound = garcon_base::panic_containment::contain_future(
                "direct_test.resume",
                runtime.run_turn(DirectResumeRequest {
                    execution: request("run-2", "lost", sink.clone()),
                    agent_session_id: id.clone(),
                    native_session: Some(started.native_session.clone()),
                }),
            )
            .await;
            drop(fault);
            assert!(!matches!(unwound, Ok(Ok(()))));
            assert!(!runtime.is_running(&id));

            runtime
                .run_turn(DirectResumeRequest {
                    execution: request("run-3", "second", sink),
                    agent_session_id: id,
                    native_session: Some(started.native_session),
                })
                .await
                .unwrap();
            assert!(matches!(
                published_response(&mut events, "run-3", "second").await,
                ProviderRunOutcome::Finished { .. }
            ));
        })
        .await;
}

async fn published_response(
    events: &mut mpsc::UnboundedReceiver<AgentRuntimeEvent>,
    id: &str,
    expected: &str,
) -> ProviderRunOutcome {
    tokio::time::timeout(Duration::from_secs(5), async {
        let AgentRuntimeEvent::Rows {rows} = events.recv().await.unwrap() else { panic!("expected authored rows before terminal outcome") };
        assert!(matches!(rows.as_slice(), [row] if matches!(&row.message, ChatMessage::Assistant(message) if message.content == expected)));
        let AgentRuntimeEvent::RunEnded {run_id, outcome, ..} = events.recv().await.unwrap() else { panic!("missing terminal outcome") };
        assert_eq!(run_id, id);
        assert!(events.try_recv().is_err());
        outcome
    }).await.unwrap()
}

#[tokio::test]
async fn publishes_a_delayed_response_through_the_request_that_started_it() {
    LocalSet::new().run_until(async {
        let fixture = Fixture::new();
        let (reply, delayed) = oneshot::channel();
        let (_, runtime) = runtime(fixture.store.clone(), [Completion::Deferred(delayed),Completion::Ready("second response")], 8);
        let (first_sink, mut first) = mpsc::unbounded_channel();
        let (second_sink, mut second) = mpsc::unbounded_channel();
        let started = runtime.start_session(DirectStartRequest {execution:request("run-1","first message",first_sink),on_session_activated:None}).await.unwrap();
        assert!(runtime.abort(&started.agent_session_id));
        runtime.run_turn(DirectResumeRequest {execution:request("run-2","second message",second_sink),agent_session_id:started.agent_session_id,native_session:Some(started.native_session)}).await.unwrap();
        assert!(matches!(published_response(&mut second, "run-2", "second response").await, ProviderRunOutcome::Finished {final_response:Some(AgentFinalResponse::Text {text})} if text == "second response"));
        reply.send("late first response").unwrap();
        assert!(matches!(published_response(&mut first, "run-1", "late first response").await, ProviderRunOutcome::Finished {final_response:None}));
    }).await;
}

struct Admission(CancellationToken);

#[async_trait(?Send)]
impl AgentExecutionAdmission for Admission {
    fn signal(&self) -> &CancellationToken {
        &self.0
    }
    async fn mark_started(&self) -> ExecutorResult<()> {
        Ok(())
    }
}

#[tokio::test]
async fn retains_an_input_when_admission_closes_after_its_durable_append() {
    LocalSet::new().run_until(async {
        let fixture = Fixture::new();
        let (observed, runtime) = runtime(fixture.store.clone(), [Completion::Ready("OK"), Completion::Ready("next")], 8);
        let (sink, mut events) = mpsc::unbounded_channel();
        let started = runtime.start_session(DirectStartRequest { execution: request("run-first", "first message", sink.clone()), on_session_activated: None }).await.unwrap();
        next_events(&mut events).await;
        let admission = CancellationToken::new();
        observed.cancel_while_projecting.replace(Some(admission.clone()));
        let mut execution = request("run-stopped", "admitted then stopped", sink.clone());
        execution.execution_admission = Some(Rc::new(Admission(admission)));
        let error = runtime.run_turn(DirectResumeRequest { execution, agent_session_id: started.agent_session_id.clone(), native_session: Some(started.native_session.clone()) }).await.unwrap_err();
        assert_eq!(error.downcast_ref::<NamedError>().unwrap().name, "AbortError");
        let durable = fixture.store.load(&started.agent_session_id).await.unwrap();
        assert!(matches!(durable.records.last(), Some(DirectSessionRecordV1::User(record)) if record.content == "admitted then stopped"));
        assert_eq!(observed.transcripts.borrow().len(), 1);
        runtime.run_turn(DirectResumeRequest { execution: request("run-following", "following message", sink), agent_session_id: started.agent_session_id, native_session: Some(started.native_session) }).await.unwrap();
        next_events(&mut events).await;
        assert_eq!(observed.transcripts.borrow()[1], ["user: first message", "assistant: OK", "user: admitted then stopped", "user: following message"]);
    }).await;
}

#[test]
fn refuses_a_message_limit_below_two_with_a_native_error() {
    let fixture = Fixture::new();
    let Err(error) = DirectChatRuntimeBase::new(
        DirectChatRuntimeBaseConfig {
            runtime_label: "Synthetic direct".into(),
            default_model: "model".into(),
            sessions: fixture.store.clone(),
            max_messages_per_session: Some(1),
        },
        Protocol(Rc::default()),
    ) else {
        panic!("a message limit of one was accepted");
    };
    assert_eq!(
        error.to_string(),
        "Direct runtime message limit must be at least two"
    );
    assert_eq!(error_metadata(error.as_ref()).name, "Error");
}
