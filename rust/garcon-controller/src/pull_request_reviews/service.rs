//! Ports `server/controller/pull-request-reviews/service.ts`.

use std::{collections::HashMap, rc::Rc};

use garcon_contract::{
    agents::AgentExecutionPolicy,
    gh::{ListPullRequestsRequest, PullRequestListResult, PullRequestSummary},
    gh_identity::{gh_repository_identity, same_gh_repository},
    git_execution::GH_DETAIL_TIMEOUT_MS,
    pull_request_reviews::{
        PULL_REQUEST_REVIEW_RECENT_RUN_LIMIT, PullRequestAutoReviewStatus,
        PullRequestReviewInboxEntry, PullRequestReviewNewChatTarget, PullRequestReviewRepository,
        PullRequestReviewRepositoryInput, PullRequestReviewRun, PullRequestReviewRunDetail,
        PullRequestReviewRunState, PullRequestReviewScan, PullRequestReviewScanStatus,
        PullRequestReviewsSnapshot, normalize_pull_request_review_repository_input,
    },
    scheduled_prompts::{NewChatScheduledPromptTarget, has_leading_slash_command},
};
use garcon_execution::reference_writes::RetainExecutorReferences;
use garcon_interface::resources::{ExecutorCallOptions, ExecutorResult};
use garcon_js::{Clock, Number, clock::to_iso_string, date_parse::date_parse, trim};
use garcon_stores::{
    api_providers::reference_writes::ReferenceWrite,
    pull_request_reviews::{
        errors::{review_conflict, review_invalid, review_not_found},
        store::{PullRequestReviewStore, StoredRepository, StoredRun, StoredRunDetail},
    },
};
use serde_json::Value;

use super::{
    GhServiceSource, poster::PullRequestReviewPoster, runner::PullRequestReviewRunner,
    scanner::PullRequestReviewScanner,
};

pub trait ReviewRepositoryHost {
    fn validate_target(&self, target: &NewChatScheduledPromptTarget) -> ExecutorResult<()>;
    fn execution_policy(
        &self,
        target: &NewChatScheduledPromptTarget,
    ) -> ExecutorResult<AgentExecutionPolicy>;
    fn has_chat(&self, chat_id: &str) -> bool;
    fn retain_provider_references(
        &self,
        next: &[String],
        current: &[String],
    ) -> ExecutorResult<Option<ReferenceWrite>>;
}

pub struct PullRequestReviewRepositoriesDeps {
    pub store: Rc<PullRequestReviewStore>,
    pub executors: Rc<dyn GhServiceSource>,
    pub host: Rc<dyn ReviewRepositoryHost>,
    pub scanner: Rc<PullRequestReviewScanner>,
    pub poster: Rc<PullRequestReviewPoster>,
    pub runner: Rc<PullRequestReviewRunner>,
    pub retain_executor_references: Option<RetainExecutorReferences>,
    pub changed: Rc<dyn Fn()>,
    pub clock: Rc<dyn Clock>,
}

pub struct PullRequestReviewRepositories(PullRequestReviewRepositoriesDeps);

impl PullRequestReviewRepositories {
    pub fn new(deps: PullRequestReviewRepositoriesDeps) -> Self {
        Self(deps)
    }

    pub fn snapshot(&self) -> ExecutorResult<PullRequestReviewsSnapshot> {
        let store = &self.0.store;
        let repositories = store.list_repositories()?;
        let mut inbox = Vec::new();
        for repository in &repositories {
            let id = &repository.id;
            let latest: HashMap<_, _> = store
                .latest_runs_for_open_pulls(id)?
                .into_iter()
                .map(|run| (run.number.to_js_string(), run))
                .collect();
            for pull in store.pulls(id)? {
                let number = pull.number;
                let status = self.0.scanner.auto_review_status(id, number).unwrap_or(
                    if repository.input.settings.auto_review {
                        PullRequestAutoReviewStatus::Eligible
                    } else {
                        PullRequestAutoReviewStatus::Off
                    },
                );
                inbox.push(PullRequestReviewInboxEntry {
                    repository_id: id.clone(),
                    pull,
                    history_revision: store.pull_runs_revision(id, number)?,
                    latest_run: latest
                        .get(&number.to_js_string())
                        .cloned()
                        .map(|run| self.project_run(run)),
                    auto_review: status,
                });
            }
        }
        Ok(PullRequestReviewsSnapshot {
            revision: store.revision()?,
            repositories,
            inbox,
            recent_runs: store
                .recent_runs(PULL_REQUEST_REVIEW_RECENT_RUN_LIMIT)?
                .into_iter()
                .map(|run| self.project_run(run))
                .collect(),
        })
    }

