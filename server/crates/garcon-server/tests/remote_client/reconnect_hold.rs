//! Producer-close and dispatch-deadline cases from
//! server/legacy/server/remote/__tests__/reconnect-hold.test.ts.

use crate::{remote_fault_test, support::remote_faults};

use std::{
    cell::{Cell, RefCell},
    collections::HashSet,
    rc::Rc,
    time::Duration,
};

use async_trait::async_trait;
use futures::poll;
use garcon_agents_common::execution::runtime_events::AgentRuntimeEvent;
use garcon_base::{
    executor_disconnect::{EXECUTOR_DISCONNECTED_BEFORE_START, as_agent_call_error},
    interactive_deadline::read_before,
};
use garcon_contract::chat_modes::{PermissionMode, ThinkingMode};
use garcon_execution::executor_manager_ports::BindReverseRequests;
use garcon_interface::{
    errors::AgentDeliveryOutcome,
    execution::{
        AgentSessionConfiguration, AgentSessionConfigurationUpdate,
        AgentSessionConfigurationUpdates,
    },
    execution_runtime::{ExecutionProjectInspectRequest, ExecutorAvailability},
    producer::{
        AgentLaunchOutcome, AgentProducerControlEvent, AgentProducerEvent,
        AgentProducerNotificationEvent,
    },
    resources::{ExecutorCallOptions, ExecutorResult},
    services::{AgentSingleQuery, AgentSingleQueryRequest},
};
use garcon_js::performance_now_ms;
use garcon_link::rpc::RpcTimeout;
use remote_faults::{
    Fixture, FrozenTime, NativeProvider, assert_unknown, assistant_row, cancelled, context,
    in_both_directions, in_both_directions_with_grace, in_both_directions_with_ports,
    in_both_directions_with_provider, in_both_directions_with_reverse_requests, start,
};
use tokio::{
    sync::{mpsc, oneshot},
    time::{Instant, advance},
};
use tokio_util::sync::CancellationToken;

// Allows real redial before the barrier, and stays below link liveness
// when the remaining time is advanced on the fresh replacement session.
const LOST_CALL_DEADLINE: Duration = Duration::from_secs(12);

fn inspect(fixture: &Fixture) -> ExecutionProjectInspectRequest {
    ExecutionProjectInspectRequest {
        project_path: fixture.project.clone(),
        include_git_repository: None,
    }
}

fn observe_timeouts(method: &'static str) -> (BindReverseRequests, Rc<RefCell<Vec<RpcTimeout>>>) {
    let timeouts = Rc::new(RefCell::new(Vec::new()));
    let bind = Rc::new({
        let timeouts = timeouts.clone();
        move |rpc: Rc<garcon_link::rpc::ExecutorRpc>| {
            let timeouts = timeouts.clone();
            rpc.set_test_before_call(Rc::new(move |actual, options| {
                if method == actual {
                    timeouts.borrow_mut().push(options.timeout);
                }
            }));
        }
    });
    (bind, timeouts)
}

fn disconnect_before_call(method: &'static str) -> BindReverseRequests {
    let retired = Rc::new(RefCell::new(HashSet::new()));
    Rc::new(move |rpc| {
        let rpc_weak = Rc::downgrade(&rpc);
        let retired = retired.clone();
        rpc.set_test_before_call(Rc::new(move |actual, _| {
            if actual == method {
                let rpc = rpc_weak.upgrade().unwrap();
                if retired
                    .borrow_mut()
                    .insert(rpc.transport.peer_runtime_id.clone())
                {
                    rpc.transport.close(None);
                }
            }
        }));
    })
}

#[derive(Default)]
struct Query(Cell<usize>);

#[async_trait(?Send)]
impl AgentSingleQuery for Query {
    async fn run(&self, _: AgentSingleQueryRequest) -> ExecutorResult<String> {
        self.0.set(self.0.get() + 1);
        Ok("query result".into())
    }

    fn runs_tools_without_permission(&self) -> bool {
        false
    }
}

