use std::{
    cell::{Cell, RefCell},
    future::Future,
    rc::Rc,
    time::Duration,
};

use futures::future::LocalBoxFuture;
use garcon_base::{
    keyed_lock::KeyedLock,
    listener_set::ListenerSet,
    log::{Logger, create_logger},
    panic_containment::{contain_future, test_fault},
    subscription::Subscription,
};
use garcon_contract::{
    agents::AgentExecutionPolicy,
    executors::{ExecutorId, effective_executor_id},
    garcon_schedule::scheduled_prompt_label,
    preambles::{PreambleId, PreambleSelectionChoice},
    project_resolution::{ProjectResolution, ProjectUnavailableReason},
    schedule_duration::{
        SCHEDULE_IN_MAX_DELAY_MINUTES, ScheduleDurationError, parse_schedule_duration,
        schedule_in_run_at,
    },
    scheduled_prompts::{
        NewChatScheduledPromptTarget, OneOffScheduledPromptSchedule,
        RecurringScheduledPromptSchedule, RemoveScheduledPromptRequest,
        ReorderScheduledPromptsRequest, ScheduleForChatFirstRun, ScheduleForChatRequest,
        ScheduledPrompt, ScheduledPromptDefinitionInput, ScheduledPromptExecutionSelection,
        ScheduledPromptRunLogEntry, ScheduledPromptRunOutcome, ScheduledPromptSchedule,
        ScheduledPromptScheduleInput, ScheduledPromptTarget, ScheduledPromptsDetails,
        ScheduledPromptsInvalidationReason, ScheduledPromptsSnapshot, ScheduledPromptsSummary,
        SetScheduledPromptEnabledRequest, has_leading_slash_command, is_minute_aligned_iso,
        is_scheduled_prompt_interval_minutes, normalize_scheduled_prompt_definition_input,
        scheduled_prompt_fits_rendered_limit, scheduled_prompt_selection_matches,
    },
};
use garcon_interface::{domain_error::as_domain_error, resources::ExecutorResult};
use garcon_js::{
    Clock, OptionalNullable,
    clock::{InvalidTimeValue, parse_iso_timestamp, to_iso_string},
    is_safe_integer, trim,
};
use garcon_stores::{
    error::StoreResult,
    scheduled_prompts::store::{
        ScheduledPromptDomainError, ScheduledPromptStore, ScheduledPromptWriteError,
        WorkflowPromptGrant, next_run_at,
    },
};
use indexmap::IndexMap;
use serde::Serialize;
use serde_json::{Value, json};
use tokio::task::JoinHandle;
use tokio_util::{sync::CancellationToken, task::TaskTracker};
use uuid::Uuid;

use super::{
    dispatcher::{ScheduledPromptDispatchOutcome, ScheduledPromptDispatcher},
    run_log::{ScheduledPromptRunLog, ScheduledPromptRunRecord, ScheduledPromptRunSource},
};

const SCHEDULER_LOCK: &str = "scheduled-prompts-scheduler";
const MINUTE_MS: i64 = 60_000;
const HOUR_MS: i64 = 60 * MINUTE_MS;

mod cron;
mod validation;
mod workflow;
pub use workflow::{
    ScheduledPromptUpdateOutcomeUnknownError, ScheduledWorkflowDispatch, WorkflowScheduleApprover,
};

use cron::next_minute;
pub use cron::{
    CronCallback, CronJob, CronRuntime, CronSchedule, TokioCronRuntime,
    cron_expression_for_utc_instant,
};
use validation::{
    assert_valid_schedule_for_chat_request, invalid_definition, prompt_not_found, run_source,
    schedule_duration_domain_error, validation_error,
};

pub enum ChatScheduleRead<'a> {
    List,
    History(Option<&'a str>),
}

