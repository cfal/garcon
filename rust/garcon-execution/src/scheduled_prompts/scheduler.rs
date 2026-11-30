//! Ports `server/controller/scheduled-prompts/scheduler.ts`.

use std::{
    cell::{Cell, RefCell},
    future::Future,
    rc::Rc,
    time::Duration,
};

use futures::future::LocalBoxFuture;
use garcon_base::{
    domain_error::as_domain_error,
    event_loop::{microtask_hop, spawn_started},
    keyed_lock::KeyedLock,
    listener_set::ListenerSet,
    log::{Logger, create_logger},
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
        ScheduledPromptRunOutcome, ScheduledPromptSchedule, ScheduledPromptScheduleInput,
        ScheduledPromptTarget, ScheduledPromptsInvalidationReason, ScheduledPromptsSnapshot,
        SetScheduledPromptEnabledRequest, has_leading_slash_command, is_minute_aligned_iso,
        is_scheduled_prompt_interval_minutes, normalize_scheduled_prompt_definition_input,
        scheduled_prompt_fits_rendered_limit, scheduled_prompt_selection_matches,
    },
};
use garcon_interface::resources::ExecutorResult;
use garcon_js::{
    Clock, OptionalNullable,
    clock::{InvalidTimeValue, to_iso_string},
    date_parse::date_parse,
    is_safe_integer, trim,
};
use garcon_stores::scheduled_prompts::store::{
    ScheduledPromptDomainError, ScheduledPromptStore, ScheduledPromptWriteError, next_run_at,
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CronSchedule {
    UtcInstant(i64),
    Hourly,
}

pub trait CronJob {
    fn stop(&self);
}

pub type CronCallback = Rc<dyn Fn() -> LocalBoxFuture<'static, ()>>;

pub trait CronRuntime {
    fn schedule(
        &self,
        schedule: CronSchedule,
        callback: CronCallback,
    ) -> ExecutorResult<Box<dyn CronJob>>;
}

pub struct TokioCronRuntime(pub Rc<dyn Clock>);

struct TokioCronJob(CancellationToken);

impl CronJob for TokioCronJob {
    fn stop(&self) {
        self.0.cancel();
    }
}

impl Drop for TokioCronJob {
    fn drop(&mut self) {
        self.stop();
    }
}

impl CronRuntime for TokioCronRuntime {
    fn schedule(
        &self,
        schedule: CronSchedule,
        callback: CronCallback,
    ) -> ExecutorResult<Box<dyn CronJob>> {
        let stop = CancellationToken::new();
        let stopped = stop.clone();
        let clock = Rc::clone(&self.0);
        let next_hour = |now: i64| (now.div_euclid(HOUR_MS) + 1) * HOUR_MS;
        let mut expected = match schedule {
            CronSchedule::UtcInstant(at) => at,
            CronSchedule::Hourly => next_hour(clock.now_ms()),
        };
        tokio::task::spawn_local(async move {
            loop {
                if stopped.is_cancelled() {
                    break;
                }
                let remaining = expected - clock.now_ms();
                if remaining > 0 {
                    tokio::select! {
                        () = stopped.cancelled() => break,
                        () = tokio::time::sleep(Duration::from_millis(remaining.min(HOUR_MS) as u64)) => {}
                    }
                    continue;
                }
                // A stopped timer lets the callback it is running finish; the scheduler drains it.
                callback().await;
                if schedule != CronSchedule::Hourly {
                    break;
                }
                expected = next_hour(clock.now_ms());
            }
        });
        Ok(Box::new(TokioCronJob(stop)))
    }
}

pub fn cron_expression_for_utc_instant(iso: &str) -> String {
    let iso = date_parse(iso).and_then(|millis| to_iso_string(millis).ok());
    let Some((date, time)) = iso.as_deref().and_then(|iso| iso.split_once('T')) else {
        return "NaN NaN NaN NaN *".into();
    };
    let mut date = date.rsplit('-');
    let mut time = time.split(':');
    let field = |value: Option<&str>| {
        value
            .and_then(|field| field.parse::<u8>().ok())
            .unwrap_or_default()
    };
    let day = field(date.next());
    let month = field(date.next());
    let hour = field(time.next());
    let minute = field(time.next());
    format!("{minute} {hour} {day} {month} *")
}

fn next_minute(now_ms: i64) -> i64 {
    (now_ms.div_euclid(MINUTE_MS) + 1) * MINUTE_MS
}

fn run_source(prompt: &ScheduledPrompt) -> ScheduledPromptRunSource {
    ScheduledPromptRunSource {
        scheduled_prompt_id: prompt.id.clone(),
        prompt_label: scheduled_prompt_label(&prompt.prompt),
    }
}

fn validation_error(message: &str) -> ScheduledPromptDomainError {
    ScheduledPromptDomainError::new("SCHEDULED_PROMPT_VALIDATION_FAILED", message, 400)
}

fn invalid_definition() -> ScheduledPromptDomainError {
    validation_error("Scheduled prompt is invalid")
}

fn chat_not_found() -> ScheduledPromptDomainError {
    ScheduledPromptDomainError::new("SESSION_NOT_FOUND", "Selected chat was not found", 404)
}

fn prompt_not_found() -> ScheduledPromptDomainError {
    ScheduledPromptDomainError::new(
        "SCHEDULED_PROMPT_NOT_FOUND",
        "Scheduled prompt not found",
        404,
    )
}

fn schedule_duration_domain_error(error: ScheduleDurationError) -> ScheduledPromptDomainError {
    use ScheduleDurationError::*;
    let (code, message) = match error {
        Missing => ("SCHEDULE_IN_DURATION_REQUIRED", "Duration is required"),
        SubMinuteUnsupported => (
            "SCHEDULE_IN_SUB_MINUTE_UNSUPPORTED",
            "Seconds and milliseconds are not supported; use at least one minute",
        ),
        InvalidFormat => ("SCHEDULE_IN_DURATION_INVALID", "Duration format is invalid"),
        TooShort => (
            "SCHEDULE_IN_DURATION_TOO_SHORT",
            "Duration must be at least one minute",
        ),
        TooLong => (
            "SCHEDULE_IN_DURATION_TOO_LONG",
            "Duration cannot exceed 365 days",
        ),
    };
    ScheduledPromptDomainError::new(code, message, 400)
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

fn assert_valid_schedule_for_chat_request(request: &ScheduleForChatRequest) -> ExecutorResult<()> {
    let interval = request.interval_minutes;
    let valid_interval =
        interval.is_some_and(|value| is_scheduled_prompt_interval_minutes(&json!(value)));
    let valid_first_run = match &request.first_run {
        ScheduleForChatFirstRun::At { at_utc } => is_minute_aligned_iso(&json!(at_utc)),
        ScheduleForChatFirstRun::AfterInterval => valid_interval,
        ScheduleForChatFirstRun::After { minutes } => {
            is_safe_integer(minutes.0)
                && (1.0..=SCHEDULE_IN_MAX_DELAY_MINUTES as f64).contains(&minutes.0)
        }
    };
    if interval.is_some() && !valid_interval
        || !valid_first_run
        || request
            .end_at_utc
            .as_ref()
            .is_some_and(|end| interval.is_none() || !is_minute_aligned_iso(&json!(end)))
    {
        return Err(invalid_definition().into());
    }
    Ok(())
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
impl ScheduledProjectInspector for crate::executor_manager::ExecutorManager {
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
        if let Some(job) = self.reconciliation_job.take() {
            job.stop();
        }
        self.stop_jobs();
    }

    /// Runs route work where `drain` awaits it. Dropping the returned handle leaves the
    /// work running, because an admitted write outlives a disconnected client.
    pub fn spawn_tracked<T: 'static>(
        &self,
        work: impl Future<Output = T> + 'static,
    ) -> JoinHandle<T> {
        spawn_started(self.tasks.track_future(work))
    }

    /// Awaits the callbacks and route work still in flight. The caller stops the timers
    /// and the listener first, so nothing adds work while it waits.
    pub async fn drain(&self) {
        self.tasks.close();
        self.tasks.wait().await;
    }

    pub async fn snapshot_after_reconciliation(
        self: &Rc<Self>,
    ) -> ExecutorResult<ScheduledPromptsSnapshot> {
        self.lock
            .run_exclusive(
                SCHEDULER_LOCK,
                || async {
                    self.reconcile_missed(self.deps.clock.now_ms(), false)
                        .await?;
                    Ok(self.snapshot())
                },
                None,
            )
            .await?
    }

    pub async fn create(
        self: &Rc<Self>,
        expected_revision: u64,
        raw: &Value,
    ) -> ExecutorResult<ScheduledPromptCreationResult> {
        self.create_with_raw_prompt(expected_revision, raw, None)
            .await
    }

    pub async fn create_with_raw_prompt(
        self: &Rc<Self>,
        expected_revision: u64,
        raw: &Value,
        raw_prompt: Option<String>,
    ) -> ExecutorResult<ScheduledPromptCreationResult> {
        let definition =
            self.validate_definition_with_raw_prompt(raw, self.deps.clock.now_ms(), raw_prompt)?;
        if let ScheduledPromptTarget::NewChat(target) = &definition.target {
            self.validate_new_chat_target(target).await?;
        }
        self.lock
            .run_exclusive(
                SCHEDULER_LOCK,
                || async {
                    self.reconcile_missed(self.deps.clock.now_ms(), false)
                        .await?;
                    let now = self.deps.clock.now_ms();
                    let validated = self.validate_normalized_definition(definition, now)?;
                    self.create_definition(validated, now, expected_revision)
                        .await
                },
                None,
            )
            .await?
    }

    pub async fn schedule_in(
        self: &Rc<Self>,
        request: &Value,
        fixed_now: Option<i64>,
    ) -> ExecutorResult<ScheduledPromptCreationResult> {
        self.schedule_in_with_raw_prompt(request, fixed_now, None)
            .await
    }

    pub async fn schedule_in_with_raw_prompt(
        self: &Rc<Self>,
        request: &Value,
        fixed_now: Option<i64>,
        raw_prompt: Option<String>,
    ) -> ExecutorResult<ScheduledPromptCreationResult> {
        self.lock
            .run_exclusive(
                SCHEDULER_LOCK,
                || async {
                    self.reconcile_missed(
                        fixed_now.unwrap_or_else(|| self.deps.clock.now_ms()),
                        false,
                    )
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
                    let definition = self.validate_definition_with_raw_prompt(&json!({
                "schedule": {"type": "once", "runAtUtc": at}, "target": target, "prompt": prompt
            }), now, raw_prompt)?;
                    self.create_definition(definition, now, self.deps.store.revision())
                        .await
                },
                None,
            )
            .await?
    }

    pub async fn schedule_for_chat(
        self: &Rc<Self>,
        request: &ScheduleForChatRequest,
        fixed_now: Option<i64>,
    ) -> ExecutorResult<ScheduledPromptCreationResult> {
        self.lock.run_exclusive(SCHEDULER_LOCK, || async {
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
            self.create_definition(definition, now, self.deps.store.revision()).await
        }, None).await?
    }

    pub async fn update(
        self: &Rc<Self>,
        id: &str,
        expected_revision: u64,
        raw: &Value,
    ) -> ExecutorResult<ScheduledPromptsSnapshot> {
        self.update_with_raw_prompt(id, expected_revision, raw, None)
            .await
    }

    pub async fn update_with_raw_prompt(
        self: &Rc<Self>,
        id: &str,
        expected_revision: u64,
        raw: &Value,
        raw_prompt: Option<String>,
    ) -> ExecutorResult<ScheduledPromptsSnapshot> {
        let definition =
            self.validate_definition_with_raw_prompt(raw, self.deps.clock.now_ms(), raw_prompt)?;
        if let ScheduledPromptTarget::NewChat(target) = &definition.target {
            self.validate_new_chat_target(target).await?;
        }
        self.lock
            .run_exclusive(
                SCHEDULER_LOCK,
                || async {
                    self.reconcile_missed(self.deps.clock.now_ms(), false)
                        .await?;
                    let previous = self.deps.store.get(id).ok_or_else(prompt_not_found)?;
                    let mut validated =
                        self.validate_normalized_definition(definition, self.deps.clock.now_ms())?;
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
                    let (previous_executors, previous_providers) =
                        target_references(&previous.target);
                    let _executors = self
                        .deps
                        .store
                        .retain_executors(&next_executors, &previous_executors)?;
                    let _providers = self
                        .deps
                        .store
                        .retain_providers(&next_providers, &previous_providers)?;
                    self.replace_and_register(previous, replacement, expected_revision)
                        .await?;
                    self.emit_invalidated(ScheduledPromptsInvalidationReason::Updated);
                    Ok(self.snapshot())
                },
                None,
            )
            .await?
    }

    pub async fn set_enabled(
        self: &Rc<Self>,
        request: SetScheduledPromptEnabledRequest,
    ) -> ExecutorResult<ScheduledPromptsSnapshot> {
        self.lock
            .run_exclusive(
                SCHEDULER_LOCK,
                || async {
                    let previous = self
                        .deps
                        .store
                        .get(&request.id)
                        .ok_or_else(prompt_not_found)?;
                    let now = self.deps.clock.now_ms();
                    let mut replacement = previous.clone();
                    replacement.enabled = request.enabled;
                    replacement.updated_at = to_iso_string(now)?;
                    if request.enabled && !previous.enabled {
                        let earliest = next_minute(now);
                        if let Some(scheduled_at) = date_parse(next_run_at(&replacement.schedule))
                            && scheduled_at < earliest
                        {
                            let ScheduledPromptSchedule::Recurring(schedule) =
                                &mut replacement.schedule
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
                    self.replace_and_register(previous, replacement, request.expected_revision)
                        .await?;
                    self.emit_invalidated(ScheduledPromptsInvalidationReason::Updated);
                    Ok(self.snapshot())
                },
                None,
            )
            .await?
    }

    async fn replace_and_register(
        self: &Rc<Self>,
        previous: ScheduledPrompt,
        replacement: ScheduledPrompt,
        revision: u64,
    ) -> ExecutorResult<()> {
        let saved = self.deps.store.replace(replacement.clone(), revision).await;
        microtask_hop().await;
        saved?;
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
        self.lock
            .run_exclusive(
                SCHEDULER_LOCK,
                || async {
                    self.reconcile_missed(self.deps.clock.now_ms(), false)
                        .await?;
                    let id = trim(&request.id);
                    self.deps
                        .store
                        .remove(id, request.expected_revision)
                        .await?;
                    self.stop_job(id);
                    self.emit_invalidated(ScheduledPromptsInvalidationReason::Removed);
                    Ok(self.snapshot())
                },
                None,
            )
            .await?
    }

    pub async fn reorder(
        self: &Rc<Self>,
        request: ReorderScheduledPromptsRequest,
    ) -> ExecutorResult<ScheduledPromptsSnapshot> {
        self.lock
            .run_exclusive(
                SCHEDULER_LOCK,
                || async {
                    self.reconcile_missed(self.deps.clock.now_ms(), false)
                        .await?;
                    self.deps
                        .store
                        .reorder(&request.ordered_prompt_ids, request.expected_revision)
                        .await?;
                    self.emit_invalidated(ScheduledPromptsInvalidationReason::Reordered);
                    Ok(self.snapshot())
                },
                None,
            )
            .await?
    }

    fn validate_definition(
        &self,
        raw: &Value,
        now: i64,
    ) -> ExecutorResult<ScheduledPromptDefinitionInput> {
        self.validate_definition_with_raw_prompt(raw, now, None)
    }

    fn validate_definition_with_raw_prompt(
        &self,
        raw: &Value,
        now: i64,
        raw_prompt: Option<String>,
    ) -> ExecutorResult<ScheduledPromptDefinitionInput> {
        let mut definition =
            normalize_scheduled_prompt_definition_input(raw).ok_or_else(invalid_definition)?;
        definition.raw_prompt = raw_prompt;
        self.validate_normalized_definition(definition, now)
    }

    fn validate_normalized_definition(
        &self,
        mut definition: ScheduledPromptDefinitionInput,
        now: i64,
    ) -> ExecutorResult<ScheduledPromptDefinitionInput> {
        let first_run_at = match &definition.schedule {
            ScheduledPromptScheduleInput::Once(schedule) => &schedule.run_at_utc,
            ScheduledPromptScheduleInput::Recurring(schedule) => &schedule.first_run_at_utc,
        };
        if date_parse(first_run_at).is_some_and(|time| time < next_minute(now)) {
            return Err(validation_error("The first run must be at least the next minute").into());
        }
        let validation = &self.deps.validation;
        let policy = match &mut definition.target {
            ScheduledPromptTarget::ExistingChat(target) => {
                let chat = validation
                    .get_chat(&target.chat_id)
                    .ok_or_else(chat_not_found)?;
                let policy = if validation
                    .has_agent(&chat.selection.agent_id, chat.executor_id.as_deref())
                {
                    Some(validation.chat_execution_policy(&target.chat_id)?)
                } else {
                    None
                };
                if policy != Some(AgentExecutionPolicy::Conversation)
                    && target.expected_selection.is_none()
                {
                    target.expected_selection = Some(chat.selection);
                }
                policy
            }
            ScheduledPromptTarget::NewChat(target) => {
                let executor = target.executor_id.as_deref();
                validation.assert_executor_ready(executor)?;
                if !validation.has_agent(&target.agent_id, executor) {
                    return Err(ScheduledPromptDomainError::new(
                        "UNSUPPORTED_AGENT",
                        format!("Unsupported agent: {}", target.agent_id),
                        422,
                    )
                    .into());
                }
                validation.assert_execution_mode_selection_supported(target)?;
                Some(validation.execution_policy(&target.agent_id, executor)?)
            }
        };
        if policy == Some(AgentExecutionPolicy::Conversation) {
            definition.prompt = trim(&definition.prompt).to_owned();
            if has_leading_slash_command(&definition.prompt) {
                return Err(invalid_definition().into());
            }
        }
        if !scheduled_prompt_fits_rendered_limit(&definition.prompt, None)? {
            return Err(invalid_definition().into());
        }
        if let Some(token) = &definition.raw_prompt {
            definition.raw_prompt = Some(garcon_js::json::map_json_string_chunks(
                token,
                |mut chunk, range| {
                    if policy == Some(AgentExecutionPolicy::Conversation) {
                        if range.start == 1 {
                            chunk = garcon_js::trim_start(chunk);
                        }
                        if range.end == token.len() - 1 {
                            chunk = garcon_js::trim_end(chunk);
                        }
                    }
                    Ok(chunk.to_owned())
                },
            )?);
        }
        Ok(definition)
    }

    async fn validate_new_chat_target(
        &self,
        target: &NewChatScheduledPromptTarget,
    ) -> ExecutorResult<()> {
        let resolution = self
            .deps
            .inspect_project
            .inspect(target.project_path.clone(), target.executor_id.clone())
            .await;
        microtask_hop().await;
        let canonical = match resolution? {
            ProjectResolution::Available {
                effective_project_key,
            } => effective_project_key,
            ProjectResolution::Unavailable {
                reason: ProjectUnavailableReason::OutsideBase,
            } => {
                return Err(ScheduledPromptDomainError::new(
                    "PROJECT_PATH_OUTSIDE_BASE",
                    "Project path is outside the allowed base directory",
                    403,
                )
                .into());
            }
            ProjectResolution::Unavailable { .. } => {
                return Err(ScheduledPromptDomainError::new(
                    "PROJECT_PATH_NOT_FOUND",
                    "Project path was not found",
                    404,
                )
                .into());
            }
        };
        let validation = &self.deps.validation;
        if validation.execution_policy(&target.agent_id, target.executor_id.as_deref())?
            == AgentExecutionPolicy::Conversation
            && let PreambleSelectionChoice::Explicit {
                ordered_preamble_ids,
            } = &target.preamble_choice
            && let Err(error) = validation.validate_explicit_preamble_selection(
                &canonical,
                target,
                ordered_preamble_ids,
            )
        {
            return Err(match as_domain_error(error.as_ref()) {
                Some(domain) => ScheduledPromptDomainError {
                    code: domain.code.as_str().into(),
                    message: domain.message.clone(),
                    status: domain.status,
                    retryable: domain.retryable,
                }
                .into(),
                None => error,
            });
        }
        Ok(())
    }

    fn assert_current_selection(&self, target: &ScheduledPromptTarget) -> ExecutorResult<()> {
        if let ScheduledPromptTarget::ExistingChat(target) = target
            && let Some(expected) = &target.expected_selection
        {
            let chat = self
                .deps
                .validation
                .get_chat(&target.chat_id)
                .ok_or_else(chat_not_found)?;
            if !scheduled_prompt_selection_matches(expected, &chat.selection) {
                return Err(ScheduledPromptDomainError::new(
                    "SCHEDULED_PROMPT_SELECTION_CHANGED",
                    "Execution selection changed before scheduling. Check the chat mode and try again.", 409,
                ).into());
            }
        }
        Ok(())
    }

    async fn create_definition(
        self: &Rc<Self>,
        definition: ScheduledPromptDefinitionInput,
        now: i64,
        expected_revision: u64,
    ) -> ExecutorResult<ScheduledPromptCreationResult> {
        self.assert_current_selection(&definition.target)?;
        let prompt = prompt_from_definition(Uuid::new_v4().to_string(), definition, now, None)?;
        if let Err(error) = self
            .deps
            .store
            .create(prompt.clone(), expected_revision)
            .await
        {
            if error
                .downcast_ref::<ScheduledPromptWriteError>()
                .is_some_and(|failure| failure.renamed)
            {
                return Err(ScheduledPromptCreationOutcomeUnknownError {
                    schedule_id: prompt.id,
                    cause: error,
                }
                .into());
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
                return Err(ScheduledPromptCreationOutcomeUnknownError {
                    schedule_id: prompt.id,
                    cause: rollback_error,
                }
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

    fn register(self: &Rc<Self>, prompt: &ScheduledPrompt) -> ExecutorResult<()> {
        if self.stopped.get() || !prompt.enabled {
            return Ok(());
        }
        self.stop_job(&prompt.id);
        let expected_at = next_run_at(&prompt.schedule).to_owned();
        let expected_ms = date_parse(&expected_at).ok_or(InvalidTimeValue)?;
        let id = Rc::new(());
        let callback_id = Rc::clone(&id);
        let scheduler = Rc::downgrade(self);
        let scheduled = prompt.clone();
        let tasks = self.tasks.clone();
        let job = self.deps.cron.schedule(
            CronSchedule::UtcInstant(expected_ms),
            Rc::new(move || {
                let scheduler = scheduler.upgrade();
                let scheduled = scheduled.clone();
                let id = Rc::clone(&callback_id);
                let expected_at = expected_at.clone();
                Box::pin(tasks.track_future(async move {
                    if let Some(scheduler) = scheduler
                        && let Err(error) = scheduler
                            .fire(&scheduled.id, &id, &expected_at, expected_ms)
                            .await
                    {
                        create_logger("scheduled-prompts").error(&format!(
                            "callback failed for prompt {}: {error}",
                            scheduled.id
                        ));
                        let _ = scheduler.append_log(
                            ScheduledPromptRunRecord {
                                source: Some(run_source(&scheduled)),
                                outcome: ScheduledPromptRunOutcome::Failed,
                                chat_id: None,
                                message: format!("Prompt scheduler failure: {error}."),
                            },
                            true,
                        );
                    }
                }))
            }),
        )?;
        self.jobs
            .borrow_mut()
            .insert(prompt.id.clone(), RegisteredJob { id, job });
        Ok(())
    }

    async fn fire(
        self: &Rc<Self>,
        prompt_id: &str,
        id: &Rc<()>,
        expected: &str,
        expected_ms: i64,
    ) -> ExecutorResult<()> {
        if !self
            .jobs
            .borrow()
            .get(prompt_id)
            .is_some_and(|job| Rc::ptr_eq(&job.id, id))
        {
            return Ok(());
        }
        let now = self.deps.clock.now_ms();
        if now < expected_ms {
            return Ok(());
        }
        self.stop_job(prompt_id);
        if now.div_euclid(MINUTE_MS) != expected_ms.div_euclid(MINUTE_MS) {
            return self
                .lock
                .run_exclusive(SCHEDULER_LOCK, || self.reconcile_missed(now, false), None)
                .await?;
        }
        let claim = self
            .lock
            .run_exclusive(
                SCHEDULER_LOCK,
                || async {
                    let claim = self
                        .deps
                        .store
                        .claim_occurrence(prompt_id, expected)
                        .await?;
                    if let Some(next) = claim
                        .as_ref()
                        .and_then(|claim| claim.next_scheduled_prompt.as_ref())
                    {
                        self.register(next)?;
                    }
                    Ok::<_, Box<dyn std::error::Error>>(claim)
                },
                None,
            )
            .await??;
        let Some(claim) = claim else {
            return Ok(());
        };
        let source = Some(run_source(&claim.scheduled_prompt));
        let record = match self
            .deps
            .dispatcher
            .dispatch(&claim.scheduled_prompt, expected)
            .await
        {
            Ok(outcome) => ScheduledPromptRunRecord {
                source,
                outcome: outcome.outcome,
                chat_id: Some(outcome.chat_id),
                message: outcome.message,
            },
            Err(error) => ScheduledPromptRunRecord {
                source,
                outcome: ScheduledPromptRunOutcome::Failed,
                chat_id: None,
                message: format!("Prompt failed: {error}."),
            },
        };
        self.append_log(record, false)?;
        self.emit_invalidated(ScheduledPromptsInvalidationReason::Executed);
        Ok(())
    }

    async fn reconcile_hourly(self: &Rc<Self>) {
        let result = self
            .lock
            .run_exclusive(
                SCHEDULER_LOCK,
                || self.reconcile_missed(self.deps.clock.now_ms(), false),
                None,
            )
            .await;
        if let Err(error) = result
            .map_err(|error| -> Box<dyn std::error::Error> { Box::new(error) })
            .and_then(|result| result)
        {
            create_logger("scheduled-prompts")
                .error(&format!("hourly reconciliation failed: {error}"));
            let _ = self.append_log(
                ScheduledPromptRunRecord {
                    source: None,
                    outcome: ScheduledPromptRunOutcome::Failed,
                    chat_id: None,
                    message: format!("Prompt reconciliation failed: {error}."),
                },
                true,
            );
        }
    }

    async fn reconcile_missed(
        self: &Rc<Self>,
        now: i64,
        include_current_minute: bool,
    ) -> ExecutorResult<()> {
        let result = self
            .deps
            .store
            .reconcile_missed(now, include_current_minute)
            .await;
        microtask_hop().await;
        let result = result?;
        if result.changed {
            for event in result.events {
                self.deps.run_log.append(
                    ScheduledPromptRunRecord {
                        source: Some(ScheduledPromptRunSource {
                            scheduled_prompt_id: event.scheduled_prompt_id,
                            prompt_label: event.prompt_label,
                        }),
                        outcome: ScheduledPromptRunOutcome::Missed,
                        chat_id: None,
                        message: event.message,
                    },
                    now,
                )?;
            }
            self.rebuild_jobs()?;
            self.emit_invalidated(ScheduledPromptsInvalidationReason::Missed);
        }
        Ok(())
    }

    fn stop_job(&self, id: &str) {
        if let Some(job) = self.jobs.borrow_mut().shift_remove(id) {
            job.job.stop();
        }
    }

    fn stop_jobs(&self) {
        for job in self.jobs.take().into_values() {
            job.job.stop();
        }
    }

    fn rebuild_jobs(self: &Rc<Self>) -> ExecutorResult<()> {
        self.stop_jobs();
        for prompt in self.deps.store.list() {
            self.register(&prompt)?;
        }
        Ok(())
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
        raw_prompt: definition.raw_prompt,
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
        ScheduledPromptTarget::ExistingChat(_) => (vec![], vec![]),
    }
}
