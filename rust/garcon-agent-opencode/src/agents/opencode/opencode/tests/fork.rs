use std::time::Duration;

use garcon_interface::errors::{AgentIntegrationError, AgentIntegrationErrorCode};
use tokio::{
    task::JoinHandle,
    time::{advance, timeout},
};

use super::{super::super::endpoint_coordinator::OpenCodeForkOptions, *};

const SOURCE: &str = "source-session";
const CHILD: &str = "forked-session";
const CANCELLED: &str = "fork admission cancelled";

struct ForkEndpoint {
    instance: InstanceFixture,
    requests: mpsc::UnboundedReceiver<ObservedRequest>,
}

impl ForkEndpoint {
    fn new() -> Self {
        let instance = InstanceFixture::new(true);
        let (scripted, requests) = mpsc::unbounded_channel();
        instance.client.scripted.replace(Some(scripted));
        Self { instance, requests }
    }

    async fn request(&mut self, operation: OpenCodeRequest) -> ObservedRequest {
        let request = timeout(Duration::from_secs(2), self.requests.recv())
            .await
            .expect("provider request not dispatched")
            .unwrap();
        assert_eq!(request.operation, operation);
        request
    }

    async fn delete_child(&mut self) -> ObservedRequest {
        let request = self.request(OpenCodeRequest::SessionDelete).await;
        assert_eq!(request.parameters["sessionID"], CHILD);
        request
    }

    async fn exit(self, runtime: &OpenCodeRuntime) -> mpsc::UnboundedReceiver<ObservedRequest> {
        self.instance.exit(runtime).await;
        self.requests
    }
}

impl ObservedRequest {
    fn settle(self, result: ExecutorResult<OpenCodeSdkResult>) {
        assert!(
            self.reply.send(result).is_ok(),
            "provider request was dropped"
        );
    }

    fn success(self, data: Value) {
        self.settle(Ok(OpenCodeSdkResult::success(data, 200)));
    }

    fn child(self) {
        self.success(json!({"id": CHILD}));
    }

    fn fail(self, message: &str) {
        self.settle(Ok(OpenCodeSdkResult::failure(
            json!({"message":message}),
            500,
        )));
    }
}

fn spawn_fork(
    runtime: &Rc<OpenCodeRuntime>,
    options: OpenCodeForkOptions,
    permission: Option<PermissionMode>,
) -> JoinHandle<ExecutorResult<String>> {
    let runtime = runtime.clone();
    spawn_local(async move { runtime.fork_session(SOURCE, options, permission).await })
}

fn fork_options(signal: Option<AbortSignal>) -> OpenCodeForkOptions {
    OpenCodeForkOptions {
        project_path: Some("/project".to_owned()),
        signal,
        ..Default::default()
    }
}

fn protected_fork(
    runtime: &Rc<OpenCodeRuntime>,
    signal: Option<AbortSignal>,
) -> LocalBoxFuture<'static, ExecutorResult<String>> {
    runtime.run_protected_native_fork({
        let runtime = runtime.clone();
        move || async move {
            runtime
                .fork_session(SOURCE, fork_options(signal), None)
                .await
        }
    })
}

fn cancel(signal: &AbortSignal) {
    signal.abort(shared_error("Error", CANCELLED));
}

fn assert_fork_failure(failure: Box<dyn Error>, expected: &str) -> AgentIntegrationError {
    let failure = *failure.downcast::<AgentIntegrationError>().unwrap();
    assert_eq!(
        failure.code,
        AgentIntegrationErrorCode::TRANSCRIPT_UNAVAILABLE
    );
    assert!(failure.retryable);
    assert_eq!(failure.message, expected);
    failure
}

type Warning = (String, Option<IndexMap<String, Opaque>>);

#[derive(Default)]
struct Warnings(RefCell<Vec<Warning>>);

impl AgentLogger for Warnings {
    fn debug(&self, _: &str, _: Option<&IndexMap<String, Opaque>>) {}
    fn info(&self, _: &str, _: Option<&IndexMap<String, Opaque>>) {}
    fn warn(&self, message: &str, fields: Option<&IndexMap<String, Opaque>>) {
        self.0
            .borrow_mut()
            .push((message.to_owned(), fields.cloned()));
    }
    fn error(&self, _: &str, _: Option<&IndexMap<String, Opaque>>) {}
}

