//! Mirrors server/legacy/server/remote/transport/__tests__/rpc-continuity.test.ts.

use crate::{remote_fault_test, support::remote_faults};

use std::{cell::Cell, rc::Rc};

use async_trait::async_trait;
use futures::{
    poll,
    stream::{FuturesUnordered, StreamExt},
};
use garcon_base::{
    errors::abort_error, executor_disconnect::as_agent_call_error, subscription::Subscription,
};
use garcon_contract::chat_modes::ThinkingMode;
use garcon_interface::{
    errors::AgentDeliveryOutcome,
    execution_runtime::ExecutorAvailability,
    integration::AgentIntegration,
    resources::{AgentResourceScope, ExecutorResult},
    services::{AgentSingleQuery, AgentSingleQueryRequest},
};
use garcon_link::{limits::RPC_CALL_LIMIT, rpc_lane::RpcLane};
use remote_faults::{Fixture, assert_unknown, context, in_both_directions_with_provider};
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

#[derive(Default)]
struct Probe {
    entered: Cell<usize>,
    cancelled: Cell<usize>,
    blocked: Cell<bool>,
    release: CancellationToken,
    changed: Notify,
}

impl Probe {
    fn install(_: AgentResourceScope, integration: &mut AgentIntegration) -> Rc<Self> {
        let probe = Rc::new(Self::default());
        integration.single_query = Some(probe.clone());
        probe
    }

    async fn wait_for(&self, counter: &Cell<usize>, count: usize) {
        while counter.get() < count {
            self.changed.notified().await;
        }
        assert_eq!(counter.get(), count);
    }
}

#[async_trait(?Send)]
impl AgentSingleQuery for Probe {
    async fn run(&self, request: AgentSingleQueryRequest) -> ExecutorResult<String> {
        self.entered.set(self.entered.get() + 1);
        self.changed.notify_one();
        if self.blocked.get() {
            tokio::select! {
                biased;
                () = request.signal.token().cancelled() => {
                    self.cancelled.set(self.cancelled.get() + 1);
                    self.changed.notify_one();
                    return Err(abort_error());
                }
                () = self.release.cancelled() => {}
            }
        }
        Ok(request.prompt)
    }

    fn runs_tools_without_permission(&self) -> bool {
        false
    }
}

async fn query(
    integration: &AgentIntegration,
    prompt: &str,
    signal: CancellationToken,
) -> ExecutorResult<String> {
    integration
        .single_query
        .as_ref()
        .unwrap()
        .run(AgentSingleQueryRequest {
            prompt: prompt.into(),
            model: "fixture".into(),
            thinking_mode: ThinkingMode::None,
            settings: integration.settings.defaults().unwrap(),
            endpoint: None,
            timeout_ms: None,
            signal: garcon_interface::abort_signal::AbortSignal::from_token(signal),
        })
        .await
}

async fn wait_journal(fixture: &Fixture, size: usize) {
    while fixture.journal_size() != size {
        tokio::time::sleep(std::time::Duration::from_millis(1)).await;
    }
}

remote_fault_test! {
async fn the_worker_releases_a_journaled_reply_once_the_controller_acknowledges_it() {
    in_both_directions_with_provider(Probe::install, async |fixture, probe| {
        wait_journal(fixture, 0).await;
        let integration = fixture.integration().await;
        let mut requests = fixture
            .from_controller
            .observe("request", "singleQuery.run");
        let mut acknowledgements = fixture.from_controller.hold("reply-ack", "");
        assert_eq!(
            query(&integration, "query result", CancellationToken::new())
                .await
                .unwrap(),
            "query result"
        );
        let frame = requests.recv().await.unwrap();
        assert_eq!(fixture.journal_size(), 1);
        let ack = acknowledgements.recv().await.unwrap();
        assert_eq!(ack.body["ids"][0], frame.body["id"]);
        assert_eq!(fixture.journal_size(), 1);
        drop(acknowledgements);
        ack.release();
        wait_journal(fixture, 0).await;
        assert_eq!(probe.entered.get(), 1);
    })
    .await;
}
}

remote_fault_test! {
async fn a_reply_lost_with_its_session_arrives_on_the_replacement_session_without_running_the_call_again() {
    lose_query_frame(true).await;
}
}

remote_fault_test! {
async fn a_request_the_worker_never_received_is_sent_again_on_the_replacement_session() {
    lose_query_frame(false).await;
}
}

