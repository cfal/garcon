use std::{cell::Cell, collections::HashMap, error::Error, rc::Rc};

use futures::FutureExt;
use garcon_agents_common::execution::runtime_events::{
    PrepareDelivery, RuntimeSteerRequest, RuntimeSteerTarget,
};
use garcon_interface::{
    resources::ExecutorResult,
    services::{AgentSteerFailureOutcome, AgentSteerRejectionReason, AgentSteerResult},
};
use serde_json::{Map, Value, json};
use tokio::{
    sync::{mpsc, oneshot},
    task::{JoinHandle, spawn_local},
};

use super::{
    abort::{
        HeldReply, Published, called, calls, connect, envelope, flush_events, idle, next_prompt,
        next_request, nth_call, stream_for, wait_for,
    },
    idle_retirement::IdleRuntime,
    *,
};

const SESSION: &str = "new-session";
const STEER_INPUT: &str = "/review the current approach";
const UNCONFIRMED: &str = "OpenCode steering delivery could not be confirmed";
const STOPPED_BEFORE_STEERING: &str = "OpenCode stopped before processing accepted steering input";
const RETIRED_IN_FLIGHT: &str =
    "OpenCode server process was retired while the request was in flight";

struct Provider {
    events: mpsc::UnboundedSender<Value>,
    prompts: Vec<Option<PendingPrompt>>,
    by_message: HashMap<String, usize>,
    continuations: HashMap<String, String>,
    immediates: Vec<(usize, Value)>,
}

struct PendingPrompt {
    session_id: String,
    part_id: String,
    reply: HeldReply,
}

impl Provider {
    fn new(instance: &InstanceFixture) -> Self {
        let events = stream_for(instance);
        connect(&events);
        Self {
            events,
            prompts: Vec::new(),
            by_message: HashMap::new(),
            continuations: HashMap::new(),
            immediates: Vec::new(),
        }
    }

    fn observe(&mut self, event: &Value) {
        let payload = &event["payload"];
        let properties = &payload["properties"];
        let session_id = properties["sessionID"].as_str();
        match payload["type"].as_str() {
            Some("message.part.updated") => {
                let part = &properties["part"];
                let part_id = part["id"].as_str().unwrap_or_default();
                let message_id = part["messageID"].as_str().unwrap_or_default();
                let request = self
                    .prompts
                    .iter()
                    .position(|prompt| {
                        prompt
                            .as_ref()
                            .is_some_and(|prompt| prompt.part_id == part_id)
                    })
                    .or_else(|| {
                        (self.continuations.get(part_id).map(String::as_str) == session_id)
                            .then(|| {
                                self.prompts
                                    .iter()
                                    .enumerate()
                                    .filter(|(_, prompt)| {
                                        prompt.as_ref().is_some_and(|prompt| {
                                            Some(prompt.session_id.as_str()) == session_id
                                        })
                                    })
                                    .map(|(index, _)| index)
                                    .collect::<Vec<_>>()
                            })
                            .filter(|candidates| candidates.len() == 1)
                            .and_then(|candidates| candidates.first().copied())
                    });
                if let Some(request) = request
                    && !message_id.is_empty()
                {
                    self.by_message.insert(message_id.to_owned(), request);
                }
            }
            Some("message.updated") => {
                let info = &properties["info"];
                let parent = info["parentID"].as_str().unwrap_or_default();
                if info["time"]["completed"].is_number()
                    && let Some(&request) = self.by_message.get(parent)
                {
                    self.immediates.push((request, info.clone()));
                }
            }
            _ => {}
        }
    }

    fn hold(&mut self, prompt: PendingPrompt) {
        let index = self.prompts.len() + self.continuations.len();
        while self.prompts.len() < index {
            self.prompts.push(None);
        }
        self.prompts.push(Some(prompt));
    }

    async fn settle(&mut self, index: usize, result: ExecutorResult<OpenCodeSdkResult>) {
        let prompt = self.prompts[index].take().expect("prompt request pending");
        prompt.reply.send(result).await;
    }
}

struct Steering {
    instance: InstanceFixture,
    runtime: Rc<OpenCodeRuntime>,
    provider: Provider,
}

impl Steering {
    async fn start(
        runtime: Rc<OpenCodeRuntime>,
        instance: InstanceFixture,
        published: &Published,
    ) -> Self {
        let provider = Provider::new(&instance);
        let mut fixture = Self {
            instance,
            runtime,
            provider,
        };
        let prompt = HeldReply::install(&fixture.instance.client.prompt_reply);
        fixture
            .runtime
            .start_session(start_request(published, "run-default", "hello"))
            .await
            .unwrap();
        next_request(&mut fixture.instance, OpenCodeRequest::SessionCreate).await;
        fixture.register(prompt).await;
        fixture
    }

    async fn start_bound(instance: InstanceFixture) -> (Self, Published) {
        let runtime = runtime(&[&instance]);
        let published = Published::default();
        let mut fixture = Self::start(runtime, instance, &published).await;
        fixture.bind_prompt(0, "hello").await;
        (fixture, published)
    }

    async fn register(&mut self, reply: HeldReply) {
        let parameters = next_prompt(&mut self.instance).await;
        self.provider.hold(PendingPrompt {
            session_id: parameters["sessionID"].as_str().unwrap().to_owned(),
            part_id: parameters["parts"][0]["id"].as_str().unwrap().to_owned(),
            reply,
        });
    }

    async fn recover(
        &mut self,
        published: &Published,
        first: &[OpenCodeRequest],
    ) -> JoinHandle<ExecutorResult<()>> {
        let prompt = HeldReply::install(&self.instance.client.prompt_reply);
        let resume = OpenCodeResumeRequest {
            agent_session_id: SESSION.to_owned(),
            start: start_request(published, "run-recovery", "recover"),
        };
        let turn = spawn_local({
            let runtime = self.runtime.clone();
            async move { runtime.run_turn(resume).await }
        });
        for operation in first {
            next_request(&mut self.instance, *operation).await;
        }
        self.register(prompt).await;
        turn
    }

    async fn finish_recovery(
        &mut self,
        parent: &str,
        event_number: u64,
        recovery: JoinHandle<ExecutorResult<()>>,
    ) {
        self.push_assistant(
            "assistant-recovery",
            parent,
            "recovered",
            event_number,
            Some("stop"),
        )
        .await;
        self.settle_prompts().await;
        recovery.await.unwrap().unwrap();
    }

    fn respawn(&mut self, instance: InstanceFixture, events: mpsc::UnboundedSender<Value>) {
        self.instance = instance;
        self.provider.events = events;
        connect(&self.provider.events);
    }

