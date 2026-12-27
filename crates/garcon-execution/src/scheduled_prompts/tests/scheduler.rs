use super::*;
use crate::scheduled_prompts::scheduler::*;
use garcon_base::{json_file_store::JsonFileStore, subscription::Subscription};
use garcon_contract::{
    agents::AgentExecutionPolicy,
    error_codes::ErrorCode,
    executor_path::ExecutorPath,
    executors::ExecutorId,
    garcon_schedule::{garcon_schedule_action_content, parse_garcon_schedule},
    project_resolution::ProjectResolution,
    scheduled_prompts::*,
};
use garcon_interface::domain_error::DomainError;
use garcon_js::OptionalNullable;
use garcon_stores::scheduled_prompts::store::{
    ScheduledPromptDomainError, ScheduledPromptStore, ScheduledPromptStoreOptions,
    ScheduledPromptWriteError, ScheduledPromptWriter, ScheduledPromptsFile, next_run_at,
};
use tokio::{sync::Notify, task::LocalSet};

const FIRST: &str = "2030-01-01T09:00:00.000Z";
const SECOND: &str = "2030-01-01T10:00:00.000Z";
const REMOTE: &str = "a2b34567-0123-4567-8abc-0123456789ab";

mod definitions;
mod workflows;

async fn measure_read<T: serde::Serialize>(
    read: impl std::future::Future<Output = ExecutorResult<T>>,
) -> (Vec<u8>, Duration) {
    let done = Cell::new(false);
    let ping = async {
        let mut longest = Duration::ZERO;
        loop {
            let start = std::time::Instant::now();
            tokio::task::yield_now().await;
            longest = longest.max(start.elapsed());
            if done.get() {
                return longest;
            }
        }
    };
    let ((bytes, projection, encoding), latency) = tokio::join!(
        biased;
        async {
            tokio::task::yield_now().await;
            let start = std::time::Instant::now();
            let view = read.await.unwrap();
            let projection = start.elapsed();
            let encode = std::time::Instant::now();
            let bytes = garcon_js::json::to_vec(&view).unwrap();
            let encoding = encode.elapsed();
            done.set(true);
            (bytes, projection, encoding)
        },
        ping
    );
    eprintln!(
        "{} bytes={} checked_read={projection:?} json={encoding:?} max_loop_ping={latency:?}",
        std::any::type_name::<T>(),
        bytes.len()
    );
    (bytes, latency)
}

#[tokio::test]
async fn checked_reads_select_one_chat_in_a_full_collection_of_future_prompts() {
    let f = Fixture::unstarted(date_parse("2030-01-01T08:00:00.000Z").unwrap());
    let prompts: Vec<_> = (0..SCHEDULED_PROMPT_MAX_COUNT)
        .map(|i| {
            let mut prompt = stored_prompt(
                &format!("future-{i}"),
                json!({"type":"once","nextRunAt":FIRST}),
            );
            prompt.prompt = "x".repeat(60 * 1024);
            if i % 2 == 1
                && let ScheduledPromptTarget::ExistingChat(chat) = &mut prompt.target
            {
                chat.chat_id = "456".into();
            }
            prompt
        })
        .collect();
    let encoded =
        serde_json::to_vec(&json!({"version":4, "revision":7,"prompts": prompts})).unwrap();
    drop(prompts);
    tokio::fs::write(f.workspace.path().join("scheduled-prompts.json"), encoded)
        .await
        .unwrap();
    f.scheduler.start(f.clock.now_ms()).await.unwrap();
    let read_summary = || f.scheduler.summary_after_reconciliation_checked(|| Ok(()));
    let (summary, mut summary_ping) = measure_read(read_summary()).await;
    for _ in 1..3 {
        let (refresh, ping) = measure_read(read_summary()).await;
        assert_eq!(refresh, summary);
        summary_ping = summary_ping.min(ping);
    }
    let counts: ScheduledPromptsSummary = garcon_js::json::from_slice(&summary).unwrap();
    assert_eq!(counts.revision, 7);
    assert_eq!(counts.by_chat_id.len(), 2);
    for id in ["123", "456"] {
        assert_eq!(counts.by_chat_id[id].total, 250);
        assert_eq!(counts.by_chat_id[id].enabled, 250);
    }
    let (full, full_ping) = measure_read(f.scheduler.snapshot_after_reconciliation()).await;
    assert!(full.len() >= SCHEDULED_PROMPT_MAX_COUNT * 60 * 1024);
    assert!(summary.len() < 256);
    assert!(summary_ping < full_ping);
    let index = f
        .scheduler
        .chat_index_after_reconciliation_checked("123", ChatScheduleRead::List, || Ok(()))
        .await
        .unwrap();
    assert_eq!(index.revision, 7);
    assert!(index.run_log.is_empty());
    assert_eq!(
        index.positions,
        (0..SCHEDULED_PROMPT_MAX_COUNT)
            .step_by(2)
            .collect::<Vec<_>>()
    );
    let history = f
        .scheduler
        .chat_index_after_reconciliation_checked(
            "123",
            ChatScheduleRead::History(Some("future-498")),
            || Ok(()),
        )
        .await
        .unwrap();
    assert_eq!(history.positions, [498]);

    assert_eq!(
        f.store
            .project_at(history.revision, history.positions[0], |p| p.prompt.len()),
        Some(60 * 1024)
    );
    assert_eq!(f.store.revision(), 7);
}

#[tokio::test]
async fn summary_checks_authority_before_reconciling_and_drops_missed_tasks() {
    let f = Fixture::new().await;
    let mut once = definition(FIRST);
    once["schedule"] = json!({"type":"once","runAtUtc":FIRST});
    f.scheduler.create(0, &once).await.unwrap();
    f.time(SECOND);
    assert!(
        f.scheduler
            .summary_after_reconciliation_checked(|| Err("Revoked".into()))
            .await
            .is_err()
    );
    assert_eq!(f.store.revision(), 1);
    let summary = f
        .scheduler
        .summary_after_reconciliation_checked(|| Ok(()))
        .await
        .unwrap();
    assert_eq!(summary.revision, 2);
    assert!(summary.by_chat_id.is_empty());
    assert_eq!(
        f.scheduler.snapshot().run_log[0].outcome,
        ScheduledPromptRunOutcome::Missed
    );
}

