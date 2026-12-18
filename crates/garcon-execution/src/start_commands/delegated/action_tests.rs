use super::*;
use garcon_base::json_file_store::{FileAccess, JsonFileStore, WriteFileError};
use garcon_interface::domain_error::DomainError;

async fn atomic_failure(renamed: bool) -> Box<dyn Error> {
    let root = tempfile::tempdir().unwrap();
    let directory = root.path().join("occupied");
    tokio::fs::create_dir(&directory).await.unwrap();
    let error = JsonFileStore::default()
        .write_file_atomic(&directory, b"{}", FileAccess::ProcessDefault)
        .await
        .unwrap_err();
    let WriteFileError::Atomic(mut error) = error else {
        panic!("expected an atomic rename failure: {error:?}")
    };
    assert!(!error.renamed);
    error.renamed = renamed;
    Box::new(error)
}

#[tokio::test]
async fn distinguishes_rejected_starts_from_uncertain_writes() {
    assert!(matches!(
        start_failure(atomic_failure(false).await).kind,
        AgentStartFailureKind::Rejected(AgentStartRejection::Other)
    ));
    assert!(matches!(
        start_failure(atomic_failure(true).await).kind,
        AgentStartFailureKind::AggregateOrRenamed
    ));
    let aggregate = ExecutionAggregateError {
        primary: Rc::new("Synthetic start failure".into()),
        secondary: "Synthetic rollback failure".into(),
        message: "Synthetic aggregate".into(),
    };
    assert!(matches!(
        start_failure(aggregate.into()).kind,
        AgentStartFailureKind::AggregateOrRenamed
    ));
}

#[test]
fn preserves_compensation_and_preamble_rejection_reasons() {
    let domain = |code| DomainError::new(code, "Synthetic refusal", 409, false);
    let compensated = AgentStartCompensatedError(domain(ErrorCode::UNSUPPORTED_AGENT).into());
    assert!(matches!(
        start_failure(compensated.into()).kind,
        AgentStartFailureKind::Compensated(AgentStartRejection::DomainOrValidation(
            ErrorCode::UNSUPPORTED_AGENT
        ))
    ));
    for (code, expected) in [
        (
            ErrorCode::PREAMBLE_SLASH_COMMAND_BLOCKED,
            AgentPreambleRejectionReason::SlashCommandBlocked,
        ),
        (
            ErrorCode::PREAMBLE_SELECTION_COMPOSITION_INVALID,
            AgentPreambleRejectionReason::CompositionInvalid,
        ),
    ] {
        assert!(
            matches!(start_failure(domain(code).into()).kind, AgentStartFailureKind::Preamble(reason) if reason == expected)
        );
    }
}
