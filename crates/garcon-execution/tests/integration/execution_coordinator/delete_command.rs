use std::{
    cell::{Cell, RefCell},
    path::Path,
    rc::Rc,
    time::Duration,
};

use async_trait::async_trait;
use garcon_base::{
    json_file_store::JsonFileStore,
    panic_containment::{contain_future, test_fault},
};
use garcon_cases::{CaseError, replay, text};
use garcon_chats::{
    agent_ownership_journal::{
        AgentOwnershipJournal, OwnershipAgent, OwnershipAgentDirectory, OwnershipJournalOptions,
        OwnershipJournalWriter, OwnershipLedger,
    },
    agent_ownership_journal_format::AgentOwnershipJournalFileV5,
    store::{ChatRemovalReason, RegistryEvent, RegistryWriteFailure},
};
use garcon_contract::{chat_command_contracts::DeleteChatCommandRequest, error_codes::ErrorCode};
use garcon_execution::{
    chat_execution_control_repository::{
        ChatExecutionControlRepository, ForeignExecutionControl,
        InMemoryChatExecutionControlRepository,
    },
    command_ledger::{CommandLedger, InterruptionReason, LedgerAcceptInput},
    command_validation_error::CommandValidationError,
    control_state::StoredChatExecutionControlState,
    turn_terminal_settlement::{AgentTurnSettlementOutcome, TurnEventMetadata},
    types::ExecutionOperationResult,
};
use garcon_interface::domain_error::DomainError;
use garcon_js::{clock::ManualClock, json::Opaque};
use garcon_stores::settings::SettingsStore;
use serde_json::{Value, json};
use tokio::task::LocalSet;

use super::{
    fixture,
    queue_commands::CHAT,
    session_commands::{commands, commands_with_deletion_guard},
};

struct OwnershipFixture {
    mode: String,
    ledger: Rc<CommandLedger>,
}

impl OwnershipAgentDirectory for OwnershipFixture {
    fn get(&self, _: &str, _: Option<&str>) -> Option<OwnershipAgent> {
        None
    }
}

#[async_trait(?Send)]
impl OwnershipLedger for OwnershipFixture {
    async fn delete_chat(&self, _: &str) -> ExecutionOperationResult<()> {
        if self.mode == "cleanup-error" {
            return Err("synthetic cleanup failure".into());
        }
        Ok(())
    }
}

#[async_trait(?Send)]
impl OwnershipJournalWriter for OwnershipFixture {
    async fn write(
        &self,
        path: &Path,
        journal: &AgentOwnershipJournalFileV5,
    ) -> Result<(), RegistryWriteFailure> {
        if self.mode == "journal-error" {
            self.ledger
                .mark_public_terminal(CHAT, "turn", Some(InterruptionReason::ChatDeleted))
                .await
                .unwrap();
            return Err(RegistryWriteFailure {
                renamed: false,
                cause: "synthetic journal failure".into(),
            });
        }
        OwnershipJournalWriter::write(&JsonFileStore::default(), path, journal).await
    }
}

