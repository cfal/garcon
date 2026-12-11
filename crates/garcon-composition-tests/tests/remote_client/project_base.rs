use crate::{remote_fault_test, support::remote_faults};

use std::rc::Rc;

use garcon_base::executor_disconnect::as_agent_call_error;
use garcon_base::subscription::Subscription;
use garcon_interface::{
    errors::AgentDeliveryOutcome, execution_runtime::ExecutorAvailability,
    services::AgentLiteralExecution,
};
use garcon_js::json::Opaque;
use remote_faults::{
    in_both_directions_with_initialization_barrier, in_both_directions_with_provider,
};
use serde_json::json;
use tokio::sync::{Notify, mpsc, oneshot};

fn literal_execution() -> AgentLiteralExecution {
    AgentLiteralExecution {
        selection_label: "Runtime".into(),
        input_format_by_model: Opaque::from_value(json!({})),
        command_models: Vec::new(),
    }
}

remote_fault_test! {
async fn fresh_sessions_update_the_root_without_replacing_facades_or_execution_policy() {
    for literal in [false, true] {
        in_both_directions_with_provider(
            |_, integration| {
                if literal {
                    integration.compaction = None;
                }
                integration.literal_execution = literal.then(literal_execution);
            },
            async |fixture, ()| {
                let integration = fixture.integration().await;
                assert_eq!(integration.literal_execution.is_some(), literal);
                let project = fixture.client.get_project_service(None).await.unwrap();
                let inventory = fixture.client.inventory().unwrap();
                let mut previous = fixture.client.get_info(None).await.unwrap();
                let mut descriptions = fixture.from_worker.hold("result", "executor.describe");
                let mut starts = fixture.from_worker.hold("result", "lifecycle.start");
                for base in ["/", "/workspace/narrow"] {
                    let old = fixture.controller.current().unwrap();
                    old.close(None);
                    let description = descriptions.recv().await.unwrap();
                    let instance = if base == "/" {
                        "root-instance"
                    } else {
                        "narrow-instance"
                    };
                    description.release_edited(|frame| {
                        frame["value"]["info"]["projectBasePath"] = json!(base);
                        frame["value"]["info"]["instanceId"] = json!(instance);
                        for manifest in frame["value"]["integrations"].as_array_mut().unwrap() {
                            manifest["scope"]["instanceId"] = json!(instance);
                        }
                    });
                    let startup = starts.recv().await.unwrap();
                    assert_eq!(fixture.client.availability(), ExecutorAvailability::Offline);
                    assert_eq!(fixture.client.inventory().as_ref(), Some(&inventory));
                    let error = fixture.client.get_info(None).await.unwrap_err();
                    assert_eq!(
                        as_agent_call_error(error.as_ref()).unwrap().outcome,
                        AgentDeliveryOutcome::NotDispatched
                    );
                    startup.release();
                    fixture.ready_after(Some(&old.id)).await;
                    let info = fixture.client.get_info(None).await.unwrap();
                    assert_eq!(info.project_base_path, base);
                    assert_ne!(info.instance_id, previous.instance_id);
                    assert!(Rc::ptr_eq(&integration, &fixture.integration().await));
                    assert_eq!(integration.literal_execution.is_some(), literal);
                    assert!(Rc::ptr_eq(
                        &project,
                        &fixture.client.get_project_service(None).await.unwrap()
                    ));
                    assert_eq!(fixture.client.inventory().as_ref(), Some(&inventory));
                    previous = info;
                }
                assert!(fixture.setup_errors.borrow().is_empty());
            },
        )
        .await;
    }
}
}

