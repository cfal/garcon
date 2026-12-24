use garcon_contract::gh::GhRepositoryIdentity;
use garcon_contract::gh_identity::{gh_repository_identity, same_gh_repository};
use garcon_contract::git_error::{GitServiceError, GitServiceErrorCode as Code};
use garcon_interface::resources::ExecutorResult;
use tokio_util::sync::CancellationToken;

use super::gh_mappers::text;
use super::gh_types::GhCommandOptions;
use super::run::run_gh_json;

pub(crate) async fn resolve_checkout_repository(
    project: &str,
    expected: Option<&GhRepositoryIdentity>,
    signal: Option<&CancellationToken>,
) -> ExecutorResult<GhRepositoryIdentity> {
    let raw = run_gh_json(
        project,
        ["repo", "view", "--json", "nameWithOwner,url"]
            .map(str::to_owned)
            .into(),
        GhCommandOptions::for_signal(signal),
    )
    .await?;
    let identity = gh_repository_identity(text(&raw, "nameWithOwner"), text(&raw, "url"))
        .ok_or_else(|| {
            GitServiceError::new(
                Code::GIT_INVALID_RESULT,
                "GitHub returned an invalid repository identity.",
            )
        })?;
    if expected.is_some_and(|expected| !same_gh_repository(&identity, expected)) {
        return Err(GitServiceError::new(
            Code::GIT_CONFLICT, "The checkout repository has changed. Reconnect the intended repository before continuing.",
        ).into());
    }
    Ok(identity)
}

pub(crate) fn repository_fields(repository: &GhRepositoryIdentity) -> Vec<String> {
    let mut parts = repository.name_with_owner.split('/');
    let owner = parts.next().unwrap_or("undefined");
    let name = parts.next().unwrap_or("undefined");
    vec![
        "-f".into(),
        format!("owner={owner}"),
        "-f".into(),
        format!("name={name}"),
    ]
}
