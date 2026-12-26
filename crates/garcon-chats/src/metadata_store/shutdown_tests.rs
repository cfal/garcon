use garcon_base::json_file_store::testing::hold_rename;
use garcon_contract::preambles::ChatPreambleSelection;
use tokio::{
    task::LocalSet,
    time::{Instant, timeout},
};

use super::*;
use crate::store::NewChatRegistryEntry;

struct HeldPreview(RefCell<Option<(oneshot::Sender<()>, oneshot::Receiver<()>)>>);

impl MetadataTranscriptSource for HeldPreview {
    fn pin_preview(&self, _: &ChatId) -> Option<PreviewAdmission> {
        let (entered, release) = self.0.borrow_mut().take()?;
        Some(Box::pin(async move {
            entered.send(()).unwrap();
            release.await.unwrap();
            Ok(None)
        }))
    }

    fn existing_view_id(&self, _: &ChatId) -> Result<Option<String>, BoxError> {
        Ok(None)
    }

    fn existing_preview(
        &self,
        _: &ChatRegistryEntry,
        _: &ChatId,
    ) -> Result<Option<ExistingTranscriptPreview>, BoxError> {
        Ok(None)
    }
}

#[tokio::test]
async fn reports_the_await_holding_metadata_shutdown() {
    const WAIT: Duration = Duration::from_secs(10);
    use ShutdownFlushPhase::*;

    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let registry = ChatRegistry::open(root.path()).await.unwrap();
            let chat = ChatId::parse_str("1787000000000001").unwrap();
            registry
                .add_chat(NewChatRegistryEntry::new(
                    chat.clone(),
                    "codex".into(),
                    "fixture-model".into(),
                    "/fixture".into(),
                    ChatPreambleSelection { revision: 0, ordered_preamble_ids: vec![] },
                ))
                .unwrap();
            registry.flush().await.unwrap();
            let (entered, reached) = oneshot::channel();
            let (release, held) = oneshot::channel();
            let path = root.path().join(METADATA_FILE);
            let index = MetadataIndex::open(
                registry,
                Rc::new(HeldPreview(RefCell::new(Some((entered, held))))),
                MetadataIndexOptions {
                    path: Some(path.clone()),
                    save_delay: Duration::ZERO,
                    ..Default::default()
                },
            )
            .await;
            let repair = tokio::task::spawn_local({
                let index = index.clone();
                async move { index.repair().await }
            });
            timeout(WAIT, reached).await.unwrap().unwrap();
            let first_rename = hold_rename(&path, 0);
            index.add_new_chat_metadata(&chat, "Synthetic preview").unwrap();
            timeout(WAIT, first_rename.entered).await.unwrap().unwrap();

            let progress = ShutdownFlushProgress::new(WritingFinalSnapshot);
            let mut close = pin!(index.close_for_shutdown(&progress));
            assert!(futures::poll!(&mut close).is_pending());
            assert_eq!(progress.sample(Instant::now()).phase, JoiningMetadataClose);
            release.send(()).unwrap();
            timeout(WAIT, close).await.unwrap();
            repair.await.unwrap();

            let mut lock = pin!(index.write_lock.lock());
            assert!(futures::poll!(&mut lock).is_pending());
            let mut flush = pin!(index.flush_on_shutdown(&progress));
            assert!(futures::poll!(&mut flush).is_pending());
            assert_eq!(progress.sample(Instant::now()).phase, DrainingSaves);
            first_rename.release.send(Ok(())).unwrap();
            let guard = timeout(WAIT, lock).await.unwrap();

            assert!(futures::poll!(&mut flush).is_pending());
            assert_eq!(progress.sample(Instant::now()).phase, TakingWriteLock);
            let final_rename = hold_rename(&path, 0);
            drop(guard);
            tokio::select! {
                result = &mut flush => panic!("metadata flush finished before snapshot rename: {result:?}"),
                entered = timeout(WAIT, final_rename.entered) => entered.unwrap().unwrap(),
            }
            let sample = progress.sample(Instant::now());
            assert_eq!(sample.phase, WritingFinalSnapshot);
            assert_eq!(sample.stage, "rename_wait");
            final_rename.release.send(Ok(())).unwrap();
            timeout(WAIT, flush).await.unwrap().unwrap();
        })
        .await;
}

#[tokio::test]
async fn workflow_metadata_is_separate_from_chat_previews_and_pruned_on_detach() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let registry = ChatRegistry::open(root.path()).await.unwrap();
            let id = ChatId::parse_str("1787000000000001").unwrap();
            registry
                .register_workflow_run(
                    id.clone(),
                    crate::registry_contracts::WorkflowRunEntry {
                        parent_chat_id: None,
                        definition_id: Some("definition".into()),
                        project_path: "/fixture".into(),
                        executor_id: "local".into(),
                        title: "Example".into(),
                    },
                )
                .await
                .unwrap();
            let path = root.path().join(METADATA_FILE);
            let index = MetadataIndex::open(
                registry.clone(),
                Rc::new(HeldPreview(RefCell::new(None))),
                MetadataIndexOptions {
                    path: Some(path.clone()),
                    ..Default::default()
                },
            )
            .await;
            let entry = WorkflowMetadata {
                updated_at: "2027-01-01T00:00:00.000Z".into(),
                journal_version: garcon_contract::js_safe_u64::JsSafeU64::new(2).unwrap(),
                status: garcon_contract::workflows::WorkflowRunStatus::Completed,
            };
            index.record_workflow(&id, entry.clone());
            index.record_workflow(
                &id,
                WorkflowMetadata {
                    journal_version: garcon_contract::js_safe_u64::JsSafeU64::ONE,
                    status: garcon_contract::workflows::WorkflowRunStatus::Running,
                    ..entry.clone()
                },
            );
            index.flush().await.unwrap();
            let snapshot = load_persisted(Some(&path)).await;
            assert_eq!(snapshot.workflows[&id], entry);
            let metadata = index.validated_metadata();
            let compare = crate::chat_order_ranking::build_entry_order_comparator(
                garcon_contract::chat_order_sort::ChatOrderSortKey::Activity,
                &metadata,
            );
            assert!(compare(&id, "1787000010000001") < 0.0);
            assert!(snapshot.chats.is_empty());
            registry.remove_workflow_run(&id).await.unwrap();
            index.remove_workflow(&id);
            index.flush().await.unwrap();
            assert!(load_persisted(Some(&path)).await.workflows.is_empty());
        })
        .await;
}
