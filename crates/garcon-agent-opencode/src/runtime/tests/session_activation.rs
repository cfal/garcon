use std::{
    cell::{Cell, RefCell},
    rc::{Rc, Weak},
};

use async_trait::async_trait;
use garcon_interface::{execution::AgentExecutionAdmission, resources::ExecutorResult};
use garcon_js::Clock;
use serde_json::{Value, json};
use tokio::{sync::oneshot, task::LocalSet};
use tokio_util::sync::CancellationToken;

use super::{
    abort::{HeldReply, Published, called, calls, completion, next_request, response, wait_for},
    *,
};

type Order = Rc<RefCell<Vec<&'static str>>>;

struct StartAdmission {
    signal: CancellationToken,
    order: Order,
    failure: Option<&'static str>,
}

#[async_trait(?Send)]
impl AgentExecutionAdmission for StartAdmission {
    fn signal(&self) -> &CancellationToken {
        &self.signal
    }

    async fn mark_started(&self) -> ExecutorResult<()> {
        self.order.borrow_mut().push("started");
        match self.failure {
            Some(message) => Err(error("Error", message)),
            None => Ok(()),
        }
    }
}

struct Starting {
    instance: InstanceFixture,
    runtime: Rc<OpenCodeRuntime>,
    activations: Rc<Cell<usize>>,
    request: OpenCodeStartRequest,
    prompt: HeldReply,
}

fn starting(
    instance: InstanceFixture,
    order: &Order,
    admission: Option<StartAdmission>,
) -> (Starting, oneshot::Sender<Value>) {
    let prompt = HeldReply::install(&instance.client.prompt_reply);
    let (created, wait_created) = oneshot::channel();
    instance.client.create.replace(Some(wait_created));
    let runtime = runtime(&[&instance]);
    let activations = Rc::new(Cell::new(0));
    let published = Published::default();
    let mut request = published.start("run-default");
    request.on_session_activated = Some(Rc::new({
        let activations = activations.clone();
        let order = order.clone();
        move |_| {
            order.borrow_mut().push("activated");
            activations.set(activations.get() + 1);
        }
    }));
    request.execution.execution_admission =
        admission.map(|admission| Rc::new(admission) as Rc<dyn AgentExecutionAdmission>);
    (
        Starting {
            instance,
            runtime,
            activations,
            request,
            prompt,
        },
        created,
    )
}

#[tokio::test(start_paused = true)]
async fn activates_after_admission_and_before_prompt_dispatch() {
    LocalSet::new()
        .run_until(async {
            let order: Order = Rc::new(RefCell::new(Vec::new()));
            let instance = InstanceFixture::new(true);
            {
                let order = order.clone();
                instance
                    .client
                    .on_request
                    .replace(Some(Rc::new(move |operation| {
                        if operation == OpenCodeRequest::SessionPrompt {
                            order.borrow_mut().push("prompt");
                        }
                    })));
            }
            let (starting, created) = starting(
                instance,
                &order,
                Some(StartAdmission {
                    signal: CancellationToken::new(),
                    order: order.clone(),
                    failure: None,
                }),
            );
            created.send(json!({"id": "session-1"})).unwrap();
            let Starting {
                mut instance,
                runtime,
                request,
                prompt: _prompt,
                ..
            } = starting;

            let agent_session_id = runtime.start_session(request).await.unwrap();
            next_request(&mut instance, OpenCodeRequest::SessionCreate).await;
            next_request(&mut instance, OpenCodeRequest::SessionPrompt).await;

            assert_eq!(agent_session_id, "session-1");
            assert_eq!(*order.borrow(), ["started", "activated", "prompt"]);
            runtime.shutdown().await;
        })
        .await;
}

#[derive(Default)]
struct RuntimeReadingClock {
    runtime: RefCell<Weak<OpenCodeRuntime>>,
    reads: Cell<usize>,
}

impl Clock for RuntimeReadingClock {
    fn now_ms(&self) -> i64 {
        if let Some(runtime) = self.runtime.borrow().upgrade() {
            runtime.running_sessions();
            self.reads.set(self.reads.get() + 1);
        }
        1000
    }
}

