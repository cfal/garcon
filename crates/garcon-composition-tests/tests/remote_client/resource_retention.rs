//! Tests that closed startups keep their errors and completed chats release
//! execution capacity.

use crate::{remote_fault_test, support::remote_faults};

use std::rc::Rc;

use futures::poll;
use garcon_agents_common::execution::runtime_events::AgentRuntimeEvent;
use garcon_base::{executor_disconnect::as_agent_call_error, subscription::Subscription};
use garcon_interface::{
    errors::{AgentDeliveryOutcome, AgentIntegrationErrorCode},
    execution_runtime::ExecutorAvailability,
    producer::{AgentProducerEvent, AgentProducerNotification, AgentProducerNotificationEvent},
};
use remote_faults::{
    NativeProvider, StartPause, assistant_row, context, context_for_chat,
    in_both_directions_with_provider, start,
};
use tokio::sync::{mpsc, oneshot};

remote_fault_test! {
async fn closed_pending_startup_keeps_its_typed_error_without_a_published_session() {
    closed_pending_startup(false).await;
}
}

remote_fault_test! {
async fn closed_pending_startup_keeps_its_typed_error_with_a_published_session() {
    closed_pending_startup(true).await;
}
}

async fn closed_pending_startup(published: bool) {
    in_both_directions_with_provider(NativeProvider::install, async |fixture, native| {
        let integration = fixture.integration().await;
        let ctx = context(
            &integration,
            &fixture.project,
            &format!("starting-{published}"),
        )
        .await;
        let binding = ctx.producer_binding.clone();
        let (entered, entry) = oneshot::channel();
        let (release, wait) = oneshot::channel();
        native.start_pause.set(Some(StartPause {
            publish_session: published,
            entered,
            release: wait,
        }));
        let mut starting = Box::pin(integration.execution.start(start(ctx), None));
        assert!(poll!(&mut starting).is_pending());
        entry.await.unwrap();
        integration.producers.close(binding, None).await.unwrap();
        release.send(()).unwrap();
        let error = starting.await.unwrap_err();
        let error = as_agent_call_error(error.as_ref()).unwrap();
        assert_eq!(error.outcome, AgentDeliveryOutcome::Rejected);
        assert_eq!(error.code, AgentIntegrationErrorCode::STALE_RESOURCE);
        assert_eq!(native.aborts.get(), usize::from(published));
        let next = context(&integration, &fixture.project, &format!("next-{published}")).await;
        let next_binding = next.producer_binding.clone();
        integration
            .execution
            .start(start(next), None)
            .await
            .unwrap();
        assert_eq!(fixture.client.availability(), ExecutorAvailability::Ready);
        integration
            .producers
            .close(next_binding, None)
            .await
            .unwrap();
        assert_eq!(native.publishers.borrow().len(), 2);
    })
    .await;
}

remote_fault_test! {
async fn completed_chats_release_execution_capacity_without_evicting_late_row_bindings() {
    in_both_directions_with_provider(NativeProvider::install, async |fixture, native| {
        let integration = fixture.integration().await;
        let (rows, mut received) = mpsc::unbounded_channel::<AgentProducerNotification>();
        let _listen = Subscription::new(integration.producers.subscribe(Rc::new(move |event| {
            if matches!(
                event.event,
                AgentProducerNotificationEvent::Provider(AgentProducerEvent::Rows { .. })
            ) {
                rows.send(event).unwrap();
            }
            Ok(())
        })));
        let mut first = None;
        for index in 0..4097 {
            let chat = format!("{}", 1783725900000000_u64 + index as u64);
            let ctx = context_for_chat(
                &integration,
                &fixture.project,
                &chat,
                &format!("synthetic-run-{index}"),
            )
            .await;
            let run = ctx.run_id.clone();
            if index == 0 {
                first = Some(ctx.producer_binding.clone());
            }
            integration.execution.start(start(ctx), None).await.unwrap();
            native.end(index, run);
        }
        fixture.round_trip().await;
        assert_eq!(native.publishers.borrow().len(), 4097);
        assert_eq!(fixture.client.availability(), ExecutorAvailability::Ready);
        let first = first.unwrap();
        let row = assistant_row("Synthetic late output");
        native.publish(
            0,
            AgentRuntimeEvent::Rows {
                rows: vec![row.clone()],
            },
        );
        fixture.round_trip().await;
        assert_eq!(
            received.try_recv().unwrap(),
            AgentProducerNotification {
                binding: first.clone(),
                event: AgentProducerNotificationEvent::Provider(AgentProducerEvent::Rows {
                    rows: vec![row]
                }),
            }
        );
        integration.producers.close(first, None).await.unwrap();
        native.publish(0, AgentRuntimeEvent::Rows { rows: vec![] });
        fixture.round_trip().await;
        assert!(received.try_recv().is_err());
    })
    .await;
}
}
