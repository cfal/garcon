use crate::{remote_fault_test, support::remote_faults};

use futures::{future::LocalBoxFuture, poll};
use garcon_contract::chat_modes::{PermissionMode, ThinkingMode};
use garcon_interface::{
    execution::{AgentExecutionHandle, AgentPrepareProjectPathUpdateRequest},
    native_fork::AgentNativeForkRequest,
    resources::ExecutorResult,
};
use remote_faults::{
    NativeProvider, ResumePause, assert_unknown, cancelled, chat, context, in_both_directions,
    in_both_directions_with_provider, resume, start,
};
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;

remote_fault_test! {
async fn stop_cancels_a_resumed_native_turn_before_mark_started_after_the_rpc_returns() {
    in_both_directions_with_provider(NativeProvider::install, async |fixture, native| {
        let integration = fixture.integration().await;
        let (entered, entry) = oneshot::channel();
        let (release, wait) = oneshot::channel();
        let (observed, settled) = oneshot::channel();
        native.resume_pause.set(Some(ResumePause {
            entered,
            release: wait,
            observed_cancellation: observed,
        }));
        let ctx = context(&integration, &fixture.project, "pending-resume").await;
        let signal = CancellationToken::new();
        let handle = integration
            .execution
            .resume(resume(ctx), cancelled(&signal))
            .await
            .unwrap();
        entry.await.unwrap();
        signal.cancel();
        integration.execution.abort(handle, None).await.unwrap();
        release.send(()).unwrap();
        assert!(settled.await.unwrap(), "native admission was not cancelled");
        fixture.round_trip().await;
        assert_eq!(native.resumes_started.get(), 0);
    })
    .await;
}
}

remote_fault_test! {
async fn cancelling_during_native_path_preparation_still_returns_its_rollback_resource() {
    cancel_path_preparation(true).await;
}
}

remote_fault_test! {
async fn cancelled_path_preparations_roll_back_before_a_new_path_decision() {
    cancel_path_preparation(false).await;
}
}

async fn cancel_path_preparation(pending_in_provider: bool) {
    in_both_directions(async |fixture| {
        let integration = fixture.integration().await;
        let updates = integration.project_path_updates.as_ref().unwrap();
        let request = AgentPrepareProjectPathUpdateRequest {
            chat: chat(&fixture.project),
            next_project_path: format!("{}/next", fixture.project),
        };
        let mut rolls = fixture
            .from_worker
            .observe("result", "projectPathUpdates.rollback");
        let (entered, entered_rx) = oneshot::channel();
        let (release, release_rx) = oneshot::channel();
        let mut held = if pending_in_provider {
            fixture
                .provider
                .prepare_pause
                .set(Some((entered, release_rx)));
            None
        } else {
            Some(
                fixture
                    .from_worker
                    .hold("result", "projectPathUpdates.prepare"),
            )
        };
        let signal = CancellationToken::new();
        let mut preparing = Box::pin(updates.prepare(request.clone(), cancelled(&signal)));
        assert!(poll!(&mut preparing).is_pending());
        let held_reply = if let Some(held) = held.as_mut() {
            let reply = held.recv().await.unwrap();
            fixture.round_trip().await;
            Some(reply)
        } else {
            entered_rx.await.unwrap();
            None
        };
        signal.cancel();
        assert_unknown(preparing.await.unwrap_err().as_ref());
        fixture.round_trip().await;
        assert_eq!(fixture.provider.rollbacks.get(), 0);
        if let Some(reply) = held_reply {
            drop(held.take());
            reply.release();
        } else {
            release.send(()).unwrap();
        }
        rolls.recv().await.unwrap();
        assert_eq!(fixture.provider.rollbacks.get(), 1);
        let replacement = updates
            .prepare(request.clone(), None)
            .await
            .unwrap()
            .unwrap();
        updates
            .rollback(replacement.preparation, None)
            .await
            .unwrap();
        rolls.recv().await.unwrap();
        assert_eq!(fixture.provider.rollbacks.get(), 2);
    })
    .await;
}

remote_fault_test! {
async fn stop_aborts_the_eventual_execution_start_handle_when_its_reply_is_in_transit() {
    abort_late_handle("execution.start").await;
}
}

remote_fault_test! {
async fn stop_aborts_the_eventual_execution_resume_handle_when_its_reply_is_in_transit() {
    abort_late_handle("execution.resume").await;
}
}

remote_fault_test! {
async fn stop_aborts_the_eventual_compaction_compact_handle_when_its_reply_is_in_transit() {
    abort_late_handle("compaction.compact").await;
}
}

async fn abort_late_handle(method: &'static str) {
    in_both_directions(async |fixture| {
        let integration = fixture.integration().await;
        let mut aborts = fixture.from_worker.observe("result", "execution.abort");
        let mut held = fixture.from_worker.hold("result", method);
        let ctx = context(&integration, &fixture.project, method).await;
        let signal = CancellationToken::new();
        let options = cancelled(&signal);
        let mut launch: LocalBoxFuture<'_, ExecutorResult<AgentExecutionHandle>> = match method {
            "execution.start" => integration.execution.start(start(ctx), options),
            "execution.resume" => integration.execution.resume(resume(ctx), options),
            _ => integration
                .compaction
                .as_ref()
                .unwrap()
                .compact(resume(ctx), options),
        };
        assert!(poll!(&mut launch).is_pending());
        let reply = held.recv().await.unwrap();
        fixture.round_trip().await;
        signal.cancel();
        assert_unknown(launch.await.unwrap_err().as_ref());
        assert_eq!(fixture.provider.launches.get(), 1);
        assert_eq!(fixture.provider.aborts.get(), 0);
        reply.release();
        assert_eq!(aborts.recv().await.unwrap().body["value"], true);
        assert!(
            integration
                .execution
                .running_sessions(None)
                .await
                .unwrap()
                .is_empty()
        );
        assert_eq!(fixture.provider.aborts.get(), 1);
        assert_eq!(
            fixture.client.availability(),
            garcon_interface::execution_runtime::ExecutorAvailability::Ready
        );
    })
    .await;
}

remote_fault_test! {
async fn cancelled_native_forks_discard_their_late_materialized_session() {
    in_both_directions(async |fixture| {
        let integration = fixture.integration().await;
        let fork = integration.forking.as_ref().unwrap();
        let mut held = fixture.from_worker.hold("result", "forking.fork");
        let mut discarded = fixture.from_worker.observe("result", "forking.discard");
        let source = chat(&fixture.project);
        let signal = CancellationToken::new();
        let mut pending = Box::pin(fork.fork(
            AgentNativeForkRequest {
                expected_project_path: None,
                chat_id: "1783725900000001".into(),
                project_path: fixture.project.clone(),
                model: source.model.clone(),
                permission_mode: PermissionMode::Default,
                thinking_mode: ThinkingMode::None,
                settings: source.settings.clone(),
                endpoint: None,
                signal: signal.clone(),
                source,
                at_user_input: false,
                prompted: false,
                prompted_tip_meta: None,
                provider_meta: None,
            },
            None,
        ));
        assert!(poll!(&mut pending).is_pending());
        let reply = held.recv().await.unwrap();
        fixture.round_trip().await;
        signal.cancel();
        assert_unknown(pending.await.unwrap_err().as_ref());
        assert_eq!(fixture.provider.discards.get(), 0);
        reply.release();
        discarded.recv().await.unwrap();
        fixture.round_trip().await;
        assert_eq!(fixture.provider.discards.get(), 1);
    })
    .await;
}
}
