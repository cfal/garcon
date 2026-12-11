use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    rc::Rc,
    time::Duration,
};

use garcon_base::{
    errors::{ErrorInput, error_message},
    log::{Logger, create_logger},
    panic_containment::defer,
    tracked_tasks::TrackedTasks,
};
use garcon_contract::{
    agent_turn_receipt::{AgentTurnInterruptionReason, AgentTurnOutput, AgentTurnReceipt},
    chat_stop::is_stop_satisfied,
    pull_request_reviews::{
        PULL_REQUEST_REVIEW_PERMISSION_TIMEOUT_MINUTES, PULL_REQUEST_REVIEW_TAG,
        PullRequestReviewPromptValues, PullRequestReviewRunState as RunState,
        parse_reviewed_commit, render_pull_request_review_prompt,
    },
    tags::normalize_tags,
};
use garcon_execution::{
    agent_turn_receipt_projector::{AgentTurnReceiptProjection, project_agent_turn_receipt},
    command_ledger::CommandLedger,
};
use garcon_interface::resources::ExecutorResult;
use garcon_js::{Clock, Number};
use garcon_ledger::{contracts::LedgerRowData, service::TranscriptCommitEvent};
use garcon_stores::pull_request_reviews::{
    database::NormalPayload,
    errors::review_conflict,
    readback::SnapshotRows,
    run_commands::{ClaimedReview, RunSettlement, StopDisposition},
    store::{PullRequestReviewStore, StoredRepository, StoredRun},
};
use tokio::sync::OwnedMutexGuard;
use tokio_util::sync::CancellationToken;

use super::{
    commands::{ReviewCommands, ScheduledReviewStart},
    permission_delivery::{PermissionSettlements, RunPermissions},
    poster_worker::PullRequestReviewPoster,
    runner_dispatch::RunDispatch,
    storage::ReviewStorage,
};

const PERMISSION_STOP_RETRY: Duration = Duration::from_secs(30);
const PERMISSION_TIMEOUT_MS: i64 = PULL_REQUEST_REVIEW_PERMISSION_TIMEOUT_MINUTES as i64 * 60_000;

pub(crate) struct RunnerDeps {
    pub(crate) storage: Rc<ReviewStorage>,
    pub(crate) poster: Rc<PullRequestReviewPoster>,
    pub(crate) commands: Rc<dyn ReviewCommands>,
    pub(crate) turns: Rc<CommandLedger>,
    pub(crate) clock: Rc<dyn Clock>,
    pub(crate) tasks: TrackedTasks,
}

struct Binding {
    id: String,
    permissions: Rc<RunPermissions>,
}

pub(crate) struct ReviewRunner {
    deps: RunnerDeps,
    permission_settlements: Rc<PermissionSettlements>,
    abort: CancellationToken,
    started: Cell<bool>,
    dispatch: RunDispatch,
    bindings: RefCell<HashMap<String, Binding>>,
    timers: RefCell<HashMap<String, CancellationToken>>,
}

impl ReviewRunner {
    pub(crate) fn new(deps: RunnerDeps) -> Rc<Self> {
        let abort = CancellationToken::new();
        let permission_settlements = Rc::new(PermissionSettlements {
            db: deps.storage.db().clone(),
            clock: deps.clock.clone(),
            stop: abort.clone(),
            tasks: deps.storage.settlements().clone(),
        });
        Rc::new(Self {
            deps,
            permission_settlements,
            abort,
            started: Cell::new(false),
            dispatch: RunDispatch::default(),
            bindings: RefCell::default(),
            timers: RefCell::default(),
        })
    }

    pub(crate) fn start(self: &Rc<Self>) {
        self.started.set(true);
        self.request_pump();
    }

    pub(crate) fn stop(&self) {
        self.abort.cancel();
        for (_, timer) in self.timers.borrow_mut().drain() {
            timer.cancel();
        }
        self.bindings.borrow_mut().clear();
    }

    pub(crate) fn request_pump(self: &Rc<Self>) {
        if !self.started.get() || self.abort.is_cancelled() || !self.dispatch.request() {
            return;
        }
        let runner = self.clone();
        self.deps.tasks.spawn_local(async move {
            let Ok(gate) = runner
                .dispatch
                .enter(runner.deps.storage.db(), &runner.abort)
                .await
            else {
                return;
            };
            while runner.dispatch.take_request() && !runner.abort.is_cancelled() {
                if let Err(error) = runner.fill(&gate).await {
                    warn("Pull request review queue stopped.", error.as_ref());
                }
            }
        });
    }

