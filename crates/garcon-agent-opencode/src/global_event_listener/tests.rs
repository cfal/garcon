use std::time::Duration;

use async_trait::async_trait;
use garcon_js::json::Opaque;
use serde_json::{Map, Value};
use tokio::{sync::mpsc, task::LocalSet, time::advance};

use super::*;
use crate::{
    sdk_client::{OpenCodeEnvelopes, OpenCodeRequest},
    sdk_result::OpenCodeSdkResult,
};
use garcon_test_doubles::{LogLevel, RecordingLogger};

struct FakeClient(RefCell<Option<mpsc::UnboundedReceiver<Value>>>);

#[async_trait(?Send)]
impl OpenCodeClient for FakeClient {
    async fn request(
        &self,
        _: OpenCodeRequest,
        _: Map<String, Value>,
        _: &AbortSignal,
    ) -> ExecutorResult<OpenCodeSdkResult> {
        Err(error("Error", "Unexpected SDK request"))
    }

    async fn global_events(&self, _: &AbortSignal) -> ExecutorResult<OpenCodeEnvelopes> {
        let stream = self
            .0
            .take()
            .ok_or_else(|| error("Error", "Unexpected second global stream"))?;
        Ok(futures::stream::unfold(stream, |mut stream| async move {
            stream.recv().await.map(|event| (Ok(event), stream))
        })
        .boxed_local())
    }

    fn supports_config_providers(&self) -> bool {
        false
    }

    fn supports_move_session(&self) -> bool {
        false
    }
}

fn stream() -> (Rc<dyn OpenCodeClient>, mpsc::UnboundedSender<Value>) {
    let (send, receive) = mpsc::unbounded_channel();
    (Rc::new(FakeClient(RefCell::new(Some(receive)))), send)
}

fn event(kind: &str) -> Value {
    json!({ "payload": { "type": kind } })
}

type GetClient = Box<dyn Fn() -> LocalBoxFuture<'static, ExecutorResult<Rc<dyn OpenCodeClient>>>>;
type ConfirmEventDelivery =
    Box<dyn Fn(ConfirmEventDeliveryInput) -> LocalBoxFuture<'static, ExecutorResult<()>>>;
type HandleEvent = Box<dyn Fn(Rc<dyn OpenCodeClient>, SseEvent) -> ExecutorResult<()>>;

struct Host {
    get_client: GetClient,
    instance_generation: u64,
    mark_temporarily_unavailable: Box<dyn Fn(String, Option<u64>) -> bool>,
    fail_running_turns: Box<dyn Fn(SharedError)>,
    confirm_event_delivery: ConfirmEventDelivery,
    handle_event: HandleEvent,
    retire_instance: Box<dyn Fn(SharedError, Option<u64>)>,
}

impl Host {
    fn new(get_client: GetClient) -> Self {
        Self {
            get_client,
            instance_generation: 0,
            mark_temporarily_unavailable: Box::new(|_, _| false),
            fail_running_turns: Box::new(|_| {}),
            confirm_event_delivery: Box::new(|_| async { Ok(()) }.boxed_local()),
            handle_event: Box::new(|_, _| Ok(())),
            retire_instance: Box::new(|_, _| {}),
        }
    }
}