async fn trace(mode: &str) -> ExecutionOperationResult<Value> {
    let root = tempfile::tempdir()?;
    let (queue, ports) = fixture(if mode == "abort-error" {
        "delete-abort-error"
    } else {
        "receipt"
    });
    let commands = commands(root.path(), queue).await;
    let chats = &commands.support.chats;
    if mode == "missing" {
        chats.remove_chat(CHAT, ChatRemovalReason::StartCompensation)?;
    }
    let settings = SettingsStore::open(root.path().to_str().unwrap(), Default::default()).await?;
    settings.set_session_name(CHAT, "Synthetic title").await?;
    let ledger = &commands.ledger;
    ledger
        .accept(&LedgerAcceptInput {
            command_type: "agent-run".into(),
            chat_id: CHAT.into(),
            client_request_id: "request".into(),
            payload: Opaque::from_value(json!({"command":"synthetic"})),
            turn_id: Some("turn".into()),
            entry_id: None,
        })
        .await?;
    let fixture = Rc::new(OwnershipFixture {
        mode: mode.into(),
        ledger: ledger.clone(),
    });
    let ownership = AgentOwnershipJournal::open(
        root.path(),
        chats.clone(),
        fixture.clone(),
        fixture.clone(),
        Rc::new(|_| true),
        OwnershipJournalOptions {
            writer: fixture,
            clock: Rc::new(ManualClock::new(60_123)),
            operation_id: Rc::new(|| "delete-1".into()),
            ..Default::default()
        },
    )
    .await?;
    let effects = RefCell::new(Vec::new());
    let input: DeleteChatCommandRequest = serde_json::from_value(json!({"chatId":CHAT}))?;
    let reply = match commands
        .delete_chat(input, ownership.clone(), settings.clone(), &|_| {
            effects.borrow_mut().push("cancel-handoff");
        })
        .await
    {
        Ok(response) => serde_json::to_value(response)?,
        Err(error) => {
            let failure = error.downcast_ref::<CommandValidationError>();
            json!({"error": {
                "code": failure.map(|err| err.code.as_str()),
                "message": error.to_string(),
                "status": failure.map(|err| err.status),
                "retryable": failure.map(|err| err.retryable),
            }})
        }
    };
    let mut effects = effects.into_inner();
    if ports.effects.borrow().contains(&json!(["abort"])) {
        effects.push("abort");
    }
    ownership.wait_for_provider_cleanup().await;
    let record = ledger.get_turn_record(CHAT, "turn").await.unwrap();
    Ok(json!({
        "reply": reply, "effects": effects, "registered": chats.has_chat(CHAT),
        "name": settings.chat_name(CHAT), "publicTerminal": record.public_terminal_at(),
        "interruptionReason": record.interruption_reason(),
    }))
}

#[tokio::test]
async fn aborts_the_running_session_before_removing_the_chat_from_the_registry() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let (queue, ports) = fixture("delete-live");
            ports.running.set(true);
            let commands = commands(root.path(), queue).await;
            let chats = commands.support.chats.clone();
            let settings = SettingsStore::open(root.path().to_str().unwrap(), Default::default())
                .await
                .unwrap();
            let cleanups = Rc::new(OwnershipFixture {
                mode: "delete-live".into(),
                ledger: commands.ledger.clone(),
            });
            let ownership = AgentOwnershipJournal::open(
                root.path(),
                chats.clone(),
                cleanups.clone(),
                cleanups,
                Rc::new(|_| true),
                Default::default(),
            )
            .await
            .unwrap();
            let removed = Rc::new(Cell::new(false));
            let _subscription = chats.subscribe(Rc::new({
                let ports = ports.clone();
                let removed = removed.clone();
                move |event| {
                    if let RegistryEvent::ChatRemoved(id, ChatRemovalReason::UserDeletion) = event {
                        assert_eq!(id.as_str(), CHAT);
                        assert!(
                            !ports.running.get(),
                            "registry removal preceded provider retirement"
                        );
                        removed.set(true);
                    }
                    Ok(())
                }
            }));
            let input: DeleteChatCommandRequest =
                serde_json::from_value(json!({"chatId":CHAT})).unwrap();
            let deletion = commands.delete_chat(input, ownership.clone(), settings, &|_| {});
            let retire = async {
                ports.aborting.notified().await;
                assert!(chats.has_chat(CHAT));
                assert!(!removed.get());
                ports.abort.notify_one();
            };
            let (reply, ()) = tokio::time::timeout(Duration::from_secs(5), async {
                tokio::join!(deletion, retire)
            })
            .await
            .unwrap();
            assert!(reply.unwrap().success);
            assert!(removed.get());
            assert!(!chats.has_chat(CHAT));
            ownership.wait_for_provider_cleanup().await;
        })
        .await;
}