    async fn fill(self: &Rc<Self>, gate: &OwnedMutexGuard<()>) -> ExecutorResult<()> {
        if self.started.get() && !self.abort.is_cancelled() {
            self.dispatch
                .fill(
                    self.deps.storage.db(),
                    gate,
                    &self.abort,
                    self.deps.clock.as_ref(),
                    || self.deps.commands.allocate_chat_id(),
                    |claimed| self.launch(claimed),
                )
                .await?;
        }
        Ok(())
    }

    pub(crate) async fn review(
        self: &Rc<Self>,
        signal: &CancellationToken,
        assert_authority: impl FnOnce() -> ExecutorResult<()>,
        repository: String,
        number: Number,
    ) -> ExecutorResult<(StoredRun, SnapshotRows)> {
        let db = self.deps.storage.db();
        let (gate, slot) = self
            .dispatch
            .reserve_manual(db, signal, assert_authority)
            .await?;
        let now = self.deps.clock.now_ms();
        let reply = slot.write(move |store| store.queue_review(&repository, number, now))?;
        let runner = self.clone();
        Ok(self
            .deps
            .storage
            .settlements()
            .spawn_local(async move {
                let run = reply.await?;
                if let Err(error) = runner.fill(&gate).await {
                    warn("Pull request review queue stopped.", error.as_ref());
                    if runner.dispatch.take_request() {
                        runner.request_pump();
                    }
                }
                runner
                    .deps
                    .storage
                    .db()
                    .reserve_settlement(NormalPayload::Snapshot)
                    .await?
                    .read(move |store| {
                        let latest = store.run(&run.id)?.unwrap_or(run);
                        Ok((latest, store.snapshot_rows()?))
                    })?
                    .await
            })
            .await??)
    }

    pub(crate) async fn stop_run(
        &self,
        signal: &CancellationToken,
        assert_authority: impl Fn() -> ExecutorResult<()>,
        id: String,
    ) -> ExecutorResult<SnapshotRows> {
        let db = self.deps.storage.db();
        let slot = db.reserve_public(NormalPayload::Snapshot, signal).await?;
        assert_authority()?;
        let now = self.deps.clock.now_ms();
        match slot
            .write(move |store| store.stop_or_inspect(&id, now))?
            .await?
        {
            StopDisposition::Queued(rows) => Ok(rows),
            StopDisposition::Running(chat) => {
                assert_authority()?;
                let request = format!("pull-request-review-stop:{}", uuid::Uuid::new_v4());
                if !is_stop_satisfied(self.deps.commands.submit_stop(&chat, &request).await?) {
                    return Err(
                        review_conflict("The review could not be stopped. Try again.").into(),
                    );
                }
                Ok(db
                    .reserve_settlement(NormalPayload::Snapshot)
                    .await?
                    .read(PullRequestReviewStore::snapshot_rows)?
                    .await?)
            }
        }
    }

    fn launch(self: &Rc<Self>, claimed: ClaimedReview) {
        let Some(chat) = claimed.run.payload.chat_id.clone() else {
            return;
        };
        let id = claimed.run.id.clone();
        let permissions = RunPermissions::new(
            id.clone(),
            chat.clone(),
            self.permission_settlements.clone(),
            Rc::new({
                let (runner, id, chat) = (Rc::downgrade(self), id.clone(), chat.clone());
                move |deadline| {
                    let Some(runner) = runner.upgrade() else {
                        return;
                    };
                    runner.clear_timer(&id);
                    if let Some(at) = deadline
                        && runner.owns(&id, &chat)
                    {
                        let ms = at.saturating_sub(runner.deps.clock.now_ms()).max(0) as u64;
                        runner.arm_timer(id.clone(), chat.clone(), Duration::from_millis(ms));
                    }
                }
            }),
        );
        self.bindings.borrow_mut().insert(
            chat.clone(),
            Binding {
                id: id.clone(),
                permissions: permissions.clone(),
            },
        );
        let runner = self.clone();
        let retire = defer({
            let (runner, chat, permissions) = (self.clone(), chat.clone(), permissions.clone());
            move || runner.retire(&id, &chat, &permissions)
        });
        self.deps.tasks.spawn_started(async move {
            let _retire = retire;
            if let Err(error) = runner.run(claimed, chat, permissions).await {
                warn("Pull request review execution stopped.", error.as_ref());
            }
            runner.request_pump();
        });
    }