pub struct ChatScheduleIndex {
    pub revision: u64,
    pub positions: Vec<usize>,
    pub run_log: Vec<ScheduledPromptRunLogEntry>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ScheduledPromptCreationResult {
    pub scheduled_prompt: ScheduledPrompt,
    pub snapshot: ScheduledPromptsSnapshot,
}

#[derive(Debug, thiserror::Error)]
#[error("Scheduled prompt creation outcome is unknown")]
pub struct ScheduledPromptCreationOutcomeUnknownError {
    pub schedule_id: String,
    #[source]
    cause: Box<dyn std::error::Error>,
}

impl ScheduledPromptCreationOutcomeUnknownError {
    pub fn new(schedule_id: String, cause: Box<dyn std::error::Error>) -> Self {
        Self { schedule_id, cause }
    }
}

pub struct ScheduledPromptChat {
    pub executor_id: Option<String>,
    pub selection: ScheduledPromptExecutionSelection,
}

pub trait ScheduledPromptValidation {
    fn get_chat(&self, chat_id: &str) -> Option<ScheduledPromptChat>;
    fn has_agent(&self, agent_id: &str, executor_id: Option<&str>) -> bool;
    fn assert_executor_ready(&self, executor_id: Option<&str>) -> ExecutorResult<()>;
    fn assert_execution_mode_selection_supported(
        &self,
        target: &NewChatScheduledPromptTarget,
    ) -> ExecutorResult<()>;
    fn chat_execution_policy(&self, chat_id: &str) -> ExecutorResult<AgentExecutionPolicy>;
    fn execution_policy(
        &self,
        agent_id: &str,
        executor_id: Option<&str>,
    ) -> ExecutorResult<AgentExecutionPolicy>;
    fn validate_explicit_preamble_selection(
        &self,
        canonical_project_path: &str,
        target: &NewChatScheduledPromptTarget,
        ordered_ids: &[PreambleId],
        retained: &[PreambleId],
    ) -> ExecutorResult<()>;
}

#[async_trait::async_trait(?Send)]
pub trait ScheduledProjectInspector {
    async fn inspect(
        &self,
        path: String,
        executor: OptionalNullable<ExecutorId>,
    ) -> ExecutorResult<ProjectResolution>;
}

#[async_trait::async_trait(?Send)]
impl ScheduledProjectInspector for garcon_remote_client::executor_manager::ExecutorManager {
    async fn inspect(
        &self,
        path: String,
        executor: OptionalNullable<ExecutorId>,
    ) -> ExecutorResult<ProjectResolution> {
        self.inspect_project(path, executor.as_deref(), None).await
    }
}

#[async_trait::async_trait(?Send)]
pub trait ScheduledPromptDispatch {
    async fn dispatch(
        &self,
        prompt: &ScheduledPrompt,
        scheduled_for: &str,
    ) -> ExecutorResult<ScheduledPromptDispatchOutcome>;

    async fn dispatch_workflow_prompt(
        &self,
        _: &ScheduledPrompt,
        _: &str,
        _: WorkflowPromptGrant,
    ) -> ExecutorResult<ScheduledPromptDispatchOutcome> {
        Err(validation_error("Scheduled workflow prompt dispatch is unavailable.").into())
    }
}

#[async_trait::async_trait(?Send)]
impl ScheduledPromptDispatch for ScheduledPromptDispatcher {
    async fn dispatch(
        &self,
        prompt: &ScheduledPrompt,
        scheduled_for: &str,
    ) -> ExecutorResult<ScheduledPromptDispatchOutcome> {
        ScheduledPromptDispatcher::dispatch(self, prompt, scheduled_for).await
    }

    async fn dispatch_workflow_prompt(
        &self,
        prompt: &ScheduledPrompt,
        slot: &str,
        grant: WorkflowPromptGrant,
    ) -> ExecutorResult<ScheduledPromptDispatchOutcome> {
        self.dispatch_with_grant(prompt, slot, Some(grant)).await
    }
}

pub struct ScheduledPromptSchedulerDependencies {
    pub store: Rc<ScheduledPromptStore>,
    pub run_log: ScheduledPromptRunLog,
    pub dispatcher: Rc<dyn ScheduledPromptDispatch>,
    pub validation: Rc<dyn ScheduledPromptValidation>,
    pub inspect_project: Rc<dyn ScheduledProjectInspector>,
    pub cron: Rc<dyn CronRuntime>,
    pub clock: Rc<dyn Clock>,
}

type InvalidationListener = dyn Fn(ScheduledPromptsInvalidationReason);

struct RegisteredJob {
    id: Rc<()>,
    job: Box<dyn CronJob>,
}

pub struct ScheduledPromptScheduler {
    deps: ScheduledPromptSchedulerDependencies,
    jobs: RefCell<IndexMap<String, RegisteredJob>>,
    lock: KeyedLock,
    reconciliation_job: RefCell<Option<Box<dyn CronJob>>>,
    stopped: Cell<bool>,
    listeners: ListenerSet<InvalidationListener>,
    tasks: TaskTracker,
    workflows: workflow::Workflows,
}

impl ScheduledPromptScheduler {
    pub fn new(deps: ScheduledPromptSchedulerDependencies) -> Rc<Self> {
        Rc::new(Self {
            deps,
            jobs: RefCell::default(),
            lock: KeyedLock::default(),
            reconciliation_job: RefCell::default(),
            stopped: Cell::new(false),
            listeners: ListenerSet::default(),
            tasks: TaskTracker::new(),
            workflows: workflow::Workflows::default(),
        })
    }