remote_fault_test! {
async fn a_root_change_cannot_change_the_accepted_provider_manifest() {
    in_both_directions_with_provider(|_, integration| {
        integration.compaction = None;
        integration.literal_execution = Some(literal_execution());
    }, async |fixture, ()| {
        let inventory = fixture.client.inventory().unwrap();
        let accepted = fixture.integration().await;
        assert_eq!(accepted.literal_execution.as_ref(), Some(&literal_execution()));
        let mut descriptions = fixture.from_worker.hold("result", "executor.describe");
        for field in [
            "descriptor",
            "settings",
            "nativeHistoryImport",
            "literalExecution",
            "commandModels",
            "readiness",
        ] {
            let old = fixture.controller.current().unwrap();
            old.close(None);
            let description = descriptions.recv().await.unwrap();
            let candidate = fixture.controller.current().unwrap();
            let closed = Rc::new(Notify::new());
            let _failure: Subscription = candidate.on_failure(Rc::new({
                let closed = closed.clone();
                move |_| closed.notify_one()
            }));
            description.release_edited(|frame| {
                frame["value"]["info"]["projectBasePath"] = json!("/");
                frame["value"]["info"]["instanceId"] = json!("rejected-instance");
                let manifest = &mut frame["value"]["integrations"][0];
                manifest["scope"]["instanceId"] = json!("rejected-instance");
                match field {
                    "descriptor" => manifest["descriptor"]["label"] = json!("Changed"),
                    "settings" => manifest["settings"]["defaults"]["schemaVersion"] = json!(2),
                    "nativeHistoryImport" => manifest["capabilities"]["nativeHistoryImport"] = json!(false),
                    "literalExecution" => manifest["literalExecution"] = json!(null),
                    "commandModels" => manifest["literalExecution"]["commandModels"] = json!(["fixture"]),
                    "readiness" => manifest["capabilities"]["readiness"] = json!(true),
                    _ => unreachable!(),
                }
            });
            closed.notified().await;
            let error = fixture.setup_errors.borrow().last().cloned();
            assert!(
                error.as_deref().is_some_and(|error| error.contains("provider capabilities changed")),
                "unexpected setup error after changing {field}: {error:?}"
            );
            assert_eq!(fixture.client.availability(), ExecutorAvailability::Offline);
            assert_eq!(fixture.client.inventory().as_ref(), Some(&inventory));
            let replacement = descriptions.recv().await.unwrap();
            replacement.release();
            fixture.ready_after(Some(&candidate.id)).await;
            assert!(Rc::ptr_eq(&accepted, &fixture.integration().await));
        }
    })
    .await;
}
}

remote_fault_test! {
async fn a_superseded_candidate_cannot_publish_over_the_accepted_session() {
    let (entered, mut reached) = mpsc::unbounded_channel();
    let barrier: garcon_remote_client::remote_client::AfterInitialize = Rc::new(move |info| {
        let gate = (info.project_base_path == "/stale").then(|| {
            let (release, paused) = oneshot::channel();
            let (resumed, settled) = oneshot::channel();
            entered.send((release, settled)).unwrap();
            (paused, resumed)
        });
        Box::pin(async move {
            if let Some((paused, resumed)) = gate {
                paused.await.unwrap();
                resumed.send(()).unwrap();
            }
        })
    });
    in_both_directions_with_initialization_barrier(barrier, async |fixture| {
        let mut descriptions = fixture.from_worker.hold("result", "executor.describe");
        descriptions.recv().await.unwrap().release_edited(|frame| {
            frame["value"]["info"]["projectBasePath"] = json!("/stale");
        });
        let (release, settled) = reached.recv().await.unwrap();
        let old = fixture.controller.current().unwrap();
        old.close(None);
        descriptions.recv().await.unwrap().release_edited(|frame| {
            frame["value"]["info"]["projectBasePath"] = json!("/accepted");
        });
        fixture.ready_after(Some(&old.id)).await;
        let accepted = fixture.client.get_info(None).await.unwrap();
        assert_eq!(accepted.project_base_path, "/accepted");
        let integration = fixture.integration().await;
        assert!(!old.connected());
        release.send(()).unwrap();
        settled.await.unwrap();
        fixture.round_trip().await;
        assert_eq!(fixture.client.get_info(None).await.unwrap(), accepted);
        assert!(Rc::ptr_eq(&integration, &fixture.integration().await));
        assert!(fixture.setup_errors.borrow().is_empty());
    })
    .await;
}
}