    pub(crate) fn handle_transcript_commit(self: &Rc<Self>, event: &TranscriptCommitEvent) {
        let TranscriptCommitEvent::Permission { chat_id, row, .. } = event else {
            return;
        };
        let lifecycle = match &row.data {
            LedgerRowData::PermissionRequested { lifecycle }
            | LedgerRowData::PermissionResolved { lifecycle }
            | LedgerRowData::PermissionCancelled { lifecycle }
            | LedgerRowData::PermissionExpired { lifecycle } => lifecycle,
            _ => return,
        };
        let binding = self
            .bindings
            .borrow()
            .get(chat_id)
            .map(|binding| binding.permissions.clone());
        if let Some(binding) = binding
            && binding.observe(
                lifecycle,
                self.deps
                    .clock
                    .now_ms()
                    .saturating_add(PERMISSION_TIMEOUT_MS),
            )
        {
            self.bindings.borrow_mut().remove(chat_id);
        }
    }

    fn owns(&self, id: &str, chat: &str) -> bool {
        !self.abort.is_cancelled()
            && self
                .bindings
                .borrow()
                .get(chat)
                .is_some_and(|binding| binding.id == id)
    }

    fn retire(&self, id: &str, chat: &str, permissions: &RunPermissions) {
        let mut bindings = self.bindings.borrow_mut();
        if bindings.get(chat).is_some_and(|binding| binding.id == id) {
            bindings.remove(chat);
        }
        drop(bindings);
        permissions.detach();
    }

    fn clear_timer(&self, id: &str) {
        if let Some(timer) = self.timers.borrow_mut().remove(id) {
            timer.cancel();
        }
    }

    #[cfg(test)]
    pub(super) fn timer_armed_for_test(&self, id: &str) -> bool {
        self.timers.borrow().contains_key(id)
    }

    fn arm_timer(self: &Rc<Self>, id: String, chat: String, delay: Duration) {
        let timer = self.abort.child_token();
        self.timers.borrow_mut().insert(id.clone(), timer.clone());
        let deadline = tokio::time::Instant::now() + delay;
        let runner = Rc::downgrade(self);
        self.deps.tasks.spawn_local(async move {
            tokio::select! { biased;
                () = timer.cancelled() => {}
                () = tokio::time::sleep_until(deadline) => {
                    if let Some(runner) = runner.upgrade() {
                        runner.expire_permission(id, chat).await;
                    }
                }
            }
        });
    }

    async fn expire_permission(self: &Rc<Self>, id: String, chat: String) {
        self.timers.borrow_mut().remove(&id);
        if !self.owns(&id, &chat) {
            return;
        }
        let Some(binding) = self
            .bindings
            .borrow()
            .get(&chat)
            .map(|binding| binding.permissions.clone())
        else {
            return;
        };
        binding.mark_timed_out();
        let request = format!("pull-request-review-timeout:{}", uuid::Uuid::new_v4());
        let result = self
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
        if let Err(error) = result {
            warn(
                "Could not stop a review waiting on a permission request.",
                error.as_ref(),
            );
            if let Err(error) = binding.record_stop_retry().await {
                warn(
                    "Could not record a review permission stop retry.",
                    error.as_ref(),
                );
            }
        }
        if self.owns(&id, &chat) {
            self.arm_timer(id, chat, PERMISSION_STOP_RETRY);
        }
    }

    async fn run(
        self: &Rc<Self>,
        claimed: ClaimedReview,
        chat: String,
        permissions: Rc<RunPermissions>,
    ) -> ExecutorResult<()> {
        let repository = StoredRepository::from_repository(claimed.repository);
        let queued = claimed.run;
        let result = self
            .follow_turn(&queued, &repository, &chat, &permissions)
            .await;
        self.retire(&queued.id, &chat, &permissions);
        if permissions.take_overflow() {
            permissions.drain().await;
            return result.map(|_| ());
        }
        if let Some(next) = result? {
            let runner = self.clone();
            self.deps
                .storage
                .settlements()
                .spawn_local(async move {
                    permissions.drain().await;
                    let now = runner.deps.clock.now_ms();
                    let initially_enabled = repository.input.settings.auto_post;
                    let (settled, auto_post) = runner
                        .deps
                        .storage
                        .db()
                        .reserve_run_lifecycle()
                        .await?
                        .write(move |store| store.settle_review(&queued.id, next, now))?
                        .await?;
                    if initially_enabled
                        && auto_post
                        && !runner.abort.is_cancelled()
                        && let Some(run) = settled
                        && let Err(error) = runner.deps.poster.post_automatic(&run.id).await
                    {
                        warn("Automatic review posting failed.", error.as_ref());
                    }
                    Ok::<(), Box<dyn std::error::Error>>(())
                })
                .await??;
        }
        Ok(())
    }