#[async_trait(?Send)]
impl OpenCodeGlobalEventListenerHost for Host {
    async fn client(self: Rc<Self>) -> ExecutorResult<Rc<dyn OpenCodeClient>> {
        (self.get_client)().await
    }
    fn is_shutting_down(&self) -> bool {
        false
    }
    fn is_temporarily_unavailable(&self) -> bool {
        false
    }
    fn unavailable_retry_after(&self) -> Duration {
        Duration::ZERO
    }
    fn instance_generation(&self) -> u64 {
        self.instance_generation
    }
    fn mark_temporarily_unavailable(&self, reason: String, generation: Option<u64>) -> bool {
        (self.mark_temporarily_unavailable)(reason, generation)
    }
    fn fail_running_turns(&self, failure: SharedError) {
        (self.fail_running_turns)(failure);
    }
    fn close_unavailable_instance_if_idle(&self) -> bool {
        false
    }
    fn confirm_event_delivery(
        self: Rc<Self>,
        input: ConfirmEventDeliveryInput,
    ) -> LocalBoxFuture<'static, ExecutorResult<()>> {
        (self.confirm_event_delivery)(input)
    }
    fn handle_event(&self, client: Rc<dyn OpenCodeClient>, event: SseEvent) -> ExecutorResult<()> {
        (self.handle_event)(client, event)
    }
    fn retire_instance(
        self: Rc<Self>,
        failure: SharedError,
        generation: Option<u64>,
    ) -> LocalBoxFuture<'static, ()> {
        (self.retire_instance)(failure, generation);
        async {}.boxed_local()
    }
}

fn options(host: &Rc<Host>) -> OpenCodeGlobalEventListenerOptions {
    OpenCodeGlobalEventListenerOptions {
        request_timeout: Duration::from_secs(1),
        heartbeat_timeout: Duration::from_secs(1),
        retry_delay: Duration::from_secs(1),
        logger: Rc::new(RecordingLogger::default()),
        host: Rc::downgrade(host) as Weak<dyn OpenCodeGlobalEventListenerHost>,
    }
}

fn get_client(client: Rc<dyn OpenCodeClient>) -> GetClient {
    Box::new(move || {
        let client = client.clone();
        async { Ok(client) }.boxed_local()
    })
}

#[tokio::test(start_paused = true)]
async fn does_not_acquire_a_client_when_closed_before_the_listener_task_polls() {
    let calls = Rc::new(Cell::new(0));
    let local = LocalSet::new();
    local
        .run_until(async {
            let host = Rc::new(Host::new(Box::new({
                let calls = calls.clone();
                move || {
                    calls.set(calls.get() + 1);
                    async { Err(error("Error", "unexpected client acquisition")) }.boxed_local()
                }
            })));
            let listener = OpenCodeGlobalEventListener::new(options(&host));
            let ready = listener.start(None);
            listener.close();
            assert_eq!(
                ready.await.unwrap_err().to_string(),
                "OpenCode event listener closed before it was ready"
            );
        })
        .await;
    local.await;
    assert_eq!(calls.get(), 0);
}

#[tokio::test(start_paused = true)]
async fn waits_for_provider_event_delivery_confirmation_after_server_connected() {
    LocalSet::new().run_until(async {
        let (client, provider) = stream();
        let (confirming, confirmation_started) = oneshot::channel();
        let confirming = RefCell::new(Some(confirming));
        let host = Rc::new(Host {
            confirm_event_delivery: Box::new(move |input| {
                let barrier = (input.wait_for_event)(Rc::new(|event| event.kind == "tui.toast.show" && event.property("message") == "readiness-confirmed"), Some(input.signal));
                confirming.take().expect("confirmation starts once").send(input.directory).expect("confirmation observer");
                async { barrier.await.map(|_| ()) }.boxed_local()
            }),
            ..Host::new(get_client(client))
        });
        let listener = OpenCodeGlobalEventListener::new(options(&host));
        let mut starting = listener.start(Some("/repo".to_owned()));
        provider.send(event("server.connected")).expect("connected marker");
        assert_eq!(confirmation_started.await.expect("confirmation barrier"), Some("/repo".to_owned()));
        assert!(futures::poll!(&mut starting).is_pending());
        provider.send(json!({"payload":{"type":"tui.toast.show","properties":{"message":"readiness-confirmed"}}})).expect("confirm delivery");
        starting.await.expect("ready after confirmation");

        let cancel = AbortSignal::new();
        let cancelled = listener.wait_for_event(Rc::new(|event| event.kind == "test.barrier"), Some(cancel.clone()));
        let survivor = listener.wait_for_event(Rc::new(|event| event.kind == "test.barrier"), None);
        cancel.abort(shared_error("Error", "barrier cancelled"));
        assert_eq!(cancelled.await.expect_err("cancelled waiter").to_string(), "barrier cancelled");
        provider.send(event("test.barrier")).expect("signal survivor");
        assert_eq!(survivor.await.expect("surviving waiter").kind, "test.barrier");
        listener.close();
    }).await;
}

