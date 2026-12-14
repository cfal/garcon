use garcon_interface::domain_error::as_domain_error;
use garcon_stores::scheduled_prompts::store::{OccurrenceClaim, WorkflowOccurrenceSettlement};

use super::*;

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
                if let Err(report) = contain_future("execution.scheduled_prompts.cron", async {
                    callback().await
                })
                .await
                {
                    report.log(
                        &create_logger("scheduled-prompts"),
                        "scheduled callback failed",
                    );
                }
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
    let iso = parse_iso_timestamp(iso).and_then(|millis| to_iso_string(millis).ok());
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

pub(super) fn next_minute(now_ms: i64) -> i64 {
    (now_ms.div_euclid(MINUTE_MS) + 1) * MINUTE_MS
}

impl ScheduledPromptScheduler {
    pub(super) fn register(self: &Rc<Self>, prompt: &ScheduledPrompt) -> ExecutorResult<()> {
        if self.stopped.get()
            || !prompt.enabled
            || self.deps.store.has_pending_workflow_start(&prompt.id)
        {
            return Ok(());
        }
        self.stop_job(&prompt.id);
        let expected_at = next_run_at(&prompt.schedule).to_owned();
        let expected_ms = parse_iso_timestamp(&expected_at).ok_or(InvalidTimeValue)?;
        let id = Rc::new(());
        let callback_id = Rc::clone(&id);
        let scheduler = Rc::downgrade(self);
        let ScheduledPromptRunSource {
            scheduled_prompt_id,
            prompt_label,
        } = run_source(prompt);
        let tasks = self.tasks.clone();
        let job = self.deps.cron.schedule(
            CronSchedule::UtcInstant(expected_ms),
            Rc::new(move || {
                let scheduler = scheduler.upgrade();
                let scheduled_prompt_id = scheduled_prompt_id.clone();
                let prompt_label = prompt_label.clone();
                let id = Rc::clone(&callback_id);
                let expected_at = expected_at.clone();
                Box::pin(tasks.track_future(async move {
                    if let Some(scheduler) = scheduler
                        && let Err(error) = scheduler
                            .fire(&scheduled_prompt_id, &id, &expected_at, expected_ms)
                            .await
                    {
                        create_logger("scheduled-prompts").error(&format!(
                            "callback failed for prompt {scheduled_prompt_id}: {error}"
                        ));
                        let _ = scheduler.append_log(
                            ScheduledPromptRunRecord {
                                source: Some(ScheduledPromptRunSource {
                                    scheduled_prompt_id,
                                    prompt_label,
                                }),
                                outcome: ScheduledPromptRunOutcome::Failed,
                                chat_id: None,
                                workflow_run_id: None,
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
        let claimed = self
            .with_schedule_lock(|| async {
                let now = self.deps.clock.now_ms();
                if self.stopped.get()
                    || now < expected_ms
                    || !self
                        .jobs
                        .borrow()
                        .get(prompt_id)
                        .is_some_and(|job| Rc::ptr_eq(&job.id, id))
                {
                    return Ok(None);
                }
                self.stop_job(prompt_id);
                if now.div_euclid(MINUTE_MS) != expected_ms.div_euclid(MINUTE_MS) {
                    self.reconcile_missed(now, false).await?;
                    return Ok(None);
                }
                let admission = self
                    .deps
                    .store
                    .workflow_grant(prompt_id)
                    .map(|grant| self.workflows.begin(&self.deps.store, &grant, prompt_id))
                    .transpose()?;
                let claim = self
                    .deps
                    .store
                    .claim_occurrence_if(prompt_id, expected, || {
                        !self.stopped.get()
                            && self.deps.clock.now_ms().div_euclid(MINUTE_MS)
                                == expected_ms.div_euclid(MINUTE_MS)
                    })
                    .await?;
                if let Some(claim) = claim {
                    if admission.is_none()
                        && let Some(next) = &claim.next_scheduled_prompt
                    {
                        self.register(next)?;
                    }
                    return Ok(Some((claim, admission)));
                }
                if !self.stopped.get() {
                    self.reconcile_missed(self.deps.clock.now_ms(), false)
                        .await?;
                }
                Ok(None)
            })
            .await?;
        let Some((claim, admission)) = claimed else {
            return Ok(());
        };
        if let Some(admission) = admission {
            self.emit_invalidated(ScheduledPromptsInvalidationReason::Executed);
            return self.fire_workflow(claim, expected, &admission).await;
        }
        let source = Some(run_source(&claim.scheduled_prompt));
        let outcome = match claim.workflow_prompt {
            Some(_) if self.stopped.get() => {
                Err(validation_error("The scheduler is stopping.").into())
            }
            Some(grant) => {
                self.deps
                    .dispatcher
                    .dispatch_workflow_prompt(&claim.scheduled_prompt, expected, grant)
                    .await
            }
            None => {
                self.deps
                    .dispatcher
                    .dispatch(&claim.scheduled_prompt, expected)
                    .await
            }
        };
        let record = match outcome {
            Ok(outcome) => ScheduledPromptRunRecord {
                source,
                outcome: outcome.outcome,
                chat_id: Some(outcome.chat_id),
                workflow_run_id: None,
                message: outcome.message,
            },
            Err(error) => ScheduledPromptRunRecord {
                source,
                outcome: ScheduledPromptRunOutcome::Failed,
                chat_id: None,
                workflow_run_id: None,
                message: format!("Prompt failed: {error}."),
            },
        };
        self.append_log(record, false)?;
        self.emit_invalidated(ScheduledPromptsInvalidationReason::Executed);
        Ok(())
    }

    async fn fire_workflow(
        self: &Rc<Self>,
        claim: OccurrenceClaim,
        slot: &str,
        admission: &super::workflow::Admission<'_>,
    ) -> ExecutorResult<()> {
        let prompt = claim.scheduled_prompt;
        let grant = claim
            .workflow_grant
            .ok_or_else(|| validation_error("The workflow schedule grant is missing."))?;
        let (settlement, outcome, workflow_run_id, message) = match self
            .workflows
            .start(grant, &prompt.id, slot, &admission.signal)
            .await
        {
            Ok(run_id) => (
                WorkflowOccurrenceSettlement::Committed,
                ScheduledPromptRunOutcome::StartedWorkflow,
                Some(run_id),
                "Started the scheduled workflow revision.".into(),
            ),
            Err(error)
                if as_domain_error(error.as_ref()).is_some_and(|error| {
                    (400..500).contains(&error.status)
                        && error.code
                            != garcon_contract::error_codes::ErrorCode::IDEMPOTENCY_CONFLICT
                }) =>
            {
                (
                    WorkflowOccurrenceSettlement::Refused,
                    ScheduledPromptRunOutcome::Failed,
                    None,
                    format!("Workflow start refused for {slot}: {error}. The schedule is paused."),
                )
            }
            Err(error) => {
                create_logger("scheduled-prompts").warn(&format!(
                    "Unconfirmed workflow start for schedule {} at {slot}: {error}",
                    prompt.id
                ));
                (
                    WorkflowOccurrenceSettlement::Unknown,
                    ScheduledPromptRunOutcome::Failed,
                    None,
                    unknown_workflow_start(slot),
                )
            }
        };
        let logging = self.append_log(
            ScheduledPromptRunRecord {
                source: Some(run_source(&prompt)),
                outcome,
                chat_id: None,
                workflow_run_id,
                message,
            },
            false,
        );
        let settled = self
            .with_schedule_lock(|| async {
                self.deps
                    .store
                    .settle_workflow_occurrence(&prompt.id, slot, settlement)
                    .await?;
                if !self.stopped.get() {
                    self.reconcile_missed(self.deps.clock.now_ms(), false)
                        .await?;
                    if let Some(next) = self.deps.store.get(&prompt.id) {
                        self.register(&next)?;
                    }
                }
                Ok(())
            })
            .await;
        self.emit_invalidated(ScheduledPromptsInvalidationReason::Executed);
        settled.and(logging)
    }

    pub(super) async fn recover_workflow_starts(&self) -> ExecutorResult<()> {
        for prompt in self.deps.store.list() {
            let Some(grant) = self.deps.store.workflow_grant(&prompt.id) else {
                continue;
            };
            let Some(slot) = grant.pending_slot.as_deref() else {
                continue;
            };
            let (outcome, workflow_run_id, message) = match self
                .workflows
                .close_interrupted(&grant, &prompt.id, slot)
                .await
            {
                Ok(run_id) => {
                    let committed = run_id.is_some();
                    let settlement = if committed {
                        WorkflowOccurrenceSettlement::Committed
                    } else {
                        WorkflowOccurrenceSettlement::Refused
                    };
                    self.deps
                        .store
                        .settle_workflow_occurrence(&prompt.id, slot, settlement)
                        .await?;
                    if committed {
                        (
                            ScheduledPromptRunOutcome::StartedWorkflow,
                            run_id,
                            format!(
                                "Confirmed the scheduled workflow start for {slot} after restart."
                            ),
                        )
                    } else {
                        (
                            ScheduledPromptRunOutcome::Failed,
                            None,
                            format!(
                                "Interrupted workflow start for {slot} did not commit. The schedule is paused."
                            ),
                        )
                    }
                }
                Err(error) => {
                    create_logger("scheduled-prompts").warn(&format!("Unable to resolve interrupted workflow start for schedule {} at {slot}: {error}", prompt.id));
                    (
                        ScheduledPromptRunOutcome::Failed,
                        None,
                        unknown_workflow_start(slot),
                    )
                }
            };
            self.append_log(
                ScheduledPromptRunRecord {
                    source: Some(run_source(&prompt)),
                    outcome,
                    chat_id: None,
                    workflow_run_id,
                    message,
                },
                false,
            )?;
        }
        Ok(())
    }

    pub(super) async fn reconcile_hourly(self: &Rc<Self>) {
        let logger = create_logger("scheduled-prompts");
        let result = contain_future(
            "execution.scheduled_prompts.reconcile",
            self.with_schedule_lock(|| async {
                test_fault::maybe_panic("execution.scheduled_prompts.reconcile");
                self.reconcile_missed(self.deps.clock.now_ms(), false).await
            }),
        )
        .await;
        let error = match result {
            Ok(Ok(())) => return,
            Ok(Err(error)) => {
                logger.error(&format!("hourly reconciliation failed: {error}"));
                error.to_string()
            }
            Err(report) => {
                report.log(&logger, "hourly reconciliation failed");
                "Internal server error".into()
            }
        };
        let _ = self.append_log(
            ScheduledPromptRunRecord {
                source: None,
                outcome: ScheduledPromptRunOutcome::Failed,
                chat_id: None,
                workflow_run_id: None,
                message: format!("Prompt reconciliation failed: {error}."),
            },
            true,
        );
    }

    pub(super) async fn reconcile_missed(
        self: &Rc<Self>,
        now: i64,
        include_current_minute: bool,
    ) -> ExecutorResult<()> {
        self.reconcile_missed_checked(now, include_current_minute, || Ok(()))
            .await
    }

    pub(super) async fn reconcile_missed_checked(
        self: &Rc<Self>,
        now: i64,
        include_current_minute: bool,
        check: impl FnOnce() -> ExecutorResult<()>,
    ) -> ExecutorResult<()> {
        let result = self
            .deps
            .store
            .reconcile_missed_checked(now, include_current_minute, || check().map_err(Into::into))
            .await?;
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
                        workflow_run_id: None,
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

    pub(super) fn stop_job(&self, id: &str) {
        if let Some(job) = self.jobs.borrow_mut().shift_remove(id) {
            job.job.stop();
        }
    }

    pub(super) fn stop_jobs(&self) {
        for job in self.jobs.take().into_values() {
            job.job.stop();
        }
    }

    pub(super) fn rebuild_jobs(self: &Rc<Self>) -> ExecutorResult<()> {
        self.stop_jobs();
        for prompt in self.deps.store.list() {
            self.register(&prompt)?;
        }
        Ok(())
    }
}

fn unknown_workflow_start(slot: &str) -> String {
    format!(
        "Workflow start for {slot} could not be confirmed. Check Workflow runs before enrolling a new schedule; no further slots will run under this grant."
    )
}