    fn target(&self) -> Option<RuntimeSteerTarget> {
        let target = self.runtime.steering.capture_target(SESSION);
        assert!(target.is_some(), "the turn takes steering");
        target
    }

    fn steer(
        &self,
        target: Option<RuntimeSteerTarget>,
        preparation: PrepareDelivery,
    ) -> JoinHandle<ExecutorResult<AgentSteerResult>> {
        let runtime = self.runtime.clone();
        spawn_local(async move {
            runtime
                .steering
                .steer(steer_request(target, preparation))
                .await
        })
    }

    async fn submission(&mut self) -> String {
        next_request(&mut self.instance, OpenCodeRequest::SessionPromptAsync).await;
        let (_, parameters) = self
            .instance
            .client
            .calls
            .borrow()
            .last()
            .cloned()
            .expect("the submission is logged");
        let part_id = parameters["parts"][0]["id"].as_str().unwrap().to_owned();
        self.provider.continuations.insert(
            part_id.clone(),
            parameters["sessionID"].as_str().unwrap().to_owned(),
        );
        part_id
    }

    async fn push(&mut self, event: Value) {
        self.provider.observe(&event);
        self.provider.events.send(event).unwrap();
        flush_events(&self.runtime, &self.provider.events).await;
    }

    async fn push_assistant(
        &mut self,
        message_id: &str,
        parent_id: &str,
        text: &str,
        event_number: u64,
        finish: Option<&str>,
    ) {
        let mut info = json!({"id": message_id, "role": "assistant", "parentID": parent_id});
        if let Some(finish) = finish {
            info["finish"] = json!(finish);
        }
        self.push(envelope(
            "message.updated",
            &event_id(event_number),
            json!({"sessionID": SESSION, "info": info}),
        ))
        .await;
        self.push(envelope(
            "message.part.updated",
            &event_id(event_number + 1),
            json!({"sessionID": SESSION, "part": {
                "id": format!("part-{message_id}"), "messageID": message_id, "type": "text", "text": text,
            }}),
        ))
        .await;
        if let Some(finish) = finish {
            self.push(envelope(
                "message.updated",
                &event_id(event_number + 2),
                json!({"sessionID": SESSION, "info": {
                    "id": message_id, "role": "assistant", "parentID": parent_id,
                    "finish": finish, "time": {"completed": 1000},
                }}),
            ))
            .await;
        }
    }

    async fn push_aborted_assistant(
        &mut self,
        message_id: &str,
        parent_id: &str,
        event_number: u64,
    ) {
        self.push(envelope(
            "message.updated",
            &event_id(event_number),
            json!({"sessionID": SESSION, "info": {
                "id": message_id, "role": "assistant", "parentID": parent_id, "finish": "error",
                "time": {"completed": 1000},
                "error": {"name": "MessageAbortedError", "data": {"message": "Aborted"}},
            }}),
        ))
        .await;
    }

    async fn bind_prompt(&mut self, call_index: usize, text: &str) -> String {
        self.bind_prompt_as(
            call_index,
            &format!("user-{}", call_index + 1),
            call_index as u64 * 2 + 1,
            text,
        )
        .await
    }

    async fn bind_prompt_as(
        &mut self,
        call_index: usize,
        message_id: &str,
        event_number: u64,
        text: &str,
    ) -> String {
        self.push(envelope(
            "message.updated",
            &event_id(event_number),
            json!({"sessionID": SESSION, "info": {"id": message_id, "role": "user"}}),
        ))
        .await;
        let part_id = self.provider.prompts[call_index]
            .as_ref()
            .expect("prompt request pending")
            .part_id
            .clone();
        self.push(envelope(
            "message.part.updated",
            &event_id(event_number + 1),
            json!({"sessionID": SESSION, "part": {
                "id": part_id, "messageID": message_id, "type": "text", "text": text,
            }}),
        ))
        .await;
        message_id.to_owned()
    }

    async fn settle_prompts(&mut self) {
        for (index, info) in std::mem::take(&mut self.provider.immediates) {
            self.provider
                .settle(
                    index,
                    Ok(OpenCodeSdkResult::success(
                        json!({"info": info, "parts": []}),
                        200,
                    )),
                )
                .await;
        }
    }

    async fn reject_prompt(&mut self, call_index: usize) {
        self.provider
            .settle(
                call_index,
                Err(error("Error", "OpenCode operation route retired")),
            )
            .await;
    }
}

fn event_id(number: u64) -> String {
    format!("evt_{number:04}")
}

fn part_event(id: &str, part_id: &str, message_id: &str, text: &str) -> Value {
    envelope(
        "message.part.updated",
        id,
        json!({"sessionID": SESSION, "part": {
            "id": part_id, "messageID": message_id, "type": "text", "text": text,
        }}),
    )
}

fn start_request(published: &Published, run: &str, command: &str) -> OpenCodeStartRequest {
    let mut start = published.start(run);
    start.command = command.to_owned();
    start.execution.model = Some("provider/model".to_owned());
    start
}

fn steer_request(
    target: Option<RuntimeSteerTarget>,
    preparation: PrepareDelivery,
) -> RuntimeSteerRequest {
    RuntimeSteerRequest {
        question_reply: None,
        chat_id: "chat".to_owned(),
        project_path: "/project".to_owned(),
        agent_session_id: SESSION.to_owned(),
        native_session: None,
        target,
        input: STEER_INPUT.to_owned(),
        client_message_id: "message-steer".to_owned(),
        prepare_delivery: preparation,
    }
}

fn resolves() -> PrepareDelivery {
    Rc::new(|| async { Ok(()) }.boxed_local())
}

fn submissions(clients: &[&Client]) -> Vec<(usize, Map<String, Value>)> {
    calls(clients)
        .into_iter()
        .enumerate()
        .filter(|(_, (operation, _))| {
            matches!(
                operation,
                OpenCodeRequest::SessionPrompt | OpenCodeRequest::SessionPromptAsync
            )
        })
        .map(|(index, (_, parameters))| (index, parameters))
        .collect()
}

fn assert_unconfirmed(result: ExecutorResult<AgentSteerResult>) {
    assert_eq!(
        result.unwrap(),
        AgentSteerResult::Failed {
            outcome: AgentSteerFailureOutcome::Unknown,
            message: UNCONFIRMED.to_owned(),
        }
    );
}

fn assert_reverted(clients: &[&Client]) -> usize {
    let revert = nth_call(clients, OpenCodeRequest::SessionRevert, 0);
    let parameters = calls(clients)[revert].1.clone();
    assert_eq!(parameters["sessionID"], SESSION);
    assert_eq!(parameters["messageID"], "user-steer");
    assert_eq!(parameters["directory"], "/project");
    revert
}

