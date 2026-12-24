use std::{
    collections::BTreeMap,
    future::Future,
    path::Path,
    rc::Rc,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    time::Duration,
};

use garcon_contract::workflows::{WorkflowBundle, WorkflowSemanticsVersion, workflow_json_digest};
use garcon_js::clock::ManualClock;
use garcon_stores::workflows::{
    WorkflowJournal, WorkflowJournalOptions,
    errors::{WorkflowResult, WorkflowStoreErrorKind},
    records::{DeleteDefinitionRequest, PinnedBundle, PublishRequest, PublishedRevision, Receipt},
    store::WorkflowStoreOptions,
};
use serde_json::json;
use tokio::{runtime::Runtime, task::LocalSet};

struct Harness {
    journal: WorkflowJournal,
    local: LocalSet,
    runtime: Runtime,
}

impl Harness {
    fn open(workspace: &Path) -> Self {
        Self::try_open(workspace, WorkflowStoreOptions::default())
    }

    fn try_open(workspace: &Path, store: WorkflowStoreOptions) -> Self {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .unwrap();
        let local = LocalSet::new();
        let (journal, _opened) = local
            .block_on(
                &runtime,
                WorkflowJournal::open(
                    workspace,
                    WorkflowJournalOptions {
                        clock: Rc::new(ManualClock::new(1_735_776_000_000)),
                        retain_executor_references: None,
                        retain_provider_references: None,
                        store,
                    },
                ),
            )
            .unwrap();
        Self {
            journal,
            local,
            runtime,
        }
    }

    fn block<F: Future>(&self, future: F) -> F::Output {
        self.local.block_on(&self.runtime, future)
    }

    fn close(self) {
        self.block(self.journal.close());
    }
}

fn receipt(operation: &str) -> Receipt {
    Receipt {
        actor: "user-a".into(),
        operation_id: operation.into(),
        intent_digest: workflow_json_digest(json!({ "operation": operation })),
    }
}

fn bundle(source: &str) -> PinnedBundle {
    let bundle = WorkflowBundle {
        run_defaults: None,
        entry: "main.py".into(),
        semantics_version: WorkflowSemanticsVersion::Monty,
        files: BTreeMap::from([("main.py".into(), source.into())]),
    };
    PinnedBundle {
        digest: bundle.digest(),
        bundle,
    }
}

fn publish_request(
    operation: &str,
    definition_id: &str,
    expected_head: Option<u32>,
    source: &str,
) -> PublishRequest {
    PublishRequest {
        receipt: receipt(operation),
        definition_id: definition_id.into(),
        name: "Synthetic".into(),
        expected_head,
        bundle: bundle(source),
    }
}

fn delete_request(
    operation: &str,
    definition_id: &str,
    expected_head: u32,
) -> DeleteDefinitionRequest {
    DeleteDefinitionRequest {
        receipt: receipt(operation),
        definition_id: definition_id.into(),
        expected_head,
    }
}

fn kind<T>(result: WorkflowResult<T>) -> WorkflowStoreErrorKind {
    match result {
        Ok(_) => panic!("expected a refusal"),
        Err(error) => error.kind,
    }
}

