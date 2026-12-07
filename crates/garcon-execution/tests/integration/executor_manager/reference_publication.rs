//! Executor removal against synchronous and durable chat registry publication.

use std::{cell::Cell, path::Path, rc::Rc, time::Duration};

use async_trait::async_trait;
use garcon_base::{domain_error::as_domain_error, json_file_store::JsonFileStore};
use garcon_chats::{
    registry_contracts::ChatRegistrySnapshot,
    store::{
        ChatRegistry, ChatRegistryOptions, ChatRemovalReason, NewChatRegistryEntry, RegistryError,
        RegistryWriteFailure, RegistryWriter,
    },
};
use garcon_contract::{chat_id::ChatId, error_codes::ErrorCode, preambles::ChatPreambleSelection};
use garcon_js::OptionalNullable;
use garcon_remote_client::executor_manager::{ExecutorConfigGuards, ExecutorManager};
use tokio::{sync::oneshot, task::LocalSet, time::timeout};

use garcon_remote_client::executor_manager_fixture::{ID, fixture};

const CHAT: &str = "1767225600000001";

#[path = "reference_publication/boundaries.rs"]
mod boundaries;

#[derive(Clone, Copy)]
enum Outcome {
    Confirmed,
    Rejected,
    Uncertain,
}

struct HeldWrite {
    entered: oneshot::Sender<()>,
    release: oneshot::Receiver<()>,
    outcome: Outcome,
}

#[derive(Default)]
struct Writer {
    disk: JsonFileStore,
    next: Cell<Option<HeldWrite>>,
}

impl Writer {
    fn hold(&self, outcome: Outcome) -> (oneshot::Receiver<()>, oneshot::Sender<()>) {
        let (entered, reached) = oneshot::channel();
        let (resume, release) = oneshot::channel();
        assert!(
            self.next
                .replace(Some(HeldWrite {
                    entered,
                    release,
                    outcome
                }))
                .is_none()
        );
        (reached, resume)
    }
}

#[async_trait(?Send)]
impl RegistryWriter for Writer {
    async fn write(
        &self,
        path: &Path,
        snapshot: &ChatRegistrySnapshot,
    ) -> Result<(), RegistryWriteFailure> {
        let outcome = if let Some(held) = self.next.take() {
            held.entered.send(()).unwrap();
            held.release.await.unwrap();
            held.outcome
        } else {
            Outcome::Confirmed
        };
        if !matches!(outcome, Outcome::Rejected) {
            self.disk.write(path, snapshot).await?;
        }
        match outcome {
            Outcome::Confirmed => Ok(()),
            Outcome::Rejected | Outcome::Uncertain => Err(RegistryWriteFailure {
                renamed: matches!(outcome, Outcome::Uncertain),
                cause: "Synthetic registry write failure".into(),
            }),
        }
    }
}

async fn registry(
    workspace: &Path,
    owner: &ExecutorManager,
    writer: Rc<Writer>,
) -> Rc<ChatRegistry> {
    ChatRegistry::open_with_options(
        workspace,
        ChatRegistryOptions {
            writer,
            save_delay: Duration::from_secs(60),
            retain_executor_references: Some(owner.retain_references()),
            ..Default::default()
        },
    )
    .await
    .unwrap()
}

fn chat(workspace: &Path, executor: Option<&str>) -> NewChatRegistryEntry {
    let mut input = NewChatRegistryEntry::new(
        ChatId::parse_str(CHAT).unwrap(),
        "test".into(),
        "synthetic-model".into(),
        workspace.to_str().unwrap().into(),
        ChatPreambleSelection {
            revision: 0,
            ordered_preamble_ids: Vec::new(),
        },
    );
    if let Some(executor) = executor {
        input.entry.executor_id = OptionalNullable::some(executor.into());
    }
    input
}

async fn assert_removal_blocked(manager: &Rc<ExecutorManager>) {
    let error = manager.remove(ID.into(), None).await.unwrap_err();
    assert_eq!(
        as_domain_error(error.as_ref()).unwrap().code,
        ErrorCode::EXECUTOR_IN_USE
    );
}

