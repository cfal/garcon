//! Ports `server/legacy/server/controller/pull-request-reviews/runner.ts`.

use std::{
    cell::{Cell, RefCell},
    collections::{HashMap, HashSet},
    rc::Rc,
    time::Duration,
};

use async_trait::async_trait;
use garcon_base::{
    errors::{ErrorInput, error_message},
    event_loop::microtask_hop,
    log::{Logger, create_logger},
    tracked_tasks::TrackedTasks,
};
use garcon_contract::{
    agent_turn_receipt::{AgentTurnInterruptionReason, AgentTurnOutput, AgentTurnReceipt},
    chat_stop::{ChatStopOutcome, is_stop_satisfied},
    gh::PullRequestSummary,
    pull_request_reviews::{
        PULL_REQUEST_REVIEW_MAX_RUNNING, PULL_REQUEST_REVIEW_PERMISSION_TIMEOUT_MINUTES,
        PULL_REQUEST_REVIEW_TAG, PullRequestReviewPost, PullRequestReviewPostStatus,
        PullRequestReviewPromptValues, PullRequestReviewRepository,
        PullRequestReviewRunState as RunState, PullRequestReviewTrigger as Trigger,
        is_active_pull_request_review_run, parse_reviewed_commit,
        render_pull_request_review_prompt,
    },
    scheduled_prompts::NewChatScheduledPromptTarget,
    tags::normalize_tags,
};
use garcon_execution::{
    agent_turn_receipt_projector::{AgentTurnReceiptProjection, project_agent_turn_receipt},
    command_ledger::CommandLedger,
};
use garcon_interface::resources::ExecutorResult;
use garcon_js::{Clock, clock::to_iso_string};
use garcon_ledger::{
    contracts::{LedgerPermissionLifecycle, LedgerRowData},
    service::TranscriptCommitEvent,
};
use garcon_stores::pull_request_reviews::{
    errors::review_conflict,
    store::{PullRequestReviewStore, RunPayload, StoredRepository, StoredRun},
};
use tokio::time::sleep;
use tokio_util::sync::CancellationToken;

use super::{
    poster::PullRequestReviewPoster,
    scanner::{DAY_MS, ReviewScanRunner},
    selection::{AutoReviewDecision, ReviewEligibilityInput, decide_queued_auto_review},
};

#[cfg(test)]
mod tests;

const PERMISSION_STOP_RETRY: Duration = Duration::from_secs(30);
const PERMISSION_TIMEOUT_MS: i64 = PULL_REQUEST_REVIEW_PERMISSION_TIMEOUT_MINUTES as i64 * 60_000;

pub struct ScheduledReviewStart {
    pub chat_id: String,
    pub client_request_id: String,
    pub client_message_id: String,
    pub command: String,
    pub target: NewChatScheduledPromptTarget,
}

#[async_trait(?Send)]
pub trait ReviewCommands {
    fn allocate_chat_id(&self) -> ExecutorResult<String>;
    async fn submit_start(&self, input: ScheduledReviewStart) -> ExecutorResult<Option<String>>;
    async fn submit_stop(
        &self,
        chat_id: &str,
        client_request_id: &str,
    ) -> ExecutorResult<ChatStopOutcome>;
    async fn set_chat_name(&self, chat_id: &str, name: &str) -> ExecutorResult<()>;
}

pub struct PullRequestReviewRunnerDeps {
    pub store: Rc<PullRequestReviewStore>,
    pub poster: Rc<PullRequestReviewPoster>,
    pub commands: Rc<dyn ReviewCommands>,
    pub turns: Rc<CommandLedger>,
    pub changed: Rc<dyn Fn()>,
    pub clock: Rc<dyn Clock>,
    pub(crate) tasks: TrackedTasks,
}