    pub fn on_invalidated(&self, callback: Rc<InvalidationListener>) -> Subscription {
        self.listeners.subscribe(callback)
    }

    pub async fn start(self: &Rc<Self>, now_ms: i64) -> ExecutorResult<()> {
        self.deps.store.init().await?;
        self.lock
            .run_exclusive(
                SCHEDULER_LOCK,
                || async {
                    self.stopped.set(false);
                    self.pause_missing_workflows().await?;
                    if self.stopped.get() {
                        return Ok(());
                    }
                    self.recover_workflow_starts().await?;
                    self.reconcile_missed(now_ms, true).await?;
                    self.rebuild_jobs()?;
                    let scheduler = Rc::downgrade(self);
                    let tasks = self.tasks.clone();
                    let job = self.deps.cron.schedule(
                        CronSchedule::Hourly,
                        Rc::new(move || {
                            let scheduler = scheduler.upgrade();
                            Box::pin(tasks.track_future(async move {
                                if let Some(scheduler) = scheduler {
                                    scheduler.reconcile_hourly().await;
                                }
                            }))
                        }),
                    )?;
                    self.reconciliation_job.replace(Some(job));
                    Ok::<_, Box<dyn std::error::Error>>(())
                },
                None,
            )
            .await??;
        create_logger("scheduled-prompts").info(&format!(
            "registered {} scheduled prompt(s)",
            self.jobs.borrow().len()
        ));
        Ok(())
    }

    pub fn stop(&self) {
        self.stopped.set(true);
        self.workflows.cancel_all();
        if let Some(job) = self.reconciliation_job.take() {
            job.stop();
        }
        self.stop_jobs();
    }

    pub fn spawn_tracked<T: 'static>(
        &self,
        work: impl Future<Output = T> + 'static,
    ) -> JoinHandle<T> {
        self.tasks.spawn_local(work)
    }

    pub async fn drain(&self) {
        self.tasks.close();
        self.tasks.wait().await;
    }

    async fn with_schedule_lock<T, F>(&self, work: impl FnOnce() -> F) -> ExecutorResult<T>
    where
        F: Future<Output = ExecutorResult<T>>,
    {
        self.deps
            .store
            .persistence()
            .run_exclusive(&self.lock, SCHEDULER_LOCK, work)
            .await?
    }

    pub async fn paused_workflow_schedules(
        &self,
        definition_id: &str,
    ) -> ExecutorResult<Option<usize>> {
        self.with_schedule_lock(|| async {
            Ok(self.deps.store.paused_workflow_schedules(definition_id)?)
        })
        .await
    }

    pub async fn snapshot_after_reconciliation(
        self: &Rc<Self>,
    ) -> ExecutorResult<ScheduledPromptsSnapshot> {
        self.snapshot_after_reconciliation_checked(|| Ok(())).await
    }

    pub async fn snapshot_after_reconciliation_checked(
        self: &Rc<Self>,
        check: impl Fn() -> ExecutorResult<()>,
    ) -> ExecutorResult<ScheduledPromptsSnapshot> {
        self.read_after_reconciliation_checked(check, || self.snapshot())
            .await
    }

    pub async fn summary_after_reconciliation_checked(
        self: &Rc<Self>,
        check: impl Fn() -> ExecutorResult<()>,
    ) -> ExecutorResult<ScheduledPromptsSummary> {
        Ok(self
            .read_after_reconciliation_checked(check, || self.deps.store.summary())
            .await??)
    }

    pub async fn details_after_reconciliation_checked(
        self: &Rc<Self>,
        check: impl Fn() -> ExecutorResult<()>,
    ) -> ExecutorResult<ScheduledPromptsDetails> {
        self.read_after_reconciliation_checked(check, || {
            let snapshot = self.snapshot();
            let workflow_prompt_ids = snapshot
                .prompts
                .iter()
                .filter(|prompt| self.deps.store.has_workflow_prompt(&prompt.id))
                .map(|prompt| prompt.id.clone())
                .collect();
            ScheduledPromptsDetails {
                snapshot,
                workflow_prompt_ids,
            }
        })
        .await
    }

