use crate::{remote_fault_test, support::remote_faults};

use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    time::Duration,
};

use async_trait::async_trait;
use futures::poll;
use garcon_agents_common::shared::single_query_control::{
    SingleQueryControlOptions, with_single_query_control,
};
use garcon_base::errors::{SharedDiagnosticError, abort_error_with_message};
use garcon_contract::chat_modes::ThinkingMode;
use garcon_interface::{
    abort_signal::AbortSignal,
    errors::{AgentDeliveryOutcome, AgentIntegrationError, AgentIntegrationErrorCode},
    execution_runtime::{
        ExecutionProjectInspectRequest, ExecutorAvailability, ResolveFileMentionsRequest,
    },
    resources::ExecutorResult,
    services::{AgentSingleQuery, AgentSingleQueryRequest},
};
use garcon_interface::{
    diagnostics::error_metadata, errors::executor_disconnect::as_agent_call_error,
};
use garcon_js::Number;
use garcon_link::rpc::{ExecutorRpc, RpcTimeout};
use garcon_remote_client::executor_manager_ports::BindReverseRequests;
use remote_faults::{
    assert_unknown, context, in_both_directions, in_both_directions_with_ports,
    in_both_directions_with_reverse_requests, resume, start,
};
use serde_json::json;
use tokio::sync::oneshot;

type ObservedTimeouts = Rc<RefCell<Vec<(String, RpcTimeout)>>>;

fn observe_deadlines() -> (BindReverseRequests, ObservedTimeouts) {
    let calls = Rc::new(RefCell::new(Vec::new()));
    let observed = calls.clone();
    let bind = Rc::new(move |rpc: Rc<ExecutorRpc>| {
        let observed = observed.clone();
        rpc.set_test_before_call(Rc::new(move |method, options| {
            if matches!(
                method.as_str(),
                "execution.start" | "execution.resume" | "compaction.compact" | "singleQuery.run"
            ) {
                observed
                    .borrow_mut()
                    .push((method.to_string(), options.timeout));
            }
        }));
    });
    (bind, calls)
}

remote_fault_test! {
async fn start_resume_and_compaction_keep_provider_outcomes_without_an_implicit_deadline() {
    let (bind, calls) = observe_deadlines();
    in_both_directions_with_reverse_requests(bind, async |fixture| {
        let integration = fixture.integration().await;
        for method in ["execution.start", "execution.resume", "compaction.compact"] {
            for scenario in ["success", "failure", "deadline"] {
                let ctx = context(&integration, &fixture.project, &format!("{method}-{scenario}")).await;
                let (entered, entry) = oneshot::channel();
                let (release, wait) = oneshot::channel();
                fixture.provider.launch_pause.set(Some((entered, wait)));
                fixture.provider.ignore_launch_cancellation.set(scenario == "deadline");
                if scenario == "failure" {
                    fixture.provider.launch_error.set(Some("Synthetic native launch failure".into()));
                }
                let timeout = (scenario == "deadline").then_some(200.0);
                let options = timeout.map(|timeout_ms| garcon_interface::resources::ExecutorCallOptions {
                    timeout_ms: Some(timeout_ms), ..Default::default()
                });
                calls.borrow_mut().clear();
                let mut launch = Box::pin(match method {
                    "execution.start" => integration.execution.start(start(ctx), options),
                    "execution.resume" => integration.execution.resume(resume(ctx), options),
                    "compaction.compact" => integration.compaction.as_ref().unwrap().compact(resume(ctx), options),
                    _ => unreachable!(),
                });
                tokio::select! {
                    early = &mut launch => panic!("launch settled before the provider entered: {early:?}"),
                    entered = entry => { entered.unwrap(); }
                }
                let observed = calls.take();
                let [(name, deadline)] = observed.as_slice() else { panic!("expected one dispatched launch"); };
                assert_eq!(name, method);
                let aborted = fixture.provider.aborts.get();
                match scenario {
                    "deadline" => {
                        assert!(matches!(deadline, RpcTimeout::Milliseconds(200)));
                        assert_unknown(launch.await.unwrap_err().as_ref());
                        release.send(()).unwrap();
                        while fixture.provider.aborts.get() == aborted {
                            tokio::time::sleep(Duration::from_millis(1)).await;
                        }
                        fixture.round_trip().await;
                        assert_eq!(fixture.provider.aborts.get(), aborted + 1);
                    }
                    "success" => {
                        assert!(matches!(deadline, RpcTimeout::None));
                        release.send(()).unwrap();
                        assert_eq!(launch.await.unwrap().kind, garcon_interface::execution_v5::AgentExecutionKind::Execution);
                        assert_eq!(fixture.provider.aborts.get(), aborted);
                    }
                    _ => {
                        assert!(matches!(deadline, RpcTimeout::None));
                        release.send(()).unwrap();
                        let error = launch.await.unwrap_err();
                        let error = error.downcast_ref::<AgentIntegrationError>().unwrap();
                        assert_eq!(error.code, AgentIntegrationErrorCode::PROVIDER_FAILURE);
                        assert_eq!(error.message, "Synthetic native launch failure");
                        assert_eq!(fixture.provider.aborts.get(), aborted);
                    }
                }
                assert_eq!(fixture.client.availability(), ExecutorAvailability::Ready);
            }
        }
        assert_eq!(fixture.provider.launches.get(), 9);
    }).await;
}
}