#[tokio::test(start_paused = true)]
async fn a_clock_that_reads_the_runtime_stamps_a_new_session() {
    LocalSet::new()
        .run_until(async {
            let instance = InstanceFixture::new(true);
            let _prompt = HeldReply::install(&instance.client.prompt_reply);
            let (created, wait_created) = oneshot::channel();
            instance.client.create.replace(Some(wait_created));
            let clock = Rc::new(RuntimeReadingClock::default());
            let runtime = runtime_with_options(
                &[&instance],
                OpenCodeRuntimeOptions {
                    clock: Some(clock.clone()),
                    ..Default::default()
                },
            );
            clock.runtime.replace(Rc::downgrade(&runtime));
            let published = Published::default();
            let request = published.start("run-default");
            created.send(json!({"id": "session-1"})).unwrap();

            assert_eq!(runtime.start_session(request).await.unwrap(), "session-1");
            assert!(runtime.is_running("session-1"));
            assert!(clock.reads.get() > 0);
            runtime.shutdown().await;
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn start_dispatches_a_held_prompt_before_returning_the_session() {
    LocalSet::new()
        .run_until(async {
            let (starting, created) = starting(InstanceFixture::new(true), &Rc::default(), None);
            let Starting {
                instance,
                runtime,
                request,
                prompt: _prompt,
                ..
            } = starting;
            created.send(json!({"id": "session-1"})).unwrap();

            assert_eq!(runtime.start_session(request).await.unwrap(), "session-1");
            assert_eq!(
                called(&[&instance.client], OpenCodeRequest::SessionPrompt),
                1
            );
            assert!(
                !runtime.endpoint.idle(),
                "the held prompt owns the request lease"
            );

            runtime.shutdown().await;
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn an_immediately_answered_prompt_completes_after_the_start_returns() {
    LocalSet::new()
        .run_until(async {
            let instance = InstanceFixture::new(true);
            instance.client.prompt.replace(Some(response(&completion(
                "assistant-a",
                "user-a",
                None,
            ))));
            let runtime = runtime(&[&instance]);
            let published = Published::default();

            runtime
                .start_session(published.start("run-a"))
                .await
                .unwrap();

            assert_eq!(
                called(&[&instance.client], OpenCodeRequest::SessionPrompt),
                1
            );
            assert!(
                !runtime.routes.idle(),
                "the completion waits at the prompt request await"
            );
            assert!(runtime.is_running("new-session"));
            published.assert_empty();

            wait_for(|| runtime.routes.idle()).await;
            assert!(!runtime.is_running("new-session"));
            published.assert_finished_without_final_response("run-a");
            runtime.shutdown().await;
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn deletes_the_unannounced_session_when_start_fails_before_activation() {
    LocalSet::new()
        .run_until(async {
            let (starting, created) = starting(
                InstanceFixture::new(true),
                &Rc::default(),
                Some(StartAdmission {
                    signal: CancellationToken::new(),
                    order: Rc::default(),
                    failure: Some("execution admission closed"),
                }),
            );
            created.send(json!({"id": "session-1"})).unwrap();
            let Starting {
                instance,
                runtime,
                activations,
                request,
                prompt: _prompt,
                ..
            } = starting;

            let failure = runtime.start_session(request).await.unwrap_err();
            assert_eq!(failure.to_string(), "execution admission closed");
            assert_eq!(activations.get(), 0);
            let client: &Client = &instance.client;
            assert_eq!(called(&[client], OpenCodeRequest::SessionPrompt), 0);
            assert_eq!(called(&[client], OpenCodeRequest::SessionDelete), 1);
            let deleted = calls(&[client]).remove(1).1;
            assert_eq!(deleted["sessionID"], "session-1");
            runtime.shutdown().await;
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn shutdown_does_not_close_the_client_inline_when_native_work_is_empty() {
    LocalSet::new()
        .run_until(async {
            let instance = InstanceFixture::new(true);
            let runtime = runtime(&[&instance]);
            runtime.get_client().await.unwrap();

            let shutdown = runtime.shutdown();
            assert_eq!(instance.closed.get(), 0);
            assert!(runtime.get_client_if_initialized().is_some());

            shutdown.await;
            assert_eq!(instance.closed.get(), 1);
            assert!(runtime.get_client_if_initialized().is_none());
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn fences_session_activation_when_shutdown_crosses_session_creation() {
    LocalSet::new()
        .run_until(async {
            let (starting, created) = starting(InstanceFixture::new(true), &Rc::default(), None);
            let Starting {
                mut instance,
                runtime,
                activations,
                request,
                prompt: _prompt,
                ..
            } = starting;
            let closed = instance.closed.clone();
            let start = spawn_local({
                let runtime = runtime.clone();
                async move { runtime.start_session(request).await }
            });
            next_request(&mut instance, OpenCodeRequest::SessionCreate).await;
            let client: &Client = &instance.client;

            let shutdown = runtime.shutdown();
            wait_for(|| runtime.get_client_if_initialized().is_none()).await;
            created.send(json!({"id": "session-1"})).unwrap();
            assert_eq!(
                start.await.unwrap().unwrap_err().to_string(),
                "OpenCode server process was retired while the request was in flight"
            );
            shutdown.await;
            assert_eq!(activations.get(), 0);
            assert_eq!(called(&[client], OpenCodeRequest::SessionPrompt), 0);
            assert_eq!(called(&[client], OpenCodeRequest::SessionDelete), 0);
            assert!(!runtime.is_running("session-1"));
            assert_eq!(closed.get(), 1);
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn stop_during_delivery_admission_never_dispatches_a_prompt_or_interrupt() {
    LocalSet::new()
        .run_until(async {
            let instance = InstanceFixture::new(true);
            let runtime = runtime(&[&instance]);
            let provider = super::abort::stream_for(&instance);
            super::abort::connect(&provider);
            let (entered, wait_entered) = oneshot::channel();
            let (release, wait_release) = oneshot::channel();
            let admission = Rc::new(Admission {
                signal: CancellationToken::new(),
                entered: RefCell::new(Some(entered)),
                resume: RefCell::new(Some(wait_release)),
            });
            let published = Published::default();
            let mut start = published.start("held");
            start.execution.execution_admission = Some(admission);
            let resume = spawn_local({
                let runtime = runtime.clone();
                async move {
                    runtime
                        .run_turn(OpenCodeResumeRequest {
                            agent_session_id: "held-session".into(),
                            start,
                        })
                        .await
                }
            });
            wait_entered.await.unwrap();
            assert!(runtime.abort("held-session").await);
            release.send(()).unwrap();
            assert!(resume.await.unwrap().is_err());
            assert_eq!(
                called(&[&instance.client], OpenCodeRequest::SessionAbort),
                0
            );
            assert_eq!(
                called(&[&instance.client], OpenCodeRequest::SessionPrompt),
                0
            );
            published.assert_terminal("held", None);
            runtime.shutdown().await;
        })
        .await;
}

struct HeldAdmission {
    signal: CancellationToken,
    release: oneshot::Sender<()>,
    turn: LocalBoxFuture<'static, ExecutorResult<()>>,
}

async fn hold_resume(runtime: &Rc<OpenCodeRuntime>) -> ExecutorResult<HeldAdmission> {
    let (entered, waiting) = oneshot::channel();
    let (release, resume) = oneshot::channel();
    let signal = CancellationToken::new();
    let mut start = request(|_| {});
    start.execution.execution_admission = Some(Rc::new(Admission {
        signal: signal.clone(),
        entered: RefCell::new(Some(entered)),
        resume: RefCell::new(Some(resume)),
    }));
    let owner = runtime.clone();
    let mut turn = async move {
        owner
            .run_turn(OpenCodeResumeRequest {
                agent_session_id: "held".into(),
                start,
            })
            .await
    }
    .boxed_local();
    tokio::select! {
        result=waiting=>result?,
        _=&mut turn=>return Err(error("Error","Resume finished before admission")),
    }
    Ok(HeldAdmission {
        signal,
        release,
        turn,
    })
}

#[tokio::test(start_paused = true)]
async fn admission_drop_releases_the_session_route_and_waiter() -> ExecutorResult<()> {
    LocalSet::new()
        .run_until(async {
            let endpoint = InstanceFixture::new(true);
            let runtime = runtime(&[&endpoint]);
            drop(hold_resume(&runtime).await?);
            let session = runtime
                .session("held")
                .ok_or_else(|| error("Error", "Missing session"))?;
            assert_eq!(session.borrow().status, SessionStatus::Completed);
            assert!(runtime.routes.idle());
            assert!(runtime.take_waiter("held").is_none());
            runtime.shutdown().await;
            Ok(())
        })
        .await
}

#[tokio::test(start_paused = true)]
async fn admission_refuses_delivery_while_abort_is_starting() -> ExecutorResult<()> {
    LocalSet::new()
        .run_until(async {
            let mut endpoint = InstanceFixture::new(true);
            let runtime = runtime(&[&endpoint]);
            let mut held = hold_resume(&runtime).await?;
            let abort = runtime.abort("held");
            assert!(held.release.send(()).is_ok());
            assert!(matches!(
                futures::poll!(&mut held.turn),
                std::task::Poll::Ready(Err(_))
            ));
            assert!(endpoint.requests.try_recv().is_err());
            abort.await;
            runtime.shutdown().await;
            Ok(())
        })
        .await
}

#[tokio::test(start_paused = true)]
async fn admission_failure_cannot_take_the_successor_waiter() -> ExecutorResult<()> {
    LocalSet::new()
        .run_until(async {
            let endpoint = InstanceFixture::new(true);
            let runtime = runtime(&[&endpoint]);
            let held = hold_resume(&runtime).await?;
            held.signal.cancel();
            assert!(runtime.abort("held").await);
            let successor = hold_resume(&runtime).await?;
            assert!(held.release.send(()).is_ok());
            assert!(held.turn.await.is_err());
            assert!(runtime.state.borrow().turn_waiters.contains_key("held"));
            drop(successor);
            runtime.shutdown().await;
            Ok(())
        })
        .await
}
