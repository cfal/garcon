//! Native counterpart to integration-tests/tests/server/executor-launch-reconnect.test.ts.

use crate::{
    remote_fault_test,
    support::remote_faults::{self, turns},
};

use std::{cell::Cell, pin::Pin, rc::Rc, time::Duration};

use futures::poll;
use garcon_agents_common::execution::runtime_events::{
    AgentRuntimeEvent, RuntimePermissionResponse,
};
use garcon_base::{
    event_loop::microtask_hop,
    executor_disconnect::{EXECUTOR_DISCONNECTED_BEFORE_START, as_agent_call_error},
    subscription::Subscription,
};
use garcon_contract::chat_command_contracts::PermissionDecisionPayload;
use garcon_execution::session_types::StartSessionOptions;
use garcon_interface::{
    errors::{
        AgentCallError, AgentDeliveryOutcome, AgentIntegrationError, AgentIntegrationErrorCode,
    },
    producer::{
        AgentLaunchOutcome, AgentProducerControlEvent, AgentProducerEvent,
        AgentProducerNotification, AgentProducerNotificationEvent,
        AgentProviderPermissionLifecycle,
    },
    resources::{AgentProducerBinding, ExecutorCallOptions, ExecutorResult},
};
use garcon_js::{json::parse, performance_now_ms};
use garcon_ledger::contracts::{LedgerRowData, RunOrigin, RunOutcome};
use remote_faults::{
    Fixture, FrozenTime, NativeProvider, assert_unknown, assistant_row, cancelled, context,
    in_both_directions, in_both_directions_with_grace, in_both_directions_with_provider,
    in_both_directions_with_reverse_requests, start,
};
use serde_json::json;
use tokio::{
    sync::{mpsc, oneshot},
    task::LocalSet,
    time::advance,
};
use tokio_util::sync::CancellationToken;
use turns::{Admission, Turns, start_options};

fn assert_interrupted(turns: &Turns) {
    assert_eq!(
        turns.ends(),
        [(RunOutcome::Interrupted, RunOrigin::Core, None)]
    );
    assert!(!turns.running());
}

fn assert_failed(turns: &Turns, code: &str, message: &str) {
    let ends = turns.ends();
    assert_eq!(ends.len(), 1);
    let (outcome, origin, failure) = &ends[0];
    assert_eq!((*outcome, *origin), (RunOutcome::Failed, RunOrigin::Core));
    let failure = failure.as_ref().unwrap();
    assert_eq!(failure.code, code);
    assert_eq!(failure.message.as_deref(), Some(message));
    assert!(!turns.running());
}

async fn hold_reconnect(fixture: &Fixture) -> (String, remote_faults::Frame) {
    let session = fixture.controller.current().unwrap();
    let mut setup = fixture.from_worker.hold("result", "executor.describe");
    session.close(None);
    (session.id.clone(), setup.recv().await.unwrap())
}

async fn assert_start_waits_for_reconnect(turns: &Turns, mut launch: Pin<&mut impl Future>) {
    assert!(poll!(&mut launch).is_pending());
    assert!(!turns.running());
    // The original observes the running state after startSession awaits adoption.
    microtask_hop().await;
    assert!(poll!(&mut launch).is_pending());
    assert!(turns.running());
}

remote_fault_test! {
async fn a_turn_admitted_while_the_executor_reconnects_starts_once_it_is_ready() {
    in_both_directions(async |fixture| {
        let turns = Turns::new(fixture).await;
        let (old, description) = hold_reconnect(fixture).await;
        let mut launch = Box::pin(turns.start(start_options()));
        assert_start_waits_for_reconnect(&turns, launch.as_mut()).await;
        assert_eq!(fixture.provider.launches.get(), 0);
        description.release();
        launch.await.unwrap();
        fixture.ready_after(Some(&old)).await;
        assert_eq!(fixture.provider.launches.get(), 1);
        assert!(turns.running());
        assert!(turns.ends().is_empty());
    })
    .await;
}
}

remote_fault_test! {
async fn stop_cancels_a_turn_held_for_a_reconnecting_executor_without_starting_it() {
    in_both_directions(async |fixture| {
        let turns = Turns::new(fixture).await;
        let (old, description) = hold_reconnect(fixture).await;
        let admission = Rc::new(Admission::default());
        let mut launch = Box::pin(turns.start(StartSessionOptions {
            execution_admission: Some(admission.clone()),
            ..start_options()
        }));
        assert_start_waits_for_reconnect(&turns, launch.as_mut()).await;
        admission.0.cancel();
        turns.stop().await;
        launch.await.unwrap_err();
        description.release();
        fixture.ready_after(Some(&old)).await;
        fixture.round_trip().await;
        assert_eq!(fixture.provider.launches.get(), 0);
        assert_eq!(
            turns.ends(),
            [(RunOutcome::Interrupted, RunOrigin::Core, None)]
        );
    })
    .await;
}
}

remote_fault_test! {
async fn a_turn_held_past_the_reconnect_grace_fails_before_it_starts_not_with_an_unknown_outcome() {
    in_both_directions_with_grace(
        Some(300),
        |_, _| (),
        async |fixture, ()| {
            let turns = Turns::new(fixture).await;
            let (old, description) = hold_reconnect(fixture).await;
            let mut launch = Box::pin(turns.start(start_options()));
            assert_start_waits_for_reconnect(&turns, launch.as_mut()).await;
            let error = launch.await.unwrap_err();
            assert_eq!(
                as_agent_call_error(error.as_ref()).unwrap().outcome,
                AgentDeliveryOutcome::NotDispatched
            );
            let ends = turns.ends();
            assert_eq!(ends.len(), 1);
            let (outcome, origin, failure) = &ends[0];
            assert_eq!((*outcome, *origin), (RunOutcome::Failed, RunOrigin::Core));
            let failure = failure.as_ref().unwrap();
            assert_eq!(failure.code, EXECUTOR_DISCONNECTED_BEFORE_START.code);
            assert_eq!(
                failure.message.as_deref(),
                Some(EXECUTOR_DISCONNECTED_BEFORE_START.message)
            );
            assert!(!turns.running());
            description.release();
            fixture.ready_after(Some(&old)).await;
            fixture.round_trip().await;
            assert_eq!(fixture.provider.launches.get(), 0);
        },
    )
    .await;
}
}