async fn lose_query_frame(reply: bool) {
    in_both_directions_with_provider(Probe::install, async |fixture, probe| {
        let integration = fixture.integration().await;
        let mut sent = fixture
            .from_controller
            .observe("request", "singleQuery.run");
        let mut lost = if reply {
            fixture
                .from_worker
                .disconnect_once("result", "singleQuery.run")
        } else {
            fixture
                .from_controller
                .disconnect_once("request", "singleQuery.run")
        };
        let answer = query(&integration, "query result", CancellationToken::new());
        assert_eq!(answer.await.unwrap(), "query result");
        let old = lost.recv().await.unwrap().session.id.clone();
        assert_eq!(sent.recv().await.unwrap().session.id, old);
        fixture.ready_after(Some(&old)).await;
        if !reply {
            assert_eq!(
                sent.recv().await.unwrap().session.id,
                fixture.controller.current().unwrap().id
            );
        }
        assert!(sent.try_recv().is_err());
        assert_eq!(probe.entered.get(), 1);
    })
    .await;
}

remote_fault_test! {
async fn a_call_running_when_its_session_is_lost_finishes_and_answers_on_the_replacement_session() {
    in_both_directions_with_provider(Probe::install, async |fixture, probe| {
        let integration = fixture.integration().await;
        probe.blocked.set(true);
        let mut answer = Box::pin(query(
            &integration,
            "answer after the reconnect",
            CancellationToken::new(),
        ));
        assert!(poll!(&mut answer).is_pending());
        probe.wait_for(&probe.entered, 1).await;
        let old = fixture.controller.current().unwrap();
        old.close(None);
        fixture.ready_after(Some(&old.id)).await;
        assert!(poll!(&mut answer).is_pending());
        assert_eq!(probe.cancelled.get(), 0);
        probe.release.cancel();
        assert_eq!(answer.await.unwrap(), "answer after the reconnect");
        assert_eq!(probe.entered.get(), 1);
        assert_eq!(probe.cancelled.get(), 0);
    })
    .await;
}
}

remote_fault_test! {
async fn a_call_its_caller_abandons_while_parked_is_cancelled_on_the_worker_at_the_next_reconcile() {
    abandon_parked(1).await;
}
}

remote_fault_test! {
async fn a_replacement_session_installs_while_its_worker_runs_a_full_budget_of_abandoned_calls_and_cancels_them() {
    abandon_parked(RPC_CALL_LIMIT).await;
}
}

async fn abandon_parked(count: usize) {
    in_both_directions_with_provider(Probe::install, async |fixture, probe| {
        let integration = fixture.integration().await;
        probe.blocked.set(true);
        let caller = CancellationToken::new();
        let mut answers: FuturesUnordered<_> = (0..count)
            .map(|_| query(&integration, "query result", caller.clone()))
            .collect();
        assert!(poll!(answers.next()).is_pending());
        probe.wait_for(&probe.entered, count).await;
        assert_eq!(fixture.running_journaled_calls(), count);
        let mut held = fixture.from_worker.hold("result", "executor.describe");
        let old = fixture.controller.current().unwrap();
        old.close(None);
        let description = held.recv().await.unwrap();
        drop(held);
        caller.cancel();
        while let Some(answer) = answers.next().await {
            assert_unknown(answer.unwrap_err().as_ref());
        }
        assert_eq!(probe.cancelled.get(), 0);
        assert_eq!(fixture.running_journaled_calls(), count);
        description.release();
        fixture.ready_after(Some(&old.id)).await;
        probe.wait_for(&probe.cancelled, count).await;
        assert_eq!(fixture.running_journaled_calls(), 0);
        assert_eq!(probe.entered.get(), count);
    })
    .await;
}

remote_fault_test! {
async fn calls_a_replacement_session_adopts_do_not_keep_it_from_installing() {
    in_both_directions_with_provider(Probe::install, async |fixture, probe| {
        let integration = fixture.integration().await;
        context(&integration, &fixture.project, "binding-to-resume").await;
        probe.blocked.set(true);
        let count = RPC_CALL_LIMIT - 1;
        let mut answers: FuturesUnordered<_> = (0..count)
            .map(|_| {
                query(
                    &integration,
                    "answer after the reconnect",
                    CancellationToken::new(),
                )
            })
            .collect();
        assert!(poll!(answers.next()).is_pending());
        probe.wait_for(&probe.entered, count).await;
        let old = fixture.controller.current().unwrap();
        old.close(None);
        fixture.ready_after(Some(&old.id)).await;
        assert!(poll!(answers.next()).is_pending());
        assert_eq!(fixture.running_journaled_calls(), count);
        probe.release.cancel();
        for _ in 0..count {
            assert_eq!(
                answers.next().await.unwrap().unwrap(),
                "answer after the reconnect"
            );
        }
        assert!(answers.is_empty());
        assert_eq!(probe.entered.get(), count);
        assert_eq!(probe.cancelled.get(), 0);
    })
    .await;
}
}

