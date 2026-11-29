//! Native counterpart to integration-tests/tests/server/executor-launch-reconnect.test.ts.

#[path = "support/remote_faults/mod.rs"]
mod remote_faults;

use std::{cell::Cell, rc::Rc};

use futures::poll;
use garcon_base::{
    executor_disconnect::{EXECUTOR_DISCONNECTED_BEFORE_START, as_agent_call_error},
    subscription::Subscription,
};
use garcon_interface::{
    errors::AgentDeliveryOutcome,
    producer::{
        AgentLaunchOutcome, AgentProducerControlEvent, AgentProducerEvent,
        AgentProducerNotification, AgentProducerNotificationEvent,
    },
    resources::ExecutorCallOptions,
};
use garcon_js::performance_now_ms;
use remote_faults::{assert_unknown, cancelled, context, in_both_directions, start};
use tokio::sync::{mpsc, oneshot};
use tokio_util::sync::CancellationToken;

#[tokio::test]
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

            let mut launch = Box::pin(integration.execution.start(
                start(ctx),
                Some(ExecutorCallOptions {
                    dispatch_deadline: Some(
                        performance_now_ms() + if before_deadline { 10_000.0 } else { 50.0 },
                    ),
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
                let error = launch.await.unwrap_err();
                assert_eq!(
                    as_agent_call_error(error.as_ref()).unwrap().outcome,
                    AgentDeliveryOutcome::NotDispatched
                );
                description.release();
            }
            fixture.ready_after(Some(&session.id)).await;
            assert_eq!(
                fixture.provider.launches.get(),
                usize::from(before_deadline)
            );
        }
    })
    .await;
}

#[tokio::test]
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

#[tokio::test]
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

#[tokio::test]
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

#[tokio::test]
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

#[tokio::test]
async fn lost_success_recovers_the_original_handle_and_replay_cannot_publish_twice() {
    in_both_directions(async |fixture| {
        let integration = fixture.integration().await;
        let ctx = context(&integration, &fixture.project, "lost-success").await;
        let binding = ctx.producer_binding.clone();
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
                run_id: ctx.run_id.clone(),
                title: None,
                content: "Synthetic retained row".into(),
            }),
        });
        let old_notice = held.recv().await.unwrap();
        assert_eq!(notices.get(), 0);
        drop(held);
        let mut lost_reply = fixture
            .from_worker
            .disconnect_once("result", "execution.start");
        let mut launch = Box::pin(integration.execution.start(start(ctx), None));
        assert!(poll!(&mut launch).is_pending());
        let lost = lost_reply.recv().await.unwrap();
        assert_unknown(launch.await.unwrap_err().as_ref());
        fixture.ready_after(Some(&lost.session.id)).await;
        let AgentProducerNotificationEvent::Control(AgentProducerControlEvent::LaunchSettled {
            outcome: AgentLaunchOutcome::Started { handle },
            ..
        }) = notifications.recv().await.unwrap()
        else {
            panic!("expected exactly one recovered handle");
        };
        assert_eq!(
            notices.get(),
            1,
            "launch settled before the retained notice replayed"
        );
        assert_eq!(serde_json::to_value(&handle).unwrap(), lost.body["value"]);
        old_notice.replay_on(&fixture.worker_link.current().unwrap());
        fixture.round_trip().await;
        assert_eq!(
            notices.get(),
            1,
            "a stale sequence published a duplicate notice"
        );
        assert!(integration.execution.abort(handle, None).await.unwrap());
        assert_eq!(fixture.provider.launches.get(), 1);
        assert_eq!(fixture.provider.aborts.get(), 1);
        assert!(notifications.try_recv().is_err());
    })
    .await;
}