remote_fault_test! {
async fn calls_made_while_the_executor_reconnects_complete_on_the_replacement_session() {
    in_both_directions_with_provider(
        |_, integration| {
            let query = Rc::new(Query::default());
            integration.single_query = Some(query.clone());
            query
        },
        async |fixture, native_query| {
            let projects = fixture.client.get_project_service(None).await.unwrap();
            let integration = fixture.integration().await;
            let (old, description) = fixture.hold_primary_replacement().await;
            let mut sent_inspect = fixture
                .from_controller
                .observe("request", "projects.inspect");
            let mut sent_running = fixture
                .from_controller
                .observe("request", "execution.runningSessions");
            let mut sent_query = fixture
                .from_controller
                .observe("request", "singleQuery.run");
            let mut inspected = Box::pin(projects.inspect(inspect(fixture), None));
            let mut running = Box::pin(integration.execution.running_sessions(None));
            let mut queried = Box::pin(integration.single_query.as_ref().unwrap().run(
                AgentSingleQueryRequest {
                    prompt: "Synthetic query".into(),
                    model: "fixture".into(),
                    thinking_mode: ThinkingMode::None,
                    settings: integration.settings.defaults().unwrap(),
                    endpoint: None,
                    timeout_ms: None,
                    signal: Default::default(),
                },
            ));
            assert!(poll!(&mut inspected).is_pending());
            assert!(poll!(&mut running).is_pending());
            assert!(poll!(&mut queried).is_pending());
            assert_eq!(native_query.0.get(), 0);
            description.release();
            let (inspected, running, queried) = tokio::join!(inspected, running, queried);
            inspected.unwrap();
            assert!(running.unwrap().is_empty());
            assert_eq!(queried.unwrap(), "query result");
            let replacement = fixture.controller.current().unwrap().id.clone();
            assert_ne!(old, replacement);
            for sent in [&mut sent_inspect, &mut sent_running, &mut sent_query] {
                assert_eq!(sent.recv().await.unwrap().session.id, replacement);
                assert!(sent.try_recv().is_err());
            }
            assert_eq!(native_query.0.get(), 1);
            assert_eq!(fixture.client.availability(), ExecutorAvailability::Ready);
        },
    )
    .await;
}
}

remote_fault_test! {
async fn a_binding_closed_while_the_executor_reconnects_closes_on_the_replacement_session_and_stops_its_turn() {
    let (bind, timeouts) = observe_timeouts("producers.close");
    in_both_directions_with_ports(bind, NativeProvider::install, async |fixture, native| {
        let integration = fixture.integration().await;
        let ctx = context(&integration, &fixture.project, "held-close").await;
        let binding = ctx.producer_binding.clone();
        integration.execution.start(start(ctx), None).await.unwrap();
        let (old, description) = fixture.hold_primary_replacement().await;
        let mut sent = fixture
            .from_controller
            .observe("request", "producers.close");
        let mut closing = Box::pin(integration.producers.close(binding.clone(), None));
        assert!(poll!(&mut closing).is_pending());
        assert!(sent.try_recv().is_err());
        assert_eq!(native.aborts.get(), 0);
        description.release();
        closing.await.unwrap();
        fixture.ready_after(Some(&old)).await;
        let close = sent.recv().await.unwrap();
        assert_eq!(close.session.id, fixture.controller.current().unwrap().id);
        assert_eq!(
            close.body["request"],
            serde_json::to_value(binding).unwrap()
        );
        assert!(sent.try_recv().is_err());
        assert_eq!(native.aborts.get(), 1);
        assert_eq!(fixture.client.availability(), ExecutorAvailability::Ready);
        assert!(matches!(timeouts.take().as_slice(), [RpcTimeout::None]));
    })
    .await;
}
}

remote_fault_test! {
async fn a_close_lost_as_it_is_sent_is_sent_again_after_the_reconnect_and_stops_its_turn_once() {
    lost_close(false).await;
}
}

remote_fault_test! {
async fn a_close_whose_reply_is_lost_resolves_after_the_reconnect_without_closing_again() {
    lost_close(true).await;
}
}