remote_fault_test! {
async fn offline_facades_return_definite_errors_asynchronously() {
    in_both_directions(async |fixture| {
        let integration = fixture.integration().await;
        let binding = context(&integration, &fixture.project, "offline")
            .await
            .producer_binding;
        let projects = fixture.client.get_project_service(None).await.unwrap();
        fixture.client.dispose().await.unwrap();
        for error in [
            integration
                .execution
                .running_sessions(None)
                .await
                .unwrap_err(),
            integration
                .producers
                .close(binding, None)
                .await
                .unwrap_err(),
            projects
                .inspect(
                    ExecutionProjectInspectRequest {
                        project_path: fixture.project.clone(),
                        include_git_repository: None,
                    },
                    None,
                )
                .await
                .unwrap_err(),
            projects
                .resolve_file_mentions(
                    ResolveFileMentionsRequest {
                        project_path: fixture.project.clone(),
                        command: "@file".into(),
                    },
                    None,
                )
                .await
                .unwrap_err(),
        ] {
            assert_eq!(
                as_agent_call_error(error.as_ref()).unwrap().outcome,
                AgentDeliveryOutcome::NotDispatched
            );
        }
    })
    .await;
}
}

struct QueryPause {
    setup_entered: oneshot::Sender<()>,
    setup: oneshot::Receiver<()>,
    entered: oneshot::Sender<()>,
    result: oneshot::Receiver<String>,
}

#[derive(Default)]
struct Query {
    calls: Cell<usize>,
    pause: Cell<Option<QueryPause>>,
}

#[derive(Default)]
struct CancelledQuery {
    started: Cell<Option<oneshot::Sender<()>>>,
    result: Cell<Option<oneshot::Sender<(String, String)>>>,
}

#[async_trait(?Send)]
impl AgentSingleQuery for CancelledQuery {
    async fn run(&self, request: AgentSingleQueryRequest) -> ExecutorResult<String> {
        self.started.take().unwrap().send(()).unwrap();
        request.signal.token().cancelled().await;
        let error = request.signal.throw_if_aborted().unwrap_err();
        let metadata = error_metadata(error.as_ref());
        self.result
            .take()
            .unwrap()
            .send((metadata.name.into(), error.to_string()))
            .unwrap();
        Err(error)
    }

    fn runs_tools_without_permission(&self) -> bool {
        false
    }
}