#[tokio::test(start_paused = true)]
async fn resumes_the_delivery_waiter_between_buffered_events() {
    LocalSet::new()
        .run_until(async {
            let (client, provider) = stream();
            let confirmed = Rc::new(Cell::new(false));
            let (observed, observation) = oneshot::channel();
            let observed = Cell::new(Some(observed));
            let host = Rc::new(Host {
                confirm_event_delivery: Box::new({
                    let confirmed = confirmed.clone();
                    move |input| {
                        let barrier = (input.wait_for_event)(
                            Rc::new(|event| event.kind == "test.delivery-confirmed"),
                            Some(input.signal),
                        );
                        let confirmed = confirmed.clone();
                        async move {
                            barrier.await?;
                            confirmed.set(true);
                            Ok(())
                        }
                        .boxed_local()
                    }
                }),
                handle_event: Box::new(move |_, event| {
                    if event.kind == "test.next-buffered-event" {
                        observed.take().unwrap().send(confirmed.get()).unwrap();
                    }
                    Ok(())
                }),
                ..Host::new(get_client(client))
            });
            let listener = OpenCodeGlobalEventListener::new(options(&host));
            for kind in [
                "server.connected",
                "test.delivery-confirmed",
                "test.next-buffered-event",
            ] {
                provider.send(event(kind)).unwrap();
            }
            listener.start(None).await.expect("delivery confirmed");
            assert!(
                observation.await.unwrap(),
                "buffered event overtook the delivery waiter"
            );
            listener.close();
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn does_not_reject_replacement_generation_waiters_when_the_old_stream_retires() {
    LocalSet::new()
        .run_until(async {
            let (old_client, _old_provider) = stream();
            let (replacement, provider) = stream();
            let (old_started, old_starting) = oneshot::channel::<()>();
            let (retire_old, retire) = oneshot::channel::<()>();
            let (old_returned, old_return) = oneshot::channel::<()>();
            let old = RefCell::new(Some(
                async move {
                    old_started.send(()).expect("old attempt entered");
                    retire.await?;
                    old_returned.send(()).expect("old client returned");
                    Ok(old_client)
                }
                .boxed_local(),
            ));
            let host = Rc::new(Host::new(Box::new(move || {
                old.take()
                    .unwrap_or_else(|| get_client(replacement.clone())())
            })));
            let listener = OpenCodeGlobalEventListener::new(options(&host));
            let first = listener.start(Some("/repo".to_owned()));
            old_starting
                .await
                .expect("old attempt is blocked in get_client");
            listener.close();
            assert_eq!(
                first.await.expect_err("closed startup").to_string(),
                "OpenCode event listener closed before it was ready"
            );
            let current_start = listener.start(None);
            provider
                .send(event("server.connected"))
                .expect("replacement connected");
            current_start.await.expect("replacement ready");
            let waiter = listener.wait_for_event(
                Rc::new(|event| event.kind == "test.replacement-barrier"),
                None,
            );

            retire_old.send(()).expect("release the old attempt");
            old_return.await.expect("old attempt left get_client");
            provider
                .send(event("test.replacement-barrier"))
                .expect("replacement event");
            assert_eq!(
                waiter.await.expect("replacement waiter still live").kind,
                "test.replacement-barrier"
            );
            listener.close();
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn dispatch_failure_after_readiness_does_not_trigger_startup_cooldown() {
    LocalSet::new()
        .run_until(async {
            let (client, provider) = stream();
            let first = Cell::new(true);
            let (availability, mut marked) = mpsc::unbounded_channel();
            let (failures, mut failed) = mpsc::unbounded_channel();
            let host = Rc::new(Host {
                mark_temporarily_unavailable: Box::new(move |reason, _| {
                    availability.send(reason).unwrap();
                    true
                }),
                fail_running_turns: Box::new(move |failure| {
                    failures.send(failure.to_string()).unwrap();
                }),
                handle_event: Box::new(|_, _| Err(error("Error", "dispatch failed"))),
                ..Host::new(Box::new(move || {
                    if first.replace(false) {
                        return async { Err(error("Error", "startup failed")) }.boxed_local();
                    }
                    let client = client.clone();
                    async move { Ok(client) }.boxed_local()
                }))
            });
            let listener = OpenCodeGlobalEventListener::new(options(&host));
            let failure = listener.start(None).await.unwrap_err();
            assert_eq!(failure.to_string(), "startup failed");
            assert_eq!(marked.recv().await.as_deref(), Some("startup failed"));
            assert_eq!(failed.recv().await.as_deref(), Some("startup failed"));

            let starting = listener.start(None);
            provider.send(event("server.connected")).unwrap();
            starting.await.expect("ready");
            provider.send(event("test.dispatch")).unwrap();
            assert_eq!(failed.recv().await.as_deref(), Some("dispatch failed"));
            assert!(
                marked.try_recv().is_err(),
                "dispatch failure entered cooldown"
            );
            listener.close();
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn heartbeat_timeout_fails_turns_once_against_the_connected_instance_generation() {
    LocalSet::new()
        .run_until(async {
            let (client, provider) = stream();
            let (availability, mut marked) = mpsc::unbounded_channel();
            let (failures, mut failed) = mpsc::unbounded_channel();
            let host = Rc::new(Host {
                instance_generation: 17,
                mark_temporarily_unavailable: Box::new(move |reason, generation| {
                    availability
                        .send((reason, generation))
                        .expect("mark unavailable");
                    true
                }),
                fail_running_turns: Box::new(move |failure| {
                    failures.send(failure.to_string()).expect("turn failure")
                }),
                ..Host::new(get_client(client))
            });
            let listener = OpenCodeGlobalEventListener::new(OpenCodeGlobalEventListenerOptions {
                request_timeout: Duration::from_millis(10),
                heartbeat_timeout: Duration::from_millis(40),
                ..options(&host)
            });
            let starting = listener.start(None);
            provider
                .send(event("server.connected"))
                .expect("connected marker");
            starting.await.expect("ready");
            advance(Duration::from_millis(39)).await;
            assert!(failed.try_recv().is_err());
            advance(Duration::from_millis(1)).await;
            let expected = "OpenCode event stream heartbeat timed out after 40ms";
            assert_eq!(
                marked.recv().await.expect("unavailability"),
                (expected.to_owned(), Some(17))
            );
            assert_eq!(failed.recv().await.as_deref(), Some(expected));
            listener.close();
            assert!(failed.try_recv().is_err());
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn a_panicking_event_dispatch_is_logged_and_the_stream_keeps_delivering() {
    LocalSet::new()
        .run_until(async {
            let (client, provider) = stream();
            let errors = Rc::new(RecordingLogger::default());
            let (handled, mut received) = mpsc::unbounded_channel();
            let retirements = Rc::new(Cell::new(0));
            let failures = Rc::new(Cell::new(0));
            let host = Rc::new(Host {
                fail_running_turns: Box::new({
                    let failures = failures.clone();
                    move |_| failures.set(failures.get() + 1)
                }),
                handle_event: Box::new(move |_, event| {
                    handled.send(event.kind).expect("handled event");
                    Ok(())
                }),
                retire_instance: Box::new({
                    let retirements = retirements.clone();
                    move |_, _| retirements.set(retirements.get() + 1)
                }),
                ..Host::new(get_client(client))
            });
            let listener = OpenCodeGlobalEventListener::new(OpenCodeGlobalEventListenerOptions {
                logger: errors.clone(),
                ..options(&host)
            });
            let starting = listener.start(None);
            provider.send(event("server.connected")).expect("connected");
            starting.await.expect("ready");

            let _fault = test_fault::arm_once("opencode.global_events.dispatch");
            provider
                .send(event("test.poisoned"))
                .expect("poisoned event");
            provider.send(event("test.after")).expect("next event");
            assert_eq!(received.recv().await.as_deref(), Some("test.after"));
            assert_eq!(error_entries(&errors), ["OpenCode event handler panicked"]);
            let waiter = listener.wait_for_event(Rc::new(|event| event.kind == "test.later"), None);
            provider.send(event("test.later")).expect("later event");
            assert_eq!(
                waiter
                    .await
                    .expect("the reader still resolves waiters")
                    .kind,
                "test.later"
            );
            assert_eq!((retirements.get(), failures.get()), (0, 0));
            listener.close();
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn a_reader_panic_retires_its_instance_once_and_restarts_on_the_next_demand() {
    LocalSet::new()
        .run_until(async {
            let (first, first_provider) = stream();
            let (replacement, replacement_provider) = stream();
            let clients = RefCell::new(vec![replacement, first]);
            let errors = Rc::new(RecordingLogger::default());
            let (handled, mut received) = mpsc::unbounded_channel();
            let (retired, mut retirements) = mpsc::unbounded_channel();
            let failures = Rc::new(Cell::new(0));
            let host = Rc::new(Host {
                instance_generation: 17,
                fail_running_turns: Box::new({
                    let failures = failures.clone();
                    move |_| failures.set(failures.get() + 1)
                }),
                handle_event: Box::new(move |_, event| {
                    handled.send(event.kind).expect("handled event");
                    Ok(())
                }),
                retire_instance: Box::new(move |failure, generation| {
                    retired
                        .send((failure.to_string(), generation))
                        .expect("retirement");
                }),
                ..Host::new(Box::new(move || {
                    let client = clients.borrow_mut().pop().expect("one client per start");
                    async move { Ok(client) }.boxed_local()
                }))
            });
            let listener = OpenCodeGlobalEventListener::new(OpenCodeGlobalEventListenerOptions {
                logger: errors.clone(),
                ..options(&host)
            });
            let starting = listener.start(None);
            first_provider
                .send(event("server.connected"))
                .expect("connected");
            starting.await.expect("ready");
            let waiter = listener.wait_for_event(Rc::new(|event| event.kind == "test.never"), None);

            let fault = test_fault::arm_once("opencode.global_events.reader");
            first_provider
                .send(event("test.poisoned"))
                .expect("poisoned event");
            let (failure, generation) = retirements.recv().await.expect("retirement");
            drop(fault);
            assert!(
                failure.starts_with("opencode.global_events.reader panicked"),
                "{failure}"
            );
            assert_eq!(generation, Some(17));
            assert_eq!(
                waiter
                    .await
                    .expect_err("the torn generation closes")
                    .to_string(),
                "OpenCode event listener closed"
            );
            assert_eq!(
                error_entries(&errors),
                ["OpenCode event stream reader panicked; retiring the instance"]
            );

            let restarting = listener.start(None);
            replacement_provider
                .send(event("server.connected"))
                .expect("replacement connected");
            restarting.await.expect("replacement ready");
            replacement_provider
                .send(event("test.after"))
                .expect("next event");
            assert_eq!(received.recv().await.as_deref(), Some("test.after"));
            assert!(retirements.try_recv().is_err());
            assert_eq!(failures.get(), 0);
            listener.close();
        })
        .await;
}

struct PanickingLogger;

impl AgentLogger for PanickingLogger {
    fn debug(&self, _: &str, _: Option<&IndexMap<String, Opaque>>) {}
    fn info(&self, _: &str, _: Option<&IndexMap<String, Opaque>>) {}
    fn warn(&self, _: &str, _: Option<&IndexMap<String, Opaque>>) {}
    fn error(&self, message: &str, _: Option<&IndexMap<String, Opaque>>) {
        assert!(
            !message.starts_with("OpenCode event stream reader panicked"),
            "synthetic logger panic"
        );
    }
}

#[tokio::test(start_paused = true)]
async fn a_logger_panic_after_a_reader_panic_still_retires_the_generation() {
    LocalSet::new()
        .run_until(async {
            let (first, first_provider) = stream();
            let (replacement, replacement_provider) = stream();
            let clients = RefCell::new(vec![replacement, first]);
            let (handled, mut received) = mpsc::unbounded_channel();
            let (retired, mut retirements) = mpsc::unbounded_channel();
            let host = Rc::new(Host {
                instance_generation: 17,
                handle_event: Box::new(move |_, event| {
                    handled.send(event.kind).expect("handled event");
                    Ok(())
                }),
                retire_instance: Box::new(move |failure, generation| {
                    retired
                        .send((failure.to_string(), generation))
                        .expect("retirement");
                }),
                ..Host::new(Box::new(move || {
                    let client = clients.borrow_mut().pop().expect("one client per start");
                    async move { Ok(client) }.boxed_local()
                }))
            });
            let listener = OpenCodeGlobalEventListener::new(OpenCodeGlobalEventListenerOptions {
                logger: Rc::new(PanickingLogger),
                ..options(&host)
            });
            let starting = listener.start(None);
            first_provider
                .send(event("server.connected"))
                .expect("connected");
            starting.await.expect("ready");
            let waiter = listener.wait_for_event(Rc::new(|event| event.kind == "test.never"), None);

            let fault = test_fault::arm_once("opencode.global_events.reader");
            first_provider
                .send(event("test.poisoned"))
                .expect("poisoned event");
            let (failure, generation) = retirements.recv().await.expect("retirement");
            drop(fault);
            assert!(
                failure.starts_with("opencode.global_events.reader panicked"),
                "{failure}"
            );
            assert_eq!(generation, Some(17));
            assert_eq!(
                waiter
                    .await
                    .expect_err("the torn generation closes")
                    .to_string(),
                "OpenCode event listener closed"
            );

            let restarting = listener.start(None);
            replacement_provider
                .send(event("server.connected"))
                .expect("replacement connected");
            restarting.await.expect("replacement ready");
            replacement_provider
                .send(event("test.after"))
                .expect("next event");
            assert_eq!(received.recv().await.as_deref(), Some("test.after"));
            assert!(retirements.try_recv().is_err());
            listener.close();
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn a_reader_dropped_before_its_first_poll_releases_its_generation() {
    let (client, _provider) = stream();
    let retirements = Rc::new(Cell::new(0));
    let host = Rc::new(Host {
        retire_instance: Box::new({
            let retirements = retirements.clone();
            move |_, _| retirements.set(retirements.get() + 1)
        }),
        ..Host::new(get_client(client))
    });
    let listener = OpenCodeGlobalEventListener::new(options(&host));
    let local = LocalSet::new();
    let ready = {
        let _entered = local.enter();
        listener.start(None)
    };
    assert!(listener.state.borrow().started, "the generation is claimed");
    drop(local);
    assert_eq!(
        ready
            .await
            .expect_err("the dropped reader settles readiness")
            .to_string(),
        "OpenCode event stream reader stopped unexpectedly"
    );
    assert_eq!(retirements.get(), 1);
    assert!(!listener.state.borrow().started);
}

fn error_entries(logger: &RecordingLogger) -> Vec<String> {
    logger
        .calls()
        .into_iter()
        .filter(|(level, _, _)| *level == LogLevel::Error)
        .map(|(_, message, fields)| {
            if fields.get("backtrace").is_some() {
                message
            } else {
                format!("{message} (without a backtrace)")
            }
        })
        .collect()
}