#[tokio::test]
async fn deletion_panics_roll_back_a_surviving_chat_but_not_a_removed_one() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let (queue, ports) = fixture("delete-panic");
            let commands = commands(root.path(), queue.clone()).await;
            let chats = commands.support.chats.clone();
            let settings = SettingsStore::open(root.path().to_str().unwrap(), Default::default())
                .await
                .unwrap();
            let cleanups = Rc::new(OwnershipFixture {
                mode: "delete-panic".into(),
                ledger: commands.ledger.clone(),
            });
            let ownership = AgentOwnershipJournal::open(
                root.path(),
                chats.clone(),
                cleanups.clone(),
                cleanups,
                Rc::new(|_| true),
                Default::default(),
            )
            .await
            .unwrap();
            let request = || {
                serde_json::from_value::<DeleteChatCommandRequest>(json!({"chatId":CHAT})).unwrap()
            };
            for site in ["execution.deletion.journal", "execution.deletion.retired"] {
                let deleted = {
                    let _fault = test_fault::arm_once(site);
                    step(
                        "rejected deletion",
                        contain_future(
                            "test.route",
                            commands.delete_chat(
                                request(),
                                ownership.clone(),
                                settings.clone(),
                                &|_| {},
                            ),
                        ),
                    )
                    .await
                };
                assert!(!matches!(deleted, Ok(Ok(_))), "{site}");
                tokio::task::yield_now().await;
                assert!(chats.has_chat(CHAT), "{site}");
                queue
                    .create_chat_queue_entry(CHAT, format!("after {site}"), None)
                    .await
                    .unwrap();
                let settle = async {
                    ports.launched.notified().await;
                    let turn = TurnEventMetadata {
                        turn_id: ports.last_turn.borrow().clone(),
                        ..Default::default()
                    };
                    queue
                        .on_agent_turn_terminal(
                            CHAT,
                            Some(&turn),
                            AgentTurnSettlementOutcome::Finished,
                        )
                        .await?;
                    ports.released.notify_one();
                    ExecutionOperationResult::Ok(())
                };
                let (drained, settled) = tokio::time::timeout(Duration::from_secs(5), async {
                    tokio::join!(queue.trigger_drain(CHAT), settle)
                })
                .await
                .unwrap_or_else(|_| panic!("deletion suppression outlived {site}"));
                drained.unwrap();
                settled.unwrap();
                step("execution owners", queue.wait_for_execution_owners()).await;
            }

            let deleted = {
                let _fault = test_fault::arm_once("execution.deletion.settle");
                step(
                    "committed deletion",
                    contain_future(
                        "test.route",
                        commands.delete_chat(request(), ownership.clone(), settings, &|_| {}),
                    ),
                )
                .await
            };
            if let Ok(Ok(reply)) = &deleted {
                panic!("the planted deletion returned {reply:?}");
            }
            tokio::task::yield_now().await;
            assert!(
                !chats.has_chat(CHAT),
                "the guard does not reopen a removed chat"
            );
            step("provider cleanup", ownership.wait_for_provider_cleanup()).await;
        })
        .await;
}

#[tokio::test]
async fn a_retried_deletion_keeps_its_fence_after_a_rolled_back_one() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let (queue, _ports) = fixture("delete-fence-race");
            let commands = commands(root.path(), queue).await;
            let settings = SettingsStore::open(root.path().to_str().unwrap(), Default::default())
                .await
                .unwrap();
            let cleanups = Rc::new(OwnershipFixture {
                mode: "delete-fence-race".into(),
                ledger: commands.ledger.clone(),
            });
            let ownership = AgentOwnershipJournal::open(
                root.path(),
                commands.support.chats.clone(),
                cleanups.clone(),
                cleanups,
                Rc::new(|_| true),
                Default::default(),
            )
            .await
            .unwrap();
            let ledger = &commands.ledger;
            ledger
                .accept(&LedgerAcceptInput {
                    command_type: "agent-run".into(),
                    chat_id: CHAT.into(),
                    client_request_id: "request".into(),
                    payload: Opaque::from_value(json!({"command":"synthetic"})),
                    turn_id: Some("turn".into()),
                    entry_id: None,
                })
                .await
                .unwrap();
            let chat_id =
                serde_json::from_value::<DeleteChatCommandRequest>(json!({"chatId":CHAT}))
                    .unwrap()
                    .chat_id;
            {
                let _fault = test_fault::arm_once("execution.deletion.retired");
                let deleted = contain_future(
                    "test.route",
                    commands.delete_chat_locked(chat_id, &ownership, &settings),
                )
                .await;
                assert!(deleted.is_err());
            }
            ledger.begin_chat_deletion(CHAT);
            for _ in 0..3 {
                tokio::task::yield_now().await;
            }
            ledger
                .mark_public_terminal(CHAT, "turn", None)
                .await
                .unwrap();
            let record = ledger.get_turn_record(CHAT, "turn").await.unwrap();
            assert!(
                record.public_terminal_at().is_none(),
                "the stale rollback must not lift the retried deletion's fence"
            );
            ledger.cancel_chat_deletion(CHAT).await.unwrap();
        })
        .await;
}

