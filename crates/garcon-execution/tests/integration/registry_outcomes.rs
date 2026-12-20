use std::{
    cell::{Cell, RefCell},
    io,
    path::Path,
    rc::Rc,
    time::Duration,
};

use async_trait::async_trait;
use garcon_base::{
    event_loop::spawn_started,
    json_file_store::{JsonFileStore, testing::fail_directory_sync},
};
use garcon_chats::{
    registry_contracts::{ChatRegistryEntry, ChatRegistrySnapshot},
    store::{
        ChatMutationDurability, ChatRegistry, ChatRegistryOptions, ChatRegistryPatch,
        NewChatRegistryEntry, RegistryError, RegistryWriteFailure, RegistryWriter,
    },
};
use garcon_contract::{
    chat_id::ChatId, chat_modes::PermissionMode, error_codes::ErrorCode,
    preambles::ChatPreambleSelection,
};
use garcon_execution::types::ExecutionOperationResult;
use garcon_interface::domain_error::as_domain_error;
use tokio::{sync::Notify, task::LocalSet};

pub(super) async fn run_case(operation: impl Future<Output = ()>) {
    LocalSet::new()
        .run_until(tokio::time::timeout(Duration::from_secs(15), operation))
        .await
        .unwrap();
}

pub(super) const ID: &str = "1783725900000200";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Race {
    Saved,
    Rejected,
    EarlierFlush,
    Metadata,
    Replacement,
    Renamed,
}

#[derive(Default)]
pub(super) struct Writer {
    pub(super) hold: Cell<bool>,
    pub(super) entered: Notify,
    pub(super) release: Notify,
    pub(super) failure: Cell<Option<Race>>,
    pub(super) installed: RefCell<Option<ChatRegistryEntry>>,
    pub(super) bypass_dispatches: RefCell<Vec<(PermissionMode, bool)>>,
    pub(super) injected: Cell<Option<bool>>,
    pub(super) failed_snapshot: RefCell<Option<ChatRegistryEntry>>,
}

#[async_trait(?Send)]
impl RegistryWriter for Writer {
    async fn write(
        &self,
        path: &Path,
        snapshot: &ChatRegistrySnapshot,
    ) -> Result<(), RegistryWriteFailure> {
        let failure = self.failure.take();
        if self.hold.take() {
            self.entered.notify_one();
            self.release.notified().await;
        }
        let entry = snapshot.lookup(ID).unwrap().1;
        let result = match failure {
            Some(Race::Renamed) => {
                let _fault = fail_directory_sync(path.parent().unwrap());
                RegistryWriter::write(&JsonFileStore::default(), path, snapshot).await
            }
            Some(_) => Err(RegistryWriteFailure::new(
                false,
                Box::new(io::Error::other("before rename")),
            )),
            None => RegistryWriter::write(&JsonFileStore::default(), path, snapshot).await,
        };
        match &result {
            Ok(()) => {
                self.installed.replace(Some(entry.clone()));
            }
            Err(error) => {
                assert_eq!(error.renamed, failure == Some(Race::Renamed));
                assert!(failure.is_some());
                if error.renamed {
                    self.installed.take();
                }
                self.failed_snapshot.replace(Some(entry.clone()));
                self.injected.set(Some(error.renamed));
            }
        }
        result
    }
}

pub(super) struct Store {
    pub(super) root: tempfile::TempDir,
    pub(super) registry: Rc<ChatRegistry>,
    pub(super) writer: Rc<Writer>,
}

impl Store {
    pub(super) async fn new(mode: PermissionMode) -> Self {
        let root = tempfile::tempdir().unwrap();
        let writer = Rc::new(Writer::default());
        let registry = ChatRegistry::open_with_options(
            root.path(),
            ChatRegistryOptions {
                writer: writer.clone(),
                save_delay: Duration::from_secs(3600),
                ..Default::default()
            },
        )
        .await
        .unwrap();
        let mut chat = NewChatRegistryEntry::new(
            ChatId::parse_str(ID).unwrap(),
            "test".into(),
            "medium".into(),
            "source".into(),
            ChatPreambleSelection {
                revision: 0,
                ordered_preamble_ids: vec![],
            },
        );
        chat.entry.agent_session_id = Some("native".into());
        chat.entry.agent_ownership_epoch = "owner".into();
        chat.entry.permission_mode = mode;
        registry.add_chat(chat).unwrap();
        registry.flush().await.unwrap();
        Self {
            root,
            registry,
            writer,
        }
    }

    pub(super) fn live(&self) -> ChatRegistryEntry {
        self.registry.get_chat(ID).unwrap()
    }

    pub(super) async fn disk(&self) -> ChatRegistryEntry {
        ChatRegistry::open(self.root.path())
            .await
            .unwrap()
            .get_chat(ID)
            .unwrap()
    }