remote_fault_test! {
async fn a_remote_single_query_cancels_with_the_workers_default_abort_reason() {
    let (bind, _) = observe_deadlines();
    in_both_directions_with_ports(
        bind,
        |_, integration| {
            let query = Rc::new(CancelledQuery::default());
            integration.single_query = Some(query.clone());
            query
        },
        async |fixture, query| {
            let integration = fixture.integration().await;
            let (started, entered) = oneshot::channel();
            let (result, observed) = oneshot::channel();
            query.started.set(Some(started));
            query.result.set(Some(result));
            let caller = AbortSignal::new();
            let mut calling = Box::pin(integration.single_query.as_ref().unwrap().run(
                AgentSingleQueryRequest {
                    prompt: "synthetic query".into(),
                    model: "fixture".into(),
                    thinking_mode: ThinkingMode::None,
                    settings: integration.settings.defaults().unwrap(),
                    endpoint: None,
                    signal: caller.clone(),
                    timeout_ms: None,
                },
            ));
            tokio::select! {
                early = &mut calling => panic!("single query settled before the worker entered: {early:?}"),
                started = entered => started.unwrap(),
            }
            caller.abort(SharedDiagnosticError::from_diagnostic(abort_error_with_message("Stopped")));
            let error = calling.await.unwrap_err();
            assert_unknown(error.as_ref());
            assert_eq!(error.to_string(), "The request was cancelled after it was sent to the executor.");
            assert_eq!(observed.await.unwrap(), ("AbortError".into(), "The operation was aborted.".into()));
        },
    )
    .await;
}
}

#[async_trait(?Send)]
impl AgentSingleQuery for Query {
    async fn run(&self, request: AgentSingleQueryRequest) -> ExecutorResult<String> {
        self.calls.set(self.calls.get() + 1);
        assert_eq!(request.timeout_ms, Some(Number(1_000.0)));
        let pause = self.pause.take().unwrap();
        pause.setup_entered.send(()).unwrap();
        pause.setup.await.unwrap();
        let timeout = json!(1_000);
        with_single_query_control(
            SingleQueryControlOptions {
                signal: Some(request.signal),
                timeout_ms: Some(&timeout),
            },
            |_| async move {
                pause.entered.send(()).unwrap();
                Ok(pause.result.await.unwrap())
            },
        )
        .await
    }
    fn runs_tools_without_permission(&self) -> bool {
        false
    }
}

remote_fault_test! {
async fn single_query_preserves_the_provider_result_and_timeout_after_setup() {
    let (bind, calls) = observe_deadlines();
    in_both_directions_with_ports(
        bind,
        |_, integration| {
            let query = Rc::new(Query::default());
            integration.single_query = Some(query.clone());
            query
        },
        async |fixture, query| {
            let integration = fixture.integration().await;
            for times_out in [false, true] {
                let (setup_entered, setup_started) = oneshot::channel();
                let (setup, setup_released) = oneshot::channel();
                let (entered, running) = oneshot::channel();
                let (result, finished) = oneshot::channel();
                query.pause.set(Some(QueryPause {
                    setup_entered,
                    setup: setup_released,
                    entered,
                    result: finished,
                }));
                let mut calling = Box::pin(integration.single_query.as_ref().unwrap().run(
                    AgentSingleQueryRequest {
                        prompt: "synthetic query".into(),
                        model: "fixture".into(),
                        thinking_mode: ThinkingMode::None,
                        settings: integration.settings.defaults().unwrap(),
                        endpoint: None,
                        signal: Default::default(),
                        timeout_ms: Some(Number(1_000.0)),
                    },
                ));
                assert!(poll!(&mut calling).is_pending());
                setup_started.await.unwrap();
                let observed = calls.take();
                let [(name, RpcTimeout::Milliseconds(31_000))] = observed.as_slice() else {
                    panic!("expected a transport deadline with grace around provider setup");
                };
                assert_eq!(name, "singleQuery.run");
                tokio::time::sleep(Duration::from_millis(1_050)).await;
                assert!(poll!(&mut calling).is_pending());
                setup.send(()).unwrap();
                running.await.unwrap();
                if times_out {
                    let error = calling.await.unwrap_err();
                    let error = error.downcast_ref::<AgentIntegrationError>().unwrap();
                    assert_eq!(error.code, AgentIntegrationErrorCode::TIMEOUT);
                    assert!(error.retryable);
                } else {
                    result.send("completed".into()).unwrap();
                    assert_eq!(calling.await.unwrap(), "completed");
                }
            }
            assert_eq!(query.calls.get(), 2);
        },
    )
    .await;
}
}
