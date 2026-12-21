use garcon_contract::error_codes::ErrorCode;
use garcon_contract::workflows::{
    WorkflowAction, WorkflowActionKind, WorkflowAddOperationRequest, WorkflowFieldType,
    WorkflowLaunchSource, WorkflowOperationKind, WorkflowPreviewRequest, WorkflowPublishRequest,
    WorkflowStartRequest,
};
use garcon_http::routes::workflows::WorkflowRuns;

use super::super::{WorkflowRunService, run_only_kind};
use super::*;
use crate::workflows::test_support::agent_program;

const PRODUCER_RUN: &str = r#"
async def run(wf, inputs):
    answer = await wf.ask("Continue?", name="gate", choices=[{"id": "yes"}, {"id": "no"}])
    if answer["choice"] == "yes":
        return await wf.collect_signals("Find.", name="collect", signal="finding", schema={"claim": "text"})
    return (await wf.start_chat_blocking("Draft a synthetic note.", name="write"))["text"]

workflow(name="Run-only producers", inputs={"topic": "text"}, run=run)
"#;

async fn operation_actions(service: &WorkflowRunService, run_id: &str) -> Vec<String> {
    service
        .journal
        .operations(run_id.to_owned(), None)
        .await
        .unwrap()
        .items
        .into_iter()
        .map(|operation| operation.action_id)
        .collect()
}

#[test]
fn a_declared_signal_removes_an_otherwise_run_only_action() {
    let chat = agent_program().actions.remove(0);
    assert_eq!(run_only_kind(&chat), Some(WorkflowOperationKind::Agent));
    let schema = [("claim".to_owned(), WorkflowFieldType::Text)];
    let producer = WorkflowAction {
        signals: [("finding".to_owned(), schema.into())].into(),
        ..chat
    };
    assert_eq!(run_only_kind(&producer), None);
}

#[tokio::test]
async fn a_producer_is_neither_offered_nor_accepted_as_a_run_only_operation() {
    LocalSet::new()
        .run_until(async {
            let mut harness = Harness::open().await;
            harness.use_monty().await;
            let service = &harness.service;
            let mut bundle = revision_bundle(2);
            bundle.files.insert("main.py".into(), PRODUCER_RUN.into());
            service
                .publish(
                    &browser(),
                    intent(WorkflowPublishRequest {
                        request_id: "publish-producers".into(),
                        definition_id: "example".into(),
                        expected_revision: Some(1),
                        name: "Run-only producers".into(),
                        bundle,
                    }),
                )
                .await
                .unwrap();
            let source = WorkflowLaunchSource::Published {
                definition_id: "example".into(),
                revision: 2,
            };
            let preview = service
                .preview(
                    &browser(),
                    intent(WorkflowPreviewRequest {
                        source: source.clone(),
                        ..preview_request(4)
                    }),
                )
                .await
                .unwrap();
            let run = service
                .start(
                    &browser(),
                    intent(WorkflowStartRequest {
                        source,
                        ..start_request("start-producers", 4, &preview.preview_digest)
                    }),
                )
                .await
                .unwrap();
            let producer = service
                .run_detail_record(&run.run_id)
                .await
                .unwrap()
                .snapshot
                .program
                .actions
                .into_iter()
                .find(|action| action.id == "collect")
                .unwrap();
            assert_eq!(producer.kind, WorkflowActionKind::Agent);
            assert!(producer.prompt.is_some());
            assert!(!producer.signals.is_empty());
            assert!(!producer.settings.dynamic_model);
            assert!(!producer.settings.dynamic_project);

            let offered = service
                .run_detail(&browser(), run.run_id.clone(), None)
                .await
                .unwrap()
                .additions
                .unwrap()
                .action_ids;
            assert_eq!(offered, ["write"]);

            let cause = completed_operation(service, &run.run_id).await;
            let before = service
                .run_detail(&browser(), run.run_id.clone(), None)
                .await
                .unwrap();
            let added = |request_id: &str, action_id: &str| WorkflowAddOperationRequest {
                request_id: request_id.into(),
                run_id: run.run_id.clone(),
                cause_operation_id: cause.clone(),
                action_id: action_id.into(),
                data: BTreeMap::new(),
            };
            let error = service
                .add_operation(&browser(), intent(added("add-producer", "collect")))
                .await
                .unwrap_err();
            assert_eq!(code(error.as_ref()), ErrorCode::WORKFLOW_VALIDATION_FAILED);
            let refused = service
                .run_detail(&browser(), run.run_id.clone(), None)
                .await
                .unwrap();
            assert_eq!(refused.run.journal_version, before.run.journal_version);
            assert_eq!(operation_actions(service, &run.run_id).await, ["write"]);

            let accepted = service
                .add_operation(&browser(), intent(added("add-chat", "write")))
                .await
                .unwrap();
            assert!(accepted.journal_version.get() > before.run.journal_version.get());
            assert_eq!(
                operation_actions(service, &run.run_id).await,
                ["write", "write"]
            );
            harness.close().await;
        })
        .await;
}
