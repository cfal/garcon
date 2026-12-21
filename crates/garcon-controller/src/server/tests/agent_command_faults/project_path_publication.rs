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
    CoveredBeforeDelivery,
    BeforeCommit,
    Retry,
    AfterCommit,
    DuringCoveringSave,
    AfterCoveringCommit,
}

#[tokio::test]
async fn relocation_preserves_authoritative_native_history_across_publication() {
    LocalSet::new()
        .run_until(async {
            for phase in [
                Publication::Success,
                Publication::CoveredBeforeDelivery,
                Publication::BeforeCommit,
                Publication::Retry,
                Publication::AfterCommit,
                Publication::DuringCoveringSave,
                Publication::AfterCoveringCommit,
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
                let owner = registry.chat_ownership(CHAT, "local").unwrap();
                let pin = fixture_writer(&store, CHAT).unwrap();
                let path = ChatProjectPathUpdatedPayload {
                    chat_id: CHAT.into(),
                    project_path: next.into(),
                    previous_project_path: previous.clone(),
                    effective_project_key: next.into(),
                };
                let notifications = Rc::new(std::cell::Cell::new(0));
                let confirmation = ProjectPathConfirmation {
                    review: None,
                    prepared: true,
                    ledger: Some((Rc::downgrade(&store), store.capture_chat_key(CHAT).unwrap())),
                    check_worker: Rc::new(|_| Ok(())),
                    publish: Rc::new({
                        let attempts = attempts.clone();
                        let ledger = ledger.clone();
                        let to = to.clone();
                        move |_| {
                            attempts.set(attempts.get() + 1);
                            if matches!(
                                phase,
                                Publication::Success
                                    | Publication::CoveredBeforeDelivery
                                    | Publication::AfterCommit
                                    | Publication::AfterCoveringCommit
                            ) || (matches!(phase, Publication::Retry) && attempts.get() == 2)
                            {
                                publish(&ledger, to.clone());
                                if !matches!(
                                    phase,
                                    Publication::AfterCommit | Publication::AfterCoveringCommit
                                ) {
                                    return Ok(());
                                }
                            }
                            Err("Synthetic publication failure".into())
                        }
                    }),
                };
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
                        let delayed = matches!(
                            phase,
                            Publication::DuringCoveringSave | Publication::AfterCoveringCommit
                        );
                        let _fault = delayed
                            .then(|| fail_next_directory_sync(registry.path().parent().unwrap()));
                        let outcome = registry
                            .update_project_path_with_notifications(
                                CHAT,
                                ChatRegistryProjectPathUpdate {
                                    path: path.clone(),
                                    native_session,
                                },
                                None,
                                Some(confirmation.clone()),
                                Some(Rc::new({
                                    let notifications = notifications.clone();
                                    let store = store.clone();
                                    let to = to.clone();
                                    move |id| {
                                        assert_eq!(id, CHAT);
                                        assert!(matches!(store.current_session(CHAT)?.unwrap().data,
                                            LedgerRowData::Session { detail } if detail.native_session.as_ref() == Some(&to)));
                                        notifications.set(notifications.get() + 1);
                                        Err("Synthetic settings notification failure".into())
                                    }
                                })),
                            )
                            .await;
                        if matches!(phase, Publication::CoveredBeforeDelivery) {
                            registry.flush().await.unwrap();
                            assert!(registry.pending_project_move(CHAT).is_none());
                            assert_eq!(notifications.get(), 1);
                        }
                        outcome
                    },
                    |updated, _| {
                        assert!(!matches!(phase, Publication::DuringCoveringSave));
                        registry.publish_project_session(&owner, updated, &confirmation)
                    },
                )
                .await;
                let dispatch_blocked = || {
                    controller
                        .chats()
                        .execution
                        .runtime
                        .registry
                        .settings_recovery()
                        .assert_dispatch_current(CHAT, &registry)
                        .is_err()
                };
                let recorded_native = || {
                    let row = store.current_session(CHAT).unwrap().unwrap();
                    let LedgerRowData::Session { detail } = row.data else {
                        panic!("expected a session row");
                    };
                    detail.native_session.unwrap()
                };
                if matches!(
                    phase,
                    Publication::Retry
                        | Publication::AfterCoveringCommit
                        | Publication::DuringCoveringSave
                        | Publication::BeforeCommit
                ) {
                    assert!(dispatch_blocked());
                    let key = store.capture_chat_key(CHAT).unwrap();
                    let adoption = controller.chats().execution.runtime.adoption.as_ref();
                    TranscriptViewAdoption::ensure(adoption, &key, None)
                        .await
                        .unwrap();
                    assert_eq!(recorded_native(), native(&source));
                    assert_eq!(registry.get_chat(CHAT).unwrap().native_session, Some(to.clone()));
                    assert!(registry.pending_project_move(CHAT).is_some());
                    assert!(dispatch_blocked());
                    assert_eq!(notifications.get(), 0);
                }
                if matches!(phase, Publication::Success | Publication::CoveredBeforeDelivery) {
                    assert_eq!(outcome.unwrap().entry.project_path, next);
                    assert_eq!(attempts.get(), 1);
                    assert_eq!(notifications.get(), usize::from(matches!(phase, Publication::CoveredBeforeDelivery)));
                } else if matches!(phase, Publication::AfterCoveringCommit) {
                    assert_eq!(
                        outcome.unwrap_err().to_string(),
                        "Project path durability unconfirmed"
                    );
                    registry.flush().await.unwrap();
                    registry.flush().await.unwrap();
                    assert_eq!(attempts.get(), 1);
                    assert_eq!(notifications.get(), 1);
                    assert_eq!(recorded_native(), to);
                } else if matches!(phase, Publication::DuringCoveringSave) {
                    assert_eq!(
                        outcome.unwrap_err().to_string(),
                        "Project path durability unconfirmed"
                    );
                    registry.flush().await.unwrap();
                    assert_eq!(attempts.get(), 1);
                    assert_eq!(notifications.get(), 0);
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
                let blocked = matches!(
                    phase,
                    Publication::BeforeCommit
                        | Publication::Retry
                        | Publication::DuringCoveringSave
                );
                assert_eq!(dispatch_blocked(), blocked, "{phase:?}");
                assert_eq!(registry.chat_ownership(CHAT, "local").is_none(), blocked);
                if matches!(phase, Publication::BeforeCommit | Publication::Retry) {
                    use garcon_chats::store::ProjectMoveRetry;
                    let recovered = matches!(phase, Publication::Retry);
                    assert_eq!(
                        registry
                            .reconcile_project_move(CHAT, &previous, next, None)
                            .await,
                        Some(if recovered {
                            ProjectMoveRetry::CleanupUnknown
                        } else {
                            ProjectMoveRetry::Unconfirmed
                        })
                    );
                    assert_eq!(attempts.get(), 2);
                    assert_eq!(dispatch_blocked(), !recovered);
                    assert_eq!(recorded_native(), if recovered { to.clone() } else { native(&source) });
                    assert!(source.exists() && destination.exists());
                }
                drop(pin);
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
                if matches!(phase, Publication::Success | Publication::CoveredBeforeDelivery) {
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
