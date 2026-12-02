use garcon_base::panic_containment::test_fault;
use tokio::{task::JoinHandle, time::timeout};

use super::{
    abort::{
        HeldReply, assistant_event, completion, connect, envelope, flush_events, next_prompt,
        next_request, prompt_part, response, stream_for, wait_for,
    },
    *,
};

const SESSION: &str = "new-session";
const SECOND_SESSION: &str = "second-session";
const LIMIT: std::time::Duration = std::time::Duration::from_secs(2);

#[derive(Default)]
struct Log(RefCell<Vec<(String, Value)>>);

impl Log {
    fn entries(&self, message: &str) -> Vec<Value> {
        self.0
            .borrow()
            .iter()
            .filter(|(logged, _)| logged == message)
            .map(|(_, fields)| fields.clone())
            .collect()
    }

    fn record(&self, message: &str, fields: Option<&IndexMap<String, Opaque>>) {
        self.0
            .borrow_mut()
            .push((message.to_owned(), serde_json::to_value(fields).unwrap()));
    }
}

impl AgentLogger for Log {
    fn debug(&self, _: &str, _: Option<&IndexMap<String, Opaque>>) {}
    fn info(&self, _: &str, _: Option<&IndexMap<String, Opaque>>) {}
    fn warn(&self, message: &str, fields: Option<&IndexMap<String, Opaque>>) {
        self.record(message, fields);
    }
    fn error(&self, message: &str, fields: Option<&IndexMap<String, Opaque>>) {
        self.record(message, fields);
    }
}

type Events = Rc<RefCell<Vec<AgentRuntimeEvent>>>;

fn field(fields: &Value, key: &str) -> Value {
    fields[key].clone()
}

fn resume(
    runtime: &Rc<OpenCodeRuntime>,
    session: &str,
    run: &str,
    events: &Events,
    steerable_panics: bool,
) -> JoinHandle<ExecutorResult<()>> {
    let recorded = events.clone();
    let mut start = request(move |event| {
        if steerable_panics && matches!(event, AgentRuntimeEvent::Steerable) {
            panic!("synthetic Steerable listener panic");
        }
        recorded.borrow_mut().push(event);
    });
    start.execution.operation.run_id = run.to_owned();
    let runtime = runtime.clone();
    let resume = OpenCodeResumeRequest {
        agent_session_id: session.to_owned(),
        start,
    };
    spawn_local(async move { runtime.run_turn(resume).await })
}

fn terminals(events: &Events) -> Vec<Option<String>> {
    events
        .borrow()
        .iter()
        .filter_map(|event| match event {
            AgentRuntimeEvent::RunEnded { outcome, .. } => Some(match outcome {
                ProviderRunOutcome::Failed { error } => error
                    .as_ref()
                    .and_then(|error| error.message.clone())
                    .or_else(|| Some(String::new())),
                _ => None,
            }),
            _ => None,
        })
        .collect()
}

fn steerable(events: &Events) -> bool {
    events
        .borrow()
        .iter()
        .any(|event| matches!(event, AgentRuntimeEvent::Steerable))
}

