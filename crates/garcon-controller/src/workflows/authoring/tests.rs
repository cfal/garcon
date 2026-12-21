use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
};

use garcon_base::http_body::MalformedJsonError;
use garcon_contract::workflows::{
    WorkflowBundle, WorkflowFixture, WorkflowLimits, WorkflowObservation, WorkflowSimulateResponse,
    WorkflowSimulationKind, WorkflowSimulationStatus, WorkflowValidateResponse,
};
use garcon_http::routes::workflows::WorkflowPrincipal;
use serde_json::json;
use tokio_util::sync::CancellationToken;

use super::*;

#[derive(Default)]
struct RecordingEvaluator {
    seen: Mutex<Vec<String>>,
    reply_bytes: Mutex<usize>,
}

impl WorkflowEvaluator for RecordingEvaluator {
    fn validate(
        &self,
        request: &WorkflowValidateRequest,
        _: Option<garcon_contract::workflows::WorkflowTarget>,
        _: Option<&garcon_contract::workflows::WorkflowData>,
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
        let reply_bytes = *self.reply_bytes.lock().unwrap();
        WorkflowSimulateResponse {
            kind: WorkflowSimulationKind::Simulation,
            draft_revision: request.draft_revision,
            bundle_digest: "digest-a".into(),
            scenario_digest: "x".repeat(reply_bytes.max(1)),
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
        run_defaults: None,
        entry: "file-0.py".into(),
        semantics_version: garcon_contract::workflows::WorkflowSemanticsVersion::Monty,
        files: (0..files)
            .map(|index| (format!("file-{index}.py"), "x".repeat(bytes_per_file)))
            .collect::<BTreeMap<_, _>>(),
    }
}

fn simulate_request(
    fixtures: usize,
    max_operations: u32,
    text_bytes: usize,
) -> WorkflowSimulateRequest {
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
                    text: "s".repeat(text_bytes.max(1)),
                },
            })
            .collect(),
        limits: WorkflowLimits { max_operations },
    }
}

fn body<T: Serialize>(value: &T) -> JsonBody {
    JsonBody::json(serde_json::to_vec(value).unwrap())
}

fn browser() -> WorkflowRequest {
    WorkflowRequest::new(CancellationToken::new(), WorkflowPrincipal::LocalBrowser)
}

fn service() -> (Arc<RecordingEvaluator>, WorkflowAuthoringService) {
    let evaluator = Arc::new(RecordingEvaluator::default());
    let service = WorkflowAuthoringService::new(evaluator.clone(), AUTHORING_BUDGET);
    (evaluator, service)
}

fn status_and_code(error: &(dyn Error + 'static)) -> (u16, ErrorCode) {
    let error = error.downcast_ref::<DomainError>().expect("a domain error");
    (error.status, error.code)
}

#[tokio::test]
async fn decodes_evaluates_and_encodes_drafts_on_the_authoring_worker() {
    let (evaluator, service) = service();
    let validated = service
        .validate(
            &browser(),
            body(&WorkflowValidateRequest {
                draft_revision: 7,
                bundle: bundle(2, 64),
            }),
        )
        .await
        .unwrap();
    let validated: WorkflowValidateResponse =
        garcon_js::json::from_slice(validated.bytes()).unwrap();
    assert_eq!(validated.draft_revision, 7);
    let simulated = service
        .simulate(&browser(), body(&simulate_request(3, 40, 8)))
        .await
        .unwrap();
    let simulated: WorkflowSimulateResponse =
        garcon_js::json::from_slice(simulated.bytes()).unwrap();
    assert_eq!(simulated.status, WorkflowSimulationStatus::Completed);
    assert_eq!(
        *evaluator.seen.lock().unwrap(),
        ["validate:7", "simulate:3:40"]
    );
    service.close().await;
}

#[tokio::test]
async fn refuses_oversized_inputs_and_scenarios_before_evaluating() {
    let (evaluator, service) = service();
    let mut large_inputs = simulate_request(1, 5, 8);
    large_inputs
        .inputs
        .insert("topic".into(), json!("t".repeat(MAX_INPUT_BYTES)));
    for request in [
        large_inputs,
        simulate_request(1, 5, MAX_FIXTURE_BYTES),
        simulate_request(8, 5, MAX_SCENARIO_BYTES / 7),
        simulate_request(MAX_FIXTURES + 1, 5, 1),
    ] {
        let error = service
            .simulate(&browser(), body(&request))
            .await
            .expect_err("the request is over a clamp");
        assert_eq!(
            status_and_code(error.as_ref()),
            (413, ErrorCode::WORKFLOW_REQUEST_TOO_LARGE)
        );
    }
    assert!(evaluator.seen.lock().unwrap().is_empty());
    service.close().await;
}

#[tokio::test]
async fn reports_malformed_and_mistyped_bodies_as_request_errors() {
    let (evaluator, service) = service();
    let malformed = service
        .validate(
            &browser(),
            JsonBody::json(b"{\"draftRevision\":".as_slice()),
        )
        .await
        .expect_err("the body is not JSON");
    assert!(malformed.is::<MalformedJsonError>());
    let mistyped = service
        .validate(
            &browser(),
            JsonBody::json(br#"{"draftRevision":"7","bundle":{}}"#.as_slice()),
        )
        .await
        .expect_err("the body has the wrong shape");
    assert!(!mistyped.is::<DomainError>());
    assert!(mistyped.to_string().starts_with("Invalid request body"));
    assert!(evaluator.seen.lock().unwrap().is_empty());
    service.close().await;
}

#[tokio::test]
async fn refuses_a_reply_whose_encoded_bytes_exceed_the_limit() {
    let (evaluator, service) = service();
    *evaluator.reply_bytes.lock().unwrap() = REPLY_LIMIT.bytes;
    let error = service
        .simulate(&browser(), body(&simulate_request(1, 5, 8)))
        .await
        .expect_err("the reply is over its limit");
    assert_eq!(
        status_and_code(error.as_ref()),
        (503, ErrorCode::WORKFLOW_EVALUATION_UNAVAILABLE)
    );
    *evaluator.reply_bytes.lock().unwrap() = REPLY_LIMIT.bytes - 4096;
    let encoded = service
        .simulate(&browser(), body(&simulate_request(1, 5, 8)))
        .await
        .expect("a reply just under the limit is sent");
    assert!(encoded.bytes().len() <= REPLY_LIMIT.bytes);
    service.close().await;
}
