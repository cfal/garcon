use garcon_base::reference_retention::ReferenceLease;

use std::{
    cell::{Cell, RefCell},
    path::Path,
    rc::Rc,
    time::Duration,
};

use async_trait::async_trait;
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
    directory::{AgentDirectory, ExecutionIntegrationDirectory},
    scheduled_prompts::{
        dispatcher::{
            ScheduledChatStartInput, ScheduledExistingChatInput, ScheduledExistingChatOutcome,
            ScheduledPromptCommands,
        },
        scheduler::ScheduledProjectInspector,
    },
    types::ExecutionOperationResult,
};
use garcon_interface::{integration::AgentIntegration, resources::ExecutorResult};
use garcon_js::{OptionalNullable, clock::ManualClock, date_parse::date_parse};
use garcon_stores::{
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
    let scheduled = Rc::new(ScheduledPrompts::initialize(ScheduledPromptDeps {
        workspace: workspace.path(),
        chats: registry(workspace.path()).await,
        directory: Rc::new(AgentDirectory::new(Rc::new(NoAgents))),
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
            // An agent outside the directory cannot certify its policy, so the
            // schedule keeps the chat selection and the prompt as written.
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
            tokio::time::timeout(Duration::from_secs(30), fixture.received)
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
            tokio::time::timeout(Duration::from_secs(10), async {
                let fixture = fixture().await;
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
                fixture.clock.set(date_parse(FIRST).unwrap());
                fixture.received.await.unwrap();

                // The callback holds the dispatch when the timers stop.
                fixture.scheduled.stop();
                let mut drain = Box::pin(fixture.scheduled.drain());
                assert!(
                    tokio::time::timeout(Duration::from_millis(100), &mut drain)
                        .await
                        .is_err()
                );

                fixture.commands.proceed.notify_one();
                drain.await;
                let state = fixture
                    .scheduled
                    .scheduler
                    .snapshot_after_reconciliation()
                    .await
                    .unwrap();
                assert_eq!(state.run_log.len(), 1);
                assert_eq!(state.run_log[0].outcome, ScheduledPromptRunOutcome::Queued);
                assert_eq!(fixture.commands.calls.borrow().len(), 1);
            })
            .await
            .unwrap();
        })
        .await;
}
