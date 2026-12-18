use garcon_base::reference_retention::ReferenceLease;

use std::{
    cell::{Cell, RefCell},
    path::Path,
    rc::Rc,
    time::{Duration, Instant},
};

use async_trait::async_trait;
use garcon_base::json_file_store::testing::hold_rename;
use garcon_chats::{
    chat_id_allocator::ChatIdAllocator,
    registry_entry_codec::normalize_chat_registry_entry,
    store::{ChatRegistry, NewChatRegistryEntry},
};
use garcon_contract::{
    chat_id::{ChatId, parse_chat_id},
    executors::AgentExecutionTarget,
    scheduled_prompts::{
        ExistingChatScheduledPromptTarget, ScheduleForChatFirstRun, ScheduleForChatRequest,
        ScheduledPromptBusyBehavior, ScheduledPromptExecutionSelection, ScheduledPromptRunOutcome,
        ScheduledPromptTarget,
    },
};
use garcon_execution::{
    scheduled_prompts::{
        dispatcher::{
            ScheduledChatStartInput, ScheduledExistingChatInput, ScheduledExistingChatOutcome,
            ScheduledPromptCommands,
        },
        scheduler::{CronRuntime, CronSchedule, ScheduledProjectInspector},
    },
    types::ExecutionOperationResult,
};
use garcon_interface::{integration::AgentIntegration, resources::ExecutorResult};
use garcon_js::{OptionalNullable, clock::ManualClock, date_parse::date_parse};
use garcon_remote_client::directory::{AgentDirectory, ExecutionIntegrationDirectory};
use garcon_stores::{
    api_providers::{
        access::ApiProviderAccess, assignments::ApiProviderAssignmentStore, store::ApiProviderStore,
    },
    preambles::store::PreambleStore,
    scheduled_prompts::store::{ScheduledPromptDomainError, next_run_at},
};
use serde_json::{Value, json};
use tokio::{
    sync::{Notify, oneshot},
    task::LocalSet,
};

use super::*;

const CHAT: &str = "1000000000000001";
const AGENT: &str = "synthetic-agent";
const FIRST: &str = "2030-01-01T09:00:00.000Z";
const BEFORE: &str = "2030-01-01T08:59:59.980Z";
const PROMPT: &str = "  Synthetic scheduled input  ";
const FIXTURE_IO_HANG_GUARD: Duration = Duration::from_secs(30);
const DRAIN_HANG_GUARD: Duration = Duration::from_secs(10);

struct NoAgents;

impl ExecutionIntegrationDirectory for NoAgents {
    fn require_integration(
        &self,
        _: &AgentExecutionTarget,
    ) -> ExecutionOperationResult<Rc<AgentIntegration>> {
        Err("unexpected integration lookup".into())
    }

    fn known_integration(&self, _: &AgentExecutionTarget) -> Option<Rc<AgentIntegration>> {
        None
    }

    fn integrations_for(&self, _: &str) -> ExecutionOperationResult<Vec<Rc<AgentIntegration>>> {
        Ok(Vec::new())
    }

    fn is_ready(&self, _: &str) -> bool {
        true
    }
}

struct Inspector(Cell<usize>);

#[async_trait(?Send)]
impl ScheduledProjectInspector for Inspector {
    async fn inspect(
        &self,
        _: String,
        _: OptionalNullable<String>,
    ) -> ExecutorResult<garcon_contract::project_resolution::ProjectResolution> {
        self.0.set(self.0.get() + 1);
        Err("unexpected project inspection".into())
    }
}

#[derive(Default)]
struct Commands {
    calls: RefCell<Vec<Value>>,
    received: RefCell<Option<oneshot::Sender<()>>>,
    hold: Cell<bool>,
    proceed: Notify,
}

