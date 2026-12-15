use super::*;

#[test]
fn a_prompt_refinement_error_answers_its_domain_refusal() {
    for (code, message, status, retryable) in [
        (
            ErrorCode::PROMPT_REFINEMENT_INVALID_REQUEST,
            "Synthetic invalid request",
            400,
            false,
        ),
        (
            ErrorCode::PROMPT_REFINEMENT_TEMPLATE_INVALID,
            "Synthetic invalid template",
            409,
            false,
        ),
        (
            ErrorCode::PROMPT_REFINEMENT_FAILED,
            "Synthetic refinement failure",
            502,
            true,
        ),
        (
            ErrorCode::PROMPT_REFINEMENT_AGENT_UNAVAILABLE,
            "Synthetic unavailable agent",
            503,
            true,
        ),
    ] {
        let error: Box<dyn Error> = Box::new(PromptRefinementError(
            DomainError::new(code, message, status, retryable)
                .with_cause("Synthetic private provider detail".into()),
        ));
        assert_eq!(
            prompt_refinement_refusal(error.as_ref()),
            Some(PublicRefusal {
                status,
                code: code.as_str(),
                message,
                retryable,
            }),
        );
    }
}

#[test]
fn only_a_prompt_refinement_error_has_a_prompt_refinement_refusal() {
    let bare: Box<dyn Error> = Box::new(DomainError::new(
        ErrorCode::PROMPT_REFINEMENT_FAILED,
        "Synthetic bare domain error",
        502,
        true,
    ));
    assert_eq!(prompt_refinement_refusal(bare.as_ref()), None);
    let unrelated: Box<dyn Error> = "Synthetic unrelated failure".into();
    assert_eq!(prompt_refinement_refusal(unrelated.as_ref()), None);
}