#[tokio::test(start_paused = true)]
async fn a_steerable_listener_panic_keeps_the_shared_reader_serving_every_chat() {
    LocalSet::new()
        .run_until(async {
            let mut instance = InstanceFixture::new(true);
            let log = Rc::new(Log::default());
            let runtime = runtime_with_options(
                &[&instance],
                OpenCodeRuntimeOptions {
                    logger: Some(log.clone()),
                    ..Default::default()
                },
            );
            let provider = stream_for(&instance);
            connect(&provider);

            let first = Events::default();
            let prompt = HeldReply::install(&instance.client.prompt_reply);
            let outcome = resume(&runtime, SESSION, "run-a", &first, true);
            let parameters = next_prompt(&mut instance).await;
            provider.send(prompt_part(&parameters, "user-a")).unwrap();
            flush_events(&runtime, &provider).await;
            let rejected = log.entries("OpenCode publisher rejected an event");
            let [fields] = rejected.as_slice() else {
                panic!(
                    "expected one contained publisher panic, got {}",
                    rejected.len()
                );
            };
            assert_eq!(field(fields, "eventType"), "steerable");
            assert_eq!(field(fields, "error"), "synthetic Steerable listener panic");
            assert!(field(fields, "backtrace").is_string());
            assert!(!steerable(&first));
            assert!(runtime.is_running(SESSION));

            let info = completion("assistant-a", "user-a", None);
            provider.send(assistant_event(&info)).unwrap();
            flush_events(&runtime, &provider).await;
            prompt.success(response(&info)).await;
            timeout(LIMIT, outcome).await.unwrap().unwrap().unwrap();
            assert_eq!(terminals(&first), [None::<String>]);

            let second = Events::default();
            let prompt = HeldReply::install(&instance.client.prompt_reply);
            let outcome = resume(&runtime, SECOND_SESSION, "run-b", &second, false);
            let parameters = next_prompt(&mut instance).await;
            let mut part = parameters["parts"][0].clone();
            part["messageID"] = json!("user-b");
            provider
                .send(envelope(
                    "message.part.updated",
                    "user-b",
                    json!({"sessionID":SECOND_SESSION,"part":part}),
                ))
                .unwrap();
            flush_events(&runtime, &provider).await;
            assert!(steerable(&second), "the shared reader stopped delivering");
            let info = completion("assistant-b", "user-b", None);
            prompt.success(response(&info)).await;
            timeout(LIMIT, outcome).await.unwrap().unwrap().unwrap();
            assert_eq!(terminals(&second), [None::<String>]);

            assert_eq!(instance.client.subscriptions.borrow().len(), 1);
            assert_eq!(instance.closed.get(), 0);
            runtime.shutdown().await;
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn a_reader_panic_retires_the_instance_fails_its_turn_once_and_respawns_on_demand() {
    LocalSet::new()
        .run_until(async {
            let mut first = InstanceFixture::new(true);
            let mut replacement = InstanceFixture::new(true);
            let log = Rc::new(Log::default());
            let runtime = runtime_with_options(
                &[&first, &replacement],
                OpenCodeRuntimeOptions {
                    logger: Some(log.clone()),
                    ..Default::default()
                },
            );
            let provider = stream_for(&first);
            connect(&provider);
            let events = Events::default();
            let outcome = resume(&runtime, SESSION, "run-a", &events, false);
            next_prompt(&mut first).await;

            let fault = test_fault::arm_once("opencode.global_events.reader");
            provider
                .send(envelope("test.poisoned", "poisoned", json!({})))
                .unwrap();
            let failure = timeout(LIMIT, outcome)
                .await
                .unwrap()
                .unwrap()
                .unwrap_err()
                .to_string();
            drop(fault);
            assert!(
                failure.starts_with("opencode.global_events.reader panicked"),
                "{failure}"
            );
            assert_eq!(terminals(&events), [Some(failure)]);
            assert_eq!(first.closed.get(), 1);
            assert!(!runtime.is_running(SESSION));
            assert!(!runtime.is_temporarily_unavailable());
            let reports =
                log.entries("OpenCode event stream reader panicked; retiring the instance");
            let [fields] = reports.as_slice() else {
                panic!("expected one reader panic report, got {}", reports.len());
            };
            assert!(field(fields, "backtrace").is_string());

            let replacement_provider = stream_for(&replacement);
            connect(&replacement_provider);
            let next = Events::default();
            let prompt = HeldReply::install(&replacement.client.prompt_reply);
            let outcome = resume(&runtime, SESSION, "run-b", &next, false);
            next_prompt(&mut replacement).await;
            prompt
                .success(response(&completion("assistant-b", "user-b", None)))
                .await;
            timeout(LIMIT, outcome).await.unwrap().unwrap().unwrap();
            assert_eq!(terminals(&next), [None::<String>]);
            assert_eq!(terminals(&events).len(), 1);
            assert_eq!(replacement.client.subscriptions.borrow().len(), 1);
            runtime.shutdown().await;
        })
        .await;
}

#[derive(Default)]
struct PanicsOnRetirementLog(RefCell<Vec<String>>);

impl AgentLogger for PanicsOnRetirementLog {
    fn debug(&self, _: &str, _: Option<&IndexMap<String, Opaque>>) {}
    fn info(&self, _: &str, _: Option<&IndexMap<String, Opaque>>) {}
    fn warn(&self, message: &str, _: Option<&IndexMap<String, Opaque>>) {
        assert_ne!(
            message, "OpenCode server process terminated; retiring the instance",
            "synthetic logger panic"
        );
    }
    fn error(&self, message: &str, _: Option<&IndexMap<String, Opaque>>) {
        self.0.borrow_mut().push(message.to_owned());
    }
}

#[tokio::test(start_paused = true)]
async fn a_logger_panic_on_termination_is_contained_after_the_instance_retires() {
    LocalSet::new()
        .run_until(async {
            let mut first = InstanceFixture::new(true);
            let mut replacement = InstanceFixture::new(true);
            let log = Rc::new(PanicsOnRetirementLog::default());
            let runtime = runtime_with_options(
                &[&first, &replacement],
                OpenCodeRuntimeOptions {
                    logger: Some(log.clone()),
                    ..Default::default()
                },
            );
            let provider = stream_for(&first);
            connect(&provider);
            let events = Events::default();
            let outcome = resume(&runtime, SESSION, "run-a", &events, false);
            next_prompt(&mut first).await;

            let closed = first.closed.clone();
            first.exit(&runtime).await;
            let failure = timeout(LIMIT, outcome)
                .await
                .unwrap()
                .unwrap()
                .unwrap_err()
                .to_string();
            assert_eq!(
                failure,
                "OpenCode server process terminated unexpectedly (code 17)"
            );
            assert_eq!(terminals(&events), [Some(failure)]);
            assert_eq!(closed.get(), 1);
            assert!(runtime.get_client_if_initialized().is_none());
            assert!(
                log.0
                    .borrow()
                    .iter()
                    .any(|message| message == "OpenCode logger panicked"),
                "the logger's panic is contained and reported"
            );

            let replacement_provider = stream_for(&replacement);
            connect(&replacement_provider);
            let next = Events::default();
            let prompt = HeldReply::install(&replacement.client.prompt_reply);
            let outcome = resume(&runtime, SESSION, "run-b", &next, false);
            next_prompt(&mut replacement).await;
            prompt
                .success(response(&completion("assistant-b", "user-b", None)))
                .await;
            timeout(LIMIT, outcome).await.unwrap().unwrap().unwrap();
            assert_eq!(terminals(&next), [None::<String>]);
            assert_eq!(terminals(&events).len(), 1);
            runtime.shutdown().await;
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn a_reader_that_panics_before_its_client_does_not_retire_an_instance_started_meanwhile() {
    LocalSet::new()
        .run_until(async {
            let instance = InstanceFixture::new(true);
            let (release, held) = oneshot::channel::<()>();
            let held = RefCell::new(Some(held));
            let created = Rc::new(Cell::new(false));
            let started = instance.instance.clone();
            let runtime = OpenCodeRuntime::new(OpenCodeRuntimeOptions {
                clock: Some(Rc::new(ManualClock::new(1000))),
                request_timeout_ms: Some(1000.0),
                startup_timeout_ms: Some(10_000.0),
                sse_heartbeat_timeout_ms: Some(1000.0),
                sse_retry_delay_ms: Some(100.0),
                create_instance: Some(Rc::new({
                    let created = created.clone();
                    move |_| {
                        created.set(true);
                        let held = held.borrow_mut().take().expect("one startup");
                        let started = started.clone();
                        async move {
                            let _ = held.await;
                            Ok(started)
                        }
                        .boxed_local()
                    }
                })),
                ..Default::default()
            });
            let client = spawn_local({
                let runtime = runtime.clone();
                async move { runtime.get_client().await }
            });
            wait_for(|| created.get()).await;

            let fault = test_fault::arm_once("opencode.global_events.connect");
            let failure = timeout(LIMIT, runtime.listener.start(None))
                .await
                .unwrap()
                .unwrap_err()
                .to_string();
            drop(fault);
            assert!(
                failure.starts_with("opencode.global_events.reader panicked"),
                "{failure}"
            );

            release.send(()).unwrap();
            let client = timeout(LIMIT, client).await.unwrap().unwrap().unwrap();
            assert!(Rc::ptr_eq(&client, &instance.instance.client));
            runtime
                .endpoint
                .run_transition(|| async { Ok(()) })
                .await
                .unwrap();
            assert_eq!(instance.closed.get(), 0);
            assert!(runtime.get_client_if_initialized().is_some());
            runtime.shutdown().await;
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn a_panicking_startup_task_frees_the_slot_for_the_next_demand() {
    LocalSet::new()
        .run_until(async {
            let instance = InstanceFixture::new(true);
            let runtime = runtime(&[&instance]);
            let fault = test_fault::arm_once("opencode.startup");
            let failure = runtime
                .get_client()
                .await
                .err()
                .expect("the unwound startup fails its waiter")
                .to_string();
            drop(fault);
            assert_eq!(failure, "OpenCode startup aborted");
            let client = timeout(LIMIT, runtime.get_client()).await.unwrap().unwrap();
            assert!(Rc::ptr_eq(&client, &instance.instance.client));
            runtime.shutdown().await;
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn a_panicking_model_discovery_lets_the_next_caller_discover() {
    LocalSet::new()
        .run_until(async {
            let mut endpoint = ScriptedEndpoint::new();
            let runtime = runtime(&[&endpoint.instance]);
            let fault = test_fault::arm_once("opencode.model_discovery");
            assert!(runtime.get_models().await.is_empty());
            drop(fault);
            let models = spawn_local({
                let runtime = runtime.clone();
                async move { runtime.get_models().await }
            });
            endpoint.request(OpenCodeRequest::ProviderList).await.success(json!({
                "connected":["openai"],
                "all":[{"id":"openai","name":"OpenAI","models":{"model-a":{"id":"model-a","name":"model-a"}}}]
            }));
            assert_eq!(timeout(LIMIT, models).await.unwrap().unwrap().len(), 1);
            runtime.shutdown().await;
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn a_panicking_abort_task_lets_a_later_stop_abort_the_session() {
    LocalSet::new()
        .run_until(async {
            let mut instance = InstanceFixture::new(true);
            let runtime = runtime(&[&instance]);
            let prompt = HeldReply::install(&instance.client.prompt_reply);
            let events = Events::default();
            let outcome = resume(&runtime, SESSION, "run-a", &events, false);
            next_prompt(&mut instance).await;

            let fault = test_fault::arm_once("opencode.session_abort");
            assert!(!runtime.abort(SESSION).await);
            drop(fault);
            assert!(runtime.is_running(SESSION));
            let stopping = runtime.abort(SESSION);
            next_request(&mut instance, OpenCodeRequest::SessionAbort).await;
            assert!(timeout(LIMIT, stopping).await.unwrap());
            prompt
                .send(Err(error("Error", "request cancelled by abort")))
                .await;
            let _ = timeout(LIMIT, outcome).await.unwrap().unwrap();
            assert_eq!(terminals(&events).len(), 1);
            assert!(!runtime.is_running(SESSION));
            runtime.shutdown().await;
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn after_a_panicking_abort_task_the_turn_finishes_steers_and_retires() {
    LocalSet::new()
        .run_until(async {
            let mut instance = InstanceFixture::new(true);
            let idle =
                super::idle_retirement::IdleRuntime::start_instances(&[&instance], None, 5000);
            let runtime = idle.runtime.clone();
            let provider = stream_for(&instance);
            connect(&provider);
            let prompt = HeldReply::install(&instance.client.prompt_reply);
            let events = Events::default();
            let outcome = resume(&runtime, SESSION, "run-a", &events, false);
            let parameters = next_prompt(&mut instance).await;
            provider.send(prompt_part(&parameters, "user-a")).unwrap();
            flush_events(&runtime, &provider).await;

            let fault = test_fault::arm_once("opencode.session_abort");
            assert!(!runtime.abort(SESSION).await);
            drop(fault);
            assert!(
                runtime.steering.capture_target(SESSION).is_some(),
                "steering is accepted again"
            );

            let info = completion("assistant-a", "user-a", None);
            provider.send(assistant_event(&info)).unwrap();
            flush_events(&runtime, &provider).await;
            prompt.success(response(&info)).await;
            timeout(LIMIT, outcome).await.unwrap().unwrap().unwrap();
            assert_eq!(terminals(&events), [None::<String>]);

            idle.check_at(30_000).await;
            assert_eq!(instance.closed.get(), 1, "idle retirement is not blocked");
            runtime.shutdown().await;
        })
        .await;
}

// With containment on, the error branch recovers the turn itself, so the
// recover guard only matters when the task unwinds or is dropped: turning
// that guard off alone leaves this test passing by design.
#[tokio::test(start_paused = true)]
async fn a_terminal_deferred_during_a_failed_abort_is_delivered() {
    LocalSet::new()
        .run_until(async {
            let mut instance = InstanceFixture::new(true);
            let log = Rc::new(Log::default());
            let runtime = runtime_with_options(
                &[&instance],
                OpenCodeRuntimeOptions {
                    logger: Some(log.clone()),
                    ..Default::default()
                },
            );
            let provider = stream_for(&instance);
            connect(&provider);
            let prompt = HeldReply::install(&instance.client.prompt_reply);
            let abort = HeldReply::install(&instance.client.abort_reply);
            let events = Events::default();
            let outcome = resume(&runtime, SESSION, "run-a", &events, false);
            let parameters = next_prompt(&mut instance).await;
            provider.send(prompt_part(&parameters, "user-a")).unwrap();
            flush_events(&runtime, &provider).await;

            let stopping = runtime.abort(SESSION);
            next_request(&mut instance, OpenCodeRequest::SessionAbort).await;
            let info = completion("assistant-a", "user-a", None);
            provider.send(assistant_event(&info)).unwrap();
            flush_events(&runtime, &provider).await;
            prompt.success(response(&info)).await;
            assert!(
                terminals(&events).is_empty(),
                "the abort defers the terminal"
            );
            assert!(runtime.is_running(SESSION));

            let fault = test_fault::arm_once("opencode.session_abort.settle");
            abort
                .send(Ok(OpenCodeSdkResult::failure(
                    json!({"message":"abort rejected"}),
                    500,
                )))
                .await;
            assert!(!timeout(LIMIT, stopping).await.unwrap());
            drop(fault);
            // Only the contained panic at the plant logs the warning with the
            // plant's message and a backtrace; the plain rejection logs neither.
            let failures = log.entries("OpenCode session abort failed");
            let [fields] = failures.as_slice() else {
                panic!("expected one contained abort panic, got {}", failures.len());
            };
            assert_eq!(
                field(fields, "error"),
                "test fault at opencode.session_abort.settle"
            );
            assert!(field(fields, "backtrace").is_string());
            assert_eq!(terminals(&events), [None::<String>]);
            assert!(!runtime.is_running(SESSION));
            timeout(LIMIT, outcome).await.unwrap().unwrap().unwrap();
            runtime.shutdown().await;
        })
        .await;
}

struct PanicsOnAbortFailureLog;

impl AgentLogger for PanicsOnAbortFailureLog {
    fn debug(&self, _: &str, _: Option<&IndexMap<String, Opaque>>) {}
    fn info(&self, _: &str, _: Option<&IndexMap<String, Opaque>>) {}
    fn warn(&self, message: &str, _: Option<&IndexMap<String, Opaque>>) {
        assert_ne!(
            message, "OpenCode session abort failed",
            "synthetic logger panic"
        );
    }
    fn error(&self, _: &str, _: Option<&IndexMap<String, Opaque>>) {}
}

#[tokio::test(start_paused = true)]
async fn a_logger_panic_on_a_rejected_abort_still_delivers_the_deferred_terminal_once() {
    LocalSet::new()
        .run_until(async {
            let mut instance = InstanceFixture::new(true);
            let runtime = runtime_with_options(
                &[&instance],
                OpenCodeRuntimeOptions {
                    logger: Some(Rc::new(PanicsOnAbortFailureLog)),
                    ..Default::default()
                },
            );
            let provider = stream_for(&instance);
            connect(&provider);
            let prompt = HeldReply::install(&instance.client.prompt_reply);
            let abort = HeldReply::install(&instance.client.abort_reply);
            let events = Events::default();
            let outcome = resume(&runtime, SESSION, "run-a", &events, false);
            let parameters = next_prompt(&mut instance).await;
            provider.send(prompt_part(&parameters, "user-a")).unwrap();
            flush_events(&runtime, &provider).await;

            let stopping = runtime.abort(SESSION);
            next_request(&mut instance, OpenCodeRequest::SessionAbort).await;
            let info = completion("assistant-a", "user-a", None);
            provider.send(assistant_event(&info)).unwrap();
            flush_events(&runtime, &provider).await;
            prompt.success(response(&info)).await;
            assert!(
                terminals(&events).is_empty(),
                "the abort defers the terminal"
            );

            abort
                .send(Ok(OpenCodeSdkResult::failure(
                    json!({"message":"abort rejected"}),
                    500,
                )))
                .await;
            assert!(!timeout(LIMIT, stopping).await.unwrap());
            assert_eq!(terminals(&events), [None::<String>]);
            assert!(!runtime.is_running(SESSION));
            timeout(LIMIT, outcome).await.unwrap().unwrap().unwrap();
            assert_eq!(terminals(&events).len(), 1);
            runtime.shutdown().await;
        })
        .await;
}