#[derive(Default)]
struct State {
    run_by_chat: HashMap<String, String>,
    pending_permissions: HashMap<String, HashMap<String, i64>>,
    permission_timers: HashMap<String, CancellationToken>,
    permission_timed_out: HashSet<String>,
}

struct Settlement {
    state: RunState,
    message: Option<String>,
    reviewed_sha: Option<String>,
    review: Option<String>,
}

impl Settlement {
    fn end(state: RunState, message: impl Into<String>) -> Self {
        Self {
            state,
            message: Some(message.into()),
            reviewed_sha: None,
            review: None,
        }
    }
}

pub struct PullRequestReviewRunner {
    deps: PullRequestReviewRunnerDeps,
    abort: CancellationToken,
    started: Cell<bool>,
    state: RefCell<State>,
}

impl PullRequestReviewRunner {
    pub fn new(deps: PullRequestReviewRunnerDeps) -> Self {
        Self {
            deps,
            abort: CancellationToken::new(),
            started: Cell::new(false),
            state: RefCell::default(),
        }
    }

    pub fn start(self: &Rc<Self>) -> ExecutorResult<()> {
        self.started.set(true);
        self.pump()
    }

    pub fn stop(&self) {
        self.abort.cancel();
        for (_, timer) in self.state.replace(State::default()).permission_timers {
            timer.cancel();
        }
    }

    pub fn enqueue(
        &self,
        repository_id: &str,
        pull: &PullRequestSummary,
        trigger: Trigger,
    ) -> ExecutorResult<StoredRun> {
        if self.deps.store.has_active_run(repository_id, pull.number)? {
            return Err(review_conflict("This pull request is already being reviewed.").into());
        }
        let run = StoredRun {
            id: uuid::Uuid::new_v4().to_string(),
            repository_id: repository_id.to_owned(),
            number: pull.number,
            head_sha: pull.head_ref_oid.clone(),
            state: RunState::Queued,
            created_at: to_iso_string(self.deps.clock.now_ms())?,
            payload: RunPayload {
                title: pull.title.clone(),
                reviewed_sha: None,
                trigger,
                message: None,
                chat_id: None,
                turn_id: None,
                started_at: None,
                finished_at: None,
                post: PullRequestReviewPost {
                    actor: None,
                    status: PullRequestReviewPostStatus::None,
                    comment_url: None,
                    posted_at: None,
                    abandoned_at: None,
                    message: None,
                },
                chat_archived: false,
            },
        };
        self.deps.store.insert_run(&run)?;
        (self.deps.changed)();
        Ok(run)
    }

    pub fn pump(self: &Rc<Self>) -> ExecutorResult<()> {
        if !self.started.get() || self.abort.is_cancelled() {
            return Ok(());
        }
        let active = self.deps.store.active_runs()?;
        let mut running: HashSet<_> = active
            .iter()
            .filter(|run| run.state != RunState::Queued)
            .map(|run| run.repository_id.clone())
            .collect();
        let mut count = active
            .iter()
            .filter(|run| run.state != RunState::Queued)
            .count();
        for queued in active
            .into_iter()
            .filter(|run| run.state == RunState::Queued)
        {
            if count >= PULL_REQUEST_REVIEW_MAX_RUNNING {
                return Ok(());
            }
            if !running.insert(queued.repository_id.clone()) {
                continue;
            }
            count += 1;
            let claim = self.claim(&queued);
            let runner = self.clone();
            self.deps.tasks.spawn_started(async move {
                match claim {
                    Ok(Some((repository, chat))) => {
                        if let Err(error) = runner.run(queued, repository, chat).await {
                            warn("Pull request review execution stopped.", error.as_ref());
                        }
                    }
                    Ok(None) => {}
                    Err(error) => warn("Pull request review execution stopped.", error.as_ref()),
                }
                // A failed claim can leave the run queued. Retry outside the eager poll.
                microtask_hop().await;
                if let Err(error) = runner.pump() {
                    warn("Pull request review queue stopped.", error.as_ref());
                }
            });
        }
        Ok(())
    }