#[test]
fn retaining_the_head_fences_only_that_definition_until_release() {
    let workspace = tempfile::tempdir().unwrap();
    let harness = Harness::open(workspace.path());
    let publish = |request: PublishRequest| harness.block(harness.journal.publish(request));
    assert_eq!(
        publish(publish_request("publish-1", "review", None, "one"))
            .unwrap()
            .revision,
        1
    );
    assert_eq!(
        publish(publish_request("publish-2", "review", Some(1), "two"))
            .unwrap()
            .revision,
        2
    );
    let lease = harness
        .block(harness.journal.retain_definition_head("review".into(), 2))
        .unwrap();
    let historical = harness
        .block(harness.journal.published_revision("review".into(), 1))
        .unwrap()
        .unwrap();
    assert_eq!(historical.revision, 1);
    let recorded = harness
        .block(
            harness
                .journal
                .recorded::<PublishedRevision>(receipt("publish-1")),
        )
        .unwrap()
        .unwrap();
    assert_eq!(recorded.revision, 1);
    assert_eq!(
        kind(publish(publish_request(
            "publish-3",
            "review",
            Some(2),
            "three"
        ))),
        WorkflowStoreErrorKind::Conflict
    );
    assert_eq!(
        kind(
            harness.block(harness.journal.delete_definition(delete_request(
                "delete-review",
                "review",
                2
            )))
        ),
        WorkflowStoreErrorKind::Conflict
    );
    assert_eq!(
        publish(publish_request("publish-other", "other", None, "other"))
            .unwrap()
            .revision,
        1
    );
    let other_lease = harness
        .block(harness.journal.retain_definition_head("other".into(), 1))
        .unwrap();
    drop(other_lease);
    let second = harness
        .block(harness.journal.retain_definition_head("review".into(), 2))
        .unwrap();
    drop(second);
    let revisions = harness
        .block(harness.journal.revisions("review".into(), None))
        .unwrap();
    assert_eq!(
        revisions
            .items
            .iter()
            .map(|revision| revision.revision)
            .collect::<Vec<_>>(),
        [2, 1]
    );
    assert_eq!(
        kind(publish(publish_request(
            "publish-3",
            "review",
            Some(2),
            "three"
        ))),
        WorkflowStoreErrorKind::Conflict
    );
    drop(lease);
    let published = publish(publish_request("publish-3", "review", Some(2), "three")).unwrap();
    assert_eq!(published.revision, 3);
    assert_eq!(
        publish(publish_request("publish-3", "review", Some(2), "three"))
            .unwrap()
            .revision,
        3
    );
    harness.close();
}

#[test]
fn an_identical_content_revision_supersedes_the_retained_head() {
    let workspace = tempfile::tempdir().unwrap();
    let harness = Harness::open(workspace.path());
    let publish = |request: PublishRequest| harness.block(harness.journal.publish(request));
    assert_eq!(
        publish(publish_request("publish-1", "review", None, "same"))
            .unwrap()
            .revision,
        1
    );
    assert_eq!(
        publish(publish_request("publish-2", "review", Some(1), "same"))
            .unwrap()
            .revision,
        2
    );
    let revisions = harness
        .block(harness.journal.revisions("review".into(), None))
        .unwrap();
    assert_eq!(revisions.items.len(), 2);
    assert_eq!(
        revisions.items[0].bundle_digest,
        revisions.items[1].bundle_digest
    );
    assert_eq!(
        kind(harness.block(harness.journal.retain_definition_head("review".into(), 1))),
        WorkflowStoreErrorKind::Conflict
    );
    let lease = harness
        .block(harness.journal.retain_definition_head("review".into(), 2))
        .unwrap();
    drop(lease);
    assert_eq!(
        publish(publish_request("publish-3", "review", Some(2), "three"))
            .unwrap()
            .revision,
        3
    );
    harness.close();
}

#[test]
fn missing_and_deleted_definitions_refuse_retention() {
    let workspace = tempfile::tempdir().unwrap();
    let harness = Harness::open(workspace.path());
    assert_eq!(
        kind(harness.block(harness.journal.retain_definition_head("absent".into(), 1))),
        WorkflowStoreErrorKind::Conflict
    );
    harness
        .block(
            harness
                .journal
                .publish(publish_request("publish-1", "review", None, "one")),
        )
        .unwrap();
    let lease = harness
        .block(harness.journal.retain_definition_head("review".into(), 1))
        .unwrap();
    assert_eq!(
        kind(
            harness.block(harness.journal.delete_definition(delete_request(
                "delete-review",
                "review",
                1
            )))
        ),
        WorkflowStoreErrorKind::Conflict
    );
    drop(lease);
    harness
        .block(
            harness
                .journal
                .delete_definition(delete_request("delete-review", "review", 1)),
        )
        .unwrap();
    assert_eq!(
        kind(harness.block(harness.journal.retain_definition_head("review".into(), 1))),
        WorkflowStoreErrorKind::Conflict
    );
    assert_eq!(
        kind(harness.block(harness.journal.publish(publish_request(
            "publish-2",
            "review",
            Some(1),
            "two"
        )))),
        WorkflowStoreErrorKind::Conflict
    );
    harness.close();
}