#[async_trait(?Send)]
impl ScheduledPromptCommands for Commands {
    async fn submit_scheduled_existing_chat(
        &self,
        input: ScheduledExistingChatInput,
    ) -> ExecutorResult<ScheduledExistingChatOutcome> {
        self.calls.borrow_mut().push(json!({ "existing": input }));
        if let Some(received) = self.received.borrow_mut().take() {
            let _ = received.send(());
        }
        if self.hold.get() {
            self.proceed.notified().await;
        }
        Ok(ScheduledExistingChatOutcome::Queued {
            chat_id: input.chat_id,
            entry_id: "entry-1".into(),
        })
    }

    async fn submit_scheduled_start(
        &self,
        input: ScheduledChatStartInput,
    ) -> ExecutorResult<Option<ChatId>> {
        self.calls.borrow_mut().push(json!({ "start": input }));
        Ok(Some(input.chat_id))
    }
}

async fn registry(path: &Path) -> Rc<ChatRegistry> {
    let chats = ChatRegistry::open(path).await.unwrap();
    let row = json!({
        "agentId": AGENT, "model": "notes", "agentOwnershipEpoch": "epoch-1", "projectPath": "/project",
        "agentSettingsById": {AGENT: {"ownerId": AGENT, "schemaVersion": 1, "values": {}}},
        "carryOverSegments": [], "carryOverMigrationQuarantine": null, "nativeSeedReceipt": null,
        "parentChatId": null, "lineage": null,
    });
    chats
        .add_chat(NewChatRegistryEntry {
            id: parse_chat_id(&json!(CHAT)).unwrap(),
            entry: normalize_chat_registry_entry(row.as_object().unwrap(), CHAT).unwrap(),
        })
        .unwrap();
    chats
}

struct Fixture {
    scheduled: Rc<ScheduledPrompts>,
    commands: Rc<Commands>,
    inspector: Rc<Inspector>,
    received: oneshot::Receiver<()>,
    clock: Rc<ManualClock>,
    workspace: tempfile::TempDir,
}

async fn fixture() -> Fixture {
    let workspace = tempfile::tempdir().unwrap();
    let clock = Rc::new(ManualClock::new(date_parse(BEFORE).unwrap()));
    let (sent, received) = oneshot::channel();
    let commands = Rc::new(Commands {
        calls: RefCell::default(),
        received: RefCell::new(Some(sent)),
        ..Default::default()
    });
    let inspector = Rc::new(Inspector(Cell::new(0)));
    let path = workspace.path().to_str().unwrap();
    ApiProviderAssignmentStore::initialize_fresh_workspace(workspace.path())
        .await
        .unwrap();
    let endpoints = Rc::new(ApiProviderEndpointResolver::new(
        ApiProviderAccess::new(
            ApiProviderStore::open(path, clock.clone()).await.unwrap(),
            ApiProviderAssignmentStore::open(path).await.unwrap(),
            Rc::new(|id| id == "local"),
        ),
        Rc::new(|_, _| Ok(vec![])),
    ));
    let scheduled = Rc::new(ScheduledPrompts::initialize(ScheduledPromptDeps {
        workspace: workspace.path(),
        chats: registry(workspace.path()).await,
        directory: Rc::new(AgentDirectory::new(Rc::new(NoAgents))),
        endpoints,
        inspect_project: inspector.clone(),
        preambles: PreambleStore::open(workspace.path().to_str().unwrap())
            .await
            .unwrap(),
        commands: commands.clone(),
        chat_ids: Rc::new(ChatIdAllocator::new(clock.clone())),
        retain_executor_references: Rc::new(|next, current| {
            assert!(next.is_empty() && current.is_empty());
            Ok(ReferenceLease::new(|| {}))
        }),
        retain_provider_references: Some(Rc::new(|next, current| {
            assert!(next.is_empty() && current.is_empty());
            Ok(ReferenceLease::new(|| {}))
        })),
        clock: clock.clone(),
    }));
    scheduled.start().await.unwrap();
    Fixture {
        scheduled,
        commands,
        inspector,
        received,
        clock,
        workspace,
    }
}

