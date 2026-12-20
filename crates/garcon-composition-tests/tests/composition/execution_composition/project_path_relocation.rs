use std::{
    cell::{Cell, RefCell},
    future,
    path::PathBuf,
    rc::Rc,
    time::Duration,
};

use async_trait::async_trait;
use garcon_agents_common::execution::project_path_adapter::create_agent_project_path_updates;
use garcon_base::json_file_store::testing::fail_directory_sync;
use garcon_chats::store::{
    ChatMutationDurability, ChatRegistry, ChatRegistryOptions, ChatRegistryProjectPathUpdate,
    NewChatRegistryEntry, ProjectMoveRetry, ProjectPathConfirmation,
};
use garcon_contract::{
    agent_integration::AgentSettingsEnvelope, chat_id::ChatId, error_codes::ErrorCode,
    preambles::ChatPreambleSelection, ws_events::ChatProjectPathUpdatedPayload,
};
use garcon_execution::{
    project_path_update_transaction::{
        ProjectPathTransaction, run_project_path_update_transaction,
    },
    types::ExecutionOperationResult,
};
use garcon_interface::{
    domain_error::as_domain_error,
    errors::{AgentCallError, AgentIntegrationErrorCode},
    execution::{
        AgentPrepareProjectPathUpdateRequest, AgentPreparedProjectPathUpdate,
        AgentProjectPathUpdatePreparation, AgentProjectPathUpdates,
    },
    resources::{AgentResourceScope, ExecutorResult},
    transcript::{AgentChatReference, AgentNativeSessionRef},
};
use garcon_js::{OptionalNullable, json::Opaque};
use garcon_test_doubles::RecordingLogger;
use serde_json::json;
use tokio::{fs, task::LocalSet, time::sleep};

const CHAT: &str = "1783725900000200";
const RECONCILIATION: &str = "Project path decision requires reconciliation";

#[derive(Clone, Copy, PartialEq, Eq)]
enum Fault {
    Renamed,
    Publication,
}

struct Relocation {
    root: PathBuf,
    native: AgentNativeSessionRef,
    calls: RefCell<Vec<&'static str>>,
}

#[async_trait(?Send)]
impl AgentProjectPathUpdatePreparation for Relocation {
    fn native_session(&self) -> OptionalNullable<&AgentNativeSessionRef> {
        OptionalNullable::some(&self.native)
    }

    async fn commit(&self) -> ExecutorResult<()> {
        self.calls.borrow_mut().push("commit");
        Ok(fs::remove_file(self.root.join("source")).await?)
    }

    async fn rollback(&self) -> ExecutorResult<()> {
        self.calls.borrow_mut().push("rollback");
        Ok(fs::remove_file(self.root.join("target")).await?)
    }
}

struct Preparation {
    updates: Rc<dyn AgentProjectPathUpdates>,
    prepared: AgentPreparedProjectPathUpdate,
}

#[async_trait(?Send)]
impl AgentProjectPathUpdatePreparation for Preparation {
    fn native_session(&self) -> OptionalNullable<&AgentNativeSessionRef> {
        let native = &self.prepared.native_session;
        if native.is_absent() {
            OptionalNullable::ABSENT
        } else {
            native.as_option().into()
        }
    }

    async fn commit(&self) -> ExecutorResult<()> {
        self.updates
            .commit(self.prepared.preparation.clone(), None)
            .await
    }

    async fn rollback(&self) -> ExecutorResult<()> {
        self.updates
            .rollback(self.prepared.preparation.clone(), None)
            .await
    }
}

fn request(next_project_path: &str) -> AgentPrepareProjectPathUpdateRequest {
    AgentPrepareProjectPathUpdateRequest {
        chat: AgentChatReference {
            chat_id: CHAT.into(),
            agent_id: "test".into(),
            agent_session_id: Some("native".into()),
            project_path: "source".into(),
            model: "medium".into(),
            native_session: None,
            carry_over_revision: "revision".into(),
            native_seed_receipt: None,
            settings: AgentSettingsEnvelope {
                owner_id: "test".into(),
                schema_version: 1,
                values: Opaque::from_value(json!({})),
            },
        },
        next_project_path: next_project_path.into(),
    }
}

