use super::*;

#[test]
fn a_snippet_error_resolves_to_its_public_refusal_and_no_other_error_does() {
    let mut conflict = SnippetDomainError::new(
        SnippetErrorCode::REVISION_CONFLICT,
        "Synthetic conflict",
        409,
    );
    conflict.retryable = true;
    assert_eq!(
        snippet_refusal(&conflict),
        Some(PublicRefusal {
            status: 409,
            code: SnippetErrorCode::REVISION_CONFLICT.as_str(),
            message: "Synthetic conflict",
            retryable: true,
        })
    );
    let unrelated = std::io::Error::other("Synthetic unrelated failure");
    assert_eq!(snippet_refusal(&unrelated), None);
}