    pub fn project_run(&self, run: StoredRun) -> PullRequestReviewRun {
        let chat_available = run
            .payload
            .chat_id
            .as_deref()
            .is_some_and(|chat| self.0.host.has_chat(chat));
        run.project(chat_available)
    }

    pub fn project_run_detail(&self, detail: StoredRunDetail) -> PullRequestReviewRunDetail {
        PullRequestReviewRunDetail {
            run: self.project_run(detail.run),
            review: detail.review,
        }
    }

    pub fn require(&self, id: &str) -> ExecutorResult<PullRequestReviewRepository> {
        self.0
            .store
            .get_repository(id)?
            .ok_or_else(|| review_not_found("Repository").into())
    }

    pub fn require_pull(&self, id: &str, number: Number) -> ExecutorResult<PullRequestSummary> {
        self.0
            .store
            .pulls(id)?
            .into_iter()
            .find(|pull| pull.number == number)
            .ok_or_else(|| review_not_found("Pull request").into())
    }

    pub async fn connect(&self, value: &Value) -> ExecutorResult<PullRequestReviewRepository> {
        let input = self.validate(normalize(value)?)?;
        let list = self.read_repository(&input).await?;
        let repo = list
            .repo
            .ok_or_else(|| review_invalid("This folder has no GitHub repository."))?;
        let now = to_iso_string(self.0.clock.now_ms())?;
        let repository = StoredRepository {
            id: uuid::Uuid::new_v4().to_string(),
            input,
            name_with_owner: repo.name_with_owner,
            url: repo.url,
            viewer_login: list.viewer_login,
            created_at: now.clone(),
            updated_at: now.clone(),
        };
        let scan = PullRequestReviewScan {
            status: PullRequestReviewScanStatus::Ok,
            scanned_at: Some(now),
            message: None,
        };
        self.publish(Some(&repository), None, || {
            self.0
                .store
                .insert_repository(&repository, &scan, &list.pulls)
        })?;
        self.require(&repository.id)
    }

    pub async fn update(
        &self,
        id: &str,
        value: &Value,
    ) -> ExecutorResult<PullRequestReviewRepository> {
        let current = StoredRepository::from_repository(self.require(id)?);
        let input = normalize(value)?;
        let preserved = input.target == current.input.target;
        let input = if preserved {
            input
        } else {
            self.validate(input)?
        };
        if preserved && input.settings.prompt != current.input.settings.prompt {
            self.validate_prompt(&input)?;
        }
        let target = target(&input);
        let moved = executor_id(target) != current.executor_id()
            || target.project_path != current.target().project_path;
        let mut viewer_login = current.viewer_login.clone();
        if moved {
            self.assert_no_unsettled_post(id)?;
            let list = self.read_repository(&input).await?;
            let expected = gh_repository_identity(&current.name_with_owner, &current.url);
            let actual = list
                .repo
                .and_then(|repo| gh_repository_identity(&repo.name_with_owner, &repo.url));
            if !expected
                .zip(actual)
                .is_some_and(|(expected, actual)| same_gh_repository(&expected, &actual))
            {
                return Err(review_invalid(format!(
                    "This folder is not a checkout of {}.",
                    current.name_with_owner
                ))
                .into());
            }
            viewer_login = list.viewer_login;
        }
        let latest = StoredRepository::from_repository(self.require(id)?);
        if latest.updated_at != current.updated_at {
            return Err(review_conflict(
                "The repository changed while it was being saved. Try again.",
            )
            .into());
        }
        if moved {
            self.assert_no_unsettled_post(id)?;
        }
        let at = date_parse(&latest.updated_at)
            .ok_or("Invalid time value")?
            .saturating_add(1);
        let next = StoredRepository {
            input,
            viewer_login,
            updated_at: to_iso_string(self.0.clock.now_ms().max(at))?,
            ..latest.clone()
        };
        self.publish(Some(&next), Some(&latest), || {
            if self.0.store.update_repository(&next)? {
                Ok(())
            } else {
                Err(review_not_found("Repository").into())
            }
        })?;
        self.0.runner.cancel_queued_automatic_runs(id)?;
        self.require(id)
    }