#[tokio::test]
async fn only_history_reads_include_the_run_log() {
    let f = Fixture::new().await;
    f.scheduler.create(0, &definition(FIRST)).await.unwrap();
    f.time(FIRST);
    (f.cron.at(FIRST).callback)().await;
    let list = f
        .scheduler
        .chat_index_after_reconciliation_checked("123", ChatScheduleRead::List, || Ok(()))
        .await
        .unwrap();
    let history = f
        .scheduler
        .chat_index_after_reconciliation_checked("123", ChatScheduleRead::History(None), || Ok(()))
        .await
        .unwrap();
    assert!(list.run_log.is_empty());
    assert_eq!(history.run_log.len(), 1);
    assert_eq!(list.positions, history.positions);
}

#[tokio::test]
async fn creation_without_a_revision_uses_the_collection_after_reconciliation() {
    LocalSet::new()
        .run_until(async {
            for expected in [None, Some(1)] {
                let f = Fixture::new().await;
                f.scheduler.create(0, &definition(FIRST)).await.unwrap();
                f.time("2030-01-01T09:30:00.000Z");
                let result = f
                    .scheduler
                    .create_checked(expected, &definition(SECOND), || Ok(()))
                    .await;
                if expected.is_some() {
                    assert!(result.is_err());
                    assert_eq!(f.store.revision(), 2);
                } else {
                    let snapshot = result.unwrap().snapshot;
                    assert_eq!(snapshot.revision, 3);
                    assert_eq!(snapshot.prompts.len(), 2);
                }
            }
        })
        .await;
}

#[tokio::test]
async fn update_without_a_revision_survives_reconciliation_of_another_schedule() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::new().await;
            f.scheduler.create(0, &definition(FIRST)).await.unwrap();
            let id = f
                .scheduler
                .create(1, &definition(SECOND))
                .await
                .unwrap()
                .scheduled_prompt
                .id;
            f.time("2030-01-01T09:30:00.000Z");
            let mut changed = definition(SECOND);
            changed["prompt"] = json!("Changed input");
            let snapshot = f
                .scheduler
                .update_checked(&id, None, &changed, || Ok(()))
                .await
                .unwrap();
            assert_eq!(snapshot.revision, 4);
            assert_eq!(f.store.get(&id).unwrap().prompt, "Changed input");
        })
        .await;
}

#[tokio::test]
async fn checked_schedule_mutations_refuse_revoked_authority_before_persisting() {
    let f = Fixture::new().await;
    let definition = json!({
        "schedule": {"type":"once","runAtUtc":FIRST},
        "target": {"type":"existing-chat","chatId":"123","busyBehavior":"skip"},
        "prompt": "Synthetic input",
    });
    let calls = Cell::new(0);
    let revoke_before_write = || {
        let count = calls.get() + 1;
        calls.set(count);
        if count >= 3 {
            return Err(DomainError::new(
                ErrorCode::CLI_ACCESS_DENIED,
                "Synthetic revoked CLI grant",
                403,
                false,
            )
            .into());
        }
        Ok(())
    };
    assert_eq!(
        f.scheduler
            .create_checked(Some(0), &definition, revoke_before_write)
            .await
            .unwrap_err()
            .downcast_ref::<DomainError>()
            .unwrap()
            .code,
        ErrorCode::CLI_ACCESS_DENIED
    );
    assert_eq!(f.store.revision(), 0);
    let id = f
        .scheduler
        .create(0, &definition)
        .await
        .unwrap()
        .scheduled_prompt
        .id;
    let previous = f.store.get(&id).unwrap();
    let mut changed = definition.clone();
    changed["prompt"] = json!("Changed input");
    calls.set(0);
    assert!(
        f.scheduler
            .update_checked(&id, 1, &changed, revoke_before_write)
            .await
            .is_err()
    );
    let revoke_after_lock = || {
        calls.set(calls.get() + 1);
        if calls.get() >= 2 {
            return Err(DomainError::new(
                ErrorCode::CLI_ACCESS_DENIED,
                "Synthetic revoked CLI grant",
                403,
                false,
            )
            .into());
        }
        Ok(())
    };
    calls.set(0);
    assert!(
        f.scheduler
            .set_enabled_checked(
                SetScheduledPromptEnabledRequest {
                    id: id.clone(),
                    enabled: false,
                    expected_revision: 1,
                },
                revoke_after_lock
            )
            .await
            .is_err()
    );
    calls.set(0);
    assert!(
        f.scheduler
            .remove_checked(
                RemoveScheduledPromptRequest {
                    id: id.clone(),
                    expected_revision: 1,
                },
                revoke_after_lock
            )
            .await
            .is_err()
    );
    assert_eq!(f.store.get(&id), Some(previous));
    assert_eq!(f.store.revision(), 1);
}

#[derive(Default)]
struct FakeCron {
    jobs: RefCell<Vec<Rc<FakeJob>>>,
    fail: Cell<bool>,
}

struct FakeJob {
    schedule: CronSchedule,
    callback: CronCallback,
    stopped: Cell<bool>,
}

impl CronJob for Rc<FakeJob> {
    fn stop(&self) {
        self.stopped.set(true);
    }
}

impl CronRuntime for FakeCron {
    fn schedule(
        &self,
        schedule: CronSchedule,
        callback: CronCallback,
    ) -> ExecutorResult<Box<dyn CronJob>> {
        if self.fail.replace(false) {
            return Err("Synthetic cron registration failure".into());
        }
        let job = Rc::new(FakeJob {
            schedule,
            callback,
            stopped: Cell::default(),
        });
        self.jobs.borrow_mut().push(job.clone());
        Ok(Box::new(job))
    }
}

impl FakeCron {
    fn at(&self, time: &str) -> Rc<FakeJob> {
        let millis = date_parse(time).unwrap();
        self.jobs
            .borrow()
            .iter()
            .rev()
            .find(|job| job.schedule == CronSchedule::UtcInstant(millis))
            .unwrap()
            .clone()
    }
}

struct Validation {
    policy: Cell<AgentExecutionPolicy>,
    selection: RefCell<ScheduledPromptExecutionSelection>,
    unready: Cell<bool>,
    unknown: Cell<bool>,
    chat_policy_calls: Cell<usize>,
    preamble_calls: Cell<usize>,
    reject_preambles: Cell<bool>,
    reject_effort: Cell<bool>,
}