async fn lost_close(lose_reply: bool) {
    let (bind, timeouts) = observe_timeouts("producers.close");
    in_both_directions_with_ports(bind, NativeProvider::install, async |fixture, native| {
        let integration = fixture.integration().await;
        let ctx = context(&integration, &fixture.project, "lost-close").await;
        let binding = ctx.producer_binding.clone();
        integration.execution.start(start(ctx), None).await.unwrap();
        let mut sent = fixture
            .from_controller
            .observe("request", "producers.close");
        let mut lost = if lose_reply {
            fixture
                .from_worker
                .disconnect_once("result", "producers.close")
        } else {
            fixture
                .from_controller
                .disconnect_once("request", "producers.close")
        };
        let mut description = fixture.from_worker.hold("result", "executor.describe");
        let mut closing = Box::pin(integration.producers.close(binding, None));
        assert!(poll!(&mut closing).is_pending());
        let old = lost.recv().await.unwrap();
        let replacing = description.recv().await.unwrap();
        drop(description);
        assert_eq!(native.aborts.get(), usize::from(lose_reply));
        assert!(poll!(&mut closing).is_pending());
        replacing.release();
        closing.await.unwrap();
        fixture.ready_after(Some(&old.session.id)).await;
        let original = sent.recv().await.unwrap();
        assert_eq!(original.session.id, old.session.id);
        if !lose_reply {
            let resend = sent.recv().await.unwrap();
            assert_ne!(resend.session.id, original.session.id);
            assert_eq!(resend.body["request"], original.body["request"]);
        }
        fixture.round_trip().await;
        assert!(sent.try_recv().is_err());
        assert_eq!(native.aborts.get(), 1);
        assert!(matches!(timeouts.take().as_slice(), [RpcTimeout::None]));
        let next = context(&integration, &fixture.project, "next-turn").await;
        integration
            .execution
            .start(start(next), None)
            .await
            .unwrap();
        assert_eq!(native.publishers.borrow().len(), 2);
    })
    .await;
}

