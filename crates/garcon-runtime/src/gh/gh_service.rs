use std::time::Duration;

use garcon_base::errors::ErrorInput;
use garcon_base::log::{Logger, create_logger};
use garcon_contract::gh::*;
use garcon_interface::resources::ExecutorResult;
use serde_json::Value;
use tokio_util::sync::CancellationToken;

use crate::cancellation::check_cancelled;

use super::gh_error_classifier::classify_gh_error;
use super::gh_mappers::{array, build_detail, build_threads};
use super::gh_repository::resolve_checkout_repository;
use super::gh_review_reads::read_pull_request_list;
use super::gh_status::derive_gh_status;
use super::gh_types::{GhCommandOptions, GhDomainError};
use super::pull_request_diff::parse_multi_file_diff_patches;
use super::run::{assert_accessible_directory, run_gh, run_gh_json};

const VIEW_FIELDS: &str = "number,title,body,state,isDraft,author,headRefName,headRefOid,baseRefName,additions,deletions,changedFiles,createdAt,updatedAt,url,mergeable,reviewDecision,statusCheckRollup,files";
const STATUS_TIMEOUT: Duration = Duration::from_secs(10);
const DIFF_TIMEOUT: Duration = Duration::from_secs(60);

fn timed_options(signal: Option<&CancellationToken>, timeout: Duration) -> GhCommandOptions {
    GhCommandOptions {
        timeout_ms: Some(timeout.as_millis() as f64),
        ..GhCommandOptions::for_signal(signal)
    }
}

fn assert_pull_request_number(number: u64) -> Result<(), GhDomainError> {
    if number == 0 {
        return Err(GhDomainError::new(
            "INVALID_INPUT",
            "Pull request number must be a positive integer.",
        ));
    }
    Ok(())
}

async fn load_review_threads(
    project: &str,
    repository: &GhRepositoryIdentity,
    number: u64,
    signal: Option<&CancellationToken>,
) -> ExecutorResult<Vec<PullRequestThread>> {
    let result = async {
        let raw = run_gh_json(
            project,
            vec![
                "api".into(),
                "--hostname".into(),
                repository.host.clone(),
                "--paginate".into(),
                "--slurp".into(),
                format!(
                    "repos/{}/pulls/{number}/comments",
                    repository.name_with_owner
                ),
            ],
            GhCommandOptions::for_signal(signal),
        )
        .await?;
        let comments: Vec<_> = array(&raw)
            .iter()
            .flat_map(|page| match page {
                Value::Array(entries) => entries.as_slice(),
                value => std::slice::from_ref(value),
            })
            .cloned()
            .collect();
        build_threads(&comments)
    }
    .await;
    match result {
        Ok(threads) => Ok(threads),
        Err(error) => {
            check_cancelled(signal)?;
            let code = classify_gh_error(ErrorInput::Error(error.as_ref())).code;
            create_logger("gh:service")
                .warn(&format!("[gh] failed to load review threads: {code}"));
            Ok(Vec::new())
        }
    }
}

pub struct GhOperations {
    status_directory: String,
}

impl GhOperations {
    pub fn new(status_directory: String) -> Self {
        Self { status_directory }
    }

    pub async fn get_status(
        &self,
        signal: Option<&CancellationToken>,
    ) -> ExecutorResult<GhStatusResponse> {
        match run_gh_json(
            &self.status_directory,
            ["auth", "status", "--json", "hosts"]
                .map(str::to_owned)
                .into(),
            timed_options(signal, STATUS_TIMEOUT),
        )
        .await
        {
            Ok(raw) => Ok(derive_gh_status(&raw, None)),
            Err(error) => {
                check_cancelled(signal)?;
                let status =
                    derive_gh_status(&Value::Null, Some(ErrorInput::Error(error.as_ref())));
                if status.reason == GhAvailabilityReason::Unknown {
                    let code = classify_gh_error(ErrorInput::Error(error.as_ref())).code;
                    create_logger("gh:service")
                        .warn(&format!("[gh] failed to resolve gh auth status: {code}"));
                }
                Ok(status)
            }
        }
    }

    pub async fn list_pull_requests(
        &self,
        request: ListPullRequestsRequest,
        signal: Option<&CancellationToken>,
    ) -> ExecutorResult<PullRequestListResult> {
        let project = &request.project_path;
        assert_accessible_directory(project).await?;
        let identity = resolve_checkout_repository(project, None, signal).await?;
        read_pull_request_list(project, &identity, signal).await
    }

    pub async fn get_pull_request(
        &self,
        request: GetPullRequestRequest,
        signal: Option<&CancellationToken>,
    ) -> ExecutorResult<PullRequestDetail> {
        assert_pull_request_number(request.number)?;
        let project = &request.project_path;
        let repository = &request.repository;
        assert_accessible_directory(project).await?;
        resolve_checkout_repository(project, Some(repository), signal).await?;
        let repo = format!("{}/{}", repository.host, repository.name_with_owner);
        let (raw, diff, threads) = tokio::try_join!(biased;
            run_gh_json(project, vec![
                "pr".into(), "view".into(), request.number.to_string(), "--repo".into(), repo.clone(),
                "--json".into(), VIEW_FIELDS.into(),
            ], GhCommandOptions::for_signal(signal)),
            run_gh(project, vec![
                "pr".into(), "diff".into(), request.number.to_string(), "--repo".into(), repo,
            ], timed_options(signal, DIFF_TIMEOUT)),
            load_review_threads(project, repository, request.number, signal),
        )?;
        build_detail(&raw, parse_multi_file_diff_patches(&diff.stdout), threads)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_and_diff_timeouts_reach_command_options_in_milliseconds() {
        assert_eq!(
            timed_options(None, STATUS_TIMEOUT).timeout_ms,
            Some(10_000.0)
        );
        assert_eq!(timed_options(None, DIFF_TIMEOUT).timeout_ms, Some(60_000.0));
    }
}