    fn claim(
        &self,
        queued: &StoredRun,
    ) -> ExecutorResult<Option<(PullRequestReviewRepository, String)>> {
        let store = &self.deps.store;
        let Some(repository) = store.get_repository(&queued.repository_id)? else {
            return Ok(None);
        };
        if queued.payload.trigger == Trigger::Auto {
            let pull = store
                .pulls(&repository.id)?
                .into_iter()
                .find(|pull| pull.number == queued.number);
            let mut history =
                store.selection_history(&repository.id, queued.number, &queued.head_sha)?;
            history.active = false;
            let today = to_iso_string(self.deps.clock.now_ms().saturating_sub(DAY_MS))?;
            let eligible = if let Some(pull) = pull {
                let decision = decide_queued_auto_review(&ReviewEligibilityInput {
                    settings: &repository.input.settings,
                    pull: &pull,
                    history,
                    started_in_last_day: store.automatic_runs_since(&repository.id, &today)?,
                });
                pull.head_ref_oid == queued.head_sha && decision == AutoReviewDecision::Review
            } else {
                false
            };
            if !repository.input.settings.auto_review || !eligible {
                self.settle(
                    &queued.id,
                    Settlement::end(
                        RunState::Interrupted,
                        "The automatic review is no longer eligible to start.",
                    ),
                )?;
                return Ok(None);
            }
        }
        let chat = self.deps.commands.allocate_chat_id()?;
        let started_at = to_iso_string(self.deps.clock.now_ms())?;
        if store
            .update_run(
                &queued.id,
                |mut run| {
                    if run.state != RunState::Queued {
                        return None;
                    }
                    run.state = RunState::Reviewing;
                    run.payload.chat_id = Some(chat.clone());
                    run.payload.started_at = Some(started_at);
                    Some(run)
                },
                None,
            )?
            .is_none()
        {
            return Ok(None);
        }
        self.state
            .borrow_mut()
            .run_by_chat
            .insert(chat.clone(), queued.id.clone());
        (self.deps.changed)();
        Ok(Some((repository, chat)))
    }

    pub fn cancel_queued_automatic_runs(&self, repository: &str) -> ExecutorResult<()> {
        let now = to_iso_string(self.deps.clock.now_ms())?;
        if self
            .deps
            .store
            .interrupt_queued_automatic_runs(repository, &now)?
            != 0
        {
            (self.deps.changed)();
        }
        Ok(())
    }

    pub async fn stop_run(&self, id: &str) -> ExecutorResult<()> {
        let run = self
            .deps
            .store
            .get_run(id)?
            .map(|detail| detail.run)
            .filter(|run| is_active_pull_request_review_run(run.state))
            .ok_or_else(|| review_conflict("This review is not running."))?;
        if run.state == RunState::Queued {
            return self.settle(
                id,
                Settlement::end(RunState::Stopped, "Stopped before it started."),
            );
        }
        let chat = run
            .payload
            .chat_id
            .filter(|chat| !chat.is_empty())
            .ok_or_else(|| {
                review_conflict("This review is still starting. Try again in a moment.")
            })?;
        let request = format!("pull-request-review-stop:{}", uuid::Uuid::new_v4());
        if !is_stop_satisfied(self.deps.commands.submit_stop(&chat, &request).await?) {
            return Err(review_conflict("The review could not be stopped. Try again.").into());
        }
        Ok(())
    }