async fn step<T>(name: &str, future: impl std::future::Future<Output = T>) -> T {
    tokio::time::timeout(Duration::from_secs(5), future)
        .await
        .unwrap_or_else(|_| panic!("{name} hung"))
}

#[test]
fn delete_command_settlement_matches_bun() {
    let local = LocalSet::new();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    replay(
        concat!(env!("CARGO_MANIFEST_DIR"), "/tests/cases/delete-command"),
        |name, args| {
            if name != "deleteCommandTrace" {
                return Err(CaseError::unhandled(name));
            }
            let mode = text(name, args.first())?
                .ok_or_else(|| CaseError::undeliverable("missing scenario"))?;
            runtime
                .block_on(local.run_until(trace(mode)))
                .map_err(|error| CaseError::undeliverable(error.to_string()))
        },
    );
}

#[tokio::test]
async fn a_referenced_chat_is_refused_before_any_deletion_effect_and_deletes_once_released() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let (queue, ports) = fixture("delete-live");
            ports.running.set(true);
            let referenced = Rc::new(Cell::new(true));
            let commands = commands_with_deletion_guard(
                root.path(),
                queue,
                Rc::new({
                    let referenced = referenced.clone();
                    move |_| {
                        if referenced.get() {
                            Err(DomainError::new(
                                ErrorCode::WORKFLOW_CHAT_IN_USE,
                                "A workflow run references this chat.",
                                409,
                                false,
                            ))
                        } else {
                            Ok(())
                        }
                    }
                }),
            )
            .await;
            let chats = commands.support.chats.clone();
            let settings = SettingsStore::open(root.path().to_str().unwrap(), Default::default())
                .await
                .unwrap();
            settings
                .set_session_name(CHAT, "Synthetic title")
                .await
                .unwrap();
            let cleanups = Rc::new(OwnershipFixture {
                mode: "delete-live".into(),
                ledger: commands.ledger.clone(),
            });
            let ownership = AgentOwnershipJournal::open(
                root.path(),
                chats.clone(),
                cleanups.clone(),
                cleanups,
                Rc::new(|_| true),
                Default::default(),
            )
            .await
            .unwrap();
            let handoffs = Cell::new(0);
            let cancel_handoff = |_: &str| handoffs.set(handoffs.get() + 1);
            let delete = || {
                commands.delete_chat(
                    serde_json::from_value::<DeleteChatCommandRequest>(json!({"chatId": CHAT}))
                        .unwrap(),
                    ownership.clone(),
                    settings.clone(),
                    &cancel_handoff,
                )
            };
            let error = delete().await.unwrap_err();
            let refusal = error.downcast_ref::<DomainError>().unwrap();
            assert_eq!(refusal.code, ErrorCode::WORKFLOW_CHAT_IN_USE);
            assert_eq!(refusal.status, 409);
            assert_eq!(handoffs.get(), 0);
            assert!(ports.running.get());
            assert!(!ports.effects.borrow().contains(&json!(["abort"])));
            assert!(chats.has_chat(CHAT));
            assert_eq!(settings.chat_name(CHAT).as_deref(), Some("Synthetic title"));
            let locked = commands
                .delete_chat_locked(CHAT.parse().unwrap(), &ownership, &settings)
                .await
                .unwrap_err();
            assert_eq!(
                locked.downcast_ref::<DomainError>().unwrap().code,
                ErrorCode::WORKFLOW_CHAT_IN_USE
            );
            assert!(chats.has_chat(CHAT));
            referenced.set(false);
            let deletion = delete();
            let retire = async {
                ports.aborting.notified().await;
                ports.abort.notify_one();
            };
            let (deleted, ()) = tokio::time::timeout(Duration::from_secs(5), async {
                tokio::join!(deletion, retire)
            })
            .await
            .unwrap();
            assert!(deleted.unwrap().success);
            ownership.wait_for_provider_cleanup().await;
            assert_eq!(handoffs.get(), 1);
            assert!(!chats.has_chat(CHAT));
        })
        .await;
}

pub(super) const DELETE_CONTROL_PANIC: &str = "delete-control-panic";

pub(super) struct FailingDelete(pub(super) Rc<InMemoryChatExecutionControlRepository>);