#[tokio::test]
async fn serves_every_scheduler_backed_prompt_route() {
    LocalSet::new()
        .run_until(async {
            let fixture = fixture().await;
            let routes = fixture.scheduled.routes();
            let mut served: Vec<_> = routes
                .iter()
                .flat_map(|(path, methods)| {
                    methods.keys().map(move |method| format!("{method} {path}"))
                })
                .collect();
            served.sort();
            assert_eq!(
                served,
                [
                    "DELETE /api/v1/scheduled-prompts",
                    "GET /api/v1/scheduled-prompts",
                    "GET /api/v1/scheduled-prompts/details",
                    "GET /api/v1/scheduled-prompts/summary",
                    "POST /api/v1/scheduled-prompts",
                    "POST /api/v1/scheduled-prompts/in",
                    "PUT /api/v1/scheduled-prompts",
                    "PUT /api/v1/scheduled-prompts/enabled",
                    "PUT /api/v1/scheduled-prompts/reorder",
                ]
            );
            fixture.scheduled.stop();
        })
        .await;
}

#[tokio::test]
async fn due_schedules_dispatch_through_the_composed_commands_under_the_real_cron() {
    LocalSet::new()
        .run_until(async {
            let fixture = fixture().await;
            let created = fixture
                .scheduled
                .agent_scheduler()
                .schedule_for_chat(ScheduleForChatRequest {
                    chat_id: CHAT.into(),
                    first_run: ScheduleForChatFirstRun::At {
                        at_utc: FIRST.into(),
                    },
                    interval_minutes: Some(60),
                    end_at_utc: None,
                    busy_behavior: ScheduledPromptBusyBehavior::Queue,
                    prompt: PROMPT.into(),
                })
                .await;
            let created = match created {
                Ok(created) => created,
                Err(AgentScheduleError::OutcomeUnknown { schedule_id, .. }) => {
                    panic!("outcome unknown for {schedule_id}")
                }
                Err(AgentScheduleError::Failed(error)) => panic!("{error}"),
            };
            assert_eq!(
                created.target,
                ScheduledPromptTarget::ExistingChat(ExistingChatScheduledPromptTarget {
                    chat_id: CHAT.into(),
                    busy_behavior: ScheduledPromptBusyBehavior::Queue,
                    expected_selection: Some(ScheduledPromptExecutionSelection {
                        agent_id: AGENT.into(),
                        agent_ownership_epoch: Some("epoch-1".into()),
                        model: Some("notes".into()),
                    }),
                })
            );
            assert_eq!(created.prompt, PROMPT);
            assert_eq!(next_run_at(&created.schedule), "2030-01-01T09:00:00.000Z");
            assert!(fixture.commands.calls.borrow().is_empty());
            fixture.clock.set(date_parse(FIRST).unwrap());
            tokio::time::timeout(FIXTURE_IO_HANG_GUARD, fixture.received)
                .await
                .unwrap()
                .unwrap();
            let id = &created.id;
            assert_eq!(
                *fixture.commands.calls.borrow(),
                [json!({
                    "existing": {
                        "chatId": CHAT,
                        "command": PROMPT,
                        "busyBehavior": "queue",
                        "expectedSelection": {
                            "agentId": AGENT, "agentOwnershipEpoch": "epoch-1", "model": "notes",
                        },
                        "clientRequestId": format!("scheduled:{id}:{FIRST}"),
                        "clientMessageId": format!("scheduled-message:{id}:{FIRST}"),
                    },
                })]
            );
            let state = fixture
                .scheduled
                .scheduler
                .snapshot_after_reconciliation()
                .await
                .unwrap();
            assert_eq!(state.run_log.len(), 1);
            assert_eq!(state.run_log[0].outcome, ScheduledPromptRunOutcome::Queued);
            assert_eq!(state.run_log[0].chat_id.as_deref(), Some(CHAT));
            assert_eq!(
                state.run_log[0].message,
                format!("Prompt queued for busy chat {CHAT}.")
            );
            assert_eq!(
                next_run_at(&state.prompts[0].schedule),
                "2030-01-01T10:00:00.000Z"
            );
            fixture.scheduled.stop();
            assert!(
                fixture
                    .workspace
                    .path()
                    .join("scheduled-prompts.json")
                    .is_file()
            );
        })
        .await;
}

