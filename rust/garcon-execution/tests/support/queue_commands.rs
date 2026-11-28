use super::fixture_with_ids;
use futures::future::LocalBoxFuture;
use garcon_base::{domain_error::as_domain_error, keyed_lock::KeyedLock};
use garcon_cases::{CaseError, replay, round_tripped};
use garcon_chats::{
    registry_entry_codec::normalize_chat_registry_entry,
    store::{ChatRegistry, ChatRegistryPatch, NewChatRegistryEntry},
};
use garcon_contract::{
    chat_command_contracts::{
        parse_queue_entry_create_command_request, parse_queue_entry_delete_command_request,
        parse_queue_entry_move_command_request, parse_queue_entry_replace_command_request,
    },
    chat_id::{ChatId, parse_chat_id},
    executors::AgentExecutionTarget,
};
use garcon_execution::{
    command_ledger::{CommandLedger, LedgerAcceptInput},
    command_support::CommandSupport,
    command_validation_error::CommandValidationError,
    control_state::to_client_chat_execution_control_state,
    directory::{AgentDirectory, ExecutionIntegrationDirectory},
    queue_commands::{QueueAction, QueueCommands},
    types::{ExecutionOperationResult, QueueEntryMutationError, QueuePauseChangedError},
};
use garcon_interface::integration::AgentIntegration;
use garcon_js::{clock::ManualClock, json::Opaque};
use garcon_ledger::{
    contracts::{TranscriptView, TranscriptViewStatus, transcript_view_id},
    sqlite_operations::LedgerResult,
    store::TranscriptReadSignal,
    view_reader::TranscriptViewAdoption,
};
use serde_json::{Map, Value, json};
use std::{cell::Cell, error::Error, path::Path, rc::Rc};
use tokio::task::LocalSet;

pub(super) const CHAT: &str = "1783725900000000";

pub(super) struct Transcript;

impl TranscriptViewAdoption for Transcript {
    fn ensure<'a>(
        &'a self,
        _: &'a str,
        _: Option<TranscriptReadSignal<'a>>,
    ) -> LocalBoxFuture<'a, LedgerResult<TranscriptView>> {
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
    let chats = chat_registry(root.path()).await?;
    let id = parse_chat_id(&json!(CHAT))?;
    let sequence = Cell::new(0);
    let new_id: Rc<dyn Fn() -> String> = Rc::new(move || {
        let id = sequence.get() + 1;
        sequence.set(id);
        format!("id-{id}")
    });
    let coordinator_ids = new_id.clone();
    let (queue, ports) = fixture_with_ids("receipt", move || coordinator_ids());
    ports.ready.set(false);
    let commands = Rc::new(QueueCommands {
        support: CommandSupport {
            chats: chats.clone(),
            adoption: Rc::new(Transcript),
            chat_mutation_lock: Rc::new(KeyedLock::new()),
            now: Rc::new(|| 0.0),
        },
        queue: queue.clone(),
        ledger: Rc::new(CommandLedger::new(
            Default::default(),
            Rc::new(ManualClock::new(60_123)),
        )?),
        new_id,
        directory: Rc::new(AgentDirectory::new(Rc::new(Offline))),
    });
    let mut values = Vec::new();
    for (op, fields) in steps {
        let mut input =
            json!({"chatId": CHAT, "clientMessageId": "message", "transcriptViewId": "view-1"});
        input.as_object_mut().unwrap().extend(fields);
        values.push(
            run_step(&commands, &id, &op, input)
                .await
                .unwrap_or_else(|error| error_response(&*error)),
        );
    }
    queue.wait_for_execution_owners().await;
    Ok(json!({ "values": values, "wire": serde_json::to_string(&values)? }))
}

async fn run_step(
    commands: &Rc<QueueCommands>,
    chat: &ChatId,
    op: &str,
    input: Value,
) -> ExecutionOperationResult<Value> {
    Ok(match op {
        "create" => serde_json::to_value(
            commands
                .create(parse_queue_entry_create_command_request(&input)?)
                .await?,
        )?,
        "replace" => serde_json::to_value(
            commands
                .replace(parse_queue_entry_replace_command_request(&input)?)
                .await?,
        )?,
        "delete" => serde_json::to_value(
            commands
                .delete(parse_queue_entry_delete_command_request(&input)?)
                .await?,
        )?,
        "move" => serde_json::to_value(
            commands
                .move_entry(parse_queue_entry_move_command_request(&input)?)
                .await?,
        )?,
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
    let response = if let Some(error) = error.downcast_ref::<QueueEntryMutationError>() {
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