    pub fn handle_transcript_commit(
        self: &Rc<Self>,
        event: &TranscriptCommitEvent,
    ) -> ExecutorResult<()> {
        if self.abort.is_cancelled() {
            return Ok(());
        }
        let TranscriptCommitEvent::Permission { chat_id, row, .. } = event else {
            return Ok(());
        };
        let lifecycle = match &row.data {
            LedgerRowData::PermissionRequested { lifecycle }
            | LedgerRowData::PermissionResolved { lifecycle }
            | LedgerRowData::PermissionCancelled { lifecycle }
            | LedgerRowData::PermissionExpired { lifecycle } => lifecycle,
            _ => return Ok(()),
        };
        let (run_id, next, earliest) = {
            let mut state = self.state.borrow_mut();
            let Some(id) = state.run_by_chat.get(chat_id).cloned() else {
                return Ok(());
            };
            let pending = state.pending_permissions.entry(id.clone()).or_default();
            match lifecycle {
                LedgerPermissionLifecycle::Requested {
                    permission_occurrence_id,
                    ..
                } => {
                    pending
                        .entry(permission_occurrence_id.clone())
                        .or_insert_with(|| {
                            self.deps
                                .clock
                                .now_ms()
                                .saturating_add(PERMISSION_TIMEOUT_MS)
                        });
                }
                LedgerPermissionLifecycle::Resolved {
                    permission_occurrence_id,
                    ..
                }
                | LedgerPermissionLifecycle::Cancelled {
                    permission_occurrence_id,
                    ..
                }
                | LedgerPermissionLifecycle::Expired {
                    permission_occurrence_id,
                    ..
                } => {
                    pending.remove(permission_occurrence_id);
                }
            }
            let next = if pending.is_empty() {
                RunState::Reviewing
            } else {
                RunState::NeedsInput
            };
            (id, next, pending.values().min().copied())
        };
        let updated = self.deps.store.update_run(
            &run_id,
            |mut run| {
                if !matches!(run.state, RunState::NeedsInput | RunState::Reviewing)
                    || run.state == next
                {
                    return None;
                }
                run.state = next;
                Some(run)
            },
            None,
        )?;
        if !self.state.borrow().permission_timed_out.contains(&run_id) {
            self.clear_timer(&run_id);
            if let Some(earliest) = earliest {
                let ms = earliest.saturating_sub(self.deps.clock.now_ms()).max(0) as u64;
                self.set_timer(run_id, chat_id.clone(), Duration::from_millis(ms));
            }
        }
        if updated.is_some() {
            (self.deps.changed)();
        }
        Ok(())
    }

    fn clear_timer(&self, id: &str) {
        if let Some(timer) = self.state.borrow_mut().permission_timers.remove(id) {
            timer.cancel();
        }
    }

    fn set_timer(self: &Rc<Self>, run: String, chat: String, delay: Duration) {
        let timer = self.abort.child_token();
        self.state
            .borrow_mut()
            .permission_timers
            .insert(run.clone(), timer.clone());
        let deadline = tokio::time::Instant::now() + delay;
        let runner = Rc::downgrade(self);
        self.deps.tasks.spawn_local(async move {
            tokio::select! { biased;
                () = timer.cancelled() => {}
                () = sleep(deadline.saturating_duration_since(tokio::time::Instant::now())) => {
                    if let Some(runner) = runner.upgrade()
                        && let Err(error) = runner.expire_permission(run, chat).await
                    {
                        warn("Could not stop a review waiting on a permission request.", error.as_ref());
                    }
                }
            }
        });
    }

    fn owns_run(&self, run: &str, chat: &str) -> bool {
        !self.abort.is_cancelled()
            && self
                .state
                .borrow()
                .run_by_chat
                .get(chat)
                .is_some_and(|id| id == run)
    }