#[tokio::test]
async fn new_chat_schedules_reject_an_unknown_agent_before_project_inspection() {
    LocalSet::new()
        .run_until(async {
            let fixture = fixture().await;
            let error = fixture
                .scheduled
                .scheduler
                .create(
                    0,
                    &json!({
                        "schedule": {"type":"once","runAtUtc":FIRST},
                        "target": {
                            "type":"new-chat", "executorId": null, "agentId": AGENT,
                            "projectPath":"/synthetic/project", "model":"synthetic",
                            "apiProviderId":null, "modelEndpointId":null, "modelProtocol":null,
                            "thinkingMode":"none", "permissionMode":"default", "agentSettingsById":{},
                            "preambleChoice":{"mode":"defaults"},
                        },
                        "prompt": "Synthetic scheduled input",
                    }),
                )
                .await
                .unwrap_err();
            let error = error.downcast_ref::<ScheduledPromptDomainError>().unwrap();
            assert_eq!(error.code, "UNSUPPORTED_AGENT");
            assert_eq!(error.status, 422);
            assert_eq!(fixture.inspector.0.get(), 0);
            assert_eq!(fixture.scheduled.store.revision(), 0);
            assert!(fixture.commands.calls.borrow().is_empty());
            fixture.scheduled.stop();
        })
        .await;
}

#[tokio::test]
async fn drain_awaits_a_dispatch_the_composed_cron_left_running() {
    LocalSet::new()
        .run_until(async {
            let started = Instant::now();
            cron_drain_phase(started, "initializing fixture");
            let fixture = tokio::time::timeout(FIXTURE_IO_HANG_GUARD, async {
                let mut fixture = fixture().await;
                start_held_dispatch(&mut fixture, started).await;
                fixture
            })
            .await
            .expect("scheduled-cron fixture I/O did not reach dispatch");
            tokio::time::timeout(DRAIN_HANG_GUARD, drain_held_dispatch(&fixture, started))
                .await
                .expect("scheduled-cron drain did not settle");
        })
        .await;
}

fn cron_drain_phase(started: Instant, phase: &str) {
    eprintln!(
        "scheduled-cron drain: {phase} ({:.3} s)",
        started.elapsed().as_secs_f64()
    );
}

async fn start_held_dispatch(fixture: &mut Fixture, started: Instant) {
    fixture.commands.hold.set(true);
    let request = ScheduleForChatRequest {
        chat_id: CHAT.into(),
        first_run: ScheduleForChatFirstRun::At {
            at_utc: FIRST.into(),
        },
        interval_minutes: Some(60),
        end_at_utc: None,
        busy_behavior: ScheduledPromptBusyBehavior::Queue,
        prompt: PROMPT.into(),
    };
    cron_drain_phase(started, "fixture ready; creating schedule");
    match fixture
        .scheduled
        .agent_scheduler()
        .schedule_for_chat(request)
        .await
    {
        Ok(_) => {}
        Err(AgentScheduleError::OutcomeUnknown { schedule_id, .. }) => {
            panic!("outcome unknown for {schedule_id}")
        }
        Err(AgentScheduleError::Failed(error)) => panic!("{error}"),
    }
    cron_drain_phase(started, "schedule durable");
    fixture.clock.set(date_parse(FIRST).unwrap());
    cron_drain_phase(started, "clock due; waiting for durable claim and dispatch");
    (&mut fixture.received).await.unwrap();
    cron_drain_phase(started, "occurrence claimed; dispatch received");
}