remote_fault_test! {
async fn a_start_still_waiting_for_the_executor_at_its_dispatch_deadline_fails_before_it_starts() {
    in_both_directions(async |fixture| {
        let turns = Turns::new(fixture).await;
        let (old, description) = hold_reconnect(fixture).await;
        let error = {
            let _time = FrozenTime::new();
            let mut launch = Box::pin(turns.start(StartSessionOptions {
                dispatch_deadline: Some(performance_now_ms() + 200.0),
                ..start_options()
            }));
            assert!(poll!(&mut launch).is_pending());
            advance(Duration::from_millis(201)).await;
            launch.await.unwrap_err()
        };
        let error = as_agent_call_error(error.as_ref()).unwrap();
        assert_eq!(error.outcome, AgentDeliveryOutcome::NotDispatched);
        assert_eq!(error.to_string(), "The executor did not reconnect in time.");
        let ends = turns.ends();
        assert_eq!(ends.len(), 1);
        assert_eq!(
            (ends[0].0, ends[0].1),
            (RunOutcome::Failed, RunOrigin::Core)
        );
        description.release();
        fixture.ready_after(Some(&old)).await;
        fixture.round_trip().await;
        assert_eq!(fixture.provider.launches.get(), 0);
    })
    .await;
}
}

remote_fault_test! {
async fn a_start_whose_executor_reconnects_before_its_dispatch_deadline_runs_once() {
    in_both_directions(async |fixture| {
        let turns = Turns::new(fixture).await;
        let (_, description) = hold_reconnect(fixture).await;
        let _time = FrozenTime::new();
        let mut launch = Box::pin(turns.start(StartSessionOptions {
            dispatch_deadline: Some(performance_now_ms() + 10_000.0),
            ..start_options()
        }));
        assert_start_waits_for_reconnect(&turns, launch.as_mut()).await;
        description.release();
        launch.await.unwrap();
        assert_eq!(fixture.provider.launches.get(), 1);
        assert!(turns.ends().is_empty());
    })
    .await;
}
}

remote_fault_test! {
async fn a_link_lost_as_a_turn_binds_its_producer_retries_with_a_fresh_binding_and_starts_once() {
    in_both_directions(async |fixture| {
        let turns = Turns::new(fixture).await;
        let mut bindings = fixture.from_controller.observe("request", "producers.bind");
        let mut lost = fixture
            .from_controller
            .disconnect_once("request", "producers.bind");
        turns.start(start_options()).await.unwrap();
        let first = bindings.recv().await.unwrap();
        let second = bindings.recv().await.unwrap();
        assert_eq!(first.session.id, lost.recv().await.unwrap().session.id);
        assert_ne!(first.session.id, second.session.id);
        assert_ne!(
            first.body["request"]["binding"]["id"],
            second.body["request"]["binding"]["id"]
        );
        assert!(bindings.try_recv().is_err());
        assert_eq!(fixture.provider.launches.get(), 1);
        assert!(turns.running());
    })
    .await;
}
}

remote_fault_test! {
async fn a_start_that_fails_on_its_own_after_its_session_was_lost_fails_its_turn_with_that_failure() {
    in_both_directions(async |fixture| {
        let turns = Turns::new(fixture).await;
        let (entered, entry) = oneshot::channel();
        let (fail, release) = oneshot::channel();
        fixture.provider.launch_pause.set(Some((entered, release)));
        let launch = turns.spawn_start(start_options());
        let native_admission = entry.await.unwrap();
        let old = fixture.controller.current().unwrap();
        old.close(None);
        launch.await.unwrap().unwrap();
        fixture.ready_after(Some(&old.id)).await;
        assert!(turns.running());
        assert!(!native_admission.is_cancelled());
        fixture
            .provider
            .launch_error
            .set(Some(Box::new(AgentIntegrationError::new(
                AgentIntegrationErrorCode::AUTH_REQUIRED,
                "Synthetic sign-in required",
                false,
                None,
            ))));
        fail.send(()).unwrap();
        turns.wait_for_ends(1).await;
        assert_failed(&turns, "AUTH_REQUIRED", "Synthetic sign-in required");
        assert_eq!(fixture.provider.launches.get(), 1);
    })
    .await;
}
}

remote_fault_test! {
async fn a_start_that_fails_with_a_nested_unknown_outcome_fails_its_turn() {
    in_both_directions(async |fixture| {
        let turns = Turns::new(fixture).await;
        let message = "Synthetic nested call outcome is unknown";
        fixture
            .provider
            .launch_error
            .set(Some(Box::new(AgentCallError::new(
                AgentDeliveryOutcome::Unknown,
                message,
            ))));
        let error = turns.start(start_options()).await.unwrap_err();
        let rejected = as_agent_call_error(error.as_ref()).unwrap();
        assert_eq!(rejected.outcome, AgentDeliveryOutcome::Rejected);
        assert_failed(&turns, rejected.code.as_str(), message);
        assert_eq!(fixture.provider.launches.get(), 1);
    })
    .await;
}
}

