use std::{future::Future, pin::Pin};

use garcon_execution::types::ServerControlDisposition;

use super::*;

fn signal(token: &CancellationToken) -> ControlInputSignal<'_> {
    ControlInputSignal {
        token,
        reason: &|| "Synthetic source removed".into(),
    }
}

async fn reached<T>(event: &Notify, mut operation: Pin<&mut impl Future<Output = T>>) {
    tokio::time::timeout(Duration::from_secs(3), async {
        tokio::select! {
            () = event.notified() => {}
            _ = &mut operation => panic!("control operation settled before the provider checkpoint"),
        }
    })
    .await
    .expect("control operation reaches the provider checkpoint");
}

#[tokio::test]
async fn falls_back_once_when_the_emitting_turn_settles_during_asynchronous_target_capture() {
    LocalSet::new().run_until(async {
        let (execution, ports) = fixture("held-control-capture");
        let source = execution.reserve_direct_turn(&crate::fixture_chat_id(CHAT), &identity("first")).unwrap();
        let token = CancellationToken::new();
        let reserved = Cell::new(0);
        let mut delivery = std::pin::pin!(execution.deliver_control_input(
            crate::fixture_chat_id(CHAT), "Synthetic command feedback", VIEW, Some("first"), signal(&token),
            Box::new(|_| { reserved.set(reserved.get() + 1); Ok(()) }),
        ));
        reached(&ports.capture_entered, delivery.as_mut()).await;
        execution.release_direct_turn(&source).await.unwrap();
        ports.capture_released.notify_one();
        delivery.await.unwrap();
        tokio::time::timeout(Duration::from_secs(3), settle_launched(&execution, &ports))
            .await.unwrap().unwrap();
        execution.wait_for_dispatches().await.unwrap();
        assert_eq!(reserved.get(), 1);
        assert_eq!(ports.target_captures.get(), 1);
        assert!(matches!(&ports.effects.borrow()[..], [run] if run[0] == "run" && run[1] == "Synthetic command feedback"));
    }).await;
}

#[tokio::test]
async fn queues_server_control_input_instead_of_steering_a_successor_after_target_capture() {
    LocalSet::new().run_until(async {
        let (execution, ports) = fixture("held-control-capture");
        let source = execution.reserve_direct_turn(&crate::fixture_chat_id(CHAT), &identity("first")).unwrap();
        let token = CancellationToken::new();
        let input = control_input();
        let mut delivery = std::pin::pin!(execution.deliver_server_control_input(CHAT, input.clone(), signal(&token)));
        reached(&ports.capture_entered, delivery.as_mut()).await;
        execution.release_direct_turn(&source).await.unwrap();
        let successor = execution.reserve_direct_turn(&crate::fixture_chat_id(CHAT), &identity("successor")).unwrap();
        ports.capture_released.notify_one();
        assert!(matches!(delivery.await.unwrap(), ServerControlDisposition::Queued));
        assert_eq!(ports.target_captures.get(), 1);
        assert!(ports.effects.borrow().is_empty());
        let stored = execution.read_chat_execution_control(CHAT).await.unwrap();
        assert!(matches!(&stored.control_entries[..], [entry] if entry.input.content == input.content));
        execution.begin_shutdown();
        execution.release_direct_turn(&successor).await.unwrap();
        execution.wait_for_dispatches().await.unwrap();
    }).await;
}