async fn drain_held_dispatch(fixture: &Fixture, started: Instant) {
    fixture.scheduled.stop();
    cron_drain_phase(started, "stopped timers");
    let mut drain = Box::pin(fixture.scheduled.drain());
    assert!(
        tokio::time::timeout(Duration::from_millis(100), &mut drain)
            .await
            .is_err()
    );
    cron_drain_phase(started, "drain remained pending; releasing dispatch");
    fixture.commands.proceed.notify_one();
    drain.await;
    cron_drain_phase(started, "drain settled; taking snapshot");
    let state = fixture
        .scheduled
        .scheduler
        .snapshot_after_reconciliation()
        .await
        .unwrap();
    assert_eq!(state.run_log.len(), 1);
    assert_eq!(state.run_log[0].outcome, ScheduledPromptRunOutcome::Queued);
    assert_eq!(fixture.commands.calls.borrow().len(), 1);
    cron_drain_phase(started, "snapshot verified");
}

#[tokio::test(start_paused = true)]
async fn cron_armed_before_the_fixture_clock_moves_fires_after_twenty_milliseconds() {
    struct ReadProbe {
        clock: ManualClock,
        read: RefCell<Option<oneshot::Sender<i64>>>,
    }

    impl Clock for ReadProbe {
        fn now_ms(&self) -> i64 {
            let now = self.clock.now_ms();
            if let Some(read) = self.read.borrow_mut().take() {
                let _ = read.send(now);
            }
            now
        }
    }

    LocalSet::new()
        .run_until(async {
            let first = date_parse(FIRST).unwrap();
            let before = date_parse(BEFORE).unwrap();
            let (report, armed) = oneshot::channel();
            let clock = Rc::new(ReadProbe {
                clock: ManualClock::new(before),
                read: RefCell::new(Some(report)),
            });
            let runtime = TokioCronRuntime(clock.clone());
            let fired = Rc::new(Notify::new());
            let _job = runtime
                .schedule(
                    CronSchedule::UtcInstant(first),
                    Rc::new({
                        let fired = fired.clone();
                        move || {
                            fired.notify_one();
                            Box::pin(async {})
                        }
                    }),
                )
                .unwrap();
            let armed_at = tokio::time::Instant::now();
            assert_eq!(armed.await.unwrap(), before);
            clock.clock.set(first);
            assert!(
                tokio::time::timeout(Duration::from_millis(10), fired.notified())
                    .await
                    .is_err()
            );
            tokio::time::timeout(Duration::from_millis(30), fired.notified())
                .await
                .unwrap();
            assert_eq!(armed_at.elapsed(), Duration::from_millis(20));
        })
        .await;
}

#[tokio::test]
async fn held_occurrence_claim_is_not_charged_to_the_drain_watchdog() {
    LocalSet::new()
        .run_until(async {
            let started = Instant::now();
            let mut fixture = tokio::time::timeout(FIXTURE_IO_HANG_GUARD, fixture())
                .await
                .unwrap();
            let file = fixture.workspace.path().join("scheduled-prompts.json");
            let mut claim = hold_rename(&file, 1);
            let commands = fixture.commands.clone();
            {
                let mut fixture_io = Box::pin(tokio::time::timeout(
                    FIXTURE_IO_HANG_GUARD,
                    start_held_dispatch(&mut fixture, started),
                ));
                let mut previous_guard =
                    Box::pin(tokio::time::timeout(DRAIN_HANG_GUARD, &mut fixture_io));
                tokio::select! {
                    result = &mut previous_guard => panic!("watchdog settled before claim was held: {result:?}"),
                    entered = &mut claim.entered => entered.unwrap(),
                }
                assert!(commands.calls.borrow().is_empty());
                tokio::time::pause();
                let result = previous_guard.await;
                tokio::time::resume();
                assert!(
                    result.is_err(),
                    "claim settled while its rename was still held: {result:?}"
                );
                claim.release.send(Ok(())).unwrap();
                fixture_io.await.unwrap();
            }
            tokio::time::timeout(DRAIN_HANG_GUARD, drain_held_dispatch(&fixture, started))
                .await
                .unwrap();
        })
        .await;
}