#[test]
fn pending_publish_and_delete_block_retention_until_completion() {
    let workspace = tempfile::tempdir().unwrap();
    let armed = Arc::new(AtomicBool::new(false));
    let entered = Arc::new(AtomicBool::new(false));
    let (release, gate) = mpsc::channel::<()>();
    let gate = Mutex::new(gate);
    let harness = Harness::try_open(
        workspace.path(),
        WorkflowStoreOptions {
            before_commit: Some(Box::new({
                let (armed, entered) = (armed.clone(), entered.clone());
                move || {
                    if armed.load(Ordering::SeqCst) {
                        entered.store(true, Ordering::SeqCst);
                        let _ = gate
                            .lock()
                            .map(|gate| gate.recv_timeout(Duration::from_secs(30)));
                    }
                    Ok(())
                }
            })),
            ..WorkflowStoreOptions::default()
        },
    );
    harness
        .block(
            harness
                .journal
                .publish(publish_request("publish-1", "review", None, "one")),
        )
        .unwrap();
    armed.store(true, Ordering::SeqCst);
    let retained = harness.block(async {
        let publish =
            harness
                .journal
                .publish(publish_request("publish-2", "review", Some(1), "two"));
        let probe = async {
            while !entered.load(Ordering::SeqCst) {
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
            let retained = harness
                .journal
                .retain_definition_head("review".into(), 2)
                .await;
            let _ = release.send(());
            kind(retained)
        };
        let (published, retained) = tokio::join!(publish, probe);
        assert_eq!(published.unwrap().revision, 2);
        retained
    });
    assert_eq!(retained, WorkflowStoreErrorKind::Conflict);
    entered.store(false, Ordering::SeqCst);
    let (released, deleted) = harness.block(async {
        let delete =
            harness
                .journal
                .delete_definition(delete_request("delete-review", "review", 2));
        let probe = async {
            while !entered.load(Ordering::SeqCst) {
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
            let retained = harness
                .journal
                .retain_definition_head("review".into(), 2)
                .await;
            let _ = release.send(());
            kind(retained)
        };
        let (deleted, retained) = tokio::join!(delete, probe);
        (retained, deleted)
    });
    assert_eq!(released, WorkflowStoreErrorKind::Conflict);
    deleted.unwrap();
    assert_eq!(
        kind(harness.block(harness.journal.retain_definition_head("review".into(), 2))),
        WorkflowStoreErrorKind::Conflict
    );
    armed.store(false, Ordering::SeqCst);
    harness.close();
}

#[test]
fn a_retained_head_fences_a_concurrent_publish_and_delete() {
    let workspace = tempfile::tempdir().unwrap();
    let armed = Arc::new(AtomicBool::new(false));
    let entered = Arc::new(AtomicBool::new(false));
    let (release, gate) = mpsc::channel::<()>();
    let gate = Mutex::new(gate);
    let harness = Harness::try_open(
        workspace.path(),
        WorkflowStoreOptions {
            before_read: Some(Box::new({
                let (armed, entered) = (armed.clone(), entered.clone());
                move || {
                    if armed.load(Ordering::SeqCst) {
                        entered.store(true, Ordering::SeqCst);
                        let _ = gate
                            .lock()
                            .map(|gate| gate.recv_timeout(Duration::from_secs(30)));
                    }
                    Ok(())
                }
            })),
            ..WorkflowStoreOptions::default()
        },
    );
    harness
        .block(
            harness
                .journal
                .publish(publish_request("publish-1", "review", None, "one")),
        )
        .unwrap();
    armed.store(true, Ordering::SeqCst);
    let release_after = release.clone();
    let outcome = harness.block(async {
        tokio::time::timeout(Duration::from_secs(10), async {
            let retain = harness.journal.retain_definition_head("review".into(), 1);
            let probe = async {
                while !entered.load(Ordering::SeqCst) {
                    tokio::time::sleep(Duration::from_millis(1)).await;
                }
                let published = harness
                    .journal
                    .publish(publish_request("publish-2", "review", Some(1), "two"))
                    .await;
                let deleted = harness
                    .journal
                    .delete_definition(delete_request("delete-review", "review", 1))
                    .await;
                let _ = release.send(());
                (kind(published), kind(deleted))
            };
            tokio::join!(retain, probe)
        })
        .await
    });
    let _ = release_after.send(());
    let (retained, (published, deleted)) = outcome.unwrap();
    armed.store(false, Ordering::SeqCst);
    let lease = retained.unwrap();
    assert_eq!(published, WorkflowStoreErrorKind::Conflict);
    assert_eq!(deleted, WorkflowStoreErrorKind::Conflict);
    let definitions = harness.block(harness.journal.definitions(None)).unwrap();
    assert_eq!(definitions.items.len(), 1);
    assert_eq!(definitions.items[0].head_revision, 1);
    drop(lease);
    let published = harness
        .block(
            harness
                .journal
                .publish(publish_request("publish-2", "review", Some(1), "two")),
        )
        .unwrap();
    assert_eq!(published.revision, 2);
    harness.close();
}

#[test]
fn a_dropped_publish_caller_holds_the_writer_lease_until_physical_completion() {
    let workspace = tempfile::tempdir().unwrap();
    let armed = Arc::new(AtomicBool::new(false));
    let entered = Arc::new(AtomicBool::new(false));
    let (release, gate) = mpsc::channel::<()>();
    let gate = Mutex::new(gate);
    let harness = Harness::try_open(
        workspace.path(),
        WorkflowStoreOptions {
            before_commit: Some(Box::new({
                let (armed, entered) = (armed.clone(), entered.clone());
                move || {
                    if armed.load(Ordering::SeqCst) {
                        entered.store(true, Ordering::SeqCst);
                        let _ = gate
                            .lock()
                            .map(|gate| gate.recv_timeout(Duration::from_secs(30)));
                    }
                    Ok(())
                }
            })),
            ..WorkflowStoreOptions::default()
        },
    );
    harness
        .block(
            harness
                .journal
                .publish(publish_request("publish-1", "review", None, "one")),
        )
        .unwrap();
    armed.store(true, Ordering::SeqCst);
    harness.block(async {
        let publish =
            harness
                .journal
                .publish(publish_request("publish-2", "review", Some(1), "two"));
        tokio::pin!(publish);
        tokio::select! {
            biased;
            _ = &mut publish => panic!("the commit is gated"),
            () = async {
                while !entered.load(Ordering::SeqCst) {
                    tokio::time::sleep(Duration::from_millis(1)).await;
                }
            } => {}
        }
    });
    assert_eq!(
        kind(harness.block(harness.journal.retain_definition_head("review".into(), 2))),
        WorkflowStoreErrorKind::Conflict
    );
    armed.store(false, Ordering::SeqCst);
    release.send(()).unwrap();
    let lease = harness.block(async {
        loop {
            match harness
                .journal
                .retain_definition_head("review".into(), 2)
                .await
            {
                Ok(lease) => break lease,
                Err(error) if error.kind == WorkflowStoreErrorKind::Conflict => {
                    tokio::time::sleep(Duration::from_millis(1)).await;
                }
                Err(error) => panic!("{error}"),
            }
        }
    });
    let definitions = harness.block(harness.journal.definitions(None)).unwrap();
    assert_eq!(definitions.items.len(), 1);
    assert_eq!(definitions.items[0].head_revision, 2);
    drop(lease);
    harness.close();
}
