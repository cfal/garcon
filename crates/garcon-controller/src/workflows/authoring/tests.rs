use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
};

use garcon_contract::{
    workflows::{
        WorkflowBundle, WorkflowFixture, WorkflowLimits, WorkflowObservation,
        WorkflowSimulationKind, WorkflowSimulationStatus,
    },
};
use garcon_http::routes::workflows::WorkflowPrincipal;
use tokio_util::sync::CancellationToken;

use super::*;
use garcon_workflows::Interrupt;

#[derive(Default)]
struct RecordingEvaluator {
    seen: Mutex<Vec<String>>,
}

impl WorkflowEvaluator for RecordingEvaluator {
    fn validate(
        &self,
        request: &WorkflowValidateRequest,
        _: &Interrupt,
    ) -> WorkflowValidateResponse {
        self.seen
            .lock()
            .unwrap()
            .push(format!("validate:{}", request.draft_revision));
        WorkflowValidateResponse {
            draft_revision: request.draft_revision,
            bundle_digest: "digest-a".into(),
            program: None,
            diagnostics: Vec::new(),
        }
    }

    fn simulate(
        &self,
        request: &WorkflowSimulateRequest,
        _: &Interrupt,
    ) -> WorkflowSimulateResponse {
        self.seen.lock().unwrap().push(format!(
            "simulate:{}:{}",
            request.scenario.len(),
            request.limits.max_operations
        ));
        WorkflowSimulateResponse {
            kind: WorkflowSimulationKind::Simulation,
            draft_revision: request.draft_revision,
            bundle_digest: "digest-a".into(),
            scenario_digest: "scenario-a".into(),
            status: WorkflowSimulationStatus::Completed,
            pending: Vec::new(),
            trace: Vec::new(),
            diagnostics: Vec::new(),
            unused_fixtures: Vec::new(),
            truncated: false,
            result: None,
        }
    }
}

fn bundle(files: usize, bytes_per_file: usize) -> WorkflowBundle {
    WorkflowBundle {
        entry: "file-0.lua".into(),
        files: (0..files)
            .map(|index| (format!("file-{index}.lua"), "x".repeat(bytes_per_file)))
            .collect::<BTreeMap<_, _>>(),
    }
}

fn simulate_request(fixtures: usize, max_operations: u32) -> WorkflowSimulateRequest {
    WorkflowSimulateRequest {
        draft_revision: 2,
        bundle: bundle(1, 16),
        inputs: BTreeMap::new(),
        scenario: (0..fixtures)
            .map(|index| WorkflowFixture {
                branch_path: Vec::new(),
                action_id: "write".into(),
                occurrence: u32::try_from(index).unwrap() + 1,
                observation: WorkflowObservation::Agent {
                    text: "synthetic".into(),
                },
            })
            .collect(),
        limits: WorkflowLimits { max_operations },
    }
}

fn browser() -> WorkflowRequest {
    WorkflowRequest::new(CancellationToken::new(), WorkflowPrincipal::LocalBrowser)
}

fn service() -> (Arc<RecordingEvaluator>, WorkflowAuthoringService) {
    let evaluator = Arc::new(RecordingEvaluator::default());
    let service = WorkflowAuthoringService::new(evaluator.clone(), AUTHORING_BUDGET);
    (evaluator, service)
}

#[tokio::test]
async fn evaluates_drafts_on_the_authoring_worker() {
    let (evaluator, service) = service();
    let validated = service
        .validate(
            &browser(),
            WorkflowValidateRequest {
                draft_revision: 7,
                bundle: bundle(2, 64),
            },
        )
        .await
        .unwrap();
    assert_eq!(validated.draft_revision, 7);
    let simulated = service
        .simulate(&browser(), simulate_request(3, 40))
        .await
        .unwrap();
    assert_eq!(simulated.status, WorkflowSimulationStatus::Completed);
    service
        .simulate(&browser(), simulate_request(0, 5))
        .await
        .unwrap();
    assert_eq!(
        *evaluator.seen.lock().unwrap(),
        ["validate:7", "simulate:3:40", "simulate:0:5"]
    );
    service.close().await;
}
