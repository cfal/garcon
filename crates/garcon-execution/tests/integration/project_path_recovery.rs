use std::{cell::RefCell, path::PathBuf, rc::Rc};

use async_trait::async_trait;
use garcon_base::log::create_logger;
use garcon_chats::store::{ChatMutationDurability, ChatRegistryProjectPathUpdate};
use garcon_contract::{
    chat_id::ChatId, chat_modes::PermissionMode, error_codes::ErrorCode,
    executors::LOCAL_EXECUTOR_ID, ws_events::ChatProjectPathUpdatedPayload,
};
use garcon_execution::{
    project_path_update_transaction::{
        ProjectPathTransaction, run_project_path_update_transaction,
    },
    types::ExecutionOperationResult,
};
use garcon_interface::{
    domain_error::as_domain_error, execution::AgentProjectPathUpdatePreparation,
    transcript::AgentNativeSessionRef,
};
use garcon_js::OptionalNullable;
use tokio::fs;

use crate::registry_outcomes::{ID, Race, RaceOutcome, Store, run_case};
use Race::{EarlierFlush, Metadata, Rejected, Renamed, Replacement};

struct Move {
    root: PathBuf,
    calls: RefCell<Vec<&'static str>>,
}

#[async_trait(?Send)]
impl AgentProjectPathUpdatePreparation for Move {
    fn native_session(&self) -> OptionalNullable<&AgentNativeSessionRef> {
        OptionalNullable::ABSENT
    }

    async fn commit(&self) -> ExecutionOperationResult<()> {
        self.calls.borrow_mut().push("commit");
        Ok(fs::remove_file(self.root.join("source")).await?)
    }

    async fn rollback(&self) -> ExecutionOperationResult<()> {
        self.calls.borrow_mut().push("rollback");
        Ok(fs::remove_file(self.root.join("target")).await?)
    }
}

async fn relocation(race: Race) {
    let store = Store::new(PermissionMode::BypassPermissions).await;
    let root = store.root.path();
    let original = store
        .registry
        .chat_ownership(ID, LOCAL_EXECUTOR_ID)
        .unwrap();
    fs::write(root.join("source"), b"synthetic").await.unwrap();
    let id = ChatId::parse_str(ID).unwrap();
    let logger = create_logger("relocation");
    let movement = Rc::new(Move {
        root: root.into(),
        calls: RefCell::default(),
    });
    let preparation: Rc<dyn AgentProjectPathUpdatePreparation> = movement.clone();
    fs::copy(root.join("source"), root.join("target"))
        .await
        .unwrap();
    let operation = run_project_path_update_transaction(
        ProjectPathTransaction {
            chat_id: &id,
            agent_id: "test",
            fallback_native_session: OptionalNullable::ABSENT,
            logger: &logger,
        },
        async { Ok(Some(preparation)) },
        async |native_session| {
            store
                .registry
                .update_project_path_outcome(
                    ID,
                    ChatRegistryProjectPathUpdate {
                        native_session,
                        path: ChatProjectPathUpdatedPayload {
                            chat_id: ID.into(),
                            previous_project_path: "source".into(),
                            project_path: "target".into(),
                            effective_project_key: "target".into(),
                        },
                    },
                    Some(PermissionMode::Default),
                )
                .await
        },
        |_, _| {
            movement.calls.borrow_mut().push("publish");
            Ok(())
        },
    );
    let checked = async {
        let result = operation.await;
        if matches!(race, Renamed | Replacement)
            && let Err(error) = &result
        {
            assert_eq!(
                as_domain_error(error.as_ref()).unwrap().code,
                ErrorCode::PROJECT_PATH_UPDATE_OUTCOME_UNKNOWN
            );
        }
        result
    };
    let RaceOutcome {
        success,
        successor_path,
    } = store.race(race, checked, || {}).await;
    if !success || race == Renamed {
        let failed = store.writer.failed_snapshot.borrow();
        let candidate = failed.as_ref().unwrap();
        assert_eq!(candidate.project_path, "target");
        assert_eq!(candidate.permission_mode, PermissionMode::Default);
    }
    let installed = store.writer.installed.borrow().clone();
    let confirmed = installed
        .as_ref()
        .is_some_and(|entry| entry.project_path == "target");
    let files = || (root.join("source").is_file(), root.join("target").is_file());
    let before = files();
    let calls = movement.calls.borrow().clone();
    let durability = store.registry.chat_mutation_durability(ID);
    let owner = store.registry.chat_ownership(ID, LOCAL_EXECUTOR_ID);
    let (live, disk, reopened) = store.snapshots(race).await;
    assert_eq!(files(), before);
    assert_eq!(*movement.calls.borrow(), calls);
    assert_eq!(
        disk.project_path,
        if confirmed || race == Renamed {
            "target"
        } else {
            "source"
        }
    );
    for entry in [&disk, &live, &reopened] {
        let expected = match (
            entry.agent_ownership_epoch.as_str(),
            entry.project_path.as_str(),
        ) {
            ("owner", "source") => PermissionMode::BypassPermissions,
            ("owner", "target") => PermissionMode::Default,
            ("successor", _) => PermissionMode::Plan,
            _ => panic!("unexpected binding in {race:?}"),
        };
        assert_eq!(entry.permission_mode, expected);
    }
    if race == Replacement {
        let path = successor_path.unwrap();
        assert_eq!(live.project_path, path);
        assert_eq!(reopened.project_path, path);
    }
    if matches!(race, Rejected | Metadata) || (race == EarlierFlush && !confirmed) {
        assert!(!success && !confirmed);
        assert_eq!(disk.project_path, "source");
        assert_eq!(live.project_path, "source");
        assert_eq!(reopened.project_path, "source");
        assert_eq!(calls, ["rollback"]);
        assert_eq!(before, (true, false));
        return;
    }
    for entry in [&disk, &live, &reopened] {
        assert!(
            root.join(&entry.project_path).is_file(),
            "{race:?} lost {}",
            entry.project_path
        );
    }
    if race == Renamed || (race == EarlierFlush && confirmed) {
        assert_eq!(live.project_path, "target");
        assert_eq!(reopened.project_path, "target");
    }
    if race == Renamed && !confirmed {
        assert_eq!(durability, ChatMutationDurability::Unknown);
        assert!(owner.is_none());
        let current = store
            .registry
            .chat_ownership(ID, LOCAL_EXECUTOR_ID)
            .unwrap();
        assert_ne!(current, original);
    } else if confirmed {
        assert_eq!(durability, ChatMutationDurability::Confirmed);
    }
    if success {
        assert!(confirmed && live.project_path == "target");
        assert_eq!(calls, ["publish", "commit"]);
        assert_eq!(before, (false, true));
    } else {
        assert!(calls.is_empty());
        assert_eq!(before, (true, true));
    }
}

#[tokio::test]
async fn path_rejected() {
    run_case(relocation(Rejected)).await;
}

#[tokio::test]
async fn path_prior_writer() {
    run_case(relocation(EarlierFlush)).await;
}

#[tokio::test]
async fn path_metadata() {
    run_case(relocation(Metadata)).await;
}

#[tokio::test]
async fn path_replacement() {
    run_case(relocation(Replacement)).await;
}

#[tokio::test]
async fn path_renamed() {
    run_case(relocation(Renamed)).await;
}
