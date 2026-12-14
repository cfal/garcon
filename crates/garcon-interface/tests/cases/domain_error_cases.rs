use std::error::Error;

use garcon_cases::{CaseError, Stats, replay};
use garcon_interface::domain_error::{
    DomainError, DomainErrorKind, as_domain_error, transcript_unavailable_message,
};
use serde_json::{Value, json};

fn assert_all_match(module: &str, stats: Stats) {
    assert_eq!(
        stats.with_wildcards, 0,
        "{module}: the recording has wildcards"
    );
    assert_eq!(stats.passed, stats.total, "{module}: recorded cases differ");
}

#[test]
fn domain_error_cases_match() {
    let stats = replay(
        concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/cases/server-common/domain-error"
        ),
        |function, args| match function {
            "transcriptUnavailableMessage" => {
                let retryable = args
                    .first()
                    .and_then(Value::as_bool)
                    .ok_or_else(|| CaseError::unhandled(function))?;
                Ok(json!(transcript_unavailable_message(retryable)))
            }
            _ => Err(CaseError::unhandled(function)),
        },
    );
    assert_all_match("domain-error", stats);
}

#[test]
fn the_handoff_error_can_be_matched_by_kind() {
    let error: Box<dyn Error> = Box::new(DomainError::new_ownership_transfer_pending());
    assert_eq!(
        as_domain_error(error.as_ref()).map(|domain| &domain.kind),
        Some(&DomainErrorKind::OwnershipTransferPending),
    );
}
