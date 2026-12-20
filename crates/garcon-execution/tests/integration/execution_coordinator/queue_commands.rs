use super::{ChatExecutionCoordinator, Duration, Notify, fixture_with_ids};
use async_trait::async_trait;
use futures::future::LocalBoxFuture;
use garcon_base::keyed_lock::KeyedLock;
use garcon_cases::{CaseError, replay, round_tripped};
use garcon_chats::{
    registry_entry_codec::normalize_chat_registry_entry,
    store::{ChatRegistry, ChatRegistryPatch, NewChatRegistryEntry},
};
use garcon_contract::{
    chat_command_contracts::SteerCommandRequest,
    chat_id::{ChatId, parse_chat_id},
    executors::AgentExecutionTarget,
};
use garcon_execution::{
    command_ledger::{CommandLedger, LedgerAcceptInput},
    command_support::CommandSupport,
    command_validation_error::CommandValidationError,
    control_state::to_client_chat_execution_control_state,
    file_mentions_port::ResolveFileMentions,
    queue_commands::{QueueAction, QueueCommands},
    queue_steer_error::QueueEntrySteerError,
    steer_commands::{SteerCommandOptions, SteerCommands},
    types::{ExecutionOperationResult, QueueEntryMutationError, QueuePauseChangedError},
};
use garcon_interface::resources::ExecutorCallOptions;
use garcon_interface::resources::ExecutorResult;
use garcon_interface::{domain_error::as_domain_error, integration::AgentIntegration};
use garcon_js::{clock::ManualClock, json::Opaque};
use garcon_ledger::{
    contracts::{TranscriptView, TranscriptViewStatus, transcript_view_id},
    store::{TranscriptLedgerStore, TranscriptReadSignal},
    view_reader::TranscriptViewAdoption,
};
use garcon_remote_client::directory::{AgentDirectory, ExecutionIntegrationDirectory};
use serde_json::{Map, Value, json};
use std::{cell::Cell, error::Error, path::Path, rc::Rc};
use tokio::task::LocalSet;

pub(super) const CHAT: &str = "1783725900000000";

mod queued_steer;

pub(super) struct Transcript;

impl TranscriptViewAdoption for Transcript {
    fn ensure<'a>(
        &'a self,
        _: &'a garcon_ledger::store::LedgerKey,
        _: Option<TranscriptReadSignal<'a>>,
    ) -> LocalBoxFuture<'a, ExecutorResult<TranscriptView>> {
        Box::pin(async {
            Ok(TranscriptView {
                view_id: transcript_view_id("view-1")?,
                status: TranscriptViewStatus::Current,
                created_at: super::TIME.into(),
                content_start_ordinal: 1,
            })
        })
    }
}

pub(super) struct Offline;

struct Mentions;

#[derive(Default)]
struct BlockingMentions {
    first_started: Notify,
    first_released: Notify,
    second_started: Notify,
}

#[async_trait(?Send)]
impl ResolveFileMentions for BlockingMentions {
    async fn resolve(
        &self,
        content: &str,
        _: &str,
        _: Option<&str>,
        _: ExecutorCallOptions,
    ) -> ExecutionOperationResult<String> {
        if content == "first" {
            self.first_started.notify_one();
            self.first_released.notified().await;
        } else {
            self.second_started.notify_one();
        }
        Ok(content.into())
    }
}

#[async_trait(?Send)]
impl ResolveFileMentions for Mentions {
    async fn resolve(
        &self,
        content: &str,
        _: &str,
        _: Option<&str>,
        _: ExecutorCallOptions,
    ) -> ExecutionOperationResult<String> {
        Ok(format!("resolved: {content}"))
    }
}

impl ExecutionIntegrationDirectory for Offline {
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
        false
    }
}