impl Default for Validation {
    fn default() -> Self {
        Self {
            policy: Cell::new(AgentExecutionPolicy::Conversation),
            selection: RefCell::new(ScheduledPromptExecutionSelection {
                agent_id: "synthetic-literal".into(),
                agent_ownership_epoch: Some("synthetic-epoch".into()),
                model: Some("notes".into()),
            }),
            unready: Cell::default(),
            unknown: Cell::default(),
            chat_policy_calls: Cell::default(),
            preamble_calls: Cell::default(),
            reject_preambles: Cell::default(),
            reject_effort: Cell::default(),
        }
    }
}

impl ScheduledPromptValidation for Validation {
    fn get_chat(&self, id: &str) -> Option<ScheduledPromptChat> {
        (id == "123").then(|| ScheduledPromptChat {
            executor_id: None,
            selection: self.selection.borrow().clone(),
        })
    }
    fn has_agent(&self, _: &str, _: Option<&str>) -> bool {
        !self.unknown.get()
    }
    fn assert_executor_ready(&self, _: Option<&str>) -> ExecutorResult<()> {
        if self.unready.get() {
            return Err(DomainError::new(
                ErrorCode::EXECUTOR_NOT_FOUND,
                "Synthetic executor is not ready",
                404,
                false,
            )
            .into());
        }
        Ok(())
    }
    fn assert_execution_mode_selection_supported(
        &self,
        _: &NewChatScheduledPromptTarget,
    ) -> ExecutorResult<()> {
        if self.reject_effort.get() {
            return Err(DomainError::new(
                ErrorCode::VALIDATION_FAILED,
                "Synthetic unsupported effort",
                422,
                false,
            )
            .into());
        }
        Ok(())
    }
    fn chat_execution_policy(&self, _: &str) -> ExecutorResult<AgentExecutionPolicy> {
        self.chat_policy_calls.set(self.chat_policy_calls.get() + 1);
        Ok(self.policy.get())
    }
    fn execution_policy(&self, _: &str, _: Option<&str>) -> ExecutorResult<AgentExecutionPolicy> {
        Ok(self.policy.get())
    }
    fn validate_explicit_preamble_selection(
        &self,
        _: &str,
        _: &NewChatScheduledPromptTarget,
        _: &[String],
        _: &[String],
    ) -> ExecutorResult<()> {
        self.preamble_calls.set(self.preamble_calls.get() + 1);
        if self.reject_preambles.get() {
            return Err(DomainError::new(
                ErrorCode::PREAMBLE_SELECTION_COMPOSITION_INVALID,
                "Synthetic preambles exceed the composition limit",
                422,
                false,
            )
            .into());
        }
        Ok(())
    }
}

#[derive(Default)]
struct Inspector {
    entered: Notify,
    proceed: Notify,
    hold: Cell<bool>,
    executor: RefCell<Option<String>>,
    disconnect: Cell<bool>,
}

#[async_trait::async_trait(?Send)]
impl ScheduledProjectInspector for Inspector {
    async fn inspect(
        &self,
        path: ExecutorPath,
        executor: OptionalNullable<ExecutorId>,
    ) -> ExecutorResult<ProjectResolution> {
        self.executor.replace(executor.as_option().cloned());
        if self.hold.get() {
            self.entered.notify_one();
            self.proceed.notified().await;
        }
        if self.disconnect.get() {
            return Err(DomainError::new(
                ErrorCode::EXECUTOR_NOT_FOUND,
                "Executor unavailable",
                503,
                true,
            )
            .into());
        }
        Ok(ProjectResolution::Available {
            effective_project_key: path,
        })
    }
}

#[derive(Default)]
struct Dispatch {
    calls: RefCell<Vec<(String, String)>>,
    before: RefCell<Option<Rc<dyn Fn()>>>,
    fail: Cell<bool>,
    hold: Cell<bool>,
    entered: Notify,
    proceed: Notify,
}

#[async_trait::async_trait(?Send)]
impl ScheduledPromptDispatch for Dispatch {
    async fn dispatch(
        &self,
        prompt: &ScheduledPrompt,
        occurrence: &str,
    ) -> ExecutorResult<ScheduledPromptDispatchOutcome> {
        self.calls
            .borrow_mut()
            .push((prompt.id.clone(), occurrence.into()));
        if let Some(callback) = self.before.borrow().as_ref() {
            callback();
        }
        if self.hold.get() {
            self.entered.notify_one();
            self.proceed.notified().await;
        }
        if self.fail.get() {
            return Err("Synthetic\n dispatch failure".into());
        }
        Ok(ScheduledPromptDispatchOutcome {
            outcome: ScheduledPromptRunOutcome::Sent,
            chat_id: "123".into(),
            message: "Synthetic acknowledgement".into(),
        })
    }
}

struct Fixture {
    scheduler: Rc<ScheduledPromptScheduler>,
    store: Rc<ScheduledPromptStore>,
    validation: Rc<Validation>,
    inspector: Rc<Inspector>,
    dispatcher: Rc<Dispatch>,
    cron: Rc<FakeCron>,
    clock: Rc<ManualClock>,
    invalidations: Rc<RefCell<Vec<ScheduledPromptsInvalidationReason>>>,
    _subscription: Subscription,
    workspace: tempfile::TempDir,
}

impl Fixture {
    async fn new() -> Self {
        let fixture = Self::unstarted(date_parse("2030-01-01T08:00:00.000Z").unwrap());
        fixture
            .scheduler
            .start(fixture.clock.now_ms())
            .await
            .unwrap();
        fixture
    }

    fn unstarted(now: i64) -> Self {
        let workspace = tempfile::tempdir().unwrap();
        let clock = Rc::new(ManualClock::new(now));
        let store = Rc::new(ScheduledPromptStore::new(
            workspace.path().to_str().unwrap(),
            ScheduledPromptStoreOptions::default(),
            clock.clone(),
        ));
        Self::with_store(workspace, store, clock)
    }

    fn with_store(
        workspace: tempfile::TempDir,
        store: Rc<ScheduledPromptStore>,
        clock: Rc<ManualClock>,
    ) -> Self {
        let dispatcher = Rc::new(Dispatch::default());
        let validation = Rc::new(Validation::default());
        let inspector = Rc::new(Inspector::default());
        let cron = Rc::new(FakeCron::default());
        let scheduler = ScheduledPromptScheduler::new(ScheduledPromptSchedulerDependencies {
            store: store.clone(),
            run_log: ScheduledPromptRunLog::default(),
            dispatcher: dispatcher.clone(),
            validation: validation.clone(),
            inspect_project: inspector.clone(),
            cron: cron.clone(),
            clock: clock.clone(),
        });
        let invalidations = Rc::new(RefCell::new(Vec::new()));
        let trace = invalidations.clone();
        let subscription =
            scheduler.on_invalidated(Rc::new(move |reason| trace.borrow_mut().push(reason)));
        Self {
            scheduler,
            store,
            validation,
            inspector,
            dispatcher,
            cron,
            clock,
            invalidations,
            _subscription: subscription,
            workspace,
        }
    }