    pub async fn chat_index_after_reconciliation_checked(
        self: &Rc<Self>,
        chat_id: &str,
        read: ChatScheduleRead<'_>,
        check: impl Fn() -> ExecutorResult<()>,
    ) -> ExecutorResult<ChatScheduleIndex> {
        self.read_after_reconciliation_checked(check, || {
            let (id, run_log) = match read {
                ChatScheduleRead::List => (None, Vec::new()),
                ChatScheduleRead::History(id) => (id, self.deps.run_log.list()),
            };
            ChatScheduleIndex {
                revision: self.deps.store.revision(),
                positions: self.deps.store.positions_for_chat(chat_id, id),
                run_log,
            }
        })
        .await
    }

    pub async fn read_after_reconciliation_checked<T>(
        self: &Rc<Self>,
        check: impl Fn() -> ExecutorResult<()>,
        read: impl FnOnce() -> T,
    ) -> ExecutorResult<T> {
        self.with_schedule_lock(|| async {
            self.reconcile_missed_checked(self.deps.clock.now_ms(), false, &check)
                .await?;
            check()?;
            Ok(read())
        })
        .await
    }

    pub async fn create(
        self: &Rc<Self>,
        expected_revision: u64,
        raw: &Value,
    ) -> ExecutorResult<ScheduledPromptCreationResult> {
        self.create_checked(Some(expected_revision), raw, || Ok(()))
            .await
    }

    pub async fn create_checked(
        self: &Rc<Self>,
        expected_revision: Option<u64>,
        raw: &Value,
        check: impl Fn() -> ExecutorResult<()>,
    ) -> ExecutorResult<ScheduledPromptCreationResult> {
        check()?;
        let definition = self.validate_definition(raw, self.deps.clock.now_ms())?;
        let canonical = self.inspect_new_chat_target(&definition.target).await?;
        self.with_schedule_lock(|| async {
            self.reconcile_missed_checked(self.deps.clock.now_ms(), false, &check)
                .await?;
            let now = self.deps.clock.now_ms();
            let validated = self.validate_normalized_definition(definition, now)?;
            self.validate_new_chat_target(&validated.target, canonical.as_deref(), None)?;
            let revision = expected_revision.unwrap_or_else(|| self.deps.store.revision());
            self.create_definition(validated, now, revision, check)
                .await
        })
        .await
    }

    pub async fn schedule_in(
        self: &Rc<Self>,
        request: &Value,
        fixed_now: Option<i64>,
    ) -> ExecutorResult<ScheduledPromptCreationResult> {
        self.with_schedule_lock(|| async {
            self.reconcile_missed(fixed_now.unwrap_or_else(|| self.deps.clock.now_ms()), false)
                .await?;
            let now = fixed_now.unwrap_or_else(|| self.deps.clock.now_ms());
            let chat_id = trim(request["chatId"].as_str().unwrap_or_default());
            let prompt = request["prompt"].as_str().unwrap_or_default();
            let duration =
                parse_schedule_duration(request["duration"].as_str().unwrap_or_default())
                    .map_err(schedule_duration_domain_error)?;
            let at = schedule_in_run_at(now, duration.minutes as f64)?;
            let mut target =
                json!({"type": "existing-chat", "chatId": chat_id, "busyBehavior": "skip"});
            if let Some(selection) = request.get("expectedSelection") {
                target["expectedSelection"] = selection.clone();
            }
            let definition = self.validate_definition(
                &json!({
                    "schedule": {"type": "once", "runAtUtc": at}, "target": target, "prompt": prompt
                }),
                now,
            )?;
            self.create_definition(definition, now, self.deps.store.revision(), || Ok(()))
                .await
        })
        .await
    }

    pub async fn schedule_for_chat(
        self: &Rc<Self>,
        request: &ScheduleForChatRequest,
        fixed_now: Option<i64>,
    ) -> ExecutorResult<ScheduledPromptCreationResult> {
        self.schedule_for_chat_checked(request, fixed_now, || Ok(()))
            .await
    }

    pub async fn schedule_for_chat_checked(
        self: &Rc<Self>,
        request: &ScheduleForChatRequest,
        fixed_now: Option<i64>,
        admit: impl FnOnce() -> ExecutorResult<()>,
    ) -> ExecutorResult<ScheduledPromptCreationResult> {
        self.schedule_existing_chat(request, fixed_now, None, admit)
            .await
    }