    async fn expire_permission(self: &Rc<Self>, run: String, chat: String) -> ExecutorResult<()> {
        self.state.borrow_mut().permission_timers.remove(&run);
        if !self.owns_run(&run, &chat) {
            return Ok(());
        }
        self.state
            .borrow_mut()
            .permission_timed_out
            .insert(run.clone());
        let request = format!("pull-request-review-timeout:{}", uuid::Uuid::new_v4());
        let stopped = self
            .deps
            .commands
            .submit_stop(&chat, &request)
            .await
            .and_then(|outcome| {
                if is_stop_satisfied(outcome) {
                    Ok(())
                } else {
                    Err(review_conflict("The review could not be stopped.").into())
                }
            });
        let mut recorded = Ok(());
        if let Err(error) = stopped {
            warn(
                "Could not stop a review waiting on a permission request.",
                error.as_ref(),
            );
            if !self.abort.is_cancelled() {
                recorded = self.deps.store.update_run(&run, |mut current| {
                    if !is_active_pull_request_review_run(current.state) { return None; }
                    current.payload.message = Some("The review could not be stopped after a permission request timed out. Retrying.".to_owned());
                    Some(current)
                }, None).map(|updated| if updated.is_some() { (self.deps.changed)(); });
            }
        }
        if self.owns_run(&run, &chat) {
            self.set_timer(run, chat, PERMISSION_STOP_RETRY);
        }
        recorded
    }

    async fn run(
        &self,
        queued: StoredRun,
        repository: PullRequestReviewRepository,
        chat: String,
    ) -> ExecutorResult<()> {
        let repository = StoredRepository::from_repository(repository);
        let turn = self.start_chat(&queued, &repository, &chat).await;
        let turn = match turn {
            Ok(Some(turn)) if !turn.is_empty() => turn,
            outcome => {
                let message = match outcome {
                    Err(error) => error_message(
                        ErrorInput::Error(error.as_ref()),
                        Some("The review chat could not start."),
                    )
                    .into_owned(),
                    Ok(_) => "The review chat started without a turn to follow.".to_owned(),
                };
                self.state.borrow_mut().run_by_chat.remove(&chat);
                return self.settle(&queued.id, Settlement::end(RunState::Failed, message));
            }
        };
        self.deps.store.update_run(
            &queued.id,
            |mut current| {
                current.payload.turn_id = Some(turn.clone());
                Some(current)
            },
            None,
        )?;
        let commands = self.deps.commands.clone();
        let name = format!("Review {}#{}", repository.name_with_owner, queued.number);
        let named_chat = chat.clone();
        self.deps.tasks.spawn_started(async move {
            if let Err(error) = commands.set_chat_name(&named_chat, &name).await {
                warn("Could not name a review chat.", error.as_ref());
            }
        });
        let record = self
            .deps
            .turns
            .wait_for_turn_terminal(
                &chat,
                &turn,
                &self.abort,
                || -> Box<dyn std::error::Error> { "Review runner stopped.".into() },
            )
            .await;
        if self.abort.is_cancelled() && record.is_err() {
            return Ok(());
        }
        let receipt = match record {
            Ok(record) => record.as_ref().map(project_agent_turn_receipt),
            Err(error) => {
                warn("Lost track of a review turn.", error.as_ref());
                None
            }
        };
        let timed_out = {
            let mut state = self.state.borrow_mut();
            state.run_by_chat.remove(&chat);
            state.permission_timed_out.contains(&queued.id)
        };
        self.settle(&queued.id, settlement(timed_out, receipt))?;
        let completed = self
            .deps
            .store
            .get_run(&queued.id)?
            .is_some_and(|detail| detail.run.state == RunState::Completed);
        if completed
            && repository.input.settings.auto_post
            && self
                .deps
                .store
                .get_repository(&queued.repository_id)?
                .is_some_and(|current| current.input.settings.auto_post)
            && let Err(error) = self.deps.poster.post(&queued.id).await
        {
            warn("Automatic review posting failed.", error.as_ref());
        }
        Ok(())
    }