impl Warnings {
    fn assert_abandoned_cleanup(&self, pending: u32, retained: u32, timeout_ms: u32) {
        let warnings = self.0.borrow();
        let mut cleanup = warnings
            .iter()
            .filter(|(message, _)| message == "OpenCode shutdown abandoned native session cleanup");
        let (_, fields) = cleanup
            .next()
            .expect("shutdown should warn about abandoned cleanup");
        assert_eq!(
            json!(fields),
            json!({"pendingOperations":pending, "retainedDeletions":retained, "timeoutMs":timeout_ms})
        );
        assert!(cleanup.next().is_none());
    }
}

#[tokio::test(start_paused = true)]
async fn rejects_admission_during_cold_startup_without_later_calling_the_provider_fork() {
    LocalSet::new()
        .run_until(async {
            let mut endpoint = ForkEndpoint::new();
            let instance = endpoint.instance.instance.clone();
            let (started, wait_started) = oneshot::channel();
            let (ready, wait_ready) = oneshot::channel::<()>();
            let startup = RefCell::new(Some((started, wait_ready)));
            let runtime = OpenCodeRuntime::new(OpenCodeRuntimeOptions {
                create_instance: Some(Rc::new(move |signal| {
                    let (started, wait_ready) = startup.take().unwrap();
                    let instance = instance.clone();
                    async move {
                        assert!(started.send(signal).is_ok());
                        wait_ready.await?;
                        Ok(instance)
                    }
                    .boxed_local()
                })),
                ..Default::default()
            });
            let caller = AbortSignal::new();
            let fork = spawn_fork(&runtime, fork_options(Some(caller.clone())), None);
            let startup = wait_started.await.unwrap();
            cancel(&caller);
            assert_eq!(
                timeout(Duration::from_millis(25), fork)
                    .await
                    .unwrap()
                    .unwrap()
                    .unwrap_err()
                    .to_string(),
                CANCELLED
            );
            assert!(!startup.aborted());
            assert!(endpoint.requests.try_recv().is_err());

            ready.send(()).unwrap();
            runtime.get_client().await.unwrap();
            assert!(endpoint.requests.try_recv().is_err());
            runtime.shutdown().await;
        })
        .await;
}

async fn cancelled_fork_without_child(reply: ExecutorResult<OpenCodeSdkResult>) {
    let mut endpoint = ForkEndpoint::new();
    let runtime = runtime(&[&endpoint.instance]);
    let caller = AbortSignal::new();
    let fork = spawn_fork(&runtime, fork_options(Some(caller.clone())), None);
    let request = endpoint.request(OpenCodeRequest::SessionFork).await;
    cancel(&caller);
    assert!(!request.signal.aborted());
    assert!(!fork.is_finished());
    request.settle(reply);
    assert_eq!(fork.await.unwrap().unwrap_err().to_string(), CANCELLED);
    assert!(endpoint.requests.try_recv().is_err());
    runtime.shutdown().await;
}

#[tokio::test(start_paused = true)]
async fn preserves_cancellation_when_the_native_fork_request_rejects_without_a_child() {
    LocalSet::new()
        .run_until(cancelled_fork_without_child(Err(error(
            "Error",
            "fork transport failed",
        ))))
        .await;
}

#[tokio::test(start_paused = true)]
async fn preserves_cancellation_when_the_native_fork_returns_an_error_without_a_child() {
    LocalSet::new()
        .run_until(cancelled_fork_without_child(Ok(
            OpenCodeSdkResult::failure(json!({"message":"fork rejected"}), 500),
        )))
        .await;
}

