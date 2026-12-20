use std::path::{Path, PathBuf};

use async_trait::async_trait;
use garcon_base::json_file_store::testing::fail_next_directory_sync;
use garcon_chats::store::{
    ChatMutationDurability, ChatRegistry, ChatRegistryProjectPathUpdate, ProjectPathConfirmation,
};
use garcon_contract::ws_events::ChatProjectPathUpdatedPayload;
use garcon_execution::{
    project_path_update_transaction::{
        ProjectPathTransaction, run_project_path_update_transaction,
    },
    types::ExecutionOperationResult,
};
use garcon_interface::{
    execution::AgentProjectPathUpdatePreparation, producer::AgentEstablishedSession,
    transcript::AgentNativeSessionRef,
};
use garcon_js::{OptionalNullable, json::Opaque};
use garcon_ledger::view_reader::TranscriptViewAdoption;

use super::*;

fn native(path: &Path) -> AgentNativeSessionRef {
    AgentNativeSessionRef {
        owner_id: AGENT.into(),
        schema_version: 1,
        value: Opaque::from_value(json!({ "path": path })),
    }
}

fn publish(ledger: &Rc<TranscriptLedgerService>, native_session: AgentNativeSessionRef) {
    let _pin = ledger
        .pin_installed(&ledger.capture_chat_key(CHAT).unwrap())
        .unwrap();
    let lease = ledger.open_producer(CHAT, AGENT).unwrap();
    lease
        .sink()
        .publish(AgentProducerEvent::Session {
            session: AgentEstablishedSession {
                native_session: Some(native_session),
                ..session()
            },
        })
        .unwrap();
    lease.close().unwrap();
}

struct Relocation {
    source: PathBuf,
    destination: PathBuf,
    native: AgentNativeSessionRef,
    store: Rc<TranscriptLedgerStore>,
}

#[async_trait(?Send)]
impl AgentProjectPathUpdatePreparation for Relocation {
    fn native_session(&self) -> OptionalNullable<&AgentNativeSessionRef> {
        OptionalNullable::some(&self.native)
    }

    async fn commit(&self) -> ExecutionOperationResult<()> {
        let _pin = fixture_writer(&self.store, CHAT)?;
        let row = self.store.current_session(CHAT)?.unwrap();
        let LedgerRowData::Session { detail } = row.data else {
            panic!("expected the authoritative session row");
        };
        assert_eq!(detail.native_session, Some(self.native.clone()));
        tokio::fs::remove_file(&self.source).await?;
        Ok(())
    }

    async fn rollback(&self) -> ExecutionOperationResult<()> {
        tokio::fs::remove_file(&self.destination).await?;
        Ok(())
    }
}

#[derive(Clone, Copy, Debug)]
enum Publication {
    Success,
    BeforeCommit,
    AfterCommit,
    DuringCoveringSave,
}

