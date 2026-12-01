use garcon_base::panic_containment::test_fault;
use tokio::{task::JoinHandle, time::timeout};

use super::{
    abort::{
        HeldReply, assistant_event, completion, connect, envelope, flush_events, next_prompt,
        prompt_part, response, stream_for,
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
            assert_eq!(
                field(fields, "error"),
                "opencode.publish panicked: synthetic Steerable listener panic"
            );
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