    pub(super) async fn race<T: std::fmt::Debug>(
        &self,
        race: Race,
        operation: impl Future<Output = ExecutionOperationResult<T>>,
        held: impl FnOnce(),
    ) -> RaceOutcome {
        let registry = &self.registry;
        let writer = &self.writer;
        writer.hold.set(true);
        let flush = || {
            let registry = registry.clone();
            spawn_started(async move { registry.flush().await })
        };
        let earlier = if race == Race::EarlierFlush {
            let mut first = flush();
            tokio::select! {
                () = writer.entered.notified() => {},
                result = &mut first => panic!("first flush exited before gate {result:?}"),
            }
            Some((first, flush()))
        } else {
            None
        };
        if earlier.is_none() {
            writer.failure.set(Some(race));
        }
        let mut operation = std::pin::pin!(operation);
        if let std::task::Poll::Ready(result) = futures::poll!(&mut operation) {
            panic!("operation ended before writer {result:?}");
        }
        if earlier.is_some() {
            writer.hold.set(true);
            writer.release.notify_one();
        }
        tokio::select! {
            () = writer.entered.notified() => {},
            result = &mut operation => panic!("operation ended before held snapshot {result:?}"),
        }
        if earlier.is_some() {
            writer.failure.set(Some(race));
        }
        held();
        let mut successor_path = None;
        if matches!(race, Race::Metadata | Race::Replacement) {
            let patch = if race == Race::Metadata {
                ChatRegistryPatch {
                    tags: Some(vec!["later".into()]),
                    ..Default::default()
                }
            } else {
                ChatRegistryPatch {
                    agent_session_id: Some(Some("replacement".into())),
                    agent_ownership_epoch: Some("successor".into()),
                    permission_mode: Some(PermissionMode::Plan),
                    native_session: Some(None),
                    ..Default::default()
                }
            };
            let updated = registry.update_chat(ID, patch).unwrap().unwrap();
            if race == Race::Replacement {
                successor_path = Some(updated.entry.project_path);
            }
        }
        writer.release.notify_one();
        if let Some((first, second)) = earlier {
            first.await.unwrap().unwrap();
            second.await.unwrap().unwrap();
        }
        let result = operation.await;
        if let Err(error) = &result {
            assert_eq!(writer.injected.get(), Some(race == Race::Renamed));
            let failed = writer.failed_snapshot.borrow();
            let candidate = failed.as_ref().unwrap();
            assert_eq!(candidate.agent_session_id.as_deref(), Some("native"));
            assert_eq!(candidate.agent_ownership_epoch, "owner");
            assert_failure_phase(error.as_ref(), race, candidate);
        } else if race == Race::Renamed {
            assert_eq!(writer.injected.get(), Some(true));
        } else {
            assert_eq!(race, Race::EarlierFlush);
            writer.failure.set(None);
        }
        RaceOutcome {
            success: result.is_ok(),
            successor_path,
        }
    }

    pub(super) async fn snapshots(
        &self,
        race: Race,
    ) -> (ChatRegistryEntry, ChatRegistryEntry, ChatRegistryEntry) {
        let live = self.live();
        let disk = self.disk().await;
        self.registry.flush().await.unwrap();
        let reopened = self.disk().await;
        let settled = self.live();
        assert_eq!(settled.project_path, reopened.project_path);
        assert_eq!(settled.permission_mode, reopened.permission_mode);
        assert_eq!(settled.agent_session_id, reopened.agent_session_id);
        assert_eq!(
            settled.agent_ownership_epoch,
            reopened.agent_ownership_epoch
        );
        assert_eq!(
            self.registry.chat_mutation_durability(ID),
            ChatMutationDurability::Confirmed
        );
        if race != Race::Renamed {
            assert_eq!(reopened.project_path, live.project_path);
            assert_eq!(reopened.permission_mode, live.permission_mode);
        }
        assert_eq!(reopened.agent_session_id, live.agent_session_id);
        assert_eq!(reopened.agent_ownership_epoch, live.agent_ownership_epoch);
        assert_eq!(disk.agent_session_id.as_deref(), Some("native"));
        assert_eq!(disk.agent_ownership_epoch, "owner");
        if race == Race::Metadata {
            assert_eq!(live.tags, ["later"]);
            assert_eq!(reopened.tags, ["later"]);
        }
        if race == Race::Replacement {
            assert_eq!(reopened.agent_session_id.as_deref(), Some("replacement"));
            assert_eq!(reopened.agent_ownership_epoch, "successor");
            assert_eq!(reopened.permission_mode, PermissionMode::Plan);
        } else {
            assert_eq!(live.agent_session_id.as_deref(), Some("native"));
            assert_eq!(live.agent_ownership_epoch, "owner");
        }
        (live, disk, reopened)
    }
}

pub(super) struct RaceOutcome {
    pub(super) success: bool,
    pub(super) successor_path: Option<String>,
}

fn assert_failure_phase(
    error: &(dyn std::error::Error + 'static),
    race: Race,
    candidate: &ChatRegistryEntry,
) {
    let mut cause = Some(error);
    while let Some(current) = cause {
        if let Some(RegistryError::Write(write)) = current.downcast_ref::<RegistryError>() {
            assert_eq!(write.renamed, race == Race::Renamed);
            return;
        }
        if let Some(write) = current.downcast_ref::<RegistryWriteFailure>() {
            assert_eq!(write.renamed, race == Race::Renamed);
            return;
        }
        if race == Race::Renamed
            && matches!(
                current.downcast_ref::<RegistryError>(),
                Some(RegistryError::DurabilityUnknown(id)) if id.as_str() == ID
            )
        {
            return;
        }
        let domain = match current.downcast_ref::<RegistryError>() {
            Some(RegistryError::Domain(domain)) => Some(domain),
            _ => as_domain_error(current),
        };
        if let Some(domain) = domain
            && ((race == Race::Replacement && domain.code == ErrorCode::STALE_CHAT_OWNERSHIP)
                || (candidate.project_path == "target"
                    && matches!(race, Race::Replacement | Race::Renamed | Race::EarlierFlush)
                    && domain.code == ErrorCode::PROJECT_PATH_UPDATE_OUTCOME_UNKNOWN))
        {
            return;
        }
        cause = current.source();
    }
    panic!("unrelated failure in {race:?}: {error:?}");
}