remote_fault_test! {
async fn a_start_whose_credential_read_the_controller_could_not_answer_fails_its_turn_and_can_be_retried() {
    const KEY: &str = "synthetic-key";
    let reads = Rc::new(Cell::new(0));
    in_both_directions_with_reverse_requests(
        Rc::new({
            let reads = reads.clone();
            move |rpc| {
                let reads = reads.clone();
                rpc.handle(Rc::new(move |call, _, _, _| {
                    let reads = reads.clone();
                    Box::pin(async move {
                        assert_eq!(call.method, "credentials.resolve");
                        assert_eq!(call.integration_id, remote_faults::AGENT);
                        assert_eq!(call.request["reference"]["endpointId"], "endpoint");
                        reads.update(|count| count + 1);
                        Ok(Some(json!({"kind":"api-key", "value":KEY}).into()))
                    })
                }));
            }
        }),
        async |fixture| {
            let turns = Turns::new(fixture).await;
            fixture.provider.launch_endpoint.replace(Some(garcon_js::json::from_str(r#"{
                "apiProviderId":"provider","endpointId":"endpoint","providerLabel":"Provider",
                "protocol":"openai-compatible","baseUrl":"https://example.invalid","model":"fixture",
                "isLocal":false,"capabilities":{"chatCompletions":true,"responses":false},
                "headers":{},"credential":{"kind":"api-provider-endpoint","revision":1,
                "apiProviderId":"provider","endpointId":"endpoint"}
            }"#).unwrap()));
            fixture.controller.current().unwrap().channel.refuse_test_admission_once(Rc::new(|body| {
                let value = parse(body).unwrap();
                value["type"] == "result" && value["value"]["value"] == KEY
            }));
            let error = turns.start(start_options()).await.unwrap_err();
            let error = as_agent_call_error(error.as_ref()).unwrap();
            assert_eq!(error.outcome, AgentDeliveryOutcome::Rejected);
            let message = "Provider credential could not be read from the controller. Try again.";
            assert_eq!(error.message, message);
            assert_failed(&turns, "UNAVAILABLE", message);
            assert_eq!(fixture.provider.launches.get(), 1);
            assert_eq!(reads.get(), 1);
            turns.drain_commits().await;
            turns.start(start_options()).await.unwrap();
            assert!(turns.running());
            assert_eq!(fixture.provider.launches.get(), 2);
            assert_eq!(reads.replace(0), 2);
        },
    ).await;
}
}

remote_fault_test! {
async fn a_stop_on_a_live_link_whose_start_reply_is_then_lost_stops_the_turn_once_after_the_reconnect() {
    in_both_directions(async |fixture| {
        let turns = Turns::new(fixture).await;
        let admission = Rc::new(Admission::default());
        let (entered, entry) = oneshot::channel();
        let (finish_start, release) = oneshot::channel();
        fixture.provider.launch_pause.set(Some((entered, release)));
        fixture.provider.ignore_launch_cancellation.set(true);
        let launch = turns.spawn_start(StartSessionOptions {
            execution_admission: Some(admission.clone()),
            ..start_options()
        });
        let signal = entry.await.unwrap();
        admission.0.cancel();
        turns.stop().await;
        let _ = launch.await.unwrap();
        signal.cancelled().await;
        let mut lost = fixture
            .from_worker
            .disconnect_once("result", "execution.start");
        let mut aborted = fixture.from_worker.observe("result", "execution.abort");
        finish_start.send(()).unwrap();
        let retired = lost.recv().await.unwrap();
        fixture.ready_after(Some(&retired.session.id)).await;
        aborted.recv().await.unwrap();
        fixture.round_trip().await;
        assert_eq!(fixture.provider.aborts.get(), 1);
        assert_interrupted(&turns);
    })
    .await;
}
}

remote_fault_test! {
async fn a_start_in_flight_when_the_link_drops_keeps_running_and_stop_reaches_it_after_the_reconnect() {
    in_both_directions(async |fixture| {
        let turns = Turns::new(fixture).await;
        let (entered, entry) = oneshot::channel();
        let (finish_start, release) = oneshot::channel();
        fixture.provider.launch_pause.set(Some((entered, release)));
        let launch = turns.spawn_start(start_options());
        let admission = entry.await.unwrap();
        let (old, description) = hold_reconnect(fixture).await;
        launch.await.unwrap().unwrap();
        assert!(turns.running());
        assert!(!admission.is_cancelled());
        description.release();
        fixture.ready_after(Some(&old)).await;
        let mut aborted = fixture.from_worker.observe("result", "execution.abort");
        finish_start.send(()).unwrap();
        turns.stop().await;
        aborted.recv().await.unwrap();
        fixture.round_trip().await;
        assert_eq!(fixture.provider.launches.get(), 1);
        assert_eq!(fixture.provider.aborts.get(), 1);
        assert_interrupted(&turns);
    })
    .await;
}
}

async fn stop_after_lost_reply(during_gap: bool) {
    in_both_directions(async |fixture| {
        let turns = Turns::new(fixture).await;
        let mut starts = fixture
            .from_controller
            .observe("request", "execution.start");
        let mut setup = fixture.from_worker.hold("result", "executor.describe");
        let mut lost = fixture
            .from_worker
            .disconnect_once("result", "execution.start");
        let mut aborted = fixture.from_worker.observe("result", "execution.abort");
        turns.start(start_options()).await.unwrap();
        let old = lost.recv().await.unwrap();
        assert_eq!(starts.recv().await.unwrap().session.id, old.session.id);
        let description = setup.recv().await.unwrap();
        drop(setup);
        assert!(turns.running());
        let run = turns.run_id();
        let sessions = turns.registry().runtime_sessions();
        if during_gap {
            turns.stop().await;
            assert!(sessions.has_pending_abort_for_test(turns::CHAT, &run));
            assert_eq!(fixture.provider.aborts.get(), 0);
            description.release();
            fixture.ready_after(Some(&old.session.id)).await;
        } else {
            description.release();
            fixture.ready_after(Some(&old.session.id)).await;
            assert!(turns.running());
            turns.stop().await;
        }
        aborted.recv().await.unwrap();
        fixture.round_trip().await;
        assert!(
            !sessions.has_pending_abort_for_test(turns::CHAT, &run),
            "reconciled launch retained its Stop's pending abort"
        );
        assert!(
            starts.try_recv().is_err(),
            "a worker that had started the turn received a second launch"
        );
        assert_eq!(fixture.provider.launches.get(), 1);
        assert_eq!(fixture.provider.aborts.get(), 1);
        assert_interrupted(&turns);
    })
    .await;
}

remote_fault_test! {
async fn a_stop_sent_while_a_start_reply_was_lost_reaches_the_worker_after_it_reconnects() {
    stop_after_lost_reply(true).await;
}
}

remote_fault_test! {
async fn a_start_whose_reply_was_lost_keeps_running_and_stops_after_the_executor_reconnects() {
    stop_after_lost_reply(false).await;
}
}

remote_fault_test! {
async fn a_start_whose_reply_the_worker_could_not_deliver_keeps_running_and_stop_reaches_it() {
    in_both_directions(async |fixture| {
        let turns = Turns::new(fixture).await;
        let old = fixture.worker_link.current().unwrap();
        let refused = Rc::new(Cell::new(false));
        old.channel.refuse_test_admission_once(Rc::new({
            let refused = refused.clone();
            move |encoded| {
                let value = parse(encoded).unwrap();
                let is_handle = value["type"] == "result" && value["value"]["kind"] == "execution";
                refused.set(is_handle || refused.get());
                is_handle
            }
        }));
        let mut aborted = fixture.from_worker.observe("result", "execution.abort");
        turns.start(start_options()).await.unwrap();
        fixture.round_trip().await;
        assert!(refused.get());
        assert_eq!(fixture.worker_link.current().unwrap().id, old.id);
        assert!(turns.running());
        turns.stop().await;
        aborted.recv().await.unwrap();
        fixture.round_trip().await;
        assert_eq!(fixture.provider.launches.get(), 1);
        assert_eq!(fixture.provider.aborts.get(), 1);
        assert_interrupted(&turns);
    })
    .await;
}
}

remote_fault_test! {
async fn a_start_lost_as_it_is_sent_runs_once_after_the_executor_reconnects_and_stop_reaches_it() {
    in_both_directions(async |fixture| {
        let turns = Turns::new(fixture).await;
        let mut sent = fixture
            .from_controller
            .observe("request", "execution.start");
        let mut lost = fixture
            .from_controller
            .disconnect_once("request", "execution.start");
        let mut setup = fixture.from_worker.hold("result", "executor.describe");
        let mut resuming = fixture.from_worker.hold("result", "producers.resume");
        let mut abort = fixture.from_worker.observe("result", "execution.abort");
        turns.start(start_options()).await.unwrap();
        let old = lost.recv().await.unwrap();
        let description = setup.recv().await.unwrap();
        drop(setup);
        let run = turns.run_id();
        let first = sent.recv().await.unwrap();
        assert_eq!(first.session.id, old.session.id);
        assert_eq!(first.body["request"]["runId"], run);
        assert!(turns.running());
        assert_eq!(fixture.provider.launches.get(), 0);
        description.release();
        let report = resuming.recv().await.unwrap();
        let binding = &first.body["request"]["producerBinding"]["id"];
        let state = report.body["value"]["resumed"].as_array().unwrap().iter()
            .find(|state| &state["bindingId"] == binding).expect("resume report for the original binding");
        assert!(state["launch"].is_null());
        assert!(!state["receivedRunIds"].as_array().unwrap().contains(&json!(run)));
        assert!(sent.try_recv().is_err(), "the new session resent a launch before nonreceipt was proved");
        assert_eq!(fixture.provider.launches.get(), 0);
        report.release();
        fixture.ready_after(Some(&old.session.id)).await;
        let second = sent.recv().await.unwrap();
        assert_eq!(first.body["request"], second.body["request"]);
        assert_ne!(first.session.id, second.session.id);
        turns.stop().await;
        abort.recv().await.unwrap();
        fixture.round_trip().await;
        assert_eq!(fixture.provider.launches.get(), 1);
        assert_eq!(fixture.provider.aborts.get(), 1);
        assert!(sent.try_recv().is_err());
        assert_interrupted(&turns);
    })
    .await;
}
}

remote_fault_test! {
async fn a_start_the_worker_received_is_not_sent_again_when_its_failure_reply_is_lost() {
    in_both_directions(async |fixture| {
        let turns = Turns::new(fixture).await;
        let mut sent = fixture
            .from_controller
            .observe("request", "execution.start");
        let mut lost = fixture
            .from_worker
            .disconnect_once("error", "execution.start");
        let mut setup = fixture.from_worker.hold("result", "executor.describe");
        fixture.provider.reject_launch.set(true);
        turns.start(start_options()).await.unwrap();
        let old = lost.recv().await.unwrap();
        let description = setup.recv().await.unwrap();
        drop(setup);
        assert!(turns.running());
        assert_eq!(sent.recv().await.unwrap().session.id, old.session.id);
        description.release();
        fixture.ready_after(Some(&old.session.id)).await;
        turns.wait_for_ends(1).await;
        fixture.round_trip().await;
        assert!(sent.try_recv().is_err());
        assert_eq!(fixture.provider.launches.get(), 1);
        assert_failed(
            &turns,
            EXECUTOR_DISCONNECTED_BEFORE_START.code,
            EXECUTOR_DISCONNECTED_BEFORE_START.message,
        );
    })
    .await;
}
}

remote_fault_test! {
async fn a_start_whose_relaunch_is_lost_as_well_fails_before_it_starts() {
    in_both_directions(async |fixture| {
        let turns = Turns::new(fixture).await;
        let mut sent = fixture
            .from_controller
            .observe("request", "execution.start");
        let mut lost = fixture
            .from_controller
            .disconnect("request", "execution.start", 2);
        turns.start(start_options()).await.unwrap();
        let first = lost.recv().await.unwrap();
        let second = lost.recv().await.unwrap();
        assert_ne!(first.session.id, second.session.id);
        fixture.ready_after(Some(&second.session.id)).await;
        turns.wait_for_ends(1).await;
        fixture.round_trip().await;
        assert_eq!(sent.recv().await.unwrap().session.id, first.session.id);
        assert_eq!(sent.recv().await.unwrap().session.id, second.session.id);
        assert!(sent.try_recv().is_err());
        assert_eq!(fixture.provider.launches.get(), 0);
        assert_failed(
            &turns,
            EXECUTOR_DISCONNECTED_BEFORE_START.code,
            EXECUTOR_DISCONNECTED_BEFORE_START.message,
        );
    })
    .await;
}
}

async fn stop_while_native_admission_is_unsettled(after_reconnect: bool) {
    in_both_directions(async |fixture| {
        let turns = Turns::new(fixture).await;
        let (entered, entry) = oneshot::channel();
        let (release, wait) = oneshot::channel();
        fixture.provider.launch_pause.set(Some((entered, wait)));
        let admission = Rc::new(Admission::default());
        let launch = turns.spawn_start(StartSessionOptions {
            execution_admission: Some(admission.clone()),
            ..start_options()
        });
        let native_admission = entry.await.unwrap();
        let (old, description) = hold_reconnect(fixture).await;
        launch.await.unwrap().unwrap();
        assert!(turns.running());
        let mut description = Some(description);
        if after_reconnect {
            description.take().unwrap().release();
            fixture.ready_after(Some(&old)).await;
        }
        admission.0.cancel();
        turns.stop().await;
        if let Some(description) = description {
            description.release();
            fixture.ready_after(Some(&old)).await;
        }
        native_admission.cancelled().await;
        release.send(()).unwrap();
        fixture.round_trip().await;
        assert_eq!(fixture.provider.launches.get(), 1);
        assert_eq!(fixture.provider.aborts.get(), 0);
        assert!(
            fixture
                .integration()
                .await
                .execution
                .running_sessions(None)
                .await
                .unwrap()
                .is_empty()
        );
        assert_interrupted(&turns);
    })
    .await;
}

remote_fault_test! {
async fn stop_during_the_gap_cancels_a_start_still_in_native_admission_whose_call_was_lost() {
    stop_while_native_admission_is_unsettled(false).await;
}
}

remote_fault_test! {
async fn stop_after_the_reconnect_cancels_a_start_still_in_native_admission_whose_call_was_lost() {
    stop_while_native_admission_is_unsettled(true).await;
}
}

remote_fault_test! {
async fn a_new_turn_cancels_an_earlier_start_still_in_admission_whose_call_was_lost() {
    in_both_directions(async |fixture| {
        let turns = Turns::new(fixture).await;
        let (entered, entry) = oneshot::channel();
        let (release, wait) = oneshot::channel();
        fixture.provider.launch_pause.set(Some((entered, wait)));
        let first = turns.spawn_start(start_options());
        let first_admission = entry.await.unwrap();
        let old = fixture.controller.current().unwrap();
        old.close(None);
        first.await.unwrap().unwrap();
        fixture.ready_after(Some(&old.id)).await;
        turns.stop().await;
        assert!(
            !first_admission.is_cancelled(),
            "Stop cannot name a lost start made without an admission signal"
        );
        turns.drain_commits().await;
        let (entered, entry) = oneshot::channel();
        let (release_second, wait) = oneshot::channel();
        fixture.provider.launch_pause.set(Some((entered, wait)));
        let mut second = turns.spawn_start(start_options());
        let second_admission = tokio::select! {
            result = &mut second => panic!("second launch settled before native admission: {result:?}"),
            admission = entry => admission.unwrap(),
        };
        assert!(first_admission.is_cancelled());
        assert!(!second_admission.is_cancelled());
        assert!(turns.running());
        release.send(()).unwrap();
        release_second.send(()).unwrap();
        second.await.unwrap().unwrap();
        fixture.round_trip().await;
        assert_eq!(fixture.provider.launches.get(), 2);
        assert!(turns.running());
        assert_eq!(
            turns.ends(),
            [(RunOutcome::Interrupted, RunOrigin::Core, None)]
        );
    })
    .await;
}
}

remote_fault_test! {
async fn stop_during_the_gap_suppresses_the_relaunch_of_a_start_the_worker_never_received() {
    in_both_directions(async |fixture| {
        let turns = Turns::new(fixture).await;
        let mut sent = fixture
            .from_controller
            .observe("request", "execution.start");
        let mut lost = fixture
            .from_controller
            .disconnect_once("request", "execution.start");
        let mut setup = fixture.from_worker.hold("result", "executor.describe");
        let admission = Rc::new(Admission::default());
        turns
            .start(StartSessionOptions {
                execution_admission: Some(admission.clone()),
                ..start_options()
            })
            .await
            .unwrap();
        let old = lost.recv().await.unwrap();
        assert_eq!(sent.recv().await.unwrap().session.id, old.session.id);
        let description = setup.recv().await.unwrap();
        drop(setup);
        admission.0.cancel();
        turns.stop().await;
        description.release();
        fixture.ready_after(Some(&old.session.id)).await;
        fixture.round_trip().await;
        assert!(sent.try_recv().is_err());
        assert_eq!(fixture.provider.launches.get(), 0);
        assert_interrupted(&turns);
    })
    .await;
}
}

struct UnansweredPermission;

#[async_trait::async_trait(?Send)]
impl RuntimePermissionResponse for UnansweredPermission {
    fn permission_occurrence_id(&self) -> &str {
        "11111111-1111-4111-8111-111111111111"
    }

    async fn respond(&self, _: PermissionDecisionPayload) -> ExecutorResult<()> {
        Ok(())
    }
}

fn assert_unreadable_outcome(turns: &Turns) {
    let ends = turns.ends();
    assert_eq!(ends.len(), 1);
    assert_eq!(
        (ends[0].0, ends[0].1),
        (RunOutcome::Failed, RunOrigin::Core)
    );
    let error = ends[0].2.as_ref().unwrap();
    assert_eq!(error.code, "OUTCOME_UNKNOWN");
    assert!(
        error
            .message
            .as_ref()
            .unwrap()
            .contains("could not be read")
    );
    assert!(!turns.running());
}

remote_fault_test! {
async fn a_permission_request_the_controller_cannot_read_fails_the_turn_as_an_unknown_outcome_and_stops_it() {
    in_both_directions_with_provider(NativeProvider::install, async |fixture, native| {
        let turns = Turns::new(fixture).await;
        turns.start(start_options()).await.unwrap();
        let mut denied = fixture.from_worker.hold("producer", "permission");
        let mut aborted = fixture.from_worker.observe("result", "execution.abort");
        let decision = Rc::new(UnansweredPermission);
        let requested = serde_json::from_value(json!({
            "kind": "requested", "permissionOccurrenceId": decision.permission_occurrence_id(),
            "requestedTool": {
                "type": "bash-tool-use", "timestamp": "2026-01-01T00:00:00.000Z",
                "toolId": "synthetic-tool", "command": "pwd"
            },
            "options": [],
        }))
        .unwrap();
        native.publish(
            0,
            AgentRuntimeEvent::Permission {
                run_id: turns.run_id(),
                lifecycle: AgentProviderPermissionLifecycle::Requested(requested),
                decision: Some(decision),
            },
        );
        denied.recv().await.unwrap().release_edited(|body| {
            body["notification"]["event"]["lifecycle"]["requestedTool"]["type"] =
                json!("synthetic-unknown-tool");
        });
        turns.wait_for_ends(1).await;
        aborted.recv().await.unwrap();
        fixture.round_trip().await;
        assert!(native.aborts.get() > 0);
        assert_unreadable_outcome(&turns);
        assert!(
            !turns
                .rows()
                .iter()
                .any(|row| matches!(row, LedgerRowData::PermissionRequested { .. }))
        );
    })
    .await;
}
}

remote_fault_test! {
async fn a_launch_outcome_the_controller_cannot_read_during_a_reconnect_fails_the_turn_and_stops_it() {
    in_both_directions_with_provider(NativeProvider::install, async |fixture, native| {
        let turns = Turns::new(fixture).await;
        turns.start(start_options()).await.unwrap();
        let (old, description) = hold_reconnect(fixture).await;
        let mut retained = fixture.from_worker.hold("producer", "rows");
        let mut aborted = fixture.from_worker.observe("result", "execution.abort");
        // The typed provider cannot emit an invalid launch event. Replace the
        // replayed payload without altering its binding, sequence or session.
        native.publish(
            0,
            AgentRuntimeEvent::Rows {
                rows: vec![assistant_row("Synthetic replay payload")],
            },
        );
        description.release();
        retained.recv().await.unwrap().release_edited(|body| {
            body["notification"]["event"] = json!({"type":"launch-settled", "runId":42});
        });
        fixture.ready_after(Some(&old)).await;
        turns.wait_for_ends(1).await;
        aborted.recv().await.unwrap();
        fixture.round_trip().await;
        assert!(native.aborts.get() > 0);
        assert_unreadable_outcome(&turns);
    })
    .await;
}
}

remote_fault_test! {
async fn a_turn_started_while_a_replay_drains_keeps_running_until_its_own_reply_arrives() {
    in_both_directions_with_provider(NativeProvider::install, async |fixture, native| {
        const ROWS: usize = 1_500;
        let turns = Turns::new(fixture).await;
        let integration = fixture.integration().await;
        let rows_received = Rc::new(Cell::new(0));
        let (drained, replay_drained) = oneshot::channel();
        let _rows = integration.producers.subscribe(Rc::new({
            let rows_received = rows_received.clone();
            let drained = Cell::new(Some(drained));
            move |event| {
                if matches!(
                    event.event,
                    AgentProducerNotificationEvent::Provider(AgentProducerEvent::Rows { .. })
                ) {
                    rows_received.update(|count| count + 1);
                    if rows_received.get() == ROWS {
                        drained.take().unwrap().send(()).unwrap();
                    }
                }
                Ok(())
            }
        }));
        turns.start(start_options()).await.unwrap();
        let (old, description) = hold_reconnect(fixture).await;
        // The worker can finish the resume RPC while producer rows are still in flight.
        let mut replay = fixture.from_worker.hold("producer", "rows");
        remote_faults::mark("building the retained replay");
        let suffix = "x".repeat(9_000);
        for index in 0..ROWS {
            native.publish(
                0,
                AgentRuntimeEvent::Rows {
                    rows: vec![assistant_row(&format!("{index}:{suffix}"))],
                },
            );
        }
        description.release();
        fixture.primary_ready_after(&old).await;
        let mut aborted = fixture.from_worker.observe("result", "execution.abort");
        turns.stop().await;
        aborted.recv().await.unwrap();
        turns.drain_commits().await;
        let (entered, entry) = oneshot::channel();
        let (release, wait) = oneshot::channel();
        native.start_pause.set(Some(remote_faults::StartPause {
            publish_session: false,
            entered,
            release: wait,
        }));
        let mut second = turns.spawn_start(start_options());
        remote_faults::mark("waiting for the second turn to enter native admission");
        tokio::select! {
            result = &mut second => panic!("second turn settled before native admission: {result:?}"),
            entered = entry => entered.unwrap(),
        }
        assert!(rows_received.get() < ROWS);
        for _ in 0..ROWS {
            replay.recv().await.unwrap().release();
        }
        remote_faults::mark("waiting for the controller to deliver all replayed rows");
        replay_drained.await.unwrap();
        fixture.round_trip().await;
        assert_eq!(rows_received.get(), ROWS);
        assert!(turns.running());
        assert_eq!(
            turns.ends(),
            [(RunOutcome::Interrupted, RunOrigin::Core, None)]
        );
        assert!(!second.is_finished());
        release.send(()).unwrap();
        second.await.unwrap().unwrap();
        turns.stop().await;
        aborted.recv().await.unwrap();
        fixture.round_trip().await;
        assert_eq!(native.aborts.get(), 2);
        assert_eq!(
            turns.ends(),
            vec![(RunOutcome::Interrupted, RunOrigin::Core, None); 2]
        );
    })
    .await;
}
}

remote_fault_test! {
async fn a_start_waiting_for_reconnect_respects_its_dispatch_deadline() {
    in_both_directions(async |fixture| {
        let integration = fixture.integration().await;
        for before_deadline in [false, true] {
            let ctx = context(
                &integration,
                &fixture.project,
                &format!("deadline-{before_deadline}"),
            )
            .await;
            let session = fixture.controller.current().unwrap();
            let mut setup = fixture.from_worker.hold("result", "executor.describe");
            session.close(None);
            let description = setup.recv().await.unwrap();
            drop(setup);

            let time = FrozenTime::new();
            let mut launch = Box::pin(integration.execution.start(
                start(ctx),
                Some(ExecutorCallOptions {
                    dispatch_deadline: Some(performance_now_ms() + 50.0),
                    ..Default::default()
                }),
            ));
            assert!(poll!(&mut launch).is_pending());
            assert_eq!(fixture.provider.launches.get(), 0);
            if before_deadline {
                description.release();
                let handle = launch.await.unwrap();
                assert!(integration.execution.abort(handle, None).await.unwrap());
            } else {
                advance(Duration::from_millis(51)).await;
                let error = launch.await.unwrap_err();
                assert_eq!(
                    as_agent_call_error(error.as_ref()).unwrap().outcome,
                    AgentDeliveryOutcome::NotDispatched
                );
                description.release();
            }
            drop(time);
            fixture.ready_after(Some(&session.id)).await;
            assert_eq!(
                fixture.provider.launches.get(),
                usize::from(before_deadline)
            );
        }
    })
    .await;
}
}

remote_fault_test! {
async fn a_start_whose_relaunch_is_also_lost_fails_without_running() {
    in_both_directions(async |fixture| {
        let integration = fixture.integration().await;
        let ctx = context(&integration, &fixture.project, "lost-twice").await;
        let mut faults = fixture
            .from_controller
            .disconnect("request", "execution.start", 2);
        let mut sent = fixture
            .from_controller
            .observe("request", "execution.start");
        let (publish, mut notifications) = mpsc::unbounded_channel();
        let binding = ctx.producer_binding.clone();
        let _listen = Subscription::new(integration.producers.subscribe(Rc::new(move |event| {
            publish.send(event).unwrap();
            Ok(())
        })));
        let mut launch = Box::pin(integration.execution.start(start(ctx), None));
        assert!(poll!(&mut launch).is_pending());
        let first = faults.recv().await.unwrap();
        assert_unknown(launch.await.unwrap_err().as_ref());
        let second = faults.recv().await.unwrap();
        assert_ne!(first.session.id, second.session.id);
        fixture.ready_after(Some(&second.session.id)).await;
        let settled = notifications.recv().await.unwrap();
        assert_eq!(settled.binding, binding);
        let AgentProducerNotificationEvent::Control(AgentProducerControlEvent::LaunchSettled {
            outcome: AgentLaunchOutcome::Failed { error },
            ..
        }) = settled.event
        else {
            panic!("second loss must fail the turn");
        };
        assert_eq!(error.code, EXECUTOR_DISCONNECTED_BEFORE_START.code);
        fixture.round_trip().await;
        assert_eq!(fixture.provider.launches.get(), 0);
        assert!(sent.try_recv().is_err());
        assert!(notifications.try_recv().is_err());
    })
    .await;
}
}

remote_fault_test! {
async fn stop_during_the_gap_suppresses_relaunch_of_a_start_the_worker_never_received() {
    in_both_directions(async |fixture| {
        let integration = fixture.integration().await;
        let ctx = context(&integration, &fixture.project, "stop-unsent").await;
        let mut sent = fixture
            .from_controller
            .observe("request", "execution.start");
        let mut fault = fixture
            .from_controller
            .disconnect_once("request", "execution.start");
        let mut setup = fixture.from_worker.hold("result", "executor.describe");
        let signal = CancellationToken::new();
        let mut launch = Box::pin(integration.execution.start(start(ctx), cancelled(&signal)));
        assert!(poll!(&mut launch).is_pending());
        let old = fault.recv().await.unwrap();
        let original = sent.recv().await.unwrap();
        assert_eq!(old.session.id, original.session.id);
        assert_unknown(launch.await.unwrap_err().as_ref());
        let description = setup.recv().await.unwrap();
        drop(setup);
        signal.cancel();
        description.release();
        fixture.ready_after(Some(&old.session.id)).await;
        fixture.round_trip().await;
        assert_eq!(fixture.provider.launches.get(), 0);
        assert!(sent.try_recv().is_err());
    })
    .await;
}
}

remote_fault_test! {
async fn lost_start_is_sent_again_only_if_the_worker_did_not_receive_it() {
    in_both_directions(async |fixture| {
        let integration = fixture.integration().await;
        let (publish, mut notifications) = mpsc::unbounded_channel::<AgentProducerNotification>();
        let _listen = Subscription::new(integration.producers.subscribe(Rc::new(move |event| {
            publish.send(event).unwrap();
            Ok(())
        })));
        for (index, failure) in [false, true].into_iter().enumerate() {
            fixture.provider.reject_launch.set(failure);
            let ctx = context(&integration, &fixture.project, &format!("run-{index}")).await;
            let binding = ctx.producer_binding.clone();
            let session = fixture.controller.current().unwrap().id.clone();
            let mut sent = fixture
                .from_controller
                .observe("request", "execution.start");
            let mut disconnected = if failure {
                fixture
                    .from_worker
                    .disconnect_once("error", "execution.start")
            } else {
                fixture
                    .from_controller
                    .disconnect_once("request", "execution.start")
            };
            let mut launch = Box::pin(integration.execution.start(start(ctx), None));
            assert!(poll!(&mut launch).is_pending());
            disconnected.recv().await.unwrap();
            assert_unknown(launch.await.unwrap_err().as_ref());
            fixture.ready_after(Some(&session)).await;
            let settled = notifications.recv().await.unwrap();
            assert_eq!(settled.binding, binding);
            let AgentProducerNotificationEvent::Control(AgentProducerControlEvent::LaunchSettled {
                run_id,
                outcome,
            }) = settled.event
            else {
                panic!("expected the recovered launch outcome");
            };
            assert_eq!(run_id, format!("run-{index}"));
            match outcome {
                AgentLaunchOutcome::Started { handle } => {
                    assert!(!failure, "the lost failure was published as a success");
                    assert!(integration.execution.abort(handle, None).await.unwrap());
                }
                AgentLaunchOutcome::Failed { error } => {
                    assert!(failure, "a request lost before dispatch must be retried");
                    assert_eq!(error.code, EXECUTOR_DISCONNECTED_BEFORE_START.code);
                    assert_eq!(
                        error.message.as_deref(),
                        Some(EXECUTOR_DISCONNECTED_BEFORE_START.message)
                    );
                }
            }
            fixture.round_trip().await;
            assert_eq!(fixture.provider.launches.get(), index + 1);
            assert_eq!(fixture.provider.aborts.get(), 1);
            let original = sent.recv().await.unwrap();
            assert_eq!(original.session.id, session);
            if !failure {
                assert_ne!(sent.recv().await.unwrap().session.id, session);
            }
            assert!(
                sent.try_recv().is_err(),
                "sent a launch the worker had already received"
            );
            assert!(notifications.try_recv().is_err());
            integration.producers.close(binding, None).await.unwrap();
        }
    })
    .await;
}
}

remote_fault_test! {
async fn stop_cancels_a_lost_start_still_in_native_admission() {
    in_both_directions(async |fixture| {
        let integration = fixture.integration().await;
        for stop_after_reconnect in [false, true] {
            let ctx = context(
                &integration,
                &fixture.project,
                &format!("stop-{stop_after_reconnect}"),
            )
            .await;
            let binding = ctx.producer_binding.clone();
            let (entered, entry) = oneshot::channel();
            let (release, wait) = oneshot::channel();
            fixture.provider.launch_pause.set(Some((entered, wait)));
            let signal = CancellationToken::new();
            let mut launch = Box::pin(integration.execution.start(start(ctx), cancelled(&signal)));
            assert!(poll!(&mut launch).is_pending());
            let admission = entry.await.unwrap();
            let mut setup = fixture.from_worker.hold("result", "executor.describe");
            let session = fixture.controller.current().unwrap();
            session.close(None);
            assert_unknown(launch.await.unwrap_err().as_ref());
            let description = setup.recv().await.unwrap();
            drop(setup);

            if stop_after_reconnect {
                description.release();
                fixture.ready_after(Some(&session.id)).await;
                signal.cancel();
            } else {
                signal.cancel();
                description.release();
            }
            fixture.ready_after(Some(&session.id)).await;
            admission.cancelled().await;
            release.send(()).unwrap();
            fixture.round_trip().await;
            assert!(
                integration
                    .execution
                    .running_sessions(None)
                    .await
                    .unwrap()
                    .is_empty()
            );
            assert_eq!(fixture.provider.aborts.get(), 0);
            integration.producers.close(binding, None).await.unwrap();
        }
        assert_eq!(fixture.provider.launches.get(), 2);
    })
    .await;
}
}

remote_fault_test! {
async fn lost_success_recovers_the_original_handle_and_replay_cannot_publish_twice() {
    in_both_directions(async |fixture| {
        let turns = Turns::new(fixture).await;
        let owner_tasks = LocalSet::new();
        {
            let _entered = owner_tasks.enter();
            turns.lease(turns::CHAT);
        }
        let integration = fixture.integration().await;
        let mut start_request = fixture.from_controller.hold("request", "execution.start");
        let launch = turns.spawn_start(start_options());
        let request = start_request.recv().await.unwrap();
        let binding: AgentProducerBinding = serde_json::from_value(request.body["request"]["producerBinding"].clone()).unwrap();
        let notice_count = || turns.rows().iter().filter(|row| matches!(row,
            LedgerRowData::Notice { message, .. } if message == "Synthetic retained row"
        )).count();
        let notices = Rc::new(Cell::new(0));
        let (publish, mut notifications) = mpsc::unbounded_channel();
        let _listen = Subscription::new(integration.producers.subscribe(Rc::new({
            let notices = notices.clone();
            move |event| {
                if let AgentProducerNotificationEvent::Provider(AgentProducerEvent::Notice {
                    ..
                }) = event.event
                {
                    notices.set(notices.get() + 1);
                } else {
                    publish.send(event.event).unwrap();
                }
                Ok(())
            }
        })));
        let mut held = fixture.from_worker.hold("producer", "notice");
        fixture.provider.publish(AgentProducerNotification {
            binding: binding.clone(),
            event: AgentProducerNotificationEvent::Provider(AgentProducerEvent::Notice {
                run_id: turns.run_id(),
                title: None,
                content: "Synthetic retained row".into(),
            }),
        });
        let old_notice = held.recv().await.unwrap();
        assert_eq!(notices.get(), 0);
        assert_eq!(notice_count(), 0);
        drop(held);
        let mut lost_reply = fixture
            .from_worker
            .disconnect_once("result", "execution.start");
        let mut replay = fixture.from_worker.hold("producer", "notice");
        let mut resumes = fixture.from_worker.hold("result", "producers.resume");
        request.release();
        drop(start_request);
        let lost = lost_reply.recv().await.unwrap();
        launch.await.unwrap().unwrap();
        assert!(turns.running());
        let replayed = replay.recv().await.unwrap();
        assert_ne!(replayed.session.id, lost.session.id);
        assert_eq!(replayed.body["seq"], old_notice.body["seq"]);
        assert_eq!(replayed.body["notification"], old_notice.body["notification"]);
        replayed.release();
        let reply = resumes.recv().await.unwrap();
        let report = reply.body["value"]["resumed"].as_array().unwrap().iter()
            .find(|state| state["bindingId"] == binding.id).expect("replay-through report for the lost launch");
        assert_eq!(report["replayThroughSeq"], old_notice.body["seq"]);
        assert!(report["receivedRunIds"].as_array().unwrap().contains(&json!(turns.run_id())));
        reply.release();
        fixture.ready_after(Some(&lost.session.id)).await;
        fixture.round_trip().await;
        assert!(notifications.try_recv().is_err(), "launch recovered before replay-through settled");
        assert!(turns.owners().remote_credit_bytes_for_test() > 0, "the replay prefix was not admitted");
        assert_eq!(notice_count(), 0, "the held replay was already durable");
        assert_eq!(notices.get(), 0, "the held replay already published");
        assert_eq!(fixture.provider.launches.get(), 1, "the received launch was sent again");
        assert_eq!(fixture.provider.aborts.get(), 0);

        let AgentProducerNotificationEvent::Control(AgentProducerControlEvent::LaunchSettled {
            outcome: AgentLaunchOutcome::Started { handle },
            ..
        }) = owner_tasks.run_until(notifications.recv()).await.unwrap()
        else {
            panic!("expected exactly one recovered handle");
        };
        assert_eq!(
            notices.get(),
            1,
            "launch settled before the retained notice replayed"
        );
        assert_eq!(notice_count(), 1);
        assert_eq!(serde_json::to_value(&handle).unwrap(), lost.body["value"]);
        assert_eq!(turns.owners().remote_credit_bytes_for_test(), 0);
        old_notice.replay_on(&fixture.worker_link.current().unwrap());
        fixture.round_trip().await;
        assert_eq!(
            notices.get(),
            1,
            "a stale sequence published a duplicate notice"
        );
        assert_eq!(notice_count(), 1);
        let mut abort = fixture.from_worker.observe("result", "execution.abort");
        owner_tasks.run_until(turns.stop()).await;
        abort.recv().await.unwrap();
        assert_interrupted(&turns);
        assert_eq!(notice_count(), 1);
        assert_eq!(notices.get(), 1);
        assert_eq!(fixture.provider.launches.get(), 1);
        assert_eq!(fixture.provider.aborts.get(), 1);
        assert!(notifications.try_recv().is_err());
        owner_tasks.run_until(turns.owners().seal_and_drain()).await;
    })
    .await;
}
}