impl ChatExecutionControlRepository for FailingDelete {
    fn load(&self, chat: &str) -> Rc<StoredChatExecutionControlState> {
        self.0.load(chat)
    }

    fn save(
        &self,
        chat: &str,
        control: Rc<StoredChatExecutionControlState>,
    ) -> Result<Rc<StoredChatExecutionControlState>, ForeignExecutionControl> {
        self.0.save(chat, control)
    }

    fn delete(&self, chat: &str) {
        panic!("synthetic control deletion failure for {chat}");
    }
}

#[tokio::test]
async fn failed_settings_cleanup_warns_and_preserves_the_successor() -> ExecutionOperationResult<()>
{
    const CHILD: &str = "GARCON_DELETE_CLEANUP_CHILD";
    match std::env::var(CHILD) {
        Ok(scenario) => return cleanup_scenario(&scenario).await,
        Err(std::env::VarError::NotPresent) => {}
        Err(error) => panic!("{error}"),
    }

    let file = "Atomic write of project-settings.json failed before rename:";
    for (scenario, name, order, execution) in [
        ("name-only", Some(file), None, None),
        ("both", Some(file), Some(file), None),
        ("all", Some(file), Some(file), Some("Internal server error")),
        (
            "listener",
            None,
            Some("panicked: synthetic order listener failure"),
            None,
        ),
    ] {
        let mut child = tokio::process::Command::new(std::env::current_exe()?);
        child
            .args([
                "--exact",
                "execution_coordinator::delete_command::failed_settings_cleanup_warns_and_preserves_the_successor",
                "--nocapture",
            ])
            .env(CHILD, scenario)
            .env("GARCON_LOG_LEVEL", "warn");
        let output = garcon_cases::child_test::run_passing_child_test(child).await;
        let stderr = String::from_utf8_lossy(&output.stderr);
        for (operation, expected) in [
            ("session name", name),
            ("order list", order),
            ("execution state", execution),
        ] {
            let warning =
                format!("[commands:sessions] {operation} cleanup failed for deleted chat {CHAT}: ");
            let causes: Vec<_> = stderr
                .lines()
                .filter_map(|line| line.strip_prefix(&warning))
                .collect();
            assert_eq!(
                causes.len(),
                usize::from(expected.is_some()),
                "{scenario}: {warning} in {stderr}"
            );
            if let Some(cause) = expected {
                assert!(causes[0].contains(cause), "{scenario}: {stderr}");
            }
        }
        if scenario == "listener" {
            let mut reports = stderr.lines().filter_map(|line| {
                line.strip_prefix("[commands:sessions] post-deletion cleanup panicked ")
            });
            let report = reports
                .next()
                .unwrap_or_else(|| panic!("missing cleanup panic report in {stderr}"));
            assert!(reports.next().is_none(), "{stderr}");
            let fields: Value = garcon_js::json::from_str(report)?;
            assert_eq!(
                fields["error"],
                "execution.deletion.cleanup panicked: synthetic order listener failure"
            );
            assert!(
                fields["location"]
                    .as_str()
                    .is_some_and(|location| location.contains("delete_command.rs:")),
                "{report}"
            );
            assert!(
                fields["backtrace"]
                    .as_str()
                    .is_some_and(|trace| !trace.trim().is_empty()),
                "{report}"
            );
        }
        if scenario == "all" {
            let report = stderr
                .lines()
                .find_map(|line| line.strip_prefix("[queue] chat execution failed "))
                .unwrap_or_else(|| panic!("missing queue panic report in {stderr}"));
            let fields: Value = garcon_js::json::from_str(report)?;
            assert_eq!(
                fields["error"],
                format!(
                    "execution.owned_operation panicked: synthetic control deletion failure for {CHAT}"
                ),
                "{stderr}"
            );
        }
    }
    Ok(())
}