    pub async fn schedule_workflow_prompt(
        self: &Rc<Self>,
        request: &ScheduleForChatRequest,
        grant: WorkflowPromptGrant,
        admit: impl FnOnce() -> ExecutorResult<()>,
    ) -> ExecutorResult<ScheduledPromptCreationResult> {
        if request.interval_minutes.is_some()
            || request.end_at_utc.is_some()
            || request.busy_behavior
                != garcon_contract::scheduled_prompts::ScheduledPromptBusyBehavior::Skip
        {
            return Err(validation_error(
                "Workflow-created chat prompts must be one-off with busy=skip.",
            )
            .into());
        }
        self.schedule_existing_chat(request, None, Some(grant), admit)
            .await
    }

    async fn schedule_existing_chat(
        self: &Rc<Self>,
        request: &ScheduleForChatRequest,
        fixed_now: Option<i64>,
        workflow_grant: Option<WorkflowPromptGrant>,
        admit: impl FnOnce() -> ExecutorResult<()>,
    ) -> ExecutorResult<ScheduledPromptCreationResult> {
        self.with_schedule_lock(|| async {
            let now = fixed_now.unwrap_or_else(|| self.deps.clock.now_ms());
            assert_valid_schedule_for_chat_request(request)?;
            self.reconcile_missed(now, false).await?;
            let first = match &request.first_run {
                ScheduleForChatFirstRun::At { at_utc } => at_utc.clone(),
                ScheduleForChatFirstRun::After { minutes } => schedule_in_run_at(now, minutes.0)?,
                ScheduleForChatFirstRun::AfterInterval => {
                    let interval = request.interval_minutes.ok_or_else(invalid_definition)?;
                    schedule_in_run_at(now, interval as f64)?
                }
            };
            let schedule = if let Some(interval) = request.interval_minutes {
                json!({"type": "recurring", "firstRunAtUtc": first, "intervalMinutes": interval, "endAtUtc": request.end_at_utc})
            } else {
                json!({"type": "once", "runAtUtc": first})
            };
            let definition = self.validate_definition(&json!({
                "schedule": schedule,
                "target": {"type": "existing-chat", "chatId": request.chat_id, "busyBehavior": request.busy_behavior},
                "prompt": request.prompt,
            }), now)?;
            self.create_definition_with_grant(definition, now, self.deps.store.revision(), workflow_grant, admit).await
        }).await
    }

    pub async fn update(
        self: &Rc<Self>,
        id: &str,
        expected_revision: u64,
        raw: &Value,
    ) -> ExecutorResult<ScheduledPromptsSnapshot> {
        self.update_checked(id, expected_revision, raw, || Ok(()))
            .await
    }

    pub async fn update_checked(
        self: &Rc<Self>,
        id: &str,
        expected_revision: impl Into<Option<u64>>,
        raw: &Value,
        check: impl Fn() -> ExecutorResult<()>,
    ) -> ExecutorResult<ScheduledPromptsSnapshot> {
        let expected_revision = expected_revision.into();
        check()?;
        let definition = self.validate_definition(raw, self.deps.clock.now_ms())?;
        let canonical = self.inspect_new_chat_target(&definition.target).await?;
        self.with_schedule_lock(|| async {
            self.reconcile_missed_checked(self.deps.clock.now_ms(), false, &check)
                .await?;
            let previous = self.deps.store.get(id).ok_or_else(prompt_not_found)?;
            if matches!(previous.target, ScheduledPromptTarget::PublishedWorkflow(_))
                || self.deps.store.has_workflow_prompt(id)
            {
                return Err(validation_error(
                    "A workflow schedule replacement requires new browser consent.",
                )
                .into());
            }
            let mut validated =
                self.validate_normalized_definition(definition, self.deps.clock.now_ms())?;
            self.validate_new_chat_target(
                &validated.target,
                canonical.as_deref(),
                Some(&previous.target),
            )?;
            match (&mut validated.target, &previous.target) {
                (
                    ScheduledPromptTarget::ExistingChat(target),
                    ScheduledPromptTarget::ExistingChat(previous),
                ) if target.chat_id == previous.chat_id
                    && previous.expected_selection.is_some() =>
                {
                    target
                        .expected_selection
                        .clone_from(&previous.expected_selection);
                }
                _ => self.assert_current_selection(&validated.target)?,
            }
            let mut replacement = prompt_from_definition(
                id.into(),
                validated,
                self.deps.clock.now_ms(),
                Some(previous.created_at.clone()),
            )?;
            replacement.enabled = previous.enabled;
            let (next_executors, next_providers) = target_references(&replacement.target);
            let (previous_executors, previous_providers) = target_references(&previous.target);
            let _executors = self
                .deps
                .store
                .retain_executors(&next_executors, &previous_executors)?;
            let _providers = self
                .deps
                .store
                .retain_providers(&next_providers, &previous_providers)?;
            self.replace_and_register(
                previous,
                replacement,
                expected_revision.unwrap_or_else(|| self.deps.store.revision()),
                check,
            )
            .await?;
            self.emit_invalidated(ScheduledPromptsInvalidationReason::Updated);
            Ok(self.snapshot())
        })
        .await
    }