    async fn start_chat(
        &self,
        queued: &StoredRun,
        repository: &StoredRepository,
        chat: &str,
    ) -> ExecutorResult<Option<String>> {
        let mut target = repository.target().clone();
        let command = render_pull_request_review_prompt(
            &repository.input.settings.prompt,
            &PullRequestReviewPromptValues {
                repository: &repository.name_with_owner,
                repository_url: &repository.url,
                number: queued.number.0,
                project_path: &target.project_path,
            },
        )?;
        let mut tags: Vec<_> = target
            .tags
            .into_iter()
            .map(serde_json::Value::String)
            .collect();
        tags.push(serde_json::Value::String(
            PULL_REQUEST_REVIEW_TAG.to_owned(),
        ));
        target.tags = normalize_tags(&tags);
        self.deps
            .commands
            .submit_start(ScheduledReviewStart {
                chat_id: chat.to_owned(),
                client_request_id: format!("pull-request-review:{}", queued.id),
                client_message_id: format!("pull-request-review-message:{}", queued.id),
                command,
                target,
            })
            .await
    }

    fn settle(&self, run: &str, settlement: Settlement) -> ExecutorResult<()> {
        self.clear_timer(run);
        {
            let mut state = self.state.borrow_mut();
            state.pending_permissions.remove(run);
            state.permission_timed_out.remove(run);
        }
        let now = to_iso_string(self.deps.clock.now_ms())?;
        let review = settlement.review.as_deref().map(Some);
        if self
            .deps
            .store
            .update_run(
                run,
                |mut current| {
                    current.state = settlement.state;
                    current.payload.message = settlement.message;
                    current.payload.reviewed_sha = settlement.reviewed_sha;
                    if current.payload.finished_at.is_none() {
                        current.payload.finished_at = Some(now);
                    }
                    Some(current)
                },
                review,
            )?
            .is_some()
        {
            (self.deps.changed)();
        }
        Ok(())
    }
}

impl ReviewScanRunner for PullRequestReviewRunner {
    fn enqueue_automatic(&self, repository: &str, pull: &PullRequestSummary) -> ExecutorResult<()> {
        self.enqueue(repository, pull, Trigger::Auto).map(|_| ())
    }

    fn pump(self: Rc<Self>) -> ExecutorResult<()> {
        PullRequestReviewRunner::pump(&self)
    }
}

fn settlement(timed_out: bool, projection: Option<AgentTurnReceiptProjection>) -> Settlement {
    if timed_out {
        return Settlement::end(
            RunState::Failed,
            "A permission request timed out, so this review cannot be published.",
        );
    }
    match projection {
        Some(AgentTurnReceiptProjection::Found {
            receipt: AgentTurnReceipt::Interrupted(receipt),
        }) => Settlement::end(
            RunState::Stopped,
            if receipt.reason == AgentTurnInterruptionReason::ChatDeleted {
                "The review chat was deleted."
            } else {
                "Stopped by the user."
            },
        ),
        Some(AgentTurnReceiptProjection::Found {
            receipt: AgentTurnReceipt::Failed(receipt),
        }) => Settlement::end(RunState::Failed, receipt.error),
        Some(AgentTurnReceiptProjection::Found {
            receipt: AgentTurnReceipt::Completed(receipt),
        }) => {
            let AgentTurnOutput::Available(output) = receipt.output else {
                return Settlement::end(
                    RunState::Failed,
                    "The agent finished without a final response.",
                );
            };
            let review = output.text;
            let Some(sha) = parse_reviewed_commit(&review) else {
                return Settlement {
                    review: Some(review),
                    ..Settlement::end(
                        RunState::Failed,
                        "The review does not name the commit it reviewed.",
                    )
                };
            };
            Settlement {
                state: RunState::Completed,
                message: None,
                reviewed_sha: Some(sha),
                review: Some(review),
            }
        }
        _ => Settlement::end(
            RunState::Failed,
            "The review result is no longer available.",
        ),
    }
}

fn warn(message: &str, error: &(dyn std::error::Error + 'static)) {
    create_logger("pull-request-review-runner").warn(&format!(
        "{message} {{ error: {} }}",
        error_message(ErrorInput::Error(error), None)
    ));
}
