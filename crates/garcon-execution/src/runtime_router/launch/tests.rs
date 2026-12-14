use garcon_contract::error_codes::ErrorCode;
use garcon_interface::domain_error::DomainError;
use garcon_interface::execution_v5::{AgentExecutionSubmission, WorkflowInputJson};

use super::with_workflow_input;

fn submission() -> Box<AgentExecutionSubmission> {
    Box::new(AgentExecutionSubmission {
        client_message_id: Some("synthetic-input".into()),
        timestamp: "2026-01-01T00:00:00.000Z".into(),
        presentation: None,
        question_reply: None,
        workflow_input_json: None,
    })
}

fn record() -> WorkflowInputJson {
    WorkflowInputJson::parse(r#"{"topic":"synthetic"}"#).unwrap()
}

#[test]
fn attaches_workflow_input_to_the_submitted_literal_command() {
    let attached = with_workflow_input(Some(submission()), Some(record()))
        .unwrap()
        .unwrap();
    assert_eq!(attached.workflow_input_json, Some(record()));
    assert_eq!(
        attached.client_message_id.as_deref(),
        Some("synthetic-input")
    );
}

#[test]
fn leaves_ordinary_starts_unchanged() {
    assert_eq!(
        with_workflow_input(Some(submission()), None).unwrap(),
        Some(submission())
    );
    assert_eq!(with_workflow_input(None, None).unwrap(), None);
}

#[test]
fn refuses_workflow_input_without_a_submission_to_carry_it() {
    let error = with_workflow_input(None, Some(record())).unwrap_err();
    let error = error.downcast_ref::<DomainError>().unwrap();
    assert_eq!(error.code, ErrorCode::VALIDATION_FAILED);
    assert_eq!(error.status, 400);
}