#[tokio::test]
async fn compensating_chat_removal_retains_the_executor_until_a_confirmed_write() {
    LocalSet::new()
        .run_until(timeout(Duration::from_secs(10), async {
            for outcome in [Outcome::Confirmed, Outcome::Rejected, Outcome::Uncertain] {
                let (root, manager, _remote) = fixture().await;
                let writer = Rc::new(Writer::default());
                let registry = registry(root.path(), &manager, writer.clone()).await;
                registry.add_chat(chat(root.path(), Some(ID))).unwrap();
                registry.flush().await.unwrap();
                registry
                    .remove_chat(CHAT, ChatRemovalReason::StartCompensation)
                    .unwrap();
                assert_removal_blocked(&manager).await;
                let before = ChatRegistry::open(root.path()).await.unwrap();
                assert_eq!(
                    before.get_chat(CHAT).unwrap().executor_id.as_deref(),
                    Some(ID)
                );

                let (entered, release) = writer.hold(outcome);
                let pending = tokio::task::spawn_local({
                    let registry = registry.clone();
                    async move { registry.flush().await }
                });
                entered.await.unwrap();
                assert_removal_blocked(&manager).await;
                release.send(()).unwrap();
                let written = pending.await.unwrap();
                if !matches!(outcome, Outcome::Confirmed) {
                    let Err(RegistryError::Write(error)) = written else {
                        panic!("expected a registry write failure");
                    };
                    assert_eq!(error.renamed, matches!(outcome, Outcome::Uncertain));
                    assert_removal_blocked(&manager).await;
                    registry.flush().await.unwrap();
                } else {
                    written.unwrap();
                }
                manager.remove(ID.into(), None).await.unwrap();
                assert!(
                    ChatRegistry::open(root.path())
                        .await
                        .unwrap()
                        .get_chat(CHAT)
                        .is_none()
                );
                registry.drain().await;
                manager.dispose().await.unwrap();
            }
        }))
        .await
        .unwrap();
}

#[tokio::test]
async fn a_write_captured_before_chat_removal_cannot_release_the_removed_executor() {
    LocalSet::new()
        .run_until(timeout(Duration::from_secs(10), async {
            let (root, manager, _remote) = fixture().await;
            let writer = Rc::new(Writer::default());
            let registry = registry(root.path(), &manager, writer.clone()).await;
            registry.add_chat(chat(root.path(), Some(ID))).unwrap();
            registry.flush().await.unwrap();
            let (entered, release) = writer.hold(Outcome::Confirmed);
            let pending = tokio::task::spawn_local({
                let registry = registry.clone();
                async move { registry.flush().await }
            });
            entered.await.unwrap();
            registry
                .remove_chat(CHAT, ChatRemovalReason::StartCompensation)
                .unwrap();
            release.send(()).unwrap();
            pending.await.unwrap().unwrap();
            assert_removal_blocked(&manager).await;
            registry.flush().await.unwrap();
            manager.remove(ID.into(), None).await.unwrap();
            registry.drain().await;
            manager.dispose().await.unwrap();
        }))
        .await
        .unwrap();
}

#[tokio::test]
async fn chat_creation_rechecks_configuration_at_synchronous_registry_publication() {
    LocalSet::new()
        .run_until(async {
            let (root, manager, _remote) = fixture().await;
            let registry = registry(root.path(), &manager, Rc::new(Writer::default())).await;
            manager.set_guards(ExecutorConfigGuards {
                assert_removable: Rc::new({
                    let workspace = root.path().to_owned();
                    let registry = registry.clone();
                    move |id| {
                        let error = registry.add_chat(chat(&workspace, Some(id))).unwrap_err();
                        let RegistryError::Reference(cause) = error else {
                            panic!("expected a reference validation error, got {error}");
                        };
                        assert_eq!(
                            as_domain_error(cause.as_ref()).unwrap().code,
                            ErrorCode::EXECUTOR_IN_USE
                        );
                        assert!(registry.get_chat(CHAT).is_none());
                        registry.add_chat(chat(&workspace, None)).unwrap();
                        Ok(())
                    }
                }),
                ..ExecutorConfigGuards::default()
            });
            manager.remove(ID.into(), None).await.unwrap();
            assert!(registry.get_chat(CHAT).unwrap().executor_id.is_absent());
            registry.flush().await.unwrap();
            registry.drain().await;
            manager.dispose().await.unwrap();
        })
        .await;
}