#[test]
fn replays_registry_backed_queue_commands() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let local = LocalSet::new();
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/cases/queue-commands");
    replay(dir, |name, args| {
        if name != "queueCommandsTrace" {
            return Err(CaseError::unhandled(name));
        }
        let input = round_tripped(name, args.first())?
            .ok_or_else(|| CaseError::undeliverable("expected queue command steps"))?;
        let steps = serde_json::from_value(input.into_owned())
            .map_err(|error| CaseError::undeliverable(error.to_string()))?;
        Ok(local
            .block_on(&runtime, trace(steps))
            .expect("queue trace fixture"))
    });
}

pub(super) async fn chat_registry(path: &Path) -> ExecutionOperationResult<Rc<ChatRegistry>> {
    let chats = ChatRegistry::open(path).await?;
    let row = json!({
        "agentId": "test", "model": "test-model", "agentOwnershipEpoch": "owner", "projectPath": "/project",
        "agentSettingsById": {"test": {"ownerId": "test", "schemaVersion": 1, "values": {}}},
        "carryOverSegments": [], "carryOverMigrationQuarantine": null, "nativeSeedReceipt": null,
        "parentChatId": null, "lineage": null,
    });
    chats.add_chat(NewChatRegistryEntry {
        id: parse_chat_id(&json!(CHAT))?,
        entry: normalize_chat_registry_entry(row.as_object().unwrap(), CHAT)?,
    })?;
    Ok(chats)
}

async fn trace(steps: Vec<(String, Map<String, Value>)>) -> ExecutionOperationResult<Value> {
    let root = tempfile::tempdir()?;
    let (commands, queue) = command_fixture(root.path()).await?;
    let steer = steer_fixture(&commands, root.path(), Rc::new(Mentions))?;
    let id = parse_chat_id(&json!(CHAT))?;
    let mut values = Vec::new();
    for (op, fields) in steps {
        let mut input =
            json!({"chatId": CHAT, "clientMessageId": "message", "transcriptViewId": "view-1"});
        input.as_object_mut().unwrap().extend(fields);
        values.push(
            run_step(&commands, &steer, &id, &op, input)
                .await
                .unwrap_or_else(|error| error_response(&*error)),
        );
    }
    queue.wait_for_execution_owners().await;
    Ok(json!({ "values": values, "wire": serde_json::to_string(&values)? }))
}

async fn command_fixture(
    path: &Path,
) -> ExecutionOperationResult<(Rc<QueueCommands>, Rc<ChatExecutionCoordinator>)> {
    let chats = chat_registry(path).await?;
    let sequence = Cell::new(0);
    let new_id: Rc<dyn Fn() -> String> = Rc::new(move || {
        let id = sequence.get() + 1;
        sequence.set(id);
        format!("id-{id}")
    });
    let coordinator_ids = new_id.clone();
    let (queue, ports) = fixture_with_ids("receipt", move || coordinator_ids());
    ports.ready.set(false);
    let transcripts = Rc::new(TranscriptLedgerStore::new_managed(
        path.to_str().unwrap(),
        Default::default(),
    )?);
    transcripts.register_chat_key(CHAT)?;
    let commands = Rc::new(QueueCommands {
        handoffs: None,
        support: CommandSupport {
            chats,
            adoption: Rc::new(Transcript),
            transcripts,
            chat_mutation_lock: Rc::new(KeyedLock::new()),
            now: Rc::new(|| 0.0),
            tasks: Default::default(),
        },
        queue: queue.clone(),
        ledger: Rc::new(CommandLedger::new(
            Default::default(),
            Rc::new(ManualClock::new(60_123)),
        )?),
        new_id,
        directory: Rc::new(AgentDirectory::new(Rc::new(Offline))),
    });
    Ok((commands, queue))
}

fn steer_fixture(
    commands: &QueueCommands,
    path: &Path,
    file_mentions: Rc<dyn ResolveFileMentions>,
) -> ExecutionOperationResult<Rc<SteerCommands>> {
    Ok(SteerCommands::new(SteerCommandOptions {
        ownership_transfer_pending: Rc::new(|_| false),
        support: commands.support.clone(),
        queue: commands.queue.clone(),
        ledger: commands.ledger.clone(),
        directory: commands.directory.clone(),
        transcripts: Rc::new(TranscriptLedgerStore::new_managed(
            path.to_str().unwrap(),
            Default::default(),
        )?),
        file_mentions,
        logger: Rc::new(garcon_base::log::create_logger("test")),
        new_id: commands.new_id.clone(),
    }))
}