fn not_dispatched(error: &(dyn std::error::Error + 'static), message: &str) {
    let error = as_agent_call_error(error).unwrap();
    assert_eq!(error.outcome, AgentDeliveryOutcome::NotDispatched);
    assert_eq!(error.message, message);
}

remote_fault_test! {
async fn held_calls_stop_at_their_signal_their_deadline_and_the_reconnect_grace() {
    in_both_directions_with_grace(
        Some(1_000),
        |_, _| (),
        async |fixture, ()| {
            let projects = fixture.client.get_project_service(None).await.unwrap();
            let (old, description) = fixture.hold_primary_replacement().await;
            let mut sent = fixture
                .from_controller
                .observe("request", "projects.inspect");
            let req = ExecutionProjectInspectRequest {
                project_path: fixture.project.clone(),
                include_git_repository: None,
            };
            let signal = CancellationToken::new();
            let mut cancelled = Box::pin(projects.inspect(
                req.clone(),
                Some(ExecutorCallOptions {
                    signal: Some(signal.clone()),
                    ..Default::default()
                }),
            ));
            let mut expired = Box::pin(projects.inspect(
                req.clone(),
                Some(ExecutorCallOptions {
                    timeout_ms: Some(50.0),
                    ..Default::default()
                }),
            ));
            let mut abandoned = Box::pin(projects.inspect(req, None));
            assert!(poll!(&mut cancelled).is_pending());
            assert!(poll!(&mut expired).is_pending());
            assert!(poll!(&mut abandoned).is_pending());
            signal.cancel();
            not_dispatched(
                cancelled.await.unwrap_err().as_ref(),
                "The request was cancelled while the executor reconnected.",
            );
            not_dispatched(
                expired.await.unwrap_err().as_ref(),
                "The executor did not reconnect in time.",
            );
            not_dispatched(abandoned.await.unwrap_err().as_ref(), "Executor is offline");
            assert_eq!(fixture.client.availability(), ExecutorAvailability::Offline);
            assert!(sent.try_recv().is_err());
            description.release();
            fixture.ready_after(Some(&old)).await;
            fixture.round_trip().await;
            assert!(sent.try_recv().is_err());
        },
    )
    .await;
}
}

remote_fault_test! {
async fn a_launch_still_waiting_at_its_dispatch_deadline_is_never_sent() {
    in_both_directions(async |fixture| {
        let integration = fixture.integration().await;
        let ctx = context(&integration, &fixture.project, "expired-launch").await;
        let (old, description) = fixture.hold_primary_replacement().await;
        let mut sent = fixture
            .from_controller
            .observe("request", "execution.start");
        let error = {
            let _time = FrozenTime::new();
            let mut launch = Box::pin(integration.execution.start(
                start(ctx),
                Some(ExecutorCallOptions {
                    dispatch_deadline: Some(performance_now_ms() + 50.0),
                    ..Default::default()
                }),
            ));
            assert!(poll!(&mut launch).is_pending());
            advance(Duration::from_millis(51)).await;
            launch.await.unwrap_err()
        };
        not_dispatched(error.as_ref(), "The executor did not reconnect in time.");
        description.release();
        fixture.ready_after(Some(&old)).await;
        fixture.round_trip().await;
        assert!(sent.try_recv().is_err());
        assert_eq!(fixture.provider.launches.get(), 0);
    })
    .await;
}
}

remote_fault_test! {
async fn a_launch_sent_before_its_dispatch_deadline_is_not_cut_off_at_it() {
    in_both_directions(async |fixture| {
        let integration = fixture.integration().await;
        let ctx = context(&integration, &fixture.project, "past-launch-deadline").await;
        let (_, description) = fixture.hold_primary_replacement().await;
        let _time = FrozenTime::new();
        let (entered, entry) = oneshot::channel();
        let (release, wait) = oneshot::channel();
        fixture.provider.launch_pause.set(Some((entered, wait)));
        let deadline = performance_now_ms() + 1_000.0;
        let mut launching = Box::pin(integration.execution.start(
            start(ctx),
            Some(ExecutorCallOptions {
                dispatch_deadline: Some(deadline),
                ..Default::default()
            }),
        ));
        assert!(poll!(&mut launching).is_pending());
        description.release();
        tokio::select! {
            result = &mut launching => panic!("launch settled before admission: {result:?}"),
            entered = entry => entered.unwrap(),
        };
        assert!(performance_now_ms() < deadline);
        advance(Duration::from_millis(1_050)).await;
        assert!(poll!(&mut launching).is_pending());
        release.send(()).unwrap();
        launching.await.unwrap();
        assert_eq!(fixture.provider.launches.get(), 1);
    })
    .await;
}
}

remote_fault_test! {
async fn a_dispatch_deadline_bounds_only_the_wait_for_a_reconnecting_executor() {
    in_both_directions(async |fixture| {
        let projects = fixture.client.get_project_service(None).await.unwrap();
        let (_, description) = fixture.hold_primary_replacement().await;
        let _time = FrozenTime::new();
        let expired = projects.inspect(
            inspect(fixture),
            Some(ExecutorCallOptions {
                dispatch_deadline: Some(performance_now_ms() - 1.0),
                ..Default::default()
            }),
        );
        let mut waited = Box::pin(projects.inspect(
            inspect(fixture),
            Some(ExecutorCallOptions {
                dispatch_deadline: Some(performance_now_ms() + 50.0),
                ..Default::default()
            }),
        ));
        let mut held = Box::pin(projects.inspect(
            inspect(fixture),
            Some(ExecutorCallOptions {
                timeout_ms: Some(5_000.0),
                ..Default::default()
            }),
        ));
        assert!(poll!(&mut held).is_pending());
        not_dispatched(expired.await.unwrap_err().as_ref(), "The executor did not reconnect in time.");
        assert!(poll!(&mut waited).is_pending());
        advance(Duration::from_millis(51)).await;
        not_dispatched(waited.await.unwrap_err().as_ref(), "The executor did not reconnect in time.");
        assert!(poll!(&mut held).is_pending());
        description.release();
        held.await.unwrap();
    })
    .await;
}
}

remote_fault_test! {
async fn a_read_sent_after_waiting_most_of_its_deadline_for_a_reconnect_still_gets_its_grace_to_answer() {
    in_both_directions(async |fixture| {
        let projects = fixture.client.get_project_service(None).await.unwrap();
        let (_, description) = fixture.hold_primary_replacement().await;
        let _time = FrozenTime::new();
        let mut held_reply = fixture.from_worker.hold("result", "projects.inspect");
        let deadline = performance_now_ms() + 750.0;
        let mut pending =
            Box::pin(projects.inspect(inspect(fixture), Some(read_before(Some(deadline), None))));
        assert!(poll!(&mut pending).is_pending());
        advance(Duration::from_millis(425)).await;
        description.release();
        let reply = tokio::select! {
            result = &mut pending => panic!("inspect settled before its reply: {result:?}"),
            reply = held_reply.recv() => reply.unwrap(),
        };
        advance(Duration::from_millis(375)).await;
        assert!(performance_now_ms() > deadline);
        assert!(poll!(&mut pending).is_pending());
        reply.release();
        pending.await.unwrap();
    })
    .await;
}
}

remote_fault_test! {
async fn a_sent_call_whose_session_is_lost_stops_waiting_for_a_replacement_at_its_dispatch_deadline() {
    in_both_directions(async |fixture| {
        let local = fixture.controller.current().unwrap();
        let projects = fixture.client.get_project_service(None).await.unwrap();
        let mut replies = fixture.from_worker.hold("result", "projects.inspect");
        let mut held_description = fixture.from_worker.hold("result", "executor.describe");
        let mut held = Box::pin(projects.inspect(inspect(fixture), None));
        let expired_at = Instant::now() + LOST_CALL_DEADLINE;
        let mut bounded = Box::pin(projects.inspect(
            inspect(fixture),
            Some(ExecutorCallOptions {
                dispatch_deadline: Some(performance_now_ms() + LOST_CALL_DEADLINE.as_secs_f64() * 1_000.0),
                ..Default::default()
            }),
        ));
        assert!(poll!(&mut held).is_pending());
        assert!(poll!(&mut bounded).is_pending());
        for _ in 0..2 {
            assert_eq!(replies.recv().await.unwrap().session.id, local.id);
        }
        local.close(None);
        let replacement = held_description.recv().await.unwrap();
        let error = {
            let _time = FrozenTime::new();
            assert!(poll!(&mut bounded).is_pending());
            advance(expired_at.saturating_duration_since(Instant::now()) + Duration::from_millis(5)).await;
            bounded.await.unwrap_err()
        };
        assert_unknown(error.as_ref());
        assert_eq!(
            error.to_string(),
            "The executor did not reconnect in time, so the outcome is unknown."
        );
        assert!(poll!(&mut held).is_pending());
        drop(replies);
        replacement.release();
        held.await.unwrap();
    })
    .await;
}
}

#[derive(Default)]
struct ConfigurationWrites(Cell<usize>);

#[async_trait(?Send)]
impl AgentSessionConfigurationUpdates for ConfigurationWrites {
    async fn apply(
        &self,
        _: &str,
        _: AgentSessionConfigurationUpdate,
        _: AgentSessionConfiguration,
        _: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<()> {
        self.0.set(self.0.get() + 1);
        Ok(())
    }
}

remote_fault_test! {
async fn a_lost_call_stops_at_its_dispatch_deadline_while_the_replacement_session_reconciles_it_and_is_never_sent() {
    in_both_directions_with_provider(
        |_, integration| {
            let writes = Rc::new(ConfigurationWrites::default());
            integration.session_configuration = Some(writes.clone());
            writes
        },
        async |fixture, writes| {
            let integration = fixture.integration().await;
            let mut sent = fixture
                .from_controller
                .observe("request", "sessionConfiguration.apply");
            let mut lost = fixture
                .from_controller
                .disconnect_once("request", "sessionConfiguration.apply");
            let mut reconciliation = fixture.from_worker.hold("result", "calls.reconcile");
            let configuration = AgentSessionConfiguration {
                model: "fixture".into(),
                permission_mode: PermissionMode::Default,
                thinking_mode: ThinkingMode::None,
                settings: integration.settings.defaults().unwrap(),
                endpoint: None,
            };
            let expired_at = Instant::now() + LOST_CALL_DEADLINE;
            let mut applying = Box::pin(integration.session_configuration.as_ref().unwrap().apply(
                "synthetic-session",
                AgentSessionConfigurationUpdate {
                    configuration: configuration.clone(),
                    permission_mode_explicit: true,
                },
                configuration,
                Some(ExecutorCallOptions {
                    dispatch_deadline: Some(performance_now_ms() + LOST_CALL_DEADLINE.as_secs_f64() * 1_000.0),
                    ..Default::default()
                }),
            ));
            assert!(poll!(&mut applying).is_pending());
            let old = lost.recv().await.unwrap();
            assert_eq!(sent.recv().await.unwrap().session.id, old.session.id);
            let report = reconciliation.recv().await.unwrap();
            assert_ne!(report.session.id, old.session.id);
            assert_eq!(report.body["value"]["states"][0]["state"], "not-received");
            assert_eq!(writes.0.get(), 0);
            let error = {
                let _time = FrozenTime::new();
                assert!(poll!(&mut applying).is_pending());
                advance(expired_at.saturating_duration_since(Instant::now()) + Duration::from_millis(5)).await;
                applying.await.unwrap_err()
            };
            assert_unknown(error.as_ref());
            assert_eq!(
                error.to_string(),
                "The executor did not reconnect in time, so the outcome is unknown."
            );
            drop(reconciliation);
            report.release();
            fixture.ready_after(Some(&old.session.id)).await;
            fixture.round_trip().await;
            assert_eq!(writes.0.get(), 0);
            assert!(sent.try_recv().is_err());
        },
    )
    .await;
}
}

remote_fault_test! {
async fn a_stop_whose_cancel_is_lost_with_the_session_cancels_the_launchs_admission_after_the_reconnect() {
    in_both_directions(async |fixture| {
        let integration = fixture.integration().await;
        let run = "lost-cancel";
        let ctx = context(&integration, &fixture.project, run).await;
        let (entered, entry) = oneshot::channel();
        let (release, wait) = oneshot::channel();
        fixture.provider.launch_pause.set(Some((entered, wait)));
        let (notify, mut settled) = mpsc::unbounded_channel();
        let _sub = integration
            .producers
            .subscribe(Rc::new(move |notification| {
                if let AgentProducerNotificationEvent::Control(
                    AgentProducerControlEvent::LaunchSettled { run_id, outcome },
                ) = notification.event
                {
                    notify.send((run_id, outcome)).unwrap();
                }
                Ok(())
            }));
        let mut lost = fixture.from_controller.disconnect_once("cancel", "");
        let signal = CancellationToken::new();
        let mut launch = Box::pin(integration.execution.start(start(ctx), cancelled(&signal)));
        assert!(poll!(&mut launch).is_pending());
        let admission = entry.await.unwrap();
        signal.cancel();
        assert_unknown(launch.await.unwrap_err().as_ref());
        let old = lost.recv().await.unwrap();
        fixture.ready_after(Some(&old.session.id)).await;
        admission.cancelled().await;
        release.send(()).unwrap();
        let (run_id, outcome) = settled.recv().await.unwrap();
        assert_eq!(run_id, run);
        let AgentLaunchOutcome::Failed { error } = outcome else {
            panic!("cancelled admission completed");
        };
        assert_eq!(error.code, EXECUTOR_DISCONNECTED_BEFORE_START.code);
        assert_eq!(
            error.message.as_deref(),
            Some(EXECUTOR_DISCONNECTED_BEFORE_START.message)
        );
        fixture.round_trip().await;
        assert_eq!(fixture.provider.aborts.get(), 0);
        assert!(lost.try_recv().is_err());
        assert!(settled.try_recv().is_err());
    })
    .await;
}
}

remote_fault_test! {
async fn a_stop_for_a_launch_whose_call_was_lost_waits_for_the_reconnect_and_cancels_its_admission() {
    let (bind, timeouts) = observe_timeouts("producers.cancelLaunch");
    in_both_directions_with_reverse_requests(bind, async |fixture| {
        let integration = fixture.integration().await;
        let ctx = context(&integration, &fixture.project, "launch-held-before-stop").await;
        let (entered, entry) = oneshot::channel();
        let (release, wait) = oneshot::channel();
        fixture.provider.launch_pause.set(Some((entered, wait)));
        let signal = CancellationToken::new();
        let mut launch = Box::pin(integration.execution.start(start(ctx), cancelled(&signal)));
        assert!(poll!(&mut launch).is_pending());
        let admission = entry.await.unwrap();
        let (old, description) = fixture.hold_primary_replacement().await;
        assert_unknown(launch.await.unwrap_err().as_ref());
        signal.cancel();
        assert!(!admission.is_cancelled());
        assert!(timeouts.borrow().is_empty());
        description.release();
        fixture.ready_after(Some(&old)).await;
        admission.cancelled().await;
        release.send(()).unwrap();
        fixture.round_trip().await;
        assert!(matches!(timeouts.take().as_slice(), [RpcTimeout::None]));
        assert_eq!(fixture.provider.aborts.get(), 0);
    })
    .await;
}
}

remote_fault_test! {
async fn a_call_whose_session_retires_before_it_is_sent_is_not_sent_again_past_its_dispatch_deadline() {
    in_both_directions_with_reverse_requests(
        disconnect_before_call("projects.inspect"),
        async |fixture| {
            let old = fixture.controller.current().unwrap().id.clone();
            let projects = fixture.client.get_project_service(None).await.unwrap();
            let mut calls = fixture
                .from_controller
                .observe("request", "projects.inspect");
            let deadline = performance_now_ms();
            let error = projects
                .inspect(
                    inspect(fixture),
                    Some(ExecutorCallOptions {
                        dispatch_deadline: Some(deadline),
                        ..Default::default()
                    }),
                )
                .await
                .unwrap_err();
            not_dispatched(error.as_ref(), "The executor did not reconnect in time.");
            fixture.ready_after(Some(&old)).await;
            fixture.round_trip().await;
            assert!(calls.try_recv().is_err());
        },
    )
    .await;
}
}

remote_fault_test! {
async fn a_call_whose_session_retires_before_it_is_sent_is_sent_once_on_the_replacement_session() {
    in_both_directions_with_reverse_requests(
        disconnect_before_call("projects.inspect"),
        async |fixture| {
            let old = fixture.controller.current().unwrap().id.clone();
            let projects = fixture.client.get_project_service(None).await.unwrap();
            let mut calls = fixture
                .from_controller
                .observe("request", "projects.inspect");
            projects.inspect(inspect(fixture), None).await.unwrap();
            fixture.ready_after(Some(&old)).await;
            fixture.round_trip().await;
            assert_eq!(
                calls.recv().await.unwrap().session.id,
                fixture.controller.current().unwrap().id
            );
            assert!(calls.try_recv().is_err());
        },
    )
    .await;
}
}

remote_fault_test! {
async fn a_launch_whose_session_retires_before_it_is_sent_starts_once_on_the_replacement_session() {
    in_both_directions_with_ports(disconnect_before_call("execution.start"), NativeProvider::install, async |fixture, native| {
        let old = fixture.controller.current().unwrap().id.clone();
        let integration = fixture.integration().await;
        let run = "start-on-replacement";
        let ctx = context(&integration, &fixture.project, run).await;
        let (publish, mut events) = mpsc::unbounded_channel();
        let _sub = integration.producers.subscribe(Rc::new(move |notification| {
            if let AgentProducerNotificationEvent::Provider(event) = notification.event {
                publish.send(event).unwrap();
            }
            Ok(())
        }));
        let mut calls = fixture.from_controller.observe("request", "execution.start");
        integration.execution.start(start(ctx), None).await.unwrap();
        fixture.ready_after(Some(&old)).await;
        assert_eq!(calls.recv().await.unwrap().session.id, fixture.controller.current().unwrap().id);
        native.publish(0, AgentRuntimeEvent::Rows { rows: vec![assistant_row("Synthetic reply")] });
        native.end(0, run.into());
        fixture.round_trip().await;
        assert!(matches!(events.recv().await.unwrap(), AgentProducerEvent::Session { .. }));
        assert!(matches!(events.recv().await.unwrap(), AgentProducerEvent::Rows { .. }));
        assert!(matches!(events.recv().await.unwrap(), AgentProducerEvent::RunEnded { run_id, .. } if run_id == run));
        assert!(events.try_recv().is_err());
        assert!(calls.try_recv().is_err());
        assert_eq!(native.publishers.borrow().len(), 1);
    }).await;
}
}