#[tokio::test]
async fn relocation_preserves_authoritative_native_history_across_publication() {
    LocalSet::new()
        .run_until(async {
            for phase in [
                Publication::Success,
                Publication::BeforeCommit,
                Publication::AfterCommit,
                Publication::DuringCoveringSave,
            ] {
                let Fixture {
                    controller,
                    ledger,
                    store,
                    _root: root,
                    ..
                } = Fixture::open(true).await;
                let source = root.path().join("source.jsonl");
                let destination = root.path().join("destination.jsonl");
                tokio::fs::write(&source, "Synthetic native history")
                    .await
                    .unwrap();
                publish(&ledger, native(&source));
                let registry = controller.chats().registry();
                registry.flush().await.unwrap();
                let mut restart = config(root.path());
                restart.auth_disabled = true;
                let workspace = PathBuf::from(&restart.workspace_dir);
                let previous = registry.get_chat(CHAT).unwrap().project_path;
                restart.project_base_path = previous.clone();
                let next = root.path().join("relocated");
                tokio::fs::create_dir(&next).await.unwrap();
                let next = next.to_str().unwrap();
                let to = native(&destination);
                let attempts = Rc::new(std::cell::Cell::new(0));
                let outcome = run_project_path_update_transaction(
                    ProjectPathTransaction {
                        chat_id: &ChatId::parse_str(CHAT).unwrap(),
                        agent_id: AGENT,
                        fallback_native_session: OptionalNullable::ABSENT,
                        logger: &create_logger("test"),
                    },
                    async {
                        tokio::fs::copy(&source, &destination).await?;
                        let relocation: Rc<dyn AgentProjectPathUpdatePreparation> =
                            Rc::new(Relocation {
                                source: source.clone(),
                                destination: destination.clone(),
                                native: to.clone(),
                                store: store.clone(),
                            });
                        Ok(Some(relocation))
                    },
                    async |native_session| {
                        let delayed = matches!(phase, Publication::DuringCoveringSave);
                        let _fault = delayed
                            .then(|| fail_next_directory_sync(registry.path().parent().unwrap()));
                        let confirmation = delayed.then(|| ProjectPathConfirmation {
                            review: None,
                            prepared: true,
                            ledger: Some((
                                Rc::downgrade(&store),
                                store.capture_chat_key(CHAT).unwrap(),
                            )),
                            check_worker: Rc::new(|_| Ok(())),
                            publish: Rc::new({
                                let attempts = attempts.clone();
                                move |_| {
                                    attempts.set(attempts.get() + 1);
                                    Err("Synthetic delayed publication failure".into())
                                }
                            }),
                        });
                        registry
                            .update_project_path_with_confirmation(
                                CHAT,
                                ChatRegistryProjectPathUpdate {
                                    path: ChatProjectPathUpdatedPayload {
                                        chat_id: CHAT.into(),
                                        project_path: next.into(),
                                        previous_project_path: previous.clone(),
                                        effective_project_key: next.into(),
                                    },
                                    native_session,
                                },
                                None,
                                confirmation,
                            )
                            .await
                    },
                    |_, _| {
                        assert!(!matches!(phase, Publication::DuringCoveringSave));
                        if !matches!(phase, Publication::BeforeCommit) {
                            publish(&ledger, to.clone());
                        }
                        if matches!(phase, Publication::Success) {
                            Ok(())
                        } else {
                            Err("Synthetic publication failure".into())
                        }
                    },
                )
                .await;
                if matches!(phase, Publication::Success) {
                    assert_eq!(outcome.unwrap().entry.project_path, next);
                } else if matches!(phase, Publication::DuringCoveringSave) {
                    assert_eq!(
                        outcome.unwrap_err().to_string(),
                        "Project path durability unconfirmed"
                    );
                    registry.flush().await.unwrap();
                    assert_eq!(attempts.get(), 1);
                    assert_eq!(
                        registry.chat_mutation_durability(CHAT),
                        ChatMutationDurability::Unknown
                    );
                    assert!(
                        controller
                            .chats()
                            .execution
                            .runtime
                            .registry
                            .settings_recovery()
                            .assert_dispatch_current(CHAT, &registry)
                            .is_err()
                    );
                    assert_eq!(
                        registry.get_chat(CHAT).unwrap().native_session,
                        Some(to.clone())
                    );
                } else {
                    assert_eq!(
                        outcome.unwrap_err().to_string(),
                        "Project path saved but session publication failed"
                    );
                }
                controller.shutdown().await.unwrap();
                let provider = Rc::new(Provider::default());
                provider
                    .import_failure
                    .set(Some("Native import must not run"));
                let local = Local::new(previous, &provider);
                let reopened = Controller::start_with_test_local(restart, Rc::new(local))
                    .await
                    .unwrap();
                let surface = reopened.chats();
                let store = &surface.execution.start_commands.transcript_store;
                let adoption = surface.execution.runtime.adoption.as_ref();
                let key = store.capture_chat_key(CHAT).unwrap();
                TranscriptViewAdoption::ensure(adoption, &key, None)
                    .await
                    .unwrap();

                reopened.chats().registry().flush().await.unwrap();
                let disk = ChatRegistry::open(&workspace).await.unwrap();
                let authoritative = if matches!(
                    phase,
                    Publication::BeforeCommit | Publication::DuringCoveringSave
                ) {
                    native(&source)
                } else {
                    to
                };
                assert_eq!(disk.get_chat(CHAT).unwrap().project_path, next);
                let current = surface.registry();
                assert_eq!(
                    current.get_chat(CHAT).unwrap().native_session.as_ref(),
                    Some(&authoritative)
                );
                surface
                    .execution
                    .runtime
                    .registry
                    .settings_recovery()
                    .assert_dispatch_current(CHAT, &current)
                    .unwrap();
                assert_eq!(
                    disk.get_chat(CHAT).unwrap().native_session,
                    Some(authoritative),
                    "{phase:?}"
                );
                assert_eq!(
                    provider.import_failure.get(),
                    Some("Native import must not run")
                );
                assert_eq!(
                    tokio::fs::read_to_string(&destination).await.unwrap(),
                    "Synthetic native history"
                );
                if matches!(phase, Publication::Success) {
                    assert_eq!(
                        tokio::fs::metadata(&source).await.unwrap_err().kind(),
                        std::io::ErrorKind::NotFound
                    );
                } else {
                    assert_eq!(
                        tokio::fs::read_to_string(&source).await.unwrap(),
                        "Synthetic native history"
                    );
                }
                reopened.shutdown().await.unwrap();
            }
        })
        .await;
}