#[tokio::test]
async fn repeated_scheduled_create_preserves_literal_order_rejection() {
    LocalSet::new()
        .run_until(replay_rejected_scheduled_create())
        .await;
}

async fn replay_rejected_scheduled_create() {
    use garcon_execution::command_ledger::{
        CommandLedgerChange, CommandLedgerDetail, CommandLedgerStatus, command_ledger_key,
    };
    let root = tempfile::tempdir().unwrap();
    let (commands, queue) = command_fixture(root.path()).await.unwrap();
    let request = json!({"chatId":CHAT, "transcriptViewId":"view-1", "clientRequestId":"scheduled", "clientMessageId":"message", "content":"scheduled input"});
    commands.ledger.accept(&LedgerAcceptInput {
        command_type: "queue-entry-create".into(),
        chat_id: CHAT.into(), client_request_id: "scheduled".into(),
        payload: Opaque::from_value(json!({"chatId":CHAT, "transcriptViewId":"view-1", "clientMessageId":"message", "content":"scheduled input"})),
        turn_id: None, entry_id: Some("not-created".into()),
    }).await.unwrap();
    let key = command_ledger_key("queue-entry-create", CHAT, "scheduled");
    commands
        .ledger
        .update(
            &key,
            [
                CommandLedgerChange::Status(CommandLedgerStatus::Rejected),
                CommandLedgerChange::Detail(CommandLedgerDetail::ErrorCode(Some(
                    "OPERATION_UNSUPPORTED".into(),
                ))),
            ],
        )
        .await
        .unwrap()
        .unwrap();
    for _ in 0..2 {
        let err = commands
            .create_scheduled_locked(serde_json::from_value(request.clone()).unwrap(), 1000.0)
            .await
            .unwrap_err();
        assert_eq!(
            err.downcast_ref::<QueueEntryMutationError>()
                .unwrap()
                .domain
                .code
                .as_str(),
            "OPERATION_UNSUPPORTED"
        );
        assert!(
            queue
                .read_chat_execution_control(CHAT)
                .await
                .unwrap()
                .entries
                .is_empty()
        );
    }
}

#[tokio::test]
async fn resolves_file_context_without_holding_the_chat_mutation_lock_and_keeps_admission_order() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let (commands, queue) = command_fixture(root.path()).await.unwrap();
            let mentions = Rc::new(BlockingMentions::default());
            let steers = steer_fixture(&commands, root.path(), mentions.clone()).unwrap();
            let submit = |content| {
                let steers = steers.clone();
                let input: SteerCommandRequest = serde_json::from_value(json!({
                "chatId":CHAT,"transcriptViewId":"view-1","content":content,
                "clientRequestId":content,"clientMessageId":content,"whenTurnUnavailable":"queue",
            })).unwrap();
                tokio::task::spawn_local(async move { steers.submit(input).await.unwrap() })
            };
            let first = submit("first");
            mentions.first_started.notified().await;
            let (second,) = tokio::time::timeout(
                Duration::from_secs(1),
                commands.support.chat_mutation_lock.run_exclusive(
                    &format!("chat:{CHAT}"),
                    || async {
                        let second = submit("second");
                        mentions.first_released.notify_one();
                        mentions.second_started.notified().await;
                        assert!(
                            queue
                                .read_chat_execution_control(CHAT)
                                .await
                                .unwrap()
                                .entries
                                .is_empty()
                        );
                        (second,)
                    },
                    None,
                ),
            )
            .await
            .expect("file context cannot hold or wait on the mutation lock")
            .unwrap();
            first.await.unwrap();
            second.await.unwrap();
            let state = queue.read_chat_execution_control(CHAT).await.unwrap();
            assert_eq!(
                state
                    .entries
                    .iter()
                    .map(|entry| entry.content.as_str())
                    .collect::<Vec<_>>(),
                ["first", "second"]
            );
        })
        .await;
}