    fn time(&self, instant: &str) {
        self.clock.set(date_parse(instant).unwrap());
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SchedulerScript {
    prompts: Vec<ScheduledPrompt>,
    now: String,
    steps: Vec<SchedulerStep>,
    fail_dispatch: bool,
}

#[derive(Deserialize)]
#[serde(tag = "operation", rename_all = "camelCase")]
enum SchedulerStep {
    Fire {
        index: usize,
        at: String,
    },
    SetEnabled {
        at: String,
        #[serde(flatten)]
        request: SetScheduledPromptEnabledRequest,
    },
    Snapshot {
        at: String,
    },
    Stop {
        at: String,
    },
}

async fn run_scheduler_script(script: SchedulerScript) -> ExecutorResult<Value> {
    let f = Fixture::unstarted(date_parse(&script.now).unwrap());
    f.dispatcher.fail.set(script.fail_dispatch);
    tokio::fs::write(
        f.workspace.path().join("scheduled-prompts.json"),
        serde_json::to_vec(&json!({
            "version":4, "revision":0, "prompts":script.prompts,
        }))?,
    )
    .await?;
    f.scheduler.start(f.clock.now_ms()).await?;
    let initial = f.scheduler.snapshot();
    let mut snapshots = Vec::new();
    for step in script.steps {
        match step {
            SchedulerStep::Fire { index, at } => {
                f.time(&at);
                let job = f.cron.jobs.borrow()[index].clone();
                (job.callback)().await;
            }
            SchedulerStep::SetEnabled { at, request } => {
                f.time(&at);
                f.scheduler.set_enabled(request).await?;
            }
            SchedulerStep::Snapshot { at } => {
                f.time(&at);
                f.scheduler.snapshot_after_reconciliation().await?;
            }
            SchedulerStep::Stop { at } => {
                f.time(&at);
                f.scheduler.stop();
            }
        }
        snapshots.push(f.scheduler.snapshot());
    }
    let jobs: Vec<_> = f
        .cron
        .jobs
        .borrow()
        .iter()
        .map(|job| {
            let expression = match job.schedule {
                CronSchedule::Hourly => "@hourly".into(),
                CronSchedule::UtcInstant(at) => {
                    cron_expression_for_utc_instant(&garcon_js::to_iso_string(at).unwrap())
                }
            };
            json!({"expression": expression, "stopped": job.stopped.get()})
        })
        .collect();
    Ok(json!({
        "initial": initial, "snapshots": snapshots, "jobs": jobs,
        "calls": &*f.dispatcher.calls.borrow(), "reasons": &*f.invalidations.borrow(),
    }))
}

#[tokio::test]
async fn accepts_parser_to_scheduler_recurrence_at_one_acceptance_clock() {
    tokio::time::timeout(Duration::from_secs(10), async {
        for (token, interval) in [
            ("1m", 1),
            ("5m", 5),
            ("90m", 90),
            ("366d", 366 * 1440),
            ("3650d", 3650 * 1440),
        ] {
            let f = Fixture::new().await;
            f.time("2030-01-01T12:00:20.000Z");
            let source = format!("<garcon-schedule every=\"{token}\" />");
            let parsed = parse_garcon_schedule(&source).unwrap();
            let prompt = garcon_schedule_action_content(&parsed.body);
            let input = ScheduleForChatRequest {
                chat_id: "123".into(),
                first_run: parsed.first_run,
                interval_minutes: parsed.interval_minutes,
                end_at_utc: parsed.end_at_utc,
                busy_behavior: parsed.busy_behavior,
                prompt: prompt.clone(),
            };
            let saved = f
                .scheduler
                .schedule_for_chat(&input, Some(f.clock.now_ms()))
                .await
                .unwrap();
            let scheduled = saved.scheduled_prompt;
            assert_eq!(scheduled.prompt, prompt);
            let ScheduledPromptSchedule::Recurring(schedule) = scheduled.schedule else {
                panic!("recurring")
            };
            assert_eq!(schedule.interval_minutes, interval);
            assert_eq!(
                date_parse(&schedule.next_run_at),
                Some(f.clock.now_ms() + interval as i64 * 60_000 + 40_000)
            );
        }
    })
    .await
    .unwrap();
}

#[test]
fn replays_occurrence_callbacks_and_invalidation_from_the_original() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    replay(cases("scheduled-prompt-scheduler"), |function, args| {
        if function != "runSchedulerScript" {
            return Err(CaseError::unhandled(function));
        }
        let input = unknown(function, args.first())?;
        let script = serde_json::from_value(input.into_owned())
            .map_err(|error| CaseError::undeliverable(error.to_string()))?;
        runtime
            .block_on(async {
                tokio::time::timeout(Duration::from_secs(10), run_scheduler_script(script))
                    .await
                    .unwrap()
            })
            .map_err(|error| CaseError::new("Error", error.to_string()))
    });
}

fn definition(run_at: &str) -> Value {
    json!({
        "schedule": {"type":"recurring","firstRunAtUtc":run_at,"intervalMinutes":60,"endAtUtc":null},
        "target": {"type":"existing-chat","chatId":"123","busyBehavior":"queue"},
        "prompt":"  Synthetic note\n",
    })
}

fn new_chat_definition(run_at: &str) -> Value {
    let mut input = definition(run_at);
    input["target"] = json!({
        "type":"new-chat", "executorId":REMOTE, "agentId":"codex", "projectPath":"/synthetic/project",
        "model":"synthetic", "apiProviderId":null, "modelEndpointId":null, "modelProtocol":null,
        "thinkingMode":"none", "permissionMode":"default", "agentSettingsById":{},
        "preambleChoice":{"mode":"explicit","orderedPreambleIds":[]},
    });
    input
}

fn code<'a>(error: &'a (dyn std::error::Error + 'static)) -> &'a str {
    error
        .downcast_ref::<ScheduledPromptDomainError>()
        .unwrap()
        .code
        .as_str()
}

#[tokio::test]
async fn pins_literal_selections_through_creation_editing_and_store_restart() {
    tokio::time::timeout(Duration::from_secs(10), async {
        let f = Fixture::new().await;
        f.validation.policy.set(AgentExecutionPolicy::Literal);
        let selection = f.validation.selection.borrow().clone();
        let mut input = json!({"chatId":"123", "duration":"1h", "prompt":"  Synthetic note\n", "expectedSelection":selection});
        let created = f.scheduler.schedule_in(&input, None).await.unwrap();
        let id = created.scheduled_prompt.id;
        assert_eq!(created.scheduled_prompt.prompt, "  Synthetic note\n");
        assert_eq!(next_run_at(&created.scheduled_prompt.schedule), FIRST);
        f.validation.selection.borrow_mut().model = Some("changed-model".into());
        assert_eq!(code(f.scheduler.schedule_in(&input, None).await.unwrap_err().as_ref()), "SCHEDULED_PROMPT_SELECTION_CHANGED");
        let edited = f.scheduler.update(&id, 1, &definition(SECOND)).await.unwrap();
        let ScheduledPromptTarget::ExistingChat(target) = &edited.prompts[0].target else { panic!("existing chat") };
        assert_eq!(target.expected_selection.as_ref(), Some(&selection));
        f.store.init().await.unwrap();
        assert_eq!(f.store.get(&id).unwrap(), edited.prompts[0]);
        input["expectedSelection"] = Value::Null;
        assert_eq!(code(f.scheduler.schedule_in(&input, None).await.unwrap_err().as_ref()), "SCHEDULED_PROMPT_VALIDATION_FAILED");
    }).await.unwrap();
}

#[tokio::test]
async fn claims_and_registers_the_next_occurrence_before_dispatch() {
    tokio::time::timeout(Duration::from_secs(10), async {
        for interval in [1, 5, 60, 90] {
            let f = Fixture::new().await;
            let mut raw = definition(FIRST);
            raw["schedule"]["intervalMinutes"] = json!(interval);
            let created = f.scheduler.create(0, &raw).await.unwrap();
            let id = created.scheduled_prompt.id.clone();
            let next =
                garcon_js::clock::to_iso_string(date_parse(FIRST).unwrap() + interval * 60_000)
                    .unwrap();
            let (check_store, check_cron) = (f.store.clone(), f.cron.clone());
            f.dispatcher.before.replace(Some(Rc::new(move || {
                assert_eq!(check_store.revision(), 2);
                assert_eq!(next_run_at(&check_store.get(&id).unwrap().schedule), next);
                assert!(!check_cron.at(&next).stopped.get());
            })));
            f.time(FIRST);
            (f.cron.at(FIRST).callback)().await;
            let state = f.scheduler.snapshot_after_reconciliation().await.unwrap();
            assert_eq!(state.run_log.len(), 1);
            assert_eq!(
                state.run_log[0].scheduled_prompt_id.as_deref(),
                Some(created.scheduled_prompt.id.as_str())
            );
            assert_eq!(
                f.invalidations.borrow().last(),
                Some(&ScheduledPromptsInvalidationReason::Executed)
            );
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn keeps_local_occurrences_claimable_while_create_or_update_awaits_a_remote_project() {
    tokio::time::timeout(Duration::from_secs(10), async {
        for update in [false, true] {
            let f = Fixture::new().await;
            let first = f.scheduler.create(0, &definition(FIRST)).await.unwrap();
            let second = f.scheduler.create(1, &definition(SECOND)).await.unwrap();
            f.inspector.hold.set(true);
            let remote = new_chat_definition(SECOND);
            let edit = async {
                if update {
                    f.scheduler
                        .update(&second.scheduled_prompt.id, 2, &remote)
                        .await
                        .map(|_| ())
                } else {
                    f.scheduler.create(2, &remote).await.map(|_| ())
                }
            };
            let local = async {
                f.inspector.entered.notified().await;
                assert_eq!(f.inspector.executor.borrow().as_deref(), Some(REMOTE));
                f.time(FIRST);
                (f.cron.at(FIRST).callback)().await;
                assert_eq!(
                    f.dispatcher.calls.borrow().as_slice(),
                    [(first.scheduled_prompt.id, FIRST.into())]
                );
                f.inspector.proceed.notify_one();
            };
            let (result, ()) = tokio::join!(edit, local);
            assert_eq!(
                code(result.unwrap_err().as_ref()),
                "SCHEDULED_PROMPT_REVISION_CONFLICT"
            );
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn rejects_unready_executors_before_inventory_and_project_inspection() {
    let f = Fixture::new().await;
    f.validation.unready.set(true);
    f.validation.unknown.set(true);
    let error = f
        .scheduler
        .create(0, &new_chat_definition(FIRST))
        .await
        .unwrap_err();
    assert_eq!(
        error.downcast_ref::<DomainError>().unwrap().code,
        ErrorCode::EXECUTOR_NOT_FOUND
    );
    assert!(f.inspector.executor.borrow().is_none());
    assert!(f.store.list().is_empty());
}

#[tokio::test]
async fn preserves_executor_inspection_failures_without_publishing_a_schedule() {
    let f = Fixture::new().await;
    f.inspector.disconnect.set(true);
    let error = f
        .scheduler
        .create(0, &new_chat_definition(FIRST))
        .await
        .unwrap_err();
    let error = error.downcast_ref::<DomainError>().unwrap();
    assert_eq!(error.code, ErrorCode::EXECUTOR_NOT_FOUND);
    assert_eq!(error.status, 503);
    assert!(error.retryable);
    assert_eq!(f.inspector.executor.borrow().as_deref(), Some(REMOTE));
    assert!(f.store.list().is_empty());
}

#[tokio::test]
async fn keeps_replaced_handles_fenced_and_a_paused_state_when_registration_fails() {
    tokio::time::timeout(Duration::from_secs(10), async {
        let f = Fixture::new().await;
        let created = f.scheduler.create(0, &definition(FIRST)).await.unwrap();
        let id = created.scheduled_prompt.id;
        let old = f.cron.at(FIRST);
        f.scheduler
            .update(&id, 1, &definition(SECOND))
            .await
            .unwrap();
        assert!(old.stopped.get());
        let replacement = f.cron.at(SECOND);
        f.time(FIRST);
        (old.callback)().await;
        assert!(!replacement.stopped.get());
        assert!(f.dispatcher.calls.borrow().is_empty());
        let request = |revision, enabled| SetScheduledPromptEnabledRequest {
            expected_revision: revision,
            id: id.clone(),
            enabled,
        };
        assert_eq!(
            code(
                f.scheduler
                    .set_enabled(request(1, false))
                    .await
                    .unwrap_err()
                    .as_ref()
            ),
            "SCHEDULED_PROMPT_REVISION_CONFLICT"
        );
        assert!(!replacement.stopped.get());
        f.scheduler.set_enabled(request(2, false)).await.unwrap();
        assert!(replacement.stopped.get());
        f.time("2030-01-01T12:00:00.000Z");
        f.cron.fail.set(true);
        assert_eq!(
            f.scheduler
                .set_enabled(request(3, true))
                .await
                .unwrap_err()
                .to_string(),
            "Synthetic cron registration failure"
        );
        assert!(!f.store.get(&id).unwrap().enabled);
        let resumed = f.scheduler.set_enabled(request(5, true)).await.unwrap();
        assert_eq!(
            next_run_at(&resumed.prompts[0].schedule),
            "2030-01-01T13:00:00.000Z"
        );
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn attributes_missed_and_failed_one_off_occurrences_after_removal() {
    tokio::time::timeout(Duration::from_secs(10), async {
        let f = Fixture::new().await;
        f.store
            .create(
                stored_prompt("missed", json!({"type":"once","nextRunAt":FIRST})),
                0,
            )
            .await
            .unwrap();
        f.store
            .create(
                stored_prompt("failed", json!({"type":"once","nextRunAt":SECOND})),
                1,
            )
            .await
            .unwrap();
        f.scheduler.stop();
        f.time(FIRST);
        f.scheduler.start(f.clock.now_ms()).await.unwrap();
        f.dispatcher.fail.set(true);
        f.time(SECOND);
        (f.cron.at(SECOND).callback)().await;
        let state = f.scheduler.snapshot_after_reconciliation().await.unwrap();
        assert!(state.prompts.is_empty());
        assert_eq!(state.run_log.len(), 2);
        assert_eq!(
            state.run_log[0].scheduled_prompt_id.as_deref(),
            Some("missed")
        );
        assert_eq!(
            state.run_log[0].prompt_label.as_deref(),
            Some("Synthetic prompt missed")
        );
        assert_eq!(state.run_log[0].outcome, ScheduledPromptRunOutcome::Missed);
        assert_eq!(
            state.run_log[1].scheduled_prompt_id.as_deref(),
            Some("failed")
        );
        assert_eq!(
            state.run_log[1].prompt_label.as_deref(),
            Some("Synthetic prompt failed")
        );
        assert_eq!(
            state.run_log[1].message,
            "Prompt failed: Synthetic dispatch failure."
        );
        assert_eq!(state.run_log[1].outcome, ScheduledPromptRunOutcome::Failed);
    })
    .await
    .unwrap();
}

#[tokio::test(start_paused = true)]
async fn real_cron_fires_at_utc_instant_and_hour_and_can_be_stopped() {
    LocalSet::new()
        .run_until(async {
            let clock = Rc::new(ManualClock::new(
                date_parse("2030-01-01T08:58:00.000Z").unwrap(),
            ));
            let cron = TokioCronRuntime(clock.clone());
            let count = Rc::new(Cell::new(0));
            let callback: CronCallback = {
                let count = count.clone();
                Rc::new(move || {
                    count.set(count.get() + 1);
                    Box::pin(async {})
                })
            };
            let job = cron
                .schedule(
                    CronSchedule::UtcInstant(date_parse(FIRST).unwrap()),
                    callback.clone(),
                )
                .unwrap();
            let hourly = cron.schedule(CronSchedule::Hourly, callback).unwrap();
            tokio::task::yield_now().await;
            clock.advance(119_000);
            tokio::time::advance(Duration::from_secs(119)).await;
            assert_eq!(count.get(), 0);
            clock.advance(1000);
            tokio::time::advance(Duration::from_secs(1)).await;
            tokio::task::yield_now().await;
            assert_eq!(count.get(), 2);
            job.stop();
            hourly.stop();
            clock.advance(3_600_000);
            tokio::time::advance(Duration::from_secs(3600)).await;
            assert_eq!(count.get(), 2);
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn a_panicking_hourly_callback_waits_for_the_next_hour() {
    LocalSet::new()
        .run_until(async {
            let clock = Rc::new(ManualClock::new(
                date_parse("2030-01-01T08:59:00.000Z").unwrap(),
            ));
            let cron = TokioCronRuntime(clock.clone());
            let calls = Rc::new(Cell::new(0));
            let (release, held) = tokio::sync::oneshot::channel::<()>();
            let held = Rc::new(RefCell::new(Some(held)));
            let callback: CronCallback = {
                let calls = calls.clone();
                Rc::new(move || {
                    calls.set(calls.get() + 1);
                    let held = held.borrow_mut().take();
                    Box::pin(async move {
                        if let Some(held) = held {
                            held.await.unwrap();
                            panic!("synthetic hourly panic");
                        }
                    })
                })
            };
            let hourly = cron.schedule(CronSchedule::Hourly, callback).unwrap();
            tokio::task::yield_now().await;
            clock.advance(60_000);
            tokio::time::advance(Duration::from_secs(60)).await;
            tokio::task::yield_now().await;
            assert_eq!(calls.get(), 1);
            release.send(()).unwrap();
            tokio::task::yield_now().await;
            clock.advance(1000);
            tokio::time::advance(Duration::from_secs(1)).await;
            tokio::task::yield_now().await;
            assert_eq!(calls.get(), 1, "a panicked tick is not retried immediately");
            clock.advance(3_599_000);
            tokio::time::advance(Duration::from_secs(3599)).await;
            tokio::task::yield_now().await;
            assert_eq!(calls.get(), 2, "the next hour still fires");
            hourly.stop();
        })
        .await;
}

#[tokio::test]
async fn a_panicking_hourly_reconciliation_logs_one_failed_run() {
    use garcon_base::panic_containment::test_fault;

    LocalSet::new()
        .run_until(async {
            let f = Fixture::new().await;
            let hourly = f
                .cron
                .jobs
                .borrow()
                .iter()
                .find(|job| job.schedule == CronSchedule::Hourly)
                .unwrap()
                .callback
                .clone();
            {
                let _fault = test_fault::arm_once("execution.scheduled_prompts.reconcile");
                hourly().await;
            }
            let state = f.scheduler.snapshot_after_reconciliation().await.unwrap();
            assert_eq!(state.run_log.len(), 1);
            assert_eq!(state.run_log[0].outcome, ScheduledPromptRunOutcome::Failed);
            assert_eq!(
                state.run_log[0].message,
                "Prompt reconciliation failed: Internal server error."
            );
            hourly().await;
            let state = f.scheduler.snapshot_after_reconciliation().await.unwrap();
            assert_eq!(state.run_log.len(), 1, "the schedule lock was released");
        })
        .await;
}

#[tokio::test]
async fn drain_awaits_a_callback_left_running_by_a_stopped_timer() {
    LocalSet::new()
        .run_until(async {
            tokio::time::timeout(Duration::from_secs(10), async {
                let f = Fixture::new().await;
                f.dispatcher.hold.set(true);
                let created = f.scheduler.create(0, &definition(FIRST)).await.unwrap();
                f.time(FIRST);
                let callback = f.cron.at(FIRST).callback.clone();
                let firing = tokio::task::spawn_local(async move { callback().await });
                f.dispatcher.entered.notified().await;

                f.scheduler.stop();
                let mut drain = Box::pin(f.scheduler.drain());
                assert!(
                    tokio::time::timeout(Duration::from_millis(100), &mut drain)
                        .await
                        .is_err()
                );
                assert!(f.scheduler.snapshot().run_log.is_empty());

                f.dispatcher.proceed.notify_one();
                firing.await.unwrap();
                drain.await;
                let log = f.scheduler.snapshot().run_log;
                assert_eq!(log.len(), 1);
                assert_eq!(log[0].outcome, ScheduledPromptRunOutcome::Sent);
                assert_eq!(
                    *f.dispatcher.calls.borrow(),
                    [(created.scheduled_prompt.id, FIRST.into())]
                );
            })
            .await
            .unwrap();
        })
        .await;
}

#[tokio::test]
async fn rechecks_time_and_agent_after_create_and_update_finish_project_inspection() {
    for update in [false, true] {
        for changed in ["time", "agent"] {
            let f = Fixture::unstarted(date_parse("2030-01-01T08:59:30.000Z").unwrap());
            f.scheduler.start(f.clock.now_ms()).await.unwrap();
            let editable = f
                .scheduler
                .create(0, &definition("2030-01-02T09:00:00.000Z"))
                .await
                .unwrap()
                .scheduled_prompt;
            f.inspector.hold.set(true);
            let saving = async {
                let definition = new_chat_definition(FIRST);
                if update {
                    f.scheduler
                        .update(&editable.id, 1, &definition)
                        .await
                        .map(|_| ())
                } else {
                    f.scheduler.create(1, &definition).await.map(|_| ())
                }
                .unwrap_err()
            };
            let during = async {
                f.inspector.entered.notified().await;
                if changed == "time" {
                    f.time("2030-01-01T09:00:05.000Z");
                } else {
                    f.validation.unknown.set(true);
                }
                f.inspector.proceed.notify_one();
            };
            let (error, ()) = tokio::join!(saving, during);
            assert_eq!(
                code(error.as_ref()),
                if changed == "time" {
                    "SCHEDULED_PROMPT_VALIDATION_FAILED"
                } else {
                    "UNSUPPORTED_AGENT"
                },
                "update: {update}, changed: {changed}"
            );
            assert_eq!(*f.store.list(), [editable]);
            f.scheduler.stop();
        }
    }
}

fn same_chat_request() -> ScheduleForChatRequest {
    let parsed =
        parse_garcon_schedule(r#"<garcon-schedule in="1m" busy="skip">Check.</garcon-schedule>"#)
            .unwrap();
    ScheduleForChatRequest {
        chat_id: "123".into(),
        first_run: parsed.first_run,
        interval_minutes: parsed.interval_minutes,
        end_at_utc: parsed.end_at_utc,
        busy_behavior: parsed.busy_behavior,
        prompt: garcon_schedule_action_content(&parsed.body),
    }
}

#[derive(Clone, Copy)]
enum WriteFault {
    BeforeRenameAfter(usize),
    AfterRename,
}

#[derive(Default)]
struct FaultingWriter(Cell<Option<WriteFault>>);

#[async_trait::async_trait(?Send)]
impl ScheduledPromptWriter for FaultingWriter {
    async fn write(
        &self,
        path: &std::path::Path,
        file: &ScheduledPromptsFile,
    ) -> std::result::Result<(), ScheduledPromptWriteError> {
        let fault = self.0.get();
        if matches!(fault, Some(WriteFault::BeforeRenameAfter(0))) {
            return Err(ScheduledPromptWriteError::new(
                false,
                "rollback failed".into(),
            ));
        }
        JsonFileStore::default().write(path, file).await?;
        match fault {
            Some(WriteFault::AfterRename) => {
                return Err(ScheduledPromptWriteError::new(true, "sync failed".into()));
            }
            Some(WriteFault::BeforeRenameAfter(n)) => {
                self.0.set(Some(WriteFault::BeforeRenameAfter(n - 1)));
            }
            None => {}
        }
        Ok(())
    }
}

fn uncertain_fixture(now: i64, writer: Rc<FaultingWriter>) -> (Fixture, Rc<ScheduledPromptStore>) {
    let workspace = tempfile::tempdir().unwrap();
    let clock = Rc::new(ManualClock::new(now));
    let store = Rc::new(ScheduledPromptStore::with_writer(
        workspace.path().to_str().unwrap(),
        ScheduledPromptStoreOptions::default(),
        clock.clone(),
        writer,
    ));
    (Fixture::with_store(workspace, store.clone(), clock), store)
}

fn stored_prompt_ids(fixture: &Fixture) -> Vec<String> {
    let file =
        std::fs::read_to_string(fixture.workspace.path().join("scheduled-prompts.json")).unwrap();
    garcon_js::json::from_str::<Value>(&file).unwrap()["prompts"]
        .as_array()
        .unwrap()
        .iter()
        .map(|prompt| prompt["id"].as_str().unwrap().to_owned())
        .collect()
}

#[tokio::test]
async fn does_not_dispatch_a_registered_occurrence_after_an_uncertain_schedule_mutation() {
    let now = date_parse("2029-12-31T00:00:00.000Z").unwrap();
    let writer = Rc::new(FaultingWriter::default());
    let (f, store) = uncertain_fixture(now, writer.clone());
    f.scheduler.start(f.clock.now_ms()).await.unwrap();
    let created = f.scheduler.create(0, &definition(FIRST)).await.unwrap();
    let occurrence = f.cron.at(FIRST);

    writer.0.set(Some(WriteFault::AfterRename));
    let error: Box<dyn std::error::Error> = store
        .remove(&created.scheduled_prompt.id, store.revision())
        .await
        .unwrap_err()
        .into();
    assert!(
        error
            .downcast_ref::<ScheduledPromptWriteError>()
            .is_some_and(|error| error.renamed)
    );

    f.time(FIRST);
    (occurrence.callback)().await;
    assert!(f.dispatcher.calls.borrow().is_empty());
    assert_eq!(stored_prompt_ids(&f), Vec::<String>::new());
    f.scheduler.stop();
}

#[tokio::test]
async fn reports_uncertain_creation_with_its_schedule_id_after_a_renamed_write_or_failed_rollback()
{
    let now = date_parse("2030-01-01T12:00:00.000Z").unwrap();
    let request = same_chat_request();
    for renamed_write in [true, false] {
        let writer = Rc::new(FaultingWriter::default());
        let (f, _) = uncertain_fixture(now, writer.clone());
        f.scheduler.start(f.clock.now_ms()).await.unwrap();
        if renamed_write {
            writer.0.set(Some(WriteFault::AfterRename));
        } else {
            f.cron.fail.set(true);
            writer.0.set(Some(WriteFault::BeforeRenameAfter(1)));
        }

        let error = f
            .scheduler
            .schedule_for_chat(&request, Some(now))
            .await
            .unwrap_err()
            .downcast::<ScheduledPromptCreationOutcomeUnknownError>()
            .unwrap();
        assert_eq!(
            error.to_string(),
            "Scheduled prompt creation outcome is unknown"
        );
        assert_eq!(stored_prompt_ids(&f), [error.schedule_id]);
        assert_eq!(f.store.list().len(), usize::from(!renamed_write));
        f.scheduler.stop();
    }
}

#[tokio::test]
async fn serializes_same_chat_creation_with_http_creation_without_external_revisions_or_retry() {
    let f = Fixture::unstarted(date_parse("2030-01-01T12:00:20.000Z").unwrap());
    f.scheduler.start(f.clock.now_ms()).await.unwrap();
    let request = same_chat_request();
    let mut http_definition = definition("2030-01-02T12:00:00.000Z");
    http_definition["schedule"]["intervalMinutes"] = json!(5);

    let (http, same_chat) = tokio::join!(
        f.scheduler.create(0, &http_definition),
        f.scheduler
            .schedule_for_chat(&request, Some(f.clock.now_ms())),
    );
    let http = http.unwrap();
    let same_chat = same_chat.unwrap();
    assert_eq!(http.snapshot.revision, 1);
    assert_eq!(same_chat.snapshot.revision, 2);
    assert_ne!(http.scheduled_prompt.id, same_chat.scheduled_prompt.id);
    let prompt = serde_json::to_value(&same_chat.scheduled_prompt).unwrap();
    assert_eq!(
        prompt["schedule"],
        json!({"type": "once", "nextRunAt": "2030-01-01T12:02:00.000Z"})
    );
    assert_eq!(prompt["target"]["type"], "existing-chat");
    assert_eq!(prompt["target"]["chatId"], "123");
    assert_eq!(prompt["target"]["busyBehavior"], "skip");
    f.scheduler.stop();
}

#[tokio::test]
async fn rejects_malformed_schedule_in_expectations_without_creating_a_schedule() {
    let f = Fixture::new().await;
    for expected in [
        Value::Null,
        json!({}),
        json!({"agentId": "synthetic-literal", "model": "notes"}),
    ] {
        let mut request = json!({"chatId": "123", "duration": "1h", "prompt": "Synthetic note"});
        request["expectedSelection"] = expected;
        assert_eq!(
            code(
                f.scheduler
                    .schedule_in(&request, None)
                    .await
                    .unwrap_err()
                    .as_ref()
            ),
            "SCHEDULED_PROMPT_VALIDATION_FAILED"
        );
    }
    assert!(f.store.list().is_empty());
}

#[tokio::test]
async fn rejects_mismatched_captures_on_general_creation_and_unguarded_schedule_edits() {
    let f = Fixture::new().await;
    let mut mismatched = f.validation.selection.borrow().clone();
    mismatched.model = Some("sh".into());
    let guarded = || {
        let mut raw = definition("2099-01-01T00:00:00.000Z");
        raw["target"]["expectedSelection"] = serde_json::to_value(&mismatched).unwrap();
        raw
    };
    assert_eq!(
        code(
            f.scheduler
                .create(0, &guarded())
                .await
                .unwrap_err()
                .as_ref()
        ),
        "SCHEDULED_PROMPT_SELECTION_CHANGED"
    );
    assert!(f.store.list().is_empty());

    let created = f.scheduler.create(0, &definition(FIRST)).await.unwrap();
    assert!(matches!(
        &created.scheduled_prompt.target,
        ScheduledPromptTarget::ExistingChat(target) if target.expected_selection.is_none()
    ));
    assert_eq!(
        code(
            f.scheduler
                .update(&created.scheduled_prompt.id, 1, &guarded())
                .await
                .unwrap_err()
                .as_ref()
        ),
        "SCHEDULED_PROMPT_SELECTION_CHANGED"
    );
    assert_eq!(f.store.list(), created.snapshot.prompts);
}

#[tokio::test]
async fn rejects_unsupported_new_chat_effort_before_create_or_update_persistence() {
    let f = Fixture::new().await;
    f.validation.reject_effort.set(true);
    let error = f
        .scheduler
        .create(0, &new_chat_definition(FIRST))
        .await
        .unwrap_err();
    assert_eq!(
        error.downcast_ref::<DomainError>().unwrap().code,
        ErrorCode::VALIDATION_FAILED
    );
    assert_eq!(f.store.revision(), 0);
    assert!(f.store.list().is_empty());

    f.validation.reject_effort.set(false);
    let created = f
        .scheduler
        .create(0, &new_chat_definition(FIRST))
        .await
        .unwrap();
    f.validation.reject_effort.set(true);
    let error = f
        .scheduler
        .update(
            &created.scheduled_prompt.id,
            1,
            &new_chat_definition(SECOND),
        )
        .await
        .unwrap_err();
    assert_eq!(
        error.downcast_ref::<DomainError>().unwrap().code,
        ErrorCode::VALIDATION_FAILED
    );
    assert_eq!(f.store.revision(), 1);
    assert_eq!(
        f.store.get(&created.scheduled_prompt.id),
        Some(created.scheduled_prompt)
    );
}