    pub async fn set_enabled(
        self: &Rc<Self>,
        request: SetScheduledPromptEnabledRequest,
    ) -> ExecutorResult<ScheduledPromptsSnapshot> {
        self.set_enabled_checked(request, || Ok(())).await
    }

    pub async fn set_enabled_checked(
        self: &Rc<Self>,
        request: SetScheduledPromptEnabledRequest,
        check: impl Fn() -> ExecutorResult<()>,
    ) -> ExecutorResult<ScheduledPromptsSnapshot> {
        self.set_enabled_with_revision(
            &request.id,
            request.enabled,
            Some(request.expected_revision),
            check,
        )
        .await
    }

    pub async fn set_enabled_with_revision(
        self: &Rc<Self>,
        id: &str,
        enabled: bool,
        expected_revision: Option<u64>,
        check: impl Fn() -> ExecutorResult<()>,
    ) -> ExecutorResult<ScheduledPromptsSnapshot> {
        self.set_enabled_with_preview(id, enabled, expected_revision, None, check)
            .await
    }

    pub async fn set_enabled_from_browser_checked(
        self: &Rc<Self>,
        request: SetScheduledPromptEnabledRequest,
        signal: &CancellationToken,
        check: impl Fn() -> ExecutorResult<()>,
    ) -> ExecutorResult<ScheduledPromptsSnapshot> {
        let (preview, _revision) = if request.enabled {
            match self.deps.store.workflow_grant(&request.id) {
                Some(grant) => {
                    if grant.pending_slot.is_some() {
                        return Err(validation_error("The prior workflow start is unconfirmed. Check Workflow runs before enrolling a new schedule.").into());
                    }
                    if self.deps.store.get(&request.id).is_some_and(|prompt| matches!(
                        &prompt.target,
                        ScheduledPromptTarget::PublishedWorkflow(target) if target.remaining_firings == 0
                    )) {
                        return Err(validation_error("This workflow schedule has no remaining firings. Preview a new schedule.").into());
                    }
                    let revision = self.workflows.revalidate(&grant, signal).await?;
                    (Some(grant.config_digest), Some(revision))
                }
                None => (None, None),
            }
        } else {
            (None, None)
        };
        self.set_enabled_with_preview(
            &request.id,
            request.enabled,
            Some(request.expected_revision),
            preview,
            || {
                check()?;
                if signal.is_cancelled() {
                    Err(validation_error("Schedule update was cancelled.").into())
                } else {
                    Ok(())
                }
            },
        )
        .await
    }

    async fn set_enabled_with_preview(
        self: &Rc<Self>,
        id: &str,
        enabled: bool,
        expected_revision: Option<u64>,
        preview: Option<String>,
        check: impl Fn() -> ExecutorResult<()>,
    ) -> ExecutorResult<ScheduledPromptsSnapshot> {
        self.with_schedule_lock(|| async {
            check()?;
            let previous = self
                .deps
                .store
                .get(id)
                .ok_or_else(prompt_not_found)?;
            if enabled && !previous.enabled && self.deps.store.has_workflow_prompt(id) {
                return Err(validation_error("A paused workflow-created chat prompt cannot be re-enabled. Schedule a new one from the workflow.").into());
            }
            if let Some(grant) = self.deps.store.workflow_grant(id)
                && enabled
                && preview.as_deref() != Some(grant.config_digest.as_str())
            {
                return Err(validation_error("Enabling a workflow schedule requires browser revalidation of its original consent.").into());
            }
            let now = self.deps.clock.now_ms();
            let mut replacement = previous.clone();
            replacement.enabled = enabled;
            replacement.updated_at = to_iso_string(now)?;
            if enabled && !previous.enabled {
                let earliest = next_minute(now);
                if let Some(scheduled_at) = parse_iso_timestamp(next_run_at(&replacement.schedule))
                    && scheduled_at < earliest
                {
                    let ScheduledPromptSchedule::Recurring(schedule) = &mut replacement.schedule
                    else {
                        return Err(validation_error(
                            "Choose a future run time before enabling this one-off prompt.",
                        )
                        .into());
                    };
                    let interval_ms = schedule.interval_minutes as i64 * MINUTE_MS;
                    let next = to_iso_string(
                        scheduled_at
                            + ((earliest - scheduled_at + interval_ms - 1) / interval_ms)
                                * interval_ms,
                    )?;
                    if schedule.end_at.as_ref().is_some_and(|end| &next > end) {
                        return Err(validation_error(
                            "Update the end date before enabling this expired prompt.",
                        )
                        .into());
                    }
                    schedule.next_run_at = next;
                }
            }
            self.replace_and_register(previous, replacement, expected_revision.unwrap_or_else(|| self.deps.store.revision()), || {
                check()?;
                if !enabled { self.workflows.cancel(id); }
                if enabled && let Some(grant) = self.deps.store.workflow_grant(id) {
                    self.workflows.assert_approver(&grant)?;
                }
                Ok(())
            })
                .await?;
            self.emit_invalidated(ScheduledPromptsInvalidationReason::Updated);
            Ok(self.snapshot())
        })
        .await
    }