remote_fault_test! {
async fn a_parked_call_survives_a_replacement_session_lost_while_it_reconciles() {
    in_both_directions_with_provider(Probe::install, async |fixture, probe| {
        let integration = fixture.integration().await;
        probe.blocked.set(true);
        let mut answer = Box::pin(query(
            &integration,
            "answer after two reconnects",
            CancellationToken::new(),
        ));
        assert!(poll!(&mut answer).is_pending());
        probe.wait_for(&probe.entered, 1).await;
        let mut reconciles = fixture
            .from_controller
            .observe("request", "calls.reconcile");
        let mut lost = fixture
            .from_controller
            .disconnect_once("request", "calls.reconcile");
        let initial = fixture.controller.current().unwrap();
        initial.close(None);
        let middle = lost.recv().await.unwrap();
        assert_ne!(middle.session.id, initial.id);
        fixture.ready_after(Some(&middle.session.id)).await;
        assert!(poll!(&mut answer).is_pending());
        probe.release.cancel();
        assert_eq!(answer.await.unwrap(), "answer after two reconnects");
        assert_eq!(probe.entered.get(), 1);
        let sessions: Vec<_> = std::iter::from_fn(|| reconciles.try_recv().ok())
            .filter(|frame| frame.session.lane == RpcLane::Primary)
            .map(|frame| frame.session.id.clone())
            .collect();
        assert_eq!(
            sessions,
            [
                middle.session.id.clone(),
                fixture.controller.current().unwrap().id.clone()
            ]
        );
    })
    .await;
}
}

remote_fault_test! {
async fn disposing_the_executor_settles_a_parked_call_as_unknown_and_a_held_call_as_not_dispatched() {
    in_both_directions_with_provider(Probe::install, async |fixture, probe| {
        let integration = fixture.integration().await;
        probe.blocked.set(true);
        let mut parked = Box::pin(query(&integration, "parked", CancellationToken::new()));
        assert!(poll!(&mut parked).is_pending());
        probe.wait_for(&probe.entered, 1).await;
        let mut hold = fixture.from_worker.hold("result", "executor.describe");
        fixture.controller.current().unwrap().close(None);
        let _description = hold.recv().await.unwrap();
        assert_eq!(
            fixture.client.availability(),
            ExecutorAvailability::Reconnecting
        );
        let mut held = Box::pin(query(&integration, "held", CancellationToken::new()));
        assert!(poll!(&mut held).is_pending());
        fixture.client.dispose().await.unwrap();
        assert_unknown(parked.await.unwrap_err().as_ref());
        assert_not_dispatched(held.await.unwrap_err().as_ref());
        probe.release.cancel();
        assert_eq!(probe.entered.get(), 1);
    })
    .await;
}
}

remote_fault_test! {
async fn a_restarted_worker_leaves_a_parked_call_unknown_and_a_held_call_not_dispatched() {
    remote_faults::in_both_directions_with_restarts(Probe::install, async |fixture, probe| {
        let integration = fixture.integration().await;
        let old_instance = integration.producers.scope().unwrap().instance_id;
        probe.blocked.set(true);
        let mut parked = Box::pin(query(&integration, "parked", CancellationToken::new()));
        assert!(poll!(&mut parked).is_pending());
        probe.wait_for(&probe.entered, 1).await;
        let old = fixture.controller.current().unwrap().id.clone();
        let (did_change, mut changes) = tokio::sync::mpsc::unbounded_channel();
        let _sub = Subscription::new(
            fixture
                .client
                .on_availability_changed(Rc::new(move |state| did_change.send(state).unwrap())),
        );
        fixture.stop_worker_for_restart().await;
        assert_eq!(
            changes.recv().await.unwrap(),
            ExecutorAvailability::Reconnecting
        );
        let mut held = Box::pin(query(&integration, "held", CancellationToken::new()));
        assert!(poll!(&mut held).is_pending());
        let mut second = None;
        let replacement = fixture
            .start_replacement_worker(|scope, integration| {
                second = Some(Probe::install(scope, integration));
            })
            .await;
        let second = second.unwrap();
        assert_eq!(changes.recv().await.unwrap(), ExecutorAvailability::Offline);
        fixture.ready_after(Some(&old)).await;
        assert_ne!(
            integration.producers.scope().unwrap().instance_id,
            old_instance
        );
        assert_unknown(parked.await.unwrap_err().as_ref());
        assert_not_dispatched(held.await.unwrap_err().as_ref());
        assert_eq!(second.entered.get(), 0);
        assert_eq!(
            query(&integration, "query result", CancellationToken::new())
                .await
                .unwrap(),
            "query result"
        );
        assert_eq!(second.entered.get(), 1);
        probe.release.cancel();
        drop(_sub);
        replacement.dispose().await;
    })
    .await;
}
}

fn assert_not_dispatched(error: &(dyn std::error::Error + 'static)) {
    assert_eq!(
        as_agent_call_error(error).unwrap().outcome,
        AgentDeliveryOutcome::NotDispatched
    );
}
