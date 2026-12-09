//! The cron runtime and the jobs it schedules for each registered prompt.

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
                // A stopped timer lets the callback it is running finish; the scheduler drains it.
                // Contain the callback in place instead of selecting cancellation against it.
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
        if self.stopped.get() || !prompt.enabled {
            return Ok(());
        }
        self.stop_job(&prompt.id);
        let expected_at = next_run_at(&prompt.schedule).to_owned();
        let expected_ms = parse_iso_timestamp(&expected_at).ok_or(InvalidTimeValue)?;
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
                .with_schedule_lock(|| self.reconcile_missed(now, false))
                .await;
        }
        let claim = self
            .with_schedule_lock(|| async {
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
            })
            .await?;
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
        let result = self
            .deps
            .store
            .reconcile_missed(now, include_current_minute)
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