async fn run_step(
    commands: &Rc<QueueCommands>,
    steer: &Rc<SteerCommands>,
    chat: &ChatId,
    op: &str,
    input: Value,
) -> ExecutionOperationResult<Value> {
    Ok(match op {
        "steer-entry" => serde_json::to_value(
            steer
                .submit_queue_entry(serde_json::from_value(input)?)
                .await?,
        )?,
        "steer" => serde_json::to_value(steer.submit(serde_json::from_value(input)?).await?)?,
        "create" => serde_json::to_value(commands.create(serde_json::from_value(input)?).await?)?,
        "replace" => serde_json::to_value(commands.replace(serde_json::from_value(input)?).await?)?,
        "delete" => serde_json::to_value(commands.delete(serde_json::from_value(input)?).await?)?,
        "move" => serde_json::to_value(commands.move_entry(serde_json::from_value(input)?).await?)?,
        "clear" | "pause" | "resume" => {
            let action = match op {
                "clear" => QueueAction::Clear,
                "pause" => QueueAction::Pause,
                _ => QueueAction::Resume {
                    pause_id: input["pauseId"].as_str().unwrap_or_default().into(),
                },
            };
            serde_json::to_value(commands.mutate(chat.clone(), action).await?)?
        }
        "owner" => {
            commands.support.chats.update_chat(
                chat.as_str(),
                ChatRegistryPatch {
                    agent_ownership_epoch: input["epoch"].as_str().map(str::to_owned),
                    ..Default::default()
                },
            )?;
            Value::Null
        }
        "seed" => {
            commands
                .ledger
                .accept(&LedgerAcceptInput {
                    command_type: "queue-entry-create".into(),
                    chat_id: chat.as_str().into(),
                    client_request_id: input["clientRequestId"]
                        .as_str()
                        .ok_or("missing request")?
                        .into(),
                    payload: Opaque::from_value(json!({
                        "chatId": chat, "transcriptViewId": input["transcriptViewId"],
                        "clientMessageId": input["clientMessageId"], "content": input["content"],
                    })),
                    turn_id: None,
                    entry_id: input["entryId"].as_str().map(str::to_owned),
                })
                .await?;
            Value::Null
        }
        _ => return Err(format!("Unknown operation: {op}").into()),
    })
}

fn error_response(error: &(dyn Error + 'static)) -> Value {
    let response = if let Some(error) = error.downcast_ref::<QueueEntrySteerError>() {
        let mut output = json!({"name":"QueueEntrySteerError","code":error.domain.code.as_str(),
          "status":error.domain.status,"message":error.to_string(),"deliveryOutcome":error.delivery_outcome});
        if let Some(control) = &error.control {
            output["control"] = json!(to_client_chat_execution_control_state(control));
        }
        output
    } else if let Some(error) = error.downcast_ref::<QueueEntryMutationError>() {
        json!({"name":"QueueEntryMutationError","code":error.domain.code.as_str(),"status":error.domain.status,
            "message":error.to_string(),"control":to_client_chat_execution_control_state(&error.control)})
    } else if let Some(error) = error.downcast_ref::<QueuePauseChangedError>() {
        json!({"name":"QueuePauseChangedError","code":error.domain.code.as_str(),"status":error.domain.status,
            "message":error.to_string(),"control":to_client_chat_execution_control_state(&error.control)})
    } else if let Some(error) = error.downcast_ref::<CommandValidationError>() {
        json!({"name":"CommandValidationError","code":error.code.as_str(),"status":error.status,"message":error.to_string()})
    } else if let Some(error) = as_domain_error(error) {
        json!({"name":error.kind.name(),"code":error.code.as_str(),"status":error.status,"message":error.to_string()})
    } else {
        json!({"name":"Error","message":error.to_string()})
    };
    json!({"error":response})
}