async fn cleanup_scenario(scenario: &str) -> ExecutionOperationResult<()> {
    use garcon_chats::store::{ChatRegistry, NewChatRegistryEntry};
    use garcon_contract::executors::LOCAL_EXECUTOR_ID;

    let mode = match scenario {
        "all" => DELETE_CONTROL_PANIC,
        "name-only" | "both" | "listener" => "receipt",
        other => panic!("unexpected cleanup scenario {other}"),
    };
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir()?;
            let (queue, _) = fixture(mode);
            let commands = commands(root.path(), queue).await;
            let chats = &commands.support.chats;
            let mut successor = chats.get_chat(CHAT).unwrap();
            successor.agent_ownership_epoch = "successor".into();
            chats.flush().await?;
            let cleanup = Rc::new(OwnershipFixture {
                mode: "receipt".into(),
                ledger: commands.ledger.clone(),
            });
            let configured = Rc::new(Cell::new(true));
            let ownership = AgentOwnershipJournal::open(
                root.path(),
                chats.clone(),
                cleanup.clone(),
                cleanup.clone(),
                Rc::new({
                    let configured = configured.clone();
                    move |_| configured.get()
                }),
                Default::default(),
            )
            .await?;
            let settings = SettingsStore::open(root.path(), Default::default()).await?;
            let id = CHAT.parse().unwrap();
            settings.set_session_name(CHAT, "Original").await?;
            let path = root.path().join("project-settings.json");
            let saved = root.path().join("saved-settings.json");
            let listener = if scenario == "listener" {
                garcon_base::panic_containment::install_panic_hook();
                settings.toggle_pin(CHAT).await?;
                assert_eq!(settings.snapshot().pinned_chat_ids, [CHAT]);
                Some(settings.on_change(Rc::new(|_| panic!("synthetic order listener failure"))))
            } else {
                if scenario == "name-only" {
                    assert!(settings.snapshot().normal_chat_ids.is_empty());
                } else {
                    settings.ensure_in_normal(&id).await?;
                    assert_eq!(settings.snapshot().normal_chat_ids, [CHAT]);
                }
                tokio::fs::rename(&path, &saved).await?;
                tokio::fs::create_dir(&path).await?;
                None
            };
            let original = settings.snapshot();

            let deleted = commands
                .delete_chat(
                    serde_json::from_value(json!({"chatId": CHAT}))?,
                    ownership.clone(),
                    settings.clone(),
                    &|_| {},
                )
                .await?;
            assert!(deleted.success);
            assert_eq!(deleted.chat_id, id);
            assert!(!chats.has_chat(CHAT));
            assert!(!ChatRegistry::open(root.path()).await?.has_chat(CHAT));
            drop(listener);
            if scenario == "listener" {
                let reopened = SettingsStore::open(root.path(), Default::default()).await?;
                assert!(reopened.snapshot().pinned_chat_ids.is_empty());
                assert!(reopened.chat_name(CHAT).is_none());
            } else {
                tokio::fs::remove_dir(&path).await?;
                tokio::fs::rename(&saved, &path).await?;
                let reopened = SettingsStore::open(root.path(), Default::default()).await?;
                for store in [&settings, &reopened] {
                    assert_eq!(store.chat_name(CHAT).as_deref(), Some("Original"));
                    assert_eq!(store.snapshot().normal_chat_ids, original.normal_chat_ids);
                }
            }
            ownership.wait_for_provider_cleanup().await;
            assert!(ownership.has_pending(CHAT));
            configured.set(false);
            ownership.retry_provider_cleanup(LOCAL_EXECUTOR_ID).await?;
            assert!(!ownership.has_pending(CHAT));

            assert!(chats.add_chat(NewChatRegistryEntry {
                id: id.clone(),
                entry: successor,
            })?);
            settings.ensure_in_normal(&id).await?;
            settings.set_session_name(CHAT, "Successor").await?;
            chats.flush().await?;
            ownership.retry_provider_cleanup(LOCAL_EXECUTOR_ID).await?;
            ownership.drain().await;
            let registry = ChatRegistry::open(root.path()).await?;
            let journal = AgentOwnershipJournal::open(
                root.path(),
                registry.clone(),
                cleanup.clone(),
                cleanup,
                Rc::new(|_| true),
                Default::default(),
            )
            .await?;
            assert!(!journal.has_pending(CHAT));
            assert_eq!(
                registry.get_chat(CHAT).unwrap().agent_ownership_epoch,
                "successor"
            );
            let reopened = SettingsStore::open(root.path(), Default::default()).await?;
            assert_eq!(reopened.chat_name(CHAT).as_deref(), Some("Successor"));
            assert_eq!(reopened.snapshot().normal_chat_ids, [CHAT]);
            Ok(())
        })
        .await
}