fn new_ids() -> Rc<dyn Fn() -> String> {
    let id = Cell::new(0);
    Rc::new(move || {
        id.update(|id| id + 1);
        id.get().to_string()
    })
}

fn code(result: ExecutorResult<()>) -> AgentIntegrationErrorCode {
    result
        .err()
        .unwrap()
        .downcast_ref::<AgentCallError>()
        .unwrap()
        .code
}

async fn relocation(fault: Fault) {
    let root = tempfile::tempdir().unwrap();
    let source = root.path().join("source");
    let target = root.path().join("target");
    fs::write(&source, b"synthetic").await.unwrap();

    let registry = ChatRegistry::open_with_options(
        root.path(),
        ChatRegistryOptions {
            save_delay: Duration::from_secs(3600),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    let mut chat = NewChatRegistryEntry::new(
        ChatId::parse_str(CHAT).unwrap(),
        "test".into(),
        "medium".into(),
        "source".into(),
        ChatPreambleSelection {
            revision: 0,
            ordered_preamble_ids: vec![],
        },
    );
    chat.entry.agent_session_id = Some("native".into());
    registry.add_chat(chat).unwrap();
    registry.flush().await.unwrap();

    let relocated = AgentNativeSessionRef {
        owner_id: "test".into(),
        schema_version: 1,
        value: Opaque::from_value(json!({"nativePath": "target"})),
    };
    let relocation = Rc::new(Relocation {
        root: root.path().into(),
        native: relocated.clone(),
        calls: RefCell::default(),
    });
    let updates = create_agent_project_path_updates(
        AgentResourceScope {
            executor_id: "local".into(),
            instance_id: "instance".into(),
            integration_id: "test".into(),
        },
        Rc::new({
            let relocation = relocation.clone();
            move |request| {
                let relocation = relocation.clone();
                Box::pin(async move {
                    relocation.calls.borrow_mut().push("prepare");
                    fs::copy(
                        relocation.root.join("source"),
                        relocation.root.join(request.next_project_path),
                    )
                    .await?;
                    let preparation: Rc<dyn AgentProjectPathUpdatePreparation> = relocation;
                    Ok(Some(preparation))
                })
            }
        }),
        new_ids(),
    );
    let preparation: Rc<dyn AgentProjectPathUpdatePreparation> = Rc::new(Preparation {
        updates: updates.clone(),
        prepared: updates
            .prepare(request("target"), None)
            .await
            .unwrap()
            .unwrap(),
    });
    let chat_id = ChatId::parse_str(CHAT).unwrap();
    let logger = RecordingLogger::default();
    let prepared: ExecutionOperationResult<_> = Ok(Some(preparation.clone()));
    let publication_failed = Rc::new(Cell::new(true));
    let result = run_project_path_update_transaction(
        ProjectPathTransaction {
            chat_id: &chat_id,
            agent_id: "test",
            fallback_native_session: OptionalNullable::ABSENT,
            logger: &logger,
        },
        future::ready(prepared),
        async |native| {
            let _fault = (fault == Fault::Renamed).then(|| fail_directory_sync(root.path()));
            registry
                .update_project_path_with_confirmation(
                    CHAT,
                    ChatRegistryProjectPathUpdate {
                        path: ChatProjectPathUpdatedPayload {
                            chat_id: CHAT.into(),
                            project_path: "target".into(),
                            effective_project_key: "target".into(),
                            previous_project_path: "source".into(),
                        },
                        native_session: native,
                    },
                    None,
                    Some(ProjectPathConfirmation {
                        prepared: true,
                        review: None,
                        ledger: None,
                        check_worker: Rc::new(|_| Ok(())),
                        publish: Rc::new({
                            let fail = publication_failed.clone();
                            move |_| {
                                if fail.get() {
                                    return Err("synthetic delayed publication failure".into());
                                }
                                Ok(())
                            }
                        }),
                    }),
                )
                .await
        },
        |updated, publish_session| {
            relocation.calls.borrow_mut().push("publish");
            assert!(publish_session);
            assert_eq!(updated.entry.project_path, "target");
            assert_eq!(updated.entry.native_session.as_ref(), Some(&relocated));
            if fault == Fault::Publication {
                return Err("synthetic session publication failure".into());
            }
            Ok(())
        },
    )
    .await;
    let error = result.unwrap_err();
    assert_eq!(
        as_domain_error(error.as_ref()).unwrap().code,
        ErrorCode::PROJECT_PATH_UPDATE_OUTCOME_UNKNOWN
    );
    assert_eq!(
        error.to_string(),
        match fault {
            Fault::Renamed => "Project path durability unconfirmed",
            Fault::Publication => "Project path saved but session publication failed",
        }
    );
    let expected: &[&str] = match fault {
        Fault::Renamed => &["prepare"],
        Fault::Publication => &["prepare", "publish"],
    };
    assert_eq!(*relocation.calls.borrow(), expected);
    assert!(source.is_file() && target.is_file());
    let live = registry.get_chat(CHAT).unwrap();
    assert_eq!(live.project_path, "target");
    assert_eq!(live.native_session.as_ref(), Some(&relocated));
    assert_eq!(
        registry.chat_mutation_durability(CHAT),
        match fault {
            Fault::Renamed => ChatMutationDurability::Unknown,
            Fault::Publication => ChatMutationDurability::Confirmed,
        }
    );
    let reopened = ChatRegistry::open(root.path()).await.unwrap();
    assert_eq!(reopened.get_chat(CHAT).unwrap().project_path, "target");
    assert_eq!(
        reopened.get_chat(CHAT).unwrap().native_session,
        Some(relocated)
    );
    assert!(target.is_file());
    if fault == Fault::Renamed {
        let wakes = Rc::new(Cell::new(0));
        let _listener = registry.subscribe(Rc::new({
            let wakes = wakes.clone();
            move |event| {
                if matches!(
                    event,
                    garcon_chats::store::RegistryEvent::ChatDurabilityConfirmed(_)
                ) {
                    wakes.set(wakes.get() + 1);
                }
                Ok(())
            }
        }));
        registry.flush().await.unwrap();
        assert_eq!(wakes.get(), 0);
        assert_eq!(
            registry.chat_mutation_durability(CHAT),
            ChatMutationDurability::Unknown
        );
        assert!(registry.chat_ownership(CHAT, "local").is_none());
        publication_failed.set(false);
        assert_eq!(
            registry
                .reconcile_project_move(CHAT, "source", "target", None)
                .await,
            Some(ProjectMoveRetry::CleanupUnknown)
        );
        assert_eq!(wakes.get(), 1);
        assert!(registry.chat_ownership(CHAT, "local").is_some());
    }
    let refused = updates.prepare(request("other"), None).await.unwrap_err();
    assert_eq!(refused.to_string(), RECONCILIATION);
    assert_eq!(
        refused.downcast_ref::<AgentCallError>().unwrap().code,
        AgentIntegrationErrorCode::SESSION_BUSY
    );
    assert!(!root.path().join("other").exists());
    sleep(Duration::from_secs(31)).await;
    assert_eq!(
        code(preparation.commit().await),
        AgentIntegrationErrorCode::STALE_RESOURCE
    );
    assert_eq!(
        code(preparation.rollback().await),
        AgentIntegrationErrorCode::STALE_RESOURCE
    );
    assert_eq!(*relocation.calls.borrow(), expected);
    assert!(source.is_file() && target.is_file());
    assert_eq!(
        updates
            .prepare(request("other"), None)
            .await
            .unwrap_err()
            .to_string(),
        RECONCILIATION
    );
}

#[tokio::test(start_paused = true)]
async fn a_renamed_registry_write_keeps_both_native_copies_and_the_chat_blocked() {
    LocalSet::new().run_until(relocation(Fault::Renamed)).await;
}

#[tokio::test(start_paused = true)]
async fn a_failed_session_fact_publication_keeps_both_native_copies_and_the_chat_blocked() {
    LocalSet::new()
        .run_until(relocation(Fault::Publication))
        .await;
}