#[tokio::test(start_paused = true)]
async fn uses_prompt_async_as_literal_same_turn_steering_and_waits_for_its_exact_provider_part() {
    LocalSet::new()
        .run_until(async {
            let instance = InstanceFixture::new(true);
            let runtime = runtime(&[&instance]);
            let published = Published::default();
            let mut fixture = Steering::start(runtime, instance, &published).await;
            assert!(fixture.runtime.steering.capture_target(SESSION).is_none());
            fixture.bind_prompt(0, "hello").await;
            let target = fixture.target();

            let preparations = Rc::new(Cell::new(0));
            let preparation = {
                let preparations = preparations.clone();
                Rc::new(move || {
                    preparations.set(preparations.get() + 1);
                    async { Ok(()) }.boxed_local()
                })
            };
            let steering = fixture.steer(target, preparation);
            let steer_part_id = fixture.submission().await;
            assert_eq!(preparations.get(), 1);
            let (_, submitted) = submissions(&[&*fixture.instance.client]).remove(1);
            assert_eq!(submitted["sessionID"], SESSION);
            assert_eq!(
                submitted["model"],
                json!({"providerID": "provider", "modelID": "model"})
            );
            let parts = submitted["parts"].as_array().unwrap();
            assert_eq!(parts.len(), 1);
            assert_eq!(parts[0]["type"], "text");
            assert_eq!(parts[0]["text"], STEER_INPUT);

            fixture
                .push(part_event(
                    "evt_0003",
                    "prt_unrelated",
                    "user-unrelated",
                    "other",
                ))
                .await;
            assert!(!steering.is_finished());

            fixture
                .push(part_event(
                    "evt_0004",
                    &steer_part_id,
                    "user-steer",
                    STEER_INPUT,
                ))
                .await;
            assert_eq!(steering.await.unwrap().unwrap(), AgentSteerResult::Accepted);

            fixture
                .push_assistant("assistant-initial", "user-1", "initial reply", 5, None)
                .await;
            fixture
                .push_assistant(
                    "assistant-steer",
                    "user-steer",
                    "steered reply",
                    7,
                    Some("stop"),
                )
                .await;
            fixture.push(idle()).await;
            fixture.settle_prompts().await;
            published.assert_finished_without_final_response("run-default");
            published.assert_text(&["initial reply", "steered reply"]);
            fixture.runtime.shutdown().await;
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn accepted_steering_keeps_the_next_step_steerable_across_a_delayed_stop() {
    LocalSet::new()
        .run_until(async {
            let instance = InstanceFixture::new(true);
            let (mut fixture, published) = Steering::start_bound(instance).await;
            fixture
                .push_assistant("first", "user-1", "initial", 3, None)
                .await;

            let first = fixture.steer(fixture.target(), resolves());
            let part = fixture.submission().await;
            fixture
                .push(part_event("evt_0005", &part, "user-2", STEER_INPUT))
                .await;
            assert_eq!(first.await.unwrap().unwrap(), AgentSteerResult::Accepted);

            let stop = json!({"sessionID": SESSION, "info": {
                "id": "first", "role": "assistant", "parentID": "user-1", "finish": "stop"
            }});
            fixture
                .push(envelope("message.updated", "evt_0006", stop.clone()))
                .await;
            assert!(fixture.runtime.steering.capture_target(SESSION).is_some());
            fixture
                .push_assistant("second", "user-2", "continued", 7, None)
                .await;
            fixture
                .push(envelope("message.updated", "evt_0009", stop))
                .await;

            let second = fixture.steer(fixture.target(), resolves());
            let part = fixture.submission().await;
            fixture
                .push(part_event("evt_0010", &part, "user-3", STEER_INPUT))
                .await;
            assert_eq!(second.await.unwrap().unwrap(), AgentSteerResult::Accepted);
            fixture
                .push_assistant("third", "user-3", "done", 11, Some("stop"))
                .await;
            assert!(fixture.runtime.steering.capture_target(SESSION).is_none());
            fixture.settle_prompts().await;
            published.assert_finished_without_final_response("run-default");
            fixture.runtime.shutdown().await;
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn final_finish_closes_steering_before_completion_but_tool_steps_do_not() {
    LocalSet::new()
        .run_until(async {
            let instance = InstanceFixture::new(true);
            let (mut fixture, published) = Steering::start_bound(instance).await;
            let target = fixture.target();
            for (index, finish) in ["tool-calls", "unknown", "stop"].into_iter().enumerate() {
                let info = json!({
                    "id": "assistant", "role": "assistant", "parentID": "user-1", "finish": finish
                });
                fixture
                    .push(envelope(
                        "message.updated",
                        &event_id(3 + index as u64),
                        json!({"sessionID": SESSION, "info": info}),
                    ))
                    .await;
                assert_eq!(
                    fixture.runtime.steering.capture_target(SESSION).is_some(),
                    finish != "stop"
                );
            }
            let rejected = fixture
                .steer(target, Rc::new(|| panic!("late preparation")))
                .await
                .unwrap()
                .unwrap();
            assert!(matches!(
                rejected,
                AgentSteerResult::Rejected {
                    reason: AgentSteerRejectionReason::NoActiveTurn,
                    ..
                }
            ));
            assert_eq!(published.terminal_count(), 0);
            fixture
                .push_assistant("assistant", "user-1", "reply", 6, Some("stop"))
                .await;
            fixture.settle_prompts().await;
            wait_for(|| published.terminal_count() == 1).await;
            published.assert_finished_without_final_response("run-default");
            fixture.runtime.shutdown().await;
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn prompt_return_during_preparation_rejects_without_submitting_or_stranding_the_turn() {
    LocalSet::new()
        .run_until(async {
            let instance = InstanceFixture::new(true);
            let (mut fixture, published) = Steering::start_bound(instance).await;
            let session = fixture.runtime.session(SESSION).unwrap();
            let turn = session.borrow().turn.clone();
            let (release, held) = oneshot::channel();
            let held = Cell::new(Some(held));
            let steering = fixture.steer(
                fixture.target(),
                Rc::new(move || {
                    let held = held.take().unwrap();
                    async move {
                        held.await?;
                        Ok(())
                    }
                    .boxed_local()
                }),
            );
            wait_for(|| session.borrow().active_steering_deliveries == 1).await;
            let response = json!({
                "info": {"id": "assistant", "role": "assistant", "parentID": "user-1", "finish": "stop"},
                "parts": []
            });
            fixture.provider.settle(0, Ok(OpenCodeSdkResult::success(response, 200))).await;
            wait_for(|| session.borrow().deferred_terminal.is_some()).await;
            assert!(fixture.runtime.steering.capture_target(SESSION).is_none());
            assert_eq!(published.terminal_count(), 0);
            release.send(()).unwrap();
            assert!(matches!(
                steering.await.unwrap().unwrap(),
                AgentSteerResult::Rejected {
                    reason: AgentSteerRejectionReason::TurnChanged,
                    ..
                }
            ));
            assert_eq!(
                called(
                    &[&*fixture.instance.client],
                    OpenCodeRequest::SessionPromptAsync
                ),
                0
            );
            assert_eq!(session.borrow().active_steering_deliveries, 0);
            assert!(turn.borrow().provider_steering_part_ids.is_empty());
            assert!(!turn.borrow().provider_steering_delivery_unconfirmed);
            wait_for(|| published.terminal_count() == 1).await;
            published.assert_finished_without_final_response("run-default");
            fixture.runtime.shutdown().await;
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn defers_idle_settlement_while_delivery_preparation_is_in_flight() {
    LocalSet::new()
        .run_until(async {
            let instance = InstanceFixture::new(true);
            let runtime = runtime(&[&instance]);
            let published = Published::default();
            let mut fixture = Steering::start(runtime, instance, &published).await;
            fixture.bind_prompt(0, "hello").await;
            let target = fixture.target();
            let (preparing, wait_preparing) = oneshot::channel();
            let (settle_later, preparation) = oneshot::channel::<Result<(), Box<dyn Error>>>();
            let preparing = Cell::new(Some(preparing));
            let preparation = Cell::new(Some(preparation));
            let steering = fixture.steer(
                target,
                Rc::new(move || {
                    preparing.take().unwrap().send(()).unwrap();
                    let preparation = preparation.take().unwrap();
                    async move { preparation.await.unwrap() }.boxed_local()
                }),
            );
            wait_preparing.await.unwrap();

            fixture
                .push_assistant(
                    "assistant-initial",
                    "user-1",
                    "initial reply",
                    3,
                    Some("stop"),
                )
                .await;
            fixture.settle_prompts().await;
            assert_eq!(published.terminal_count(), 0);

            settle_later
                .send(Err(error("Error", "delivery preparation failed")))
                .unwrap();
            assert_eq!(
                steering.await.unwrap().unwrap_err().to_string(),
                "delivery preparation failed"
            );
            wait_for(|| published.terminal_count() == 1).await;
            assert_eq!(submissions(&[&*fixture.instance.client]).len(), 1);
            assert_eq!(
                called(
                    &[&*fixture.instance.client],
                    OpenCodeRequest::SessionPromptAsync
                ),
                0
            );
            published.assert_finished_without_final_response("run-default");
            fixture.settle_prompts().await;
            published.assert_finished_without_final_response("run-default");
            fixture.runtime.shutdown().await;
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn keeps_accepted_steering_specificity_and_quiesces_before_recovery() {
    LocalSet::new()
        .run_until(async {
            let instance = InstanceFixture::new(true);
            let runtime = runtime(&[&instance]);
            let published = Published::default();
            let mut fixture = Steering::start(runtime, instance, &published).await;
            fixture.bind_prompt(0, "hello").await;
            let target = fixture.target();
            let submission = HeldReply::install(&fixture.instance.client.prompt_async_reply);
            let steering = fixture.steer(target, resolves());
            let steer_part_id = fixture.submission().await;
            fixture
                .push(part_event(
                    "evt_0003",
                    &steer_part_id,
                    "user-steer",
                    STEER_INPUT,
                ))
                .await;
            fixture
                .push_aborted_assistant("assistant-aborted", "user-1", 4)
                .await;
            assert!(fixture.runtime.steering.capture_target(SESSION).is_none());
            fixture.settle_prompts().await;
            assert_eq!(published.terminal_count(), 0);

            submission.success(json!({})).await;
            assert_eq!(steering.await.unwrap().unwrap(), AgentSteerResult::Accepted);
            assert_unconsumed_steering_recovery(&mut fixture, &published).await;
            fixture.runtime.shutdown().await;
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn routes_an_acknowledgement_after_prompt_return_until_deferred_settlement() {
    LocalSet::new()
        .run_until(async {
            let instance = InstanceFixture::new(true);
            let submission = HeldReply::install(&instance.client.prompt_async_reply);
            let (mut fixture, published) = Steering::start_bound(instance).await;
            let session = fixture.runtime.session(SESSION).unwrap();
            let steering = fixture.steer(fixture.target(), resolves());
            let part = fixture.submission().await;
            let ack = part_event("evt_0006", &part, "user-steer", STEER_INPUT);
            let event = crate::sse_events::unwrap_global_event(&ack).unwrap();
            let route = fixture
                .runtime
                .routes
                .resolve_named(SESSION, &event)
                .unwrap();

            fixture
                .push_assistant("assistant", "user-1", "reply", 3, Some("stop"))
                .await;
            let task = json!({
                "id": "task", "messageID": "assistant", "type": "tool", "tool": "task",
                "state": {"status": "running", "metadata": {"sessionId": "child"}}
            });
            fixture
                .push(envelope(
                    "message.part.updated",
                    "evt_task",
                    json!({"sessionID": SESSION, "part": task}),
                ))
                .await;
            assert!(fixture.runtime.routes.resolve_task_child("child").is_some());
            fixture.settle_prompts().await;
            wait_for(|| session.borrow().deferred_terminal.is_some()).await;
            assert_eq!(published.terminal_count(), 0);
            assert!(fixture.runtime.routes.is_registered(&route));
            assert!(fixture.runtime.steering.capture_target(SESSION).is_none());

            fixture.push(ack).await;
            assert_background_reply_ignored(&mut fixture, &published).await;
            let permission = json!({
                "sessionID": "child", "requestID": "late", "permission": "bash",
                "tool": {"messageID": "child-assistant", "callID": "late-call"}
            });
            fixture
                .push(envelope("permission.asked", "evt_permission", permission))
                .await;
            assert!(fixture.runtime.decisions.idle());
            let descendant = json!({
                "sessionID": "descendant", "info": {"id": "descendant", "parentID": "child"}
            });
            fixture
                .push(envelope("session.created", "evt_descendant", descendant))
                .await;
            assert!(
                fixture
                    .runtime
                    .routes
                    .resolve_task_child("descendant")
                    .is_none()
            );
            submission.success(json!({})).await;
            assert_eq!(steering.await.unwrap().unwrap(), AgentSteerResult::Accepted);
            assert!(!fixture.runtime.routes.is_registered(&route));
            assert!(
                fixture
                    .runtime
                    .routes
                    .resolve_named(SESSION, &event)
                    .is_none()
            );
            assert!(session.borrow().provider_work_requires_quiescence);
            assert_unconsumed_steering_recovery(&mut fixture, &published).await;
            fixture.runtime.shutdown().await;
        })
        .await;
}

async fn assert_background_reply_ignored(fixture: &mut Steering, published: &Published) {
    fixture
        .push_assistant("background", "user-steer", "unowned", 20, None)
        .await;
    let status = json!({"type":"retry","message":"background retry","attempt":1});
    fixture
        .push(envelope(
            "session.status",
            "evt_0022",
            json!({"sessionID":SESSION,"status":status}),
        ))
        .await;
    let session = fixture.runtime.session(SESSION).unwrap();
    let turn = session.borrow().turn.clone();
    let data = turn.borrow();
    assert!(data.pending_steering_message_ids.contains("user-steer"));
    assert!(!data.assistant_message_ids.contains("background"));
    assert!(data.last_retry_notice_key.is_none());
    for message in ["user-steer", "background"] {
        let probe = part_event("evt_0023", "probe", message, "");
        let event = crate::sse_events::unwrap_global_event(&probe).unwrap();
        assert!(
            fixture
                .runtime
                .routes
                .resolve_named(SESSION, &event)
                .is_none()
        );
    }
    published.assert_text(&["reply"]);
    assert_eq!(published.terminal_count(), 0);
}

async fn assert_unconsumed_steering_recovery(fixture: &mut Steering, published: &Published) {
    wait_for(|| published.terminal_count() == 1).await;
    published.assert_terminal("run-default", Some(STOPPED_BEFORE_STEERING));
    published.assert_contains_error(STOPPED_BEFORE_STEERING);

    let recovery_published = Published::default();
    let recovery = fixture
        .recover(
            &recovery_published,
            &[
                OpenCodeRequest::SessionAbort,
                OpenCodeRequest::SessionRevert,
            ],
        )
        .await;
    assert_eq!(submissions(&[&*fixture.instance.client]).len(), 3);
    let client: &Client = &fixture.instance.client;
    assert_eq!(called(&[client], OpenCodeRequest::SessionAbort), 1);
    let revert = assert_reverted(&[client]);
    assert!(nth_call(&[client], OpenCodeRequest::SessionAbort, 0) < revert);

    let parent = fixture.bind_prompt(2, "recover").await;
    fixture.finish_recovery(&parent, 7, recovery).await;
    recovery_published.assert_finished_without_final_response("run-recovery");
}

#[tokio::test(start_paused = true)]
async fn quiesces_an_unconfirmed_steering_delivery_before_the_next_turn() {
    LocalSet::new()
        .run_until(async {
            let instance = InstanceFixture::new(true);
            instance.client.answer(
                OpenCodeRequest::SessionPromptAsync,
                Answer::Reject("steering transport failed".to_owned()),
            );
            let runtime = runtime(&[&instance]);
            let published = Published::default();
            let mut fixture = Steering::start(runtime, instance, &published).await;
            fixture.bind_prompt(0, "hello").await;
            let target = fixture.target();

            let steering = fixture.steer(target, resolves());
            let _steer_part_id = fixture.submission().await;
            assert_unconfirmed(steering.await.unwrap());
            fixture
                .push_assistant(
                    "assistant-initial",
                    "user-1",
                    "initial reply",
                    3,
                    Some("stop"),
                )
                .await;
            fixture.settle_prompts().await;
            published.assert_finished_without_final_response("run-default");

            let recovery_published = Published::default();
            let recovery = fixture
                .recover(&recovery_published, &[OpenCodeRequest::SessionAbort])
                .await;
            let client: &Client = &fixture.instance.client;
            assert_eq!(called(&[client], OpenCodeRequest::SessionAbort), 1);
            assert!(
                nth_call(&[client], OpenCodeRequest::SessionAbort, 0) < submissions(&[client])[2].0
            );

            let recovery_message_id = fixture.bind_prompt(2, "recover").await;
            fixture
                .push_assistant(
                    "assistant-recovery",
                    &recovery_message_id,
                    "recovered",
                    7,
                    Some("stop"),
                )
                .await;
            fixture.settle_prompts().await;
            recovery.await.unwrap().unwrap();
            fixture.runtime.shutdown().await;
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn retires_the_provider_process_after_an_unconfirmed_steer_on_a_finished_turn() {
    LocalSet::new()
        .run_until(async {
            let first = InstanceFixture::new(true);
            first.client.answer(
                OpenCodeRequest::SessionPromptAsync,
                Answer::Reject("steering transport failed".to_owned()),
            );
            let first_client = first.client.clone();
            let closed = first.closed.clone();
            let replacement = InstanceFixture::new(true);
            let replacement_events = stream_for(&replacement);
            let idle = IdleRuntime::start_instances(&[&first, &replacement], Some(100), 10);
            let published = Published::default();
            let mut fixture = Steering::start(idle.runtime.clone(), first, &published).await;
            fixture.bind_prompt(0, "hello").await;
            let target = fixture.target();

            let steering = fixture.steer(target, resolves());
            let _steer_part_id = fixture.submission().await;
            assert_unconfirmed(steering.await.unwrap());
            fixture
                .push_assistant(
                    "assistant-initial",
                    "user-1",
                    "initial reply",
                    3,
                    Some("stop"),
                )
                .await;
            fixture.settle_prompts().await;
            published.assert_finished_without_final_response("run-default");

            idle.check_at(100).await;
            assert_eq!(closed.get(), 1);

            let recovery_published = Published::default();
            fixture.respawn(replacement, replacement_events);
            let recovery = fixture.recover(&recovery_published, &[]).await;
            assert_eq!(called(&[&*first_client], OpenCodeRequest::SessionAbort), 0);
            let recovery_message_id = fixture.bind_prompt(2, "recover").await;
            fixture
                .push_assistant(
                    "assistant-recovery",
                    &recovery_message_id,
                    "recovered",
                    7,
                    Some("stop"),
                )
                .await;
            fixture.settle_prompts().await;
            recovery.await.unwrap().unwrap();
            idle.runtime.shutdown().await;
        })
        .await;
}

#[derive(Clone, Copy)]
enum Admission {
    Resume,
    Compact,
}

#[derive(Clone, Copy)]
enum ReplacementTiming {
    Before,
    After,
}

#[tokio::test(start_paused = true)]
async fn fences_cleanup_when_the_replacement_starts_quiescence_settles() {
    for (admission, timing) in [
        (Admission::Resume, ReplacementTiming::Before),
        (Admission::Compact, ReplacementTiming::Before),
        (Admission::Resume, ReplacementTiming::After),
        (Admission::Compact, ReplacementTiming::After),
    ] {
        LocalSet::new()
            .run_until(fences_cleanup(admission, timing))
            .await;
    }
}

async fn fences_cleanup(admission: Admission, timing: ReplacementTiming) {
    let first = InstanceFixture::new(true);
    *first.termination.borrow_mut() = OpenCodeServerTermination::Exit {
        code: None,
        signal: Some("SIGKILL".to_owned()),
    };
    let mut abort = Some(HeldReply::install(&first.client.abort_reply));
    let replacement = InstanceFixture::new(true);
    let replacement_prompt = HeldReply::install(&replacement.client.prompt_reply);
    let runtime = runtime(&[&first, &replacement]);
    let published = Published::default();
    let mut fixture = Steering::start(runtime, first, &published).await;
    fixture.bind_prompt(0, "hello").await;
    let target = fixture.target();
    let steering = fixture.steer(target, resolves());
    let steer_part_id = fixture.submission().await;
    fixture
        .push(part_event(
            "evt_0003",
            &steer_part_id,
            "user-steer",
            STEER_INPUT,
        ))
        .await;
    assert_eq!(steering.await.unwrap().unwrap(), AgentSteerResult::Accepted);
    fixture
        .push_aborted_assistant("assistant-aborted", "user-1", 4)
        .await;
    fixture.settle_prompts().await;
    wait_for(|| published.terminal_count() == 1).await;
    published.assert_terminal("run-default", Some(STOPPED_BEFORE_STEERING));

    let stale_published = Published::default();
    let stale = {
        let runtime = fixture.runtime.clone();
        let stale = start_request(&stale_published, "run-stale", "recover");
        match admission {
            Admission::Resume => spawn_local(async move {
                runtime
                    .run_turn(OpenCodeResumeRequest {
                        agent_session_id: SESSION.to_owned(),
                        start: stale,
                    })
                    .await
            }),
            Admission::Compact => {
                spawn_local(async move { runtime.compact(SESSION, stale.execution).await })
            }
        }
    };
    next_request(&mut fixture.instance, OpenCodeRequest::SessionAbort).await;
    let first = std::mem::replace(&mut fixture.instance, replacement);
    let first_client = first.client.clone();
    let closed = first.closed.clone();
    drop(first.exit(&fixture.runtime).await);
    assert_eq!(closed.get(), 1);
    let mut stale = Some(stale);
    if let ReplacementTiming::After = timing {
        abort.take().unwrap().success(json!(true)).await;
        assert_retired(stale.take().unwrap()).await;
        assert_eq!(called(&[&*first_client], OpenCodeRequest::SessionRevert), 0);
    }

    let successor_published = Published::default();
    let successor = spawn_local({
        let runtime = fixture.runtime.clone();
        let resume = OpenCodeResumeRequest {
            agent_session_id: SESSION.to_owned(),
            start: start_request(&successor_published, "run-successor", "recover"),
        };
        async move { runtime.run_turn(resume).await }
    });
    next_request(&mut fixture.instance, OpenCodeRequest::SessionRevert).await;
    next_request(&mut fixture.instance, OpenCodeRequest::SessionPrompt).await;
    assert!(
        assert_reverted(&[&*fixture.instance.client])
            < nth_call(
                &[&*fixture.instance.client],
                OpenCodeRequest::SessionPrompt,
                0
            )
    );
    if let ReplacementTiming::Before = timing {
        abort.take().unwrap().success(json!(true)).await;
        assert_retired(stale.take().unwrap()).await;
    }
    assert_eq!(called(&[&*first_client], OpenCodeRequest::SessionRevert), 0);
    assert_eq!(
        called(&[&*first_client], OpenCodeRequest::SessionSummarize),
        0
    );
    assert_eq!(submissions(&[&*first_client]).len(), 2);
    assert_eq!(stale_published.terminal_count(), 0);
    assert!(fixture.runtime.is_running(SESSION));
    replacement_prompt
        .success(json!({"info": {
            "id": "assistant-successor", "role": "assistant", "parentID": "user-successor",
            "sessionID": SESSION, "finish": "stop", "time": {"completed": 1000},
        }, "parts": []}))
        .await;
    successor.await.unwrap().unwrap();
    successor_published.assert_finished_without_final_response("run-successor");
    fixture.runtime.shutdown().await;
}

async fn assert_retired(stale: JoinHandle<ExecutorResult<()>>) {
    assert_eq!(
        stale.await.unwrap().unwrap_err().to_string(),
        RETIRED_IN_FLIGHT
    );
}

#[tokio::test(start_paused = true)]
async fn preserves_an_accepted_steering_revert_across_provider_process_retirement() {
    LocalSet::new()
        .run_until(async {
            let first = InstanceFixture::new(true);
            let first_client = first.client.clone();
            let closed = first.closed.clone();
            let replacement = InstanceFixture::new(true);
            let replacement_events = stream_for(&replacement);
            let idle = IdleRuntime::start_instances(&[&first, &replacement], Some(100), 10);
            let published = Published::default();
            let mut fixture = Steering::start(idle.runtime.clone(), first, &published).await;
            fixture.bind_prompt(0, "hello").await;
            let target = fixture.target();
            let steering = fixture.steer(target, resolves());
            let steer_part_id = fixture.submission().await;
            fixture
                .push(part_event(
                    "evt_0003",
                    &steer_part_id,
                    "user-steer",
                    STEER_INPUT,
                ))
                .await;
            assert_eq!(steering.await.unwrap().unwrap(), AgentSteerResult::Accepted);
            fixture
                .push_aborted_assistant("assistant-aborted", "user-1", 4)
                .await;
            fixture.settle_prompts().await;
            published.assert_terminal("run-default", Some(STOPPED_BEFORE_STEERING));

            idle.check_at(100).await;
            assert_eq!(closed.get(), 1);

            let recovery_published = Published::default();
            fixture.respawn(replacement, replacement_events);
            let recovery = fixture
                .recover(&recovery_published, &[OpenCodeRequest::SessionRevert])
                .await;
            assert_eq!(called(&[&*first_client], OpenCodeRequest::SessionAbort), 0);
            let clients = [&*first_client, &*fixture.instance.client];
            assert!(assert_reverted(&clients) < submissions(&clients)[2].0);

            let recovery_message_id = fixture.bind_prompt(2, "recover").await;
            fixture
                .push_assistant(
                    "assistant-recovery",
                    &recovery_message_id,
                    "recovered",
                    7,
                    Some("stop"),
                )
                .await;
            fixture.settle_prompts().await;
            recovery.await.unwrap().unwrap();
            idle.runtime.shutdown().await;
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn reports_a_provider_rejection_after_delivery_preparation_without_accepting_it() {
    LocalSet::new()
        .run_until(async {
            let instance = InstanceFixture::new(true);
            instance.client.answer(
                OpenCodeRequest::SessionPromptAsync,
                Answer::Failure(OpenCodeSdkResult::thrown(
                    json!({"message": "active session is not running"}),
                )),
            );
            let runtime = runtime(&[&instance]);
            let published = Published::default();
            let mut fixture = Steering::start(runtime, instance, &published).await;
            fixture.bind_prompt(0, "hello").await;
            let target = fixture.target();
            let preparations = Rc::new(Cell::new(0));
            let preparation = {
                let preparations = preparations.clone();
                Rc::new(move || {
                    preparations.set(preparations.get() + 1);
                    async { Ok(()) }.boxed_local()
                })
            };

            assert_eq!(
                fixture
                    .runtime
                    .steering
                    .steer(steer_request(target, preparation))
                    .await
                    .unwrap(),
                AgentSteerResult::Rejected {
                    reason: AgentSteerRejectionReason::NoActiveTurn,
                    message: "No active OpenCode turn".to_owned(),
                }
            );
            assert_eq!(preparations.get(), 1);
            fixture.runtime.shutdown().await;
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn rejects_a_target_captured_for_a_previous_turn() {
    LocalSet::new()
        .run_until(async {
            let instance = InstanceFixture::new(true);
            let runtime = runtime(&[&instance]);
            let published = Published::default();
            let mut fixture = Steering::start(runtime, instance, &published).await;
            fixture.bind_prompt(0, "hello").await;
            let stale_target = fixture.target();
            fixture
                .push_assistant(
                    "assistant-initial",
                    "user-1",
                    "initial reply",
                    3,
                    Some("stop"),
                )
                .await;
            fixture.settle_prompts().await;
            wait_for(|| !fixture.runtime.is_running(SESSION)).await;

            let successor_published = Published::default();
            let prompt = HeldReply::install(&fixture.instance.client.prompt_reply);
            let successor = spawn_local({
                let runtime = fixture.runtime.clone();
                async move {
                    runtime
                        .run_turn(OpenCodeResumeRequest {
                            agent_session_id: SESSION.to_owned(),
                            start: start_request(
                                &successor_published,
                                "run-successor",
                                "successor",
                            ),
                        })
                        .await
                }
            });
            fixture.register(prompt).await;
            fixture.bind_prompt(1, "successor").await;

            assert_eq!(
                fixture
                    .runtime
                    .steering
                    .steer(steer_request(
                        stale_target,
                        Rc::new(|| panic!("a stale target cannot prepare delivery")),
                    ))
                    .await
                    .unwrap(),
                AgentSteerResult::Rejected {
                    reason: AgentSteerRejectionReason::TurnChanged,
                    message: "The active OpenCode turn changed".to_owned(),
                }
            );
            let stop = fixture.runtime.abort(SESSION);
            next_request(&mut fixture.instance, OpenCodeRequest::SessionAbort).await;
            assert!(stop.await);
            fixture.reject_prompt(1).await;
            assert_eq!(
                successor.await.unwrap().unwrap_err().to_string(),
                "OpenCode session aborted"
            );
            fixture.runtime.shutdown().await;
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn reverts_accepted_but_unconsumed_steering_before_a_post_stop_turn() {
    LocalSet::new()
        .run_until(async {
            let instance = InstanceFixture::new(true);
            let runtime = runtime(&[&instance]);
            let published = Published::default();
            let mut fixture = Steering::start(runtime, instance, &published).await;
            fixture.bind_prompt(0, "hello").await;
            let target = fixture.target();
            let steering = fixture.steer(target, resolves());
            let steer_part_id = fixture.submission().await;
            fixture
                .push(part_event(
                    "evt_0003",
                    &steer_part_id,
                    "user-steer",
                    STEER_INPUT,
                ))
                .await;
            assert_eq!(steering.await.unwrap().unwrap(), AgentSteerResult::Accepted);
            let stop = fixture.runtime.abort(SESSION);
            next_request(&mut fixture.instance, OpenCodeRequest::SessionAbort).await;
            assert!(stop.await);
            published.assert_terminal("run-default", None);
            fixture.reject_prompt(0).await;

            let recovery_published = Published::default();
            let recovery = fixture
                .recover(&recovery_published, &[OpenCodeRequest::SessionRevert])
                .await;
            let client: &Client = &fixture.instance.client;
            assert!(assert_reverted(&[client]) < submissions(&[client])[2].0);

            let recovery_message_id = fixture
                .bind_prompt_as(2, "user-recovery", 4, "recover")
                .await;
            assert_eq!(recovery_message_id, "user-recovery");
            fixture
                .push_assistant(
                    "assistant-recovery",
                    "user-recovery",
                    "recovered",
                    6,
                    Some("stop"),
                )
                .await;
            fixture.settle_prompts().await;
            recovery.await.unwrap().unwrap();
            fixture.runtime.shutdown().await;
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn successful_abort_reverts_steering_acknowledged_during_the_abort_once() {
    check_late_steering_cleanup(None).await;
}

#[tokio::test(start_paused = true)]
async fn abort_reverts_late_steering_after_an_unknown_transport_outcome_once() {
    check_late_steering_cleanup(Some(error("Error", "steering transport failed"))).await;
}

async fn check_late_steering_cleanup(transport_failure: Option<Box<dyn Error>>) {
    LocalSet::new()
        .run_until(async {
            let instance = InstanceFixture::new(true);
            let abort = HeldReply::install(&instance.client.abort_reply);
            let submission = HeldReply::install(&instance.client.prompt_async_reply);
            let (mut fixture, published) = Steering::start_bound(instance).await;
            let session = fixture.runtime.session(SESSION).unwrap();
            let original = session.borrow().turn.clone();
            let steering = fixture.steer(fixture.target(), resolves());
            let part = fixture.submission().await;
            fixture
                .push_assistant("assistant", "user-1", "reply", 3, Some("stop"))
                .await;
            fixture.settle_prompts().await;
            wait_for(|| session.borrow().deferred_terminal.is_some()).await;

            let stop = fixture.runtime.abort(SESSION);
            next_request(&mut fixture.instance, OpenCodeRequest::SessionAbort).await;
            assert!(
                session
                    .borrow()
                    .pending_steering_revert_message_id
                    .is_none()
            );
            let ack = part_event("evt_0006", &part, "user-steer", STEER_INPUT);
            if let Some(failure) = transport_failure {
                submission.send(Err(failure)).await;
                assert_unconfirmed(steering.await.unwrap());
                fixture.push(ack).await;
                assert!(original.borrow().provider_steering_delivery_unconfirmed);
            } else {
                submission.success(json!({})).await;
                fixture.push(ack).await;
                assert_eq!(steering.await.unwrap().unwrap(), AgentSteerResult::Accepted);
            }
            fixture
                .push(part_event("evt_duplicate", &part, "duplicate", STEER_INPUT))
                .await;
            assert_eq!(original.borrow().pending_steering_message_ids.len(), 1);
            assert_background_reply_ignored(&mut fixture, &published).await;
            abort.success(json!(true)).await;
            assert!(stop.await);
            published.assert_finished_without_final_response("run-default");
            assert_eq!(
                session
                    .borrow()
                    .pending_steering_revert_message_id
                    .as_deref(),
                Some("user-steer")
            );

            let recovered = Published::default();
            let recovery = fixture
                .recover(&recovered, &[OpenCodeRequest::SessionRevert])
                .await;
            let client: &Client = &fixture.instance.client;
            assert!(assert_reverted(&[client]) < submissions(&[client])[2].0);
            assert_ne!(session.borrow().turn, original);
            assert!(
                session
                    .borrow()
                    .pending_steering_revert_message_id
                    .is_none()
            );
            let parent = fixture
                .bind_prompt_as(2, "user-recovery", 7, "recover")
                .await;
            fixture.finish_recovery(&parent, 9, recovery).await;
            recovered.assert_finished_without_final_response("run-recovery");
            recovered.assert_text(&["recovered"]);
            let client: &Client = &fixture.instance.client;
            assert_eq!(called(&[client], OpenCodeRequest::SessionAbort), 1);
            assert_eq!(called(&[client], OpenCodeRequest::SessionRevert), 1);
            assert_eq!(called(&[client], OpenCodeRequest::SessionPromptAsync), 1);
            fixture.runtime.shutdown().await;
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn stream_failure_retires_a_deferred_prompt_and_late_abort_preserves_quiescence() {
    LocalSet::new()
        .run_until(async {
            let instance = InstanceFixture::new(true);
            let abort = HeldReply::install(&instance.client.abort_reply);
            let (mut fixture, published) = Steering::start_bound(instance).await;
            let session = fixture.runtime.session(SESSION).unwrap();
            let stop = fixture.runtime.abort(SESSION);
            next_request(&mut fixture.instance, OpenCodeRequest::SessionAbort).await;
            fixture
                .push_assistant("assistant", "user-1", "reply", 3, Some("stop"))
                .await;
            fixture.settle_prompts().await;
            wait_for(|| session.borrow().deferred_terminal.is_some()).await;
            assert!(!fixture.runtime.routes.idle());

            let failure = "OpenCode event stream ended";
            fixture
                .runtime
                .fail_running_turns_for_stream_error(shared_error("Error", failure));
            assert!(fixture.runtime.routes.idle());
            assert!(session.borrow().deferred_terminal.is_none());
            assert!(session.borrow().provider_work_requires_quiescence);
            abort.success(json!(true)).await;
            assert!(!stop.await);
            published.assert_terminal("run-default", Some(failure));
            assert!(session.borrow().provider_work_requires_quiescence);

            let recovered = Published::default();
            let recovery = fixture
                .recover(&recovered, &[OpenCodeRequest::SessionAbort])
                .await;
            let parent = fixture.bind_prompt(1, "recover").await;
            fixture.finish_recovery(&parent, 8, recovery).await;
            published.assert_terminal("run-default", Some(failure));
            recovered.assert_finished_without_final_response("run-recovery");
            assert!(fixture.runtime.routes.idle());
            assert!(!session.borrow().provider_work_requires_quiescence);
            fixture.runtime.shutdown().await;
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn quiesces_a_stopped_turn_before_its_delayed_abort_handle_reaches_the_runtime() {
    LocalSet::new()
        .run_until(async {
            let instance = InstanceFixture::new(true);
            let abort = HeldReply::install(&instance.client.abort_reply);
            let runtime = runtime(&[&instance]);
            let published = Published::default();
            let mut fixture = Steering::start(runtime, instance, &published).await;
            fixture.bind_prompt(0, "hello").await;
            let target = fixture.target();
            let steering = fixture.steer(target, resolves());
            let steer_part_id = fixture.submission().await;
            fixture
                .push(part_event(
                    "evt_0003",
                    &steer_part_id,
                    "user-steer",
                    STEER_INPUT,
                ))
                .await;
            assert_eq!(steering.await.unwrap().unwrap(), AgentSteerResult::Accepted);

            let recovery_published = Published::default();
            let prompt = HeldReply::install(&fixture.instance.client.prompt_reply);
            let recovery = spawn_local({
                let runtime = fixture.runtime.clone();
                async move {
                    runtime
                        .run_turn(OpenCodeResumeRequest {
                            agent_session_id: SESSION.to_owned(),
                            start: start_request(&recovery_published, "run-recovery", "recover"),
                        })
                        .await
                }
            });
            next_request(&mut fixture.instance, OpenCodeRequest::SessionAbort).await;
            let client: &Client = &fixture.instance.client;
            assert_eq!(submissions(&[client]).len(), 2);
            assert_eq!(called(&[client], OpenCodeRequest::SessionRevert), 0);

            abort.success(json!(true)).await;
            published.assert_terminal("run-default", None);
            fixture.reject_prompt(0).await;
            next_request(&mut fixture.instance, OpenCodeRequest::SessionRevert).await;
            fixture.register(prompt).await;
            let client: &Client = &fixture.instance.client;
            assert_eq!(called(&[client], OpenCodeRequest::SessionAbort), 1);
            assert!(assert_reverted(&[client]) < submissions(&[client])[2].0);

            let recovery_message_id = fixture.bind_prompt(2, "recover").await;
            fixture
                .push_assistant(
                    "assistant-recovery",
                    &recovery_message_id,
                    "recovered",
                    8,
                    Some("stop"),
                )
                .await;
            fixture.settle_prompts().await;
            recovery.await.unwrap().unwrap();
            fixture.runtime.shutdown().await;
        })
        .await;
}