#[tokio::test]
async fn captures_and_steers_server_control_input_within_one_interactive_deadline() {
    LocalSet::new()
        .run_until(async {
            let (execution, ports) = fixture("prepared-control-steer");
            let source = execution
                .reserve_direct_turn(&crate::fixture_chat_id(CHAT), &identity("first"))
                .unwrap();
            let token = CancellationToken::new();
            let deadline = Some(2345.5);
            assert!(matches!(
                execution
                    .offer_server_control_input(CHAT, &control_input(), signal(&token), deadline)
                    .await
                    .unwrap(),
                ServerControlOffer::Delivered
            ));
            assert_eq!(*ports.capture_deadlines.borrow(), [deadline]);
            assert_eq!(*ports.steer_deadlines.borrow(), [deadline]);
            execution.release_direct_turn(&source).await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn steers_background_server_control_input_without_an_interactive_deadline() {
    LocalSet::new()
        .run_until(async {
            let (execution, ports) = fixture("prepared-control-steer");
            let source = execution
                .reserve_direct_turn(&crate::fixture_chat_id(CHAT), &identity("first"))
                .unwrap();
            let token = CancellationToken::new();
            assert!(matches!(
                execution
                    .deliver_server_control_input(CHAT, control_input(), signal(&token))
                    .await
                    .unwrap(),
                ServerControlDisposition::Delivered
            ));
            assert_eq!(*ports.capture_deadlines.borrow(), [None]);
            assert_eq!(*ports.steer_deadlines.borrow(), [None]);
            execution.release_direct_turn(&source).await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn keeps_user_target_capture_fail_fast_when_the_node_is_unavailable() {
    LocalSet::new()
        .run_until(async {
            let (execution, ports) = fixture("capture-unavailable");
            let source = execution
                .reserve_direct_turn(&crate::fixture_chat_id(CHAT), &identity("first"))
                .unwrap();
            let failure = execution
                .capture_steer_target(CHAT, 2345.5)
                .await
                .unwrap_err();
            let unavailable = failure.downcast_ref::<DomainError>().unwrap();
            assert_eq!(unavailable.code, ErrorCode::EXECUTOR_UNAVAILABLE);
            assert_eq!(unavailable.status, 503);
            assert_eq!(failure.to_string(), "Node reconnecting");
            assert!(ports.effects.borrow().is_empty());
            execution.release_direct_turn(&source).await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn cancels_control_fallback_while_waiting_after_failed_target_capture() {
    LocalSet::new()
        .run_until(async {
            let (execution, ports) = fixture("capture-failure");
            let source = execution
                .reserve_direct_turn(&crate::fixture_chat_id(CHAT), &identity("first"))
                .unwrap();
            let token = CancellationToken::new();
            let mut delivery = std::pin::pin!(execution.deliver_control_input(
                crate::fixture_chat_id(CHAT),
                "Synthetic command feedback",
                VIEW,
                Some("first"),
                signal(&token),
                Box::new(|_| panic!("cancelled control must not reserve another turn")),
            ));
            reached(&ports.capture_entered, delivery.as_mut()).await;
            assert!(futures::poll!(&mut delivery).is_pending());
            token.cancel();
            assert_eq!(
                delivery.await.unwrap_err().to_string(),
                "Synthetic source removed"
            );
            execution.release_direct_turn(&source).await.unwrap();
            execution.wait_for_dispatches().await.unwrap();
            assert!(ports.effects.borrow().is_empty());
        })
        .await;
}

fn unavailable_checkpoint<'a>(ports: &'a Ports, scenario: &str) -> &'a Notify {
    if scenario == "capture-unavailable" {
        &ports.capture_entered
    } else {
        &ports.steer_entered
    }
}

#[tokio::test]
async fn queues_server_control_after_unavailable_failure_at_and_exact_attempt_settlement() {
    LocalSet::new().run_until(async {
        for scenario in ["capture-unavailable", "dispatch-unavailable"] {
            let (execution, ports) = fixture(scenario);
            let source = execution.reserve_direct_turn(&crate::fixture_chat_id(CHAT), &identity("source")).unwrap();
            let token = CancellationToken::new();
            let input = control_input();
            let mut delivery = std::pin::pin!(execution.deliver_server_control_input(CHAT, input.clone(), signal(&token)));
            reached(unavailable_checkpoint(&ports, scenario), delivery.as_mut()).await;
            assert!(futures::poll!(&mut delivery).is_pending());
            assert!(execution.read_chat_execution_control(CHAT).await.unwrap().control_entries.is_empty());
            assert!(execution.owns_execution(CHAT));

            ports.ready.set(false);
            execution.release_direct_turn(&source).await.unwrap();
            assert!(matches!(delivery.await.unwrap(), ServerControlDisposition::Queued));
            execution.wait_for_dispatches().await.unwrap();
            let queued = execution.read_chat_execution_control(CHAT).await.unwrap();
            assert!(matches!(&queued.control_entries[..], [entry] if entry.input.receipt == input.receipt));
            assert!(!ports.effects.borrow().iter().any(|event| event[0] == "run"));
            assert_eq!(ports.target_captures.get(), 1);
        }
    }).await;
}

#[tokio::test]
async fn schedules_control_input_only_after_unavailable_failure_at_and_emitting_attempt_settlement()
{
    LocalSet::new()
        .run_until(async {
            for scenario in ["capture-unavailable", "dispatch-unavailable"] {
                let (execution, ports) = fixture(scenario);
                let source = execution
                    .reserve_direct_turn(&crate::fixture_chat_id(CHAT), &identity("source"))
                    .unwrap();
                let token = CancellationToken::new();
                let reserved = Cell::new(0);
                let mut delivery = std::pin::pin!(execution.deliver_control_input(
                    crate::fixture_chat_id(CHAT),
                    "Synthetic command feedback",
                    VIEW,
                    Some("source"),
                    signal(&token),
                    Box::new(|_| {
                        reserved.set(reserved.get() + 1);
                        Ok(())
                    }),
                ));
                reached(unavailable_checkpoint(&ports, scenario), delivery.as_mut()).await;
                assert!(futures::poll!(&mut delivery).is_pending());
                assert_eq!(reserved.get(), 0);
                assert!(!ports.effects.borrow().iter().any(|event| event[0] == "run"));
                execution.release_direct_turn(&source).await.unwrap();
                delivery.await.unwrap();
                tokio::time::timeout(Duration::from_secs(3), settle_launched(&execution, &ports))
                    .await
                    .unwrap()
                    .unwrap();
                execution.wait_for_dispatches().await.unwrap();
                assert_eq!(reserved.get(), 1);
                assert_eq!(
                    ports
                        .effects
                        .borrow()
                        .iter()
                        .filter(|event| event[0] == "run")
                        .count(),
                    1
                );
                assert!(
                    execution
                        .read_chat_execution_control(CHAT)
                        .await
                        .unwrap()
                        .control_entries
                        .is_empty()
                );
            }
        })
        .await;
}

#[tokio::test]
async fn delivers_control_steering_without_admitting_or_cleaning_up_user_input() {
    LocalSet::new()
        .run_until(async {
            let (execution, ports) = fixture("prepared-control-steer");
            let source = execution
                .reserve_direct_turn(&crate::fixture_chat_id(CHAT), &identity("source"))
                .unwrap();
            let token = CancellationToken::new();
            execution
                .deliver_control_input(
                    crate::fixture_chat_id(CHAT),
                    "Synthetic command feedback",
                    VIEW,
                    Some("source"),
                    signal(&token),
                    Box::new(|_| panic!("the steer must not reserve a successor")),
                )
                .await
                .unwrap();
            assert_eq!(*ports.effects.borrow(), [json!(["steer"])]);
            assert_eq!(ports.discarded_inputs.get(), 0);
            execution.release_direct_turn(&source).await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn steers_inter_agent_control_input_to_the_active_target_before_queue_admission() {
    LocalSet::new()
        .run_until(async {
            let (execution, ports) = fixture("prepared-control-steer");
            let source = execution
                .reserve_direct_turn(&crate::fixture_chat_id(CHAT), &identity("source"))
                .unwrap();
            let token = CancellationToken::new();
            assert!(matches!(
                execution
                    .deliver_server_control_input(CHAT, control_input(), signal(&token))
                    .await
                    .unwrap(),
                ServerControlDisposition::Delivered
            ));
            assert_eq!(*ports.effects.borrow(), [json!(["steer"])]);
            assert!(
                execution
                    .read_chat_execution_control(CHAT)
                    .await
                    .unwrap()
                    .control_entries
                    .is_empty()
            );
            execution.release_direct_turn(&source).await.unwrap();
        })
        .await;
}