    async fn follow_turn(
        &self,
        run: &StoredRun,
        repository: &StoredRepository,
        chat: &str,
        permissions: &RunPermissions,
    ) -> ExecutorResult<Option<RunSettlement>> {
        let turn = match self.start_chat(run, repository, chat).await {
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
                return Ok(Some(RunSettlement::end(RunState::Failed, message)));
            }
        };
        let id = run.id.clone();
        let (source, turn_id) = (chat.to_owned(), turn.clone());
        self.deps
            .storage
            .db()
            .reserve_public(NormalPayload::Small, &self.abort)
            .await?
            .write(move |store| store.record_turn_id(&id, &source, turn_id))?
            .await?;
        self.deps.tasks.spawn_started({
            let commands = self.deps.commands.clone();
            let name = format!("Review {}#{}", repository.name_with_owner, run.number);
            let chat = chat.to_owned();
            async move {
                if let Err(error) = commands.set_chat_name(&chat, &name).await {
                    warn("Could not name a review chat.", error.as_ref());
                }
            }
        });
        let result = self
            .deps
            .turns
            .wait_for_turn_terminal(
                chat,
                &turn,
                &self.abort,
                || -> Box<dyn std::error::Error> { "Review runner stopped.".into() },
            )
            .await;
        let receipt = match result {
            Ok(record) => record.as_ref().map(project_agent_turn_receipt),
            Err(_) if self.abort.is_cancelled() => return Ok(None),
            Err(error) => {
                warn("Lost track of a review turn.", error.as_ref());
                None
            }
        };
        Ok(Some(settlement(permissions.timed_out(), receipt)))
    }

    async fn start_chat(
        &self,
        run: &StoredRun,
        repository: &StoredRepository,
        chat: &str,
    ) -> ExecutorResult<Option<String>> {
        let mut target = repository.target().clone();
        let command = render_pull_request_review_prompt(
            &repository.input.settings.prompt,
            &PullRequestReviewPromptValues {
                repository: &repository.name_with_owner,
                repository_url: &repository.url,
                number: run.number.0,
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
                client_request_id: format!("pull-request-review:{}", run.id),
                client_message_id: format!("pull-request-review-message:{}", run.id),
                command,
                target,
            })
            .await
    }
}

fn settlement(timed_out: bool, projection: Option<AgentTurnReceiptProjection>) -> RunSettlement {
    if timed_out {
        return RunSettlement::end(
            RunState::Failed,
            "A permission request timed out, so this review cannot be published.",
        );
    }
    match projection {
        Some(AgentTurnReceiptProjection::Found {
            receipt: AgentTurnReceipt::Interrupted(receipt),
        }) => RunSettlement::end(
            RunState::Stopped,
            if receipt.reason == AgentTurnInterruptionReason::ChatDeleted {
                "The review chat was deleted."
            } else {
                "Stopped by the user."
            },
        ),
        Some(AgentTurnReceiptProjection::Found {
            receipt: AgentTurnReceipt::Failed(receipt),
        }) => RunSettlement::end(RunState::Failed, receipt.error),
        Some(AgentTurnReceiptProjection::Found {
            receipt: AgentTurnReceipt::Completed(receipt),
        }) => {
            let AgentTurnOutput::Available(output) = receipt.output else {
                return RunSettlement::end(
                    RunState::Failed,
                    "The agent finished without a final response.",
                );
            };
            let review = output.text;
            let Some(sha) = parse_reviewed_commit(&review) else {
                return RunSettlement {
                    review: Some(review),
                    ..RunSettlement::end(
                        RunState::Failed,
                        "The review does not name the commit it reviewed.",
                    )
                };
            };
            RunSettlement {
                state: RunState::Completed,
                message: None,
                reviewed_sha: Some(sha),
                review: Some(review),
            }
        }
        _ => RunSettlement::end(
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

#[cfg(test)]
mod tests;

#[cfg(test)]
mod queue_tests;