    fn assert_no_unsettled_post(&self, id: &str) -> ExecutorResult<()> {
        if self.0.poster.is_posting_repository(id) || self.0.store.has_unknown_post(id)? {
            return Err(review_conflict("A review is being posted or has an unconfirmed post. Reconcile it before changing the repository target or disconnecting it.").into());
        }
        Ok(())
    }

    pub fn remove(&self, id: &str) -> ExecutorResult<()> {
        let current = StoredRepository::from_repository(self.require(id)?);
        self.assert_no_unsettled_post(id)?;
        if self
            .0
            .store
            .active_runs()?
            .iter()
            .any(|run| run.repository_id == id && run.state != PullRequestReviewRunState::Queued)
        {
            return Err(review_conflict(
                "Stop the running review before disconnecting this repository.",
            )
            .into());
        }
        self.publish(None, Some(&current), || {
            self.0.store.delete_repository(id).map(|_| ())
        })
    }

    pub fn references_api_provider(&self, id: &str) -> ExecutorResult<bool> {
        if !self.0.store.available() {
            return Ok(true);
        }
        Ok(self
            .0
            .store
            .list_repositories()?
            .iter()
            .any(|repository| target(&repository.input).api_provider_id.as_deref() == Some(id)))
    }

    fn validate(
        &self,
        input: PullRequestReviewRepositoryInput,
    ) -> ExecutorResult<PullRequestReviewRepositoryInput> {
        self.0.host.validate_target(target(&input))?;
        self.validate_prompt(&input)?;
        Ok(input)
    }

    fn validate_prompt(&self, input: &PullRequestReviewRepositoryInput) -> ExecutorResult<()> {
        if has_leading_slash_command(trim(&input.settings.prompt))
            && self.0.host.execution_policy(target(input))? == AgentExecutionPolicy::Conversation
        {
            return Err(
                review_invalid("The review prompt cannot start with a slash command.").into(),
            );
        }
        Ok(())
    }

    async fn read_repository(
        &self,
        input: &PullRequestReviewRepositoryInput,
    ) -> ExecutorResult<PullRequestListResult> {
        let target = target(input);
        let gh = self.0.executors.gh(&executor_id(target)).await?;
        Ok(gh
            .list_pull_requests(
                ListPullRequestsRequest {
                    project_path: target.project_path.clone(),
                    repository: None,
                },
                Some(ExecutorCallOptions {
                    timeout_ms: Some(GH_DETAIL_TIMEOUT_MS as f64),
                    ..ExecutorCallOptions::default()
                }),
            )
            .await?
            .result)
    }

    fn publish(
        &self,
        next: Option<&StoredRepository>,
        current: Option<&StoredRepository>,
        write: impl FnOnce() -> ExecutorResult<()>,
    ) -> ExecutorResult<()> {
        let next_executor = next.map(StoredRepository::executor_id);
        let current_executor = current.map(StoredRepository::executor_id);
        let release = self
            .0
            .retain_executor_references
            .as_ref()
            .map(|retain| {
                retain(
                    &optional_ref(next_executor.as_deref()),
                    &optional_ref(current_executor.as_deref()),
                )
            })
            .transpose()?;
        let result = (|| {
            let providers = |repo: Option<&StoredRepository>| {
                repo.and_then(|repo| repo.target().api_provider_id.clone())
                    .into_iter()
                    .collect::<Vec<_>>()
            };
            let _providers = self
                .0
                .host
                .retain_provider_references(&providers(next), &providers(current))?;
            write()
        })();
        if let Some(release) = release {
            release();
        }
        result?;
        (self.0.changed)();
        Ok(())
    }
}

fn target(input: &PullRequestReviewRepositoryInput) -> &NewChatScheduledPromptTarget {
    let PullRequestReviewNewChatTarget::NewChat(target) = &input.target;
    target
}

fn executor_id(target: &NewChatScheduledPromptTarget) -> String {
    garcon_contract::executors::effective_executor_id(target.executor_id.as_deref())
}

fn normalize(value: &Value) -> ExecutorResult<PullRequestReviewRepositoryInput> {
    normalize_pull_request_review_repository_input(value)
        .ok_or_else(|| review_invalid("Repository settings are invalid.").into())
}

fn optional_ref(value: Option<&str>) -> Vec<Option<&str>> {
    value.map(Some).into_iter().collect()
}