#[tokio::test(start_paused = true)]
async fn keeps_the_endpoint_alive_through_shutdown_until_a_cancelled_native_fork_is_cleaned_up() {
    LocalSet::new()
        .run_until(async {
            let mut endpoint = ForkEndpoint::new();
            let runtime = runtime_with_options(
                &[&endpoint.instance],
                OpenCodeRuntimeOptions {
                    shutdown_startup_grace_ms: Some(5.0),
                    ..Default::default()
                },
            );
            let caller = AbortSignal::new();
            let fork = protected_fork(&runtime, Some(caller.clone()));
            let request = endpoint.request(OpenCodeRequest::SessionFork).await;
            cancel(&caller);
            let mut shutdown = runtime.shutdown();
            advance(Duration::from_millis(25)).await;
            assert!(futures::poll!(&mut shutdown).is_pending());
            assert_eq!(endpoint.instance.closed.get(), 0);
            assert!(endpoint.requests.try_recv().is_err());

            request.child();
            let deletion = endpoint.delete_child().await;
            assert_eq!(endpoint.instance.closed.get(), 0);
            deletion.success(json!(true));
            assert_eq!(fork.await.unwrap_err().to_string(), CANCELLED);
            shutdown.await;
            assert_eq!(endpoint.instance.closed.get(), 1);
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn bounds_shutdown_when_a_native_fork_never_produces_a_child_id() {
    LocalSet::new()
        .run_until(async {
            let mut endpoint = ForkEndpoint::new();
            let warnings = Rc::new(Warnings::default());
            let runtime = runtime_with_options(
                &[&endpoint.instance],
                OpenCodeRuntimeOptions {
                    logger: Some(warnings.clone()),
                    shutdown_native_fork_grace_ms: Some(5.0),
                    ..Default::default()
                },
            );
            let mut fork = protected_fork(&runtime, None);
            let request = endpoint.request(OpenCodeRequest::SessionFork).await;
            timeout(Duration::from_millis(20), runtime.shutdown())
                .await
                .unwrap();
            assert_eq!(endpoint.instance.closed.get(), 1);
            warnings.assert_abandoned_cleanup(1, 0, 5);
            assert!(futures::poll!(&mut fork).is_pending());
            assert!(!request.signal.aborted());
            request.settle(Err(error("Error", "endpoint closed")));
            assert_eq!(fork.await.unwrap_err().to_string(), "endpoint closed");
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn warns_when_shutdown_loses_a_retained_child_deletion_after_fast_cleanup_failure() {
    LocalSet::new()
        .run_until(async {
            let mut endpoint = ForkEndpoint::new();
            let warnings = Rc::new(Warnings::default());
            let runtime = runtime_with_options(
                &[&endpoint.instance],
                OpenCodeRuntimeOptions {
                    logger: Some(warnings.clone()),
                    shutdown_native_fork_grace_ms: Some(100.0),
                    ..Default::default()
                },
            );
            let caller = AbortSignal::new();
            let fork = protected_fork(&runtime, Some(caller.clone()));
            let request = endpoint.request(OpenCodeRequest::SessionFork).await;
            cancel(&caller);
            let shutdown = runtime.shutdown();
            request.child();
            endpoint.delete_child().await.fail("delete failed");
            assert_eq!(fork.await.unwrap_err().to_string(), CANCELLED);
            shutdown.await;
            warnings.assert_abandoned_cleanup(0, 1, 100);
            assert_eq!(endpoint.instance.closed.get(), 1);
            assert!(endpoint.requests.try_recv().is_err());
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn bounds_shutdown_around_an_explicit_child_deletion_still_in_flight() {
    LocalSet::new()
        .run_until(async {
            let mut endpoint = ForkEndpoint::new();
            let warnings = Rc::new(Warnings::default());
            let runtime = runtime_with_options(
                &[&endpoint.instance],
                OpenCodeRuntimeOptions {
                    logger: Some(warnings.clone()),
                    shutdown_native_fork_grace_ms: Some(5.0),
                    ..Default::default()
                },
            );
            runtime.get_client().await.unwrap();
            let discard = spawn_local({
                let runtime = runtime.clone();
                async move { runtime.discard_session(CHILD, Some("/project")).await }
            });
            let deletion = endpoint.delete_child().await;
            timeout(Duration::from_millis(20), runtime.shutdown())
                .await
                .unwrap();
            assert_eq!(endpoint.instance.closed.get(), 1);
            warnings.assert_abandoned_cleanup(1, 0, 5);
            assert!(!discard.is_finished());
            deletion.settle(Err(error("Error", "endpoint closed")));
            discard.await.unwrap();
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn deletes_a_cancelled_late_fork_through_an_already_installed_replacement_endpoint() {
    LocalSet::new()
        .run_until(async {
            let mut first = ForkEndpoint::new();
            let mut second = ForkEndpoint::new();
            let runtime = runtime(&[&first.instance, &second.instance]);
            let caller = AbortSignal::new();
            let fork = spawn_fork(&runtime, fork_options(Some(caller.clone())), None);
            let request = first.request(OpenCodeRequest::SessionFork).await;
            cancel(&caller);
            let mut retired_requests = first.exit(&runtime).await;
            assert!(runtime.get_client_if_initialized().is_none());
            assert!(Rc::ptr_eq(
                &runtime.get_client().await.unwrap(),
                &second.instance.instance.client
            ));

            request.child();
            let deletion = second.delete_child().await;
            assert_eq!(deletion.parameters["directory"], "/project");
            deletion.success(json!(true));
            assert_eq!(fork.await.unwrap().unwrap_err().to_string(), CANCELLED);
            assert!(retired_requests.try_recv().is_err());
            assert!(second.requests.try_recv().is_err());
            runtime.shutdown().await;
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn retries_a_cancelled_fork_deletion_that_rejects_after_endpoint_replacement() {
    LocalSet::new()
        .run_until(async {
            let mut first = ForkEndpoint::new();
            let mut second = ForkEndpoint::new();
            let runtime = runtime(&[&first.instance, &second.instance]);
            let caller = AbortSignal::new();
            let fork = spawn_fork(&runtime, fork_options(Some(caller.clone())), None);
            let request = first.request(OpenCodeRequest::SessionFork).await;
            cancel(&caller);
            request.child();
            let deletion = first.delete_child().await;

            let mut retired_requests = first.exit(&runtime).await;
            assert!(Rc::ptr_eq(
                &runtime.get_client().await.unwrap(),
                &second.instance.instance.client
            ));
            assert!(second.requests.try_recv().is_err());
            deletion.settle(Err(error("Error", "retired endpoint")));
            assert_eq!(fork.await.unwrap().unwrap_err().to_string(), CANCELLED);
            let retry = second.delete_child().await;
            assert_eq!(retry.parameters["directory"], "/project");
            retry.success(json!(true));
            runtime.shutdown().await;
            assert!(retired_requests.try_recv().is_err());
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn routes_native_fork_requests_through_the_source_project_directory() {
    LocalSet::new()
        .run_until(async {
            let mut endpoint = ForkEndpoint::new();
            let runtime = runtime(&[&endpoint.instance]);
            let fork = spawn_fork(&runtime, fork_options(None), None);
            let request = endpoint.request(OpenCodeRequest::SessionFork).await;
            assert_eq!(
                json!(request.parameters),
                json!({"sessionID":SOURCE,"directory":"/project"})
            );
            assert!(!request.signal.aborted());
            request.child();
            assert_eq!(fork.await.unwrap().unwrap(), CHILD);
            runtime.shutdown().await;
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn passes_the_exclusive_message_boundary_through_to_the_provider_fork() {
    LocalSet::new()
        .run_until(async {
            let mut endpoint = ForkEndpoint::new();
            let runtime = runtime(&[&endpoint.instance]);
            let fork = spawn_fork(
                &runtime,
                OpenCodeForkOptions {
                    message_id: Some("msg_boundary".to_owned()),
                    ..fork_options(None)
                },
                None,
            );
            let request = endpoint.request(OpenCodeRequest::SessionFork).await;
            assert_eq!(
                json!(request.parameters),
                json!({"sessionID":SOURCE,"directory":"/project","messageID":"msg_boundary"})
            );
            request.child();
            assert_eq!(fork.await.unwrap().unwrap(), CHILD);
            runtime.shutdown().await;
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn rejects_missing_source_session_ids_before_starting_opencode() {
    LocalSet::new()
        .run_until(async {
            let runtime = OpenCodeRuntime::new(OpenCodeRuntimeOptions {
                create_instance: Some(Rc::new(|_| {
                    panic!("blank source must not start the provider")
                })),
                ..Default::default()
            });
            assert_eq!(
                runtime
                    .fork_session("   ", OpenCodeForkOptions::default(), None)
                    .await
                    .unwrap_err()
                    .to_string(),
                "Cannot fork OpenCode session: missing source session id"
            );
            runtime.shutdown().await;
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn rejects_fork_responses_without_a_session_id() {
    LocalSet::new()
        .run_until(async {
            let mut endpoint = ForkEndpoint::new();
            let runtime = runtime(&[&endpoint.instance]);
            let fork = spawn_fork(&runtime, OpenCodeForkOptions::default(), None);
            endpoint
                .request(OpenCodeRequest::SessionFork)
                .await
                .success(json!({"id":"   "}));
            assert_eq!(
                fork.await.unwrap().unwrap_err().to_string(),
                "OpenCode session fork did not return a session id"
            );
            runtime.shutdown().await;
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn surfaces_opencode_fork_error_responses_as_typed_retryable_failures() {
    LocalSet::new()
        .run_until(async {
            let mut endpoint = ForkEndpoint::new();
            let runtime = runtime(&[&endpoint.instance]);
            let fork = spawn_fork(&runtime, OpenCodeForkOptions::default(), None);
            endpoint
                .request(OpenCodeRequest::SessionFork)
                .await
                .fail("session busy");
            assert_fork_failure(fork.await.unwrap().unwrap_err(), "session busy");
            runtime.shutdown().await;
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn refuses_a_fork_of_a_session_the_provider_cannot_return_as_source_missing() {
    LocalSet::new()
        .run_until(async {
            let mut endpoint = ForkEndpoint::new();
            let runtime = runtime(&[&endpoint.instance]);
            let fork = spawn_fork(&runtime, OpenCodeForkOptions::default(), None);
            endpoint
                .request(OpenCodeRequest::SessionFork)
                .await
                .settle(Ok(OpenCodeSdkResult::failure(
                    json!({"name":"NotFoundError"}),
                    404,
                )));
            let failure = assert_fork_failure(
                fork.await.unwrap().unwrap_err(),
                "The OpenCode source session is unavailable",
            );
            assert_eq!(
                failure.details.unwrap().as_value(),
                &json!({"nativeForkReason":"source-missing"})
            );
            runtime.shutdown().await;
        })
        .await;
}

async fn permission_update(
    endpoint: &mut ForkEndpoint,
    runtime: &Rc<OpenCodeRuntime>,
    signal: Option<AbortSignal>,
) -> (JoinHandle<ExecutorResult<String>>, ObservedRequest) {
    let fork = spawn_fork(
        runtime,
        fork_options(signal),
        Some(PermissionMode::BypassPermissions),
    );
    endpoint.request(OpenCodeRequest::SessionFork).await.child();
    let update = endpoint.request(OpenCodeRequest::SessionUpdate).await;
    assert_eq!(update.parameters["sessionID"], CHILD);
    assert_eq!(update.parameters["directory"], "/project");
    (fork, update)
}

#[tokio::test(start_paused = true)]
async fn lets_the_fork_permission_update_outlive_the_ordinary_request_timeout() {
    LocalSet::new()
        .run_until(async {
            let mut endpoint = ForkEndpoint::new();
            let runtime = runtime_with_options(
                &[&endpoint.instance],
                OpenCodeRuntimeOptions {
                    request_timeout_ms: Some(5.0),
                    ..Default::default()
                },
            );
            let (fork, update) = permission_update(&mut endpoint, &runtime, None).await;
            advance(Duration::from_millis(25)).await;
            assert!(!fork.is_finished());
            assert!(!update.signal.aborted());
            assert!(endpoint.requests.try_recv().is_err());
            update.child();
            assert_eq!(fork.await.unwrap().unwrap(), CHILD);
            runtime.shutdown().await;
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn deletes_the_child_and_preserves_cancellation_during_the_permission_update() {
    LocalSet::new()
        .run_until(async {
            let mut endpoint = ForkEndpoint::new();
            let runtime = runtime(&[&endpoint.instance]);
            let caller = AbortSignal::new();
            let (fork, update) =
                permission_update(&mut endpoint, &runtime, Some(caller.clone())).await;
            cancel(&caller);
            let deletion = endpoint.delete_child().await;
            assert!(update.signal.aborted());
            deletion.success(json!(true));
            assert_eq!(fork.await.unwrap().unwrap_err().to_string(), CANCELLED);
            update.settle(Err(error("Error", "update transport closed")));
            assert!(endpoint.requests.try_recv().is_err());
            runtime.shutdown().await;
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn deletes_the_child_when_a_successful_permission_update_races_admission_cancellation() {
    LocalSet::new()
        .run_until(async {
            let mut endpoint = ForkEndpoint::new();
            let runtime = runtime(&[&endpoint.instance]);
            let caller = AbortSignal::new();
            let (fork, update) =
                permission_update(&mut endpoint, &runtime, Some(caller.clone())).await;
            update.child();
            cancel(&caller);
            endpoint.delete_child().await.success(json!(true));
            assert_eq!(fork.await.unwrap().unwrap_err().to_string(), CANCELLED);
            assert!(endpoint.requests.try_recv().is_err());
            runtime.shutdown().await;
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn deletes_the_forked_session_when_the_permission_update_fails() {
    LocalSet::new()
        .run_until(async {
            let mut endpoint = ForkEndpoint::new();
            let runtime = runtime(&[&endpoint.instance]);
            let (fork, update) = permission_update(&mut endpoint, &runtime, None).await;
            update.fail("update rejected");
            let deletion = endpoint.delete_child().await;
            assert_eq!(deletion.parameters["directory"], "/project");
            deletion.success(json!(true));
            assert_fork_failure(fork.await.unwrap().unwrap_err(), "update rejected");
            assert!(endpoint.requests.try_recv().is_err());
            runtime.shutdown().await;
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn does_not_touch_session_update_when_no_permission_mode_is_given() {
    LocalSet::new()
        .run_until(async {
            let mut endpoint = ForkEndpoint::new();
            let runtime = runtime(&[&endpoint.instance]);
            let fork = spawn_fork(&runtime, OpenCodeForkOptions::default(), None);
            endpoint.request(OpenCodeRequest::SessionFork).await.child();
            assert_eq!(
                timeout(Duration::from_millis(25), fork)
                    .await
                    .unwrap()
                    .unwrap()
                    .unwrap(),
                CHILD
            );
            assert!(endpoint.requests.try_recv().is_err());
            runtime.shutdown().await;
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn retains_the_forked_session_deletion_when_the_endpoint_dies_and_replays_it_on_the_replacement()
 {
    LocalSet::new()
        .run_until(async {
            let mut first = ForkEndpoint::new();
            let mut second = ForkEndpoint::new();
            let runtime = runtime(&[&first.instance, &second.instance]);
            let (fork, update) = permission_update(&mut first, &runtime, None).await;
            update.settle(Err(error("Error", "server gone")));
            first
                .delete_child()
                .await
                .settle(Err(error("Error", "dead endpoint")));
            assert_fork_failure(fork.await.unwrap().unwrap_err(), "server gone");
            let mut retired = first.exit(&runtime).await;
            runtime.get_client().await.unwrap();
            let retry = second.delete_child().await;
            assert_eq!(retry.parameters["directory"], "/project");
            retry.success(json!(true));
            runtime.shutdown().await;
            assert!(retired.try_recv().is_err());
            assert!(second.requests.try_recv().is_err());
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn retains_an_explicit_fork_discard_and_replays_it_on_a_replacement_endpoint() {
    LocalSet::new()
        .run_until(async {
            let mut first = ForkEndpoint::new();
            let mut second = ForkEndpoint::new();
            let runtime = runtime(&[&first.instance, &second.instance]);
            runtime.get_client().await.unwrap();
            let discard = spawn_local({
                let runtime = runtime.clone();
                async move { runtime.discard_session(CHILD, Some("/project")).await }
            });
            first
                .delete_child()
                .await
                .settle(Err(error("Error", "dead endpoint")));
            discard.await.unwrap();
            let mut retired = first.exit(&runtime).await;
            runtime.get_client().await.unwrap();
            let retry = second.delete_child().await;
            assert_eq!(
                json!(retry.parameters),
                json!({"sessionID":CHILD,"directory":"/project"})
            );
            retry.success(json!(true));
            runtime.shutdown().await;
            assert!(retired.try_recv().is_err());
            assert!(second.requests.try_recv().is_err());
        })
        .await;
}