    async fn create_definition(
        self: &Rc<Self>,
        definition: ScheduledPromptDefinitionInput,
        now: i64,
        expected_revision: u64,
        admit: impl FnOnce() -> ExecutorResult<()>,
    ) -> ExecutorResult<ScheduledPromptCreationResult> {
        self.create_definition_with_grant(definition, now, expected_revision, None, admit)
            .await
    }

    async fn create_definition_with_grant(
        self: &Rc<Self>,
        definition: ScheduledPromptDefinitionInput,
        now: i64,
        expected_revision: u64,
        workflow_grant: Option<WorkflowPromptGrant>,
        admit: impl FnOnce() -> ExecutorResult<()>,
    ) -> ExecutorResult<ScheduledPromptCreationResult> {
        self.assert_current_selection(&definition.target)?;
        let prompt = prompt_from_definition(Uuid::new_v4().to_string(), definition, now, None)?;
        let persisted = match workflow_grant {
            Some(grant) => {
                self.deps
                    .store
                    .create_workflow_prompt(prompt.clone(), expected_revision, grant, || {
                        if self.stopped.get() {
                            return Err(validation_error("The scheduler is stopping.").into());
                        }
                        admit().map_err(Into::into)
                    })
                    .await
            }
            None => {
                self.deps
                    .store
                    .create_checked(prompt.clone(), expected_revision, || {
                        admit().map_err(Into::into)
                    })
                    .await
            }
        };
        self.finish_creation(prompt, persisted).await
    }

    async fn finish_creation(
        self: &Rc<Self>,
        prompt: ScheduledPrompt,
        persisted: StoreResult<()>,
    ) -> ExecutorResult<ScheduledPromptCreationResult> {
        if let Err(error) = persisted {
            let error: Box<dyn std::error::Error> = error.into();
            if error
                .downcast_ref::<ScheduledPromptWriteError>()
                .is_some_and(|failure| failure.renamed)
            {
                return Err(
                    ScheduledPromptCreationOutcomeUnknownError::new(prompt.id, error).into(),
                );
            }
            return Err(error);
        }
        if let Err(error) = self.register(&prompt) {
            if let Err(rollback_error) = self
                .deps
                .store
                .remove(&prompt.id, self.deps.store.revision())
                .await
            {
                return Err(ScheduledPromptCreationOutcomeUnknownError::new(
                    prompt.id,
                    rollback_error.into(),
                )
                .into());
            }
            return Err(error);
        }
        self.emit_invalidated(ScheduledPromptsInvalidationReason::Created);
        Ok(ScheduledPromptCreationResult {
            scheduled_prompt: prompt,
            snapshot: self.snapshot(),
        })
    }

    async fn replace_and_register(
        self: &Rc<Self>,
        previous: ScheduledPrompt,
        replacement: ScheduledPrompt,
        revision: u64,
        admit: impl FnOnce() -> ExecutorResult<()>,
    ) -> ExecutorResult<()> {
        self.deps
            .store
            .replace_checked(replacement.clone(), revision, || {
                admit().map_err(Into::into)
            })
            .await?;
        self.stop_job(&replacement.id);
        if let Err(error) = self.register(&replacement) {
            self.deps.store.restore(previous.clone()).await?;
            self.register(&previous)?;
            return Err(error);
        }
        Ok(())
    }

    pub async fn remove(
        self: &Rc<Self>,
        request: RemoveScheduledPromptRequest,
    ) -> ExecutorResult<ScheduledPromptsSnapshot> {
        self.remove_checked(request, || Ok(())).await
    }

    pub async fn remove_checked(
        self: &Rc<Self>,
        request: RemoveScheduledPromptRequest,
        check: impl Fn() -> ExecutorResult<()>,
    ) -> ExecutorResult<ScheduledPromptsSnapshot> {
        self.remove_with_revision(&request.id, Some(request.expected_revision), check)
            .await
    }

    pub async fn remove_with_revision(
        self: &Rc<Self>,
        id: &str,
        expected_revision: Option<u64>,
        check: impl Fn() -> ExecutorResult<()>,
    ) -> ExecutorResult<ScheduledPromptsSnapshot> {
        self.with_schedule_lock(|| async {
            check()?;
            let id = trim(id);
            if !self.is_published_workflow_schedule(id) {
                self.reconcile_missed_checked(self.deps.clock.now_ms(), false, &check)
                    .await?;
            }
            self.deps
                .store
                .remove_checked(
                    id,
                    expected_revision.unwrap_or_else(|| self.deps.store.revision()),
                    || {
                        check()?;
                        self.workflows.cancel(id);
                        Ok(())
                    },
                )
                .await?;
            self.stop_job(id);
            self.emit_invalidated(ScheduledPromptsInvalidationReason::Removed);
            Ok(self.snapshot())
        })
        .await
    }

    pub async fn reorder(
        self: &Rc<Self>,
        request: ReorderScheduledPromptsRequest,
    ) -> ExecutorResult<ScheduledPromptsSnapshot> {
        self.with_schedule_lock(|| async {
            self.reconcile_missed(self.deps.clock.now_ms(), false)
                .await?;
            self.deps
                .store
                .reorder(&request.ordered_prompt_ids, request.expected_revision)
                .await?;
            self.emit_invalidated(ScheduledPromptsInvalidationReason::Reordered);
            Ok(self.snapshot())
        })
        .await
    }

    pub(super) fn snapshot(&self) -> ScheduledPromptsSnapshot {
        ScheduledPromptsSnapshot {
            revision: self.deps.store.revision(),
            prompts: self.deps.store.list(),
            run_log: self.deps.run_log.list(),
        }
    }

    fn append_log(&self, record: ScheduledPromptRunRecord, invalidate: bool) -> ExecutorResult<()> {
        self.deps.run_log.append(record, self.deps.clock.now_ms())?;
        if invalidate {
            self.emit_invalidated(ScheduledPromptsInvalidationReason::LogAppended);
        }
        Ok(())
    }

    fn emit_invalidated(&self, reason: ScheduledPromptsInvalidationReason) {
        for listener in self.listeners.snapshot() {
            listener(reason);
        }
    }
}

fn prompt_from_definition(
    id: String,
    definition: ScheduledPromptDefinitionInput,
    now: i64,
    created_at: Option<String>,
) -> ExecutorResult<ScheduledPrompt> {
    let timestamp = to_iso_string(now)?;
    let schedule = match definition.schedule {
        ScheduledPromptScheduleInput::Once(schedule) => {
            ScheduledPromptSchedule::Once(OneOffScheduledPromptSchedule {
                next_run_at: schedule.run_at_utc,
            })
        }
        ScheduledPromptScheduleInput::Recurring(schedule) => {
            ScheduledPromptSchedule::Recurring(RecurringScheduledPromptSchedule {
                interval_minutes: schedule.interval_minutes,
                next_run_at: schedule.first_run_at_utc,
                end_at: schedule.end_at_utc,
            })
        }
    };
    Ok(ScheduledPrompt {
        id,
        enabled: true,
        name: definition.name,
        schedule,
        target: definition.target,
        prompt: definition.prompt,
        created_at: created_at.unwrap_or_else(|| timestamp.clone()),
        updated_at: timestamp,
        from_definition: true,
    })
}

fn target_references(target: &ScheduledPromptTarget) -> (Vec<String>, Vec<String>) {
    match target {
        ScheduledPromptTarget::NewChat(target) => (
            vec![effective_executor_id(target.executor_id.as_deref())],
            target.api_provider_id.iter().cloned().collect(),
        ),
        ScheduledPromptTarget::ExistingChat(_) | ScheduledPromptTarget::PublishedWorkflow(_) => {
            (vec![], vec![])
        }
    }
}
