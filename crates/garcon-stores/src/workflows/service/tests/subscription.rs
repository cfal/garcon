use std::{
    cell::RefCell,
    collections::{BTreeMap, BTreeSet},
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::sync_channel,
    },
    time::Duration,
};

use garcon_contract::workflows::{
    WorkflowBundle, WorkflowProgram, WorkflowRunOrigin, WorkflowSemanticsVersion, WorkflowTarget,
    workflow_json_digest,
};
use serde_json::json;
use tokio::sync::{mpsc, oneshot};
use tokio_util::sync::CancellationToken;

use super::support::{Harness, pending};
use crate::{
    private_sqlite::worker::Class,
    workflows::{
        errors::WorkflowStoreErrorKind,
        records::{
            PinnedBundle, PublishRequest, Receipt, RunBudget, RunConsent, RunSnapshot, RunSource,
            RunTargets, StartRunRequest,
        },
        service::RevisionSubscription,
        store::{WorkflowCommit, WorkflowStoreOptions},
    },
};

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

fn publish_request(operation: &str, expected_head: Option<u32>, source: &str) -> PublishRequest {
    PublishRequest {
        receipt: receipt(operation),
        definition_id: "review".into(),
        name: "Review".into(),
        expected_head,
        bundle: bundle(source),
    }
}

fn schedule_origin() -> WorkflowRunOrigin {
    WorkflowRunOrigin::Schedule {
        schedule_id: "schedule-1".into(),
        slot_utc: "2025-01-02T00:00:00.000Z".into(),
    }
}

fn start_request(run_id: &str, published: &PinnedBundle) -> StartRunRequest {
    StartRunRequest {
        receipt: receipt("trigger-1"),
        run_id: run_id.into(),
        source: RunSource::Published {
            definition_id: "review".into(),
            revision: 1,
        },
        snapshot: RunSnapshot {
            snapshot_version: 1,
            chat_rights: None,
            ticket_store_id: None,
            evaluator_version: WorkflowSemanticsVersion::Monty.as_str().into(),
            bundle_digest: published.digest.clone(),
            target: WorkflowTarget {
                permission_mode: None,
                script_permissions: None,
                model_spec: None,
                project_spec: None,
                executor_id: "remote-a".into(),
                project_path: "/synthetic/project".into(),
                agent_id: "agent-a".into(),
            },
            name: "Example".into(),
            inputs: BTreeMap::from([("topic".into(), json!("synthetic"))]),
            inputs_digest: "inputs-digest-1".into(),
            program: WorkflowProgram {
                name: "Example".into(),
                inputs: BTreeMap::new(),
                actions: Vec::new(),
            },
            consent: RunConsent {
                preview_digest: "preview-digest-1".into(),
                bypass_confirmed: false,
                confirmed_by: "user-a".into(),
                confirmed_username: None,
                confirmed_at: "2025-01-02T00:00:00.000Z".into(),
            },
            targets: RunTargets {
                selections: Vec::new(),
                executors: BTreeSet::from(["remote-a".into()]),
                api_providers: BTreeSet::new(),
            },
            budget: RunBudget {
                launches: 1,
                per_action: BTreeMap::new(),
            },
        },
    }
}

#[test]
fn every_committed_revision_notifies_subscribers_in_order() {
    let workspace = tempfile::tempdir().unwrap();
    let harness = Harness::open(workspace.path());
    let first = Rc::new(RefCell::new(Vec::new()));
    let second = Rc::new(RefCell::new(Vec::new()));
    let first_observed = Rc::clone(&first);
    let second_observed = Rc::clone(&second);
    let first_guard = harness
        .journal
        .subscribe_revision(Rc::new(move |revision: u64| {
            first_observed.borrow_mut().push(revision);
        }));
    let second_guard = harness
        .journal
        .subscribe_revision(Rc::new(move |revision: u64| {
            second_observed.borrow_mut().push(revision);
        }));
    harness.block(async {
        harness
            .journal
            .publish(publish_request("publish-1", None, "one"))
            .await
            .unwrap();
        assert_eq!(harness.journal.revision(), 1);
        harness
            .journal
            .publish(publish_request("publish-2", Some(1), "two"))
            .await
            .unwrap();
        assert_eq!(harness.journal.revision(), 2);
    });
    assert_eq!(*first.borrow(), [1, 2]);
    assert_eq!(*second.borrow(), [1, 2]);
    drop(first_guard);
    harness
        .block(
            harness
                .journal
                .publish(publish_request("publish-3", Some(2), "three")),
        )
        .unwrap();
    assert_eq!(*first.borrow(), [1, 2]);
    assert_eq!(*second.borrow(), [1, 2, 3]);
    drop(second_guard);
}

#[test]
fn dropping_a_subscription_from_a_callback_removes_it_without_borrow_conflict() {
    let workspace = tempfile::tempdir().unwrap();
    let harness = Harness::open(workspace.path());
    let second = Rc::new(RefCell::new(Vec::new()));
    let slot: Rc<RefCell<Option<RevisionSubscription>>> = Rc::new(RefCell::new(None));
    let first_seen = Rc::new(RefCell::new(Vec::new()));
    let first_observed = Rc::clone(&first_seen);
    let slot_in_callback = Rc::clone(&slot);
    let _first = harness
        .journal
        .subscribe_revision(Rc::new(move |revision: u64| {
            first_observed.borrow_mut().push(revision);
            if let Some(guard) = slot_in_callback.borrow_mut().take() {
                drop(guard);
            }
        }));
    let second_observed = Rc::clone(&second);
    let guard = harness
        .journal
        .subscribe_revision(Rc::new(move |revision: u64| {
            second_observed.borrow_mut().push(revision);
        }));
    let _ = slot.replace(Some(guard));
    harness
        .block(
            harness
                .journal
                .publish(publish_request("publish-1", None, "one")),
        )
        .unwrap();
    harness
        .block(
            harness
                .journal
                .publish(publish_request("publish-2", Some(1), "two")),
        )
        .unwrap();
    assert_eq!(*first_seen.borrow(), [1, 2]);
    assert_eq!(*second.borrow(), [1]);
}

#[test]
fn noop_failed_and_rolled_back_writes_do_not_notify() {
    let workspace = tempfile::tempdir().unwrap();
    let signal = CancellationToken::new();
    let armed = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&armed);
    let trigger_signal = signal.clone();
    let harness = Harness::try_open(
        workspace.path(),
        WorkflowStoreOptions {
            before_commit: Some(Box::new(move || {
                if flag.load(Ordering::SeqCst) {
                    trigger_signal.cancel();
                }
                Ok(())
            })),
            ..WorkflowStoreOptions::default()
        },
    )
    .unwrap();
    let revisions = Rc::new(RefCell::new(Vec::new()));
    let observed = Rc::clone(&revisions);
    let _subscription = harness
        .journal
        .subscribe_revision(Rc::new(move |revision: u64| {
            observed.borrow_mut().push(revision);
        }));
    harness.block(async {
        harness
            .journal
            .publish(publish_request("publish-1", None, "one"))
            .await
            .unwrap();
        let first_close = harness
            .journal
            .close_triggered_start(receipt("close-1"), "review".into(), 1, schedule_origin())
            .await
            .unwrap();
        assert_eq!(first_close, None);
        assert_eq!(harness.journal.revision(), 2);
        let second_close = harness
            .journal
            .close_triggered_start(receipt("close-1"), "review".into(), 1, schedule_origin())
            .await
            .unwrap();
        assert_eq!(second_close, None);
        assert_eq!(harness.journal.revision(), 2);
        let failed = harness
            .journal
            .publish(publish_request("publish-2", Some(7), "two"))
            .await;
        assert_eq!(failed.unwrap_err().kind, WorkflowStoreErrorKind::Conflict);
        assert_eq!(harness.journal.revision(), 2);
        armed.store(true, Ordering::SeqCst);
        let published = bundle("one");
        let started = harness
            .journal
            .start_triggered_run(
                start_request("1796947943196001", &published),
                schedule_origin(),
                &signal,
            )
            .await;
        assert_eq!(started.unwrap_err().kind, WorkflowStoreErrorKind::Conflict);
        assert_eq!(harness.journal.revision(), 2);
        assert!(harness.journal.is_available());
        harness
            .journal
            .publish(publish_request("publish-3", Some(1), "three"))
            .await
            .unwrap();
        assert_eq!(harness.journal.revision(), 3);
    });
    assert_eq!(*revisions.borrow(), [1, 2, 3]);
    harness.block(harness.journal.close());
    let reopened = Harness::open(workspace.path());
    assert_eq!(reopened.highest_run_id, 0);
    reopened.block(async {
        let signal = CancellationToken::new();
        for candidate in ["1796947943196000", "1796947943196002"] {
            let started = reopened
                .journal
                .start_triggered_run(
                    start_request(candidate, &bundle("one")),
                    schedule_origin(),
                    &signal,
                )
                .await
                .unwrap();
            assert_eq!(started.result.run_id, "1796947943196000");
        }
        reopened.journal.close().await;
    });
    assert_eq!(
        Harness::open(workspace.path()).highest_run_id,
        1_796_947_943_196_000
    );
}

#[test]
fn failed_commit_does_not_notify_and_fences_storage() {
    let workspace = tempfile::tempdir().unwrap();
    let armed = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&armed);
    let harness = Harness::try_open(
        workspace.path(),
        WorkflowStoreOptions {
            before_commit: Some(Box::new(move || {
                if flag.load(Ordering::SeqCst) {
                    Err("Synthetic commit failure".into())
                } else {
                    Ok(())
                }
            })),
            ..WorkflowStoreOptions::default()
        },
    )
    .unwrap();
    let revisions = Rc::new(RefCell::new(Vec::new()));
    let observed = Rc::clone(&revisions);
    let _subscription = harness
        .journal
        .subscribe_revision(Rc::new(move |revision: u64| {
            observed.borrow_mut().push(revision);
        }));
    harness.block(async {
        armed.store(true, Ordering::SeqCst);
        let result = harness
            .journal
            .publish(publish_request("publish-1", None, "one"))
            .await;
        assert_eq!(
            result.unwrap_err().kind,
            WorkflowStoreErrorKind::Unavailable
        );
        assert!(!harness.journal.is_available());
        let read = harness.journal.definitions(None).await;
        assert_eq!(read.unwrap_err().kind, WorkflowStoreErrorKind::Unavailable);
    });
    assert!(revisions.borrow().is_empty());
}

#[test]
fn a_dropped_reply_still_publishes_the_committed_revision() {
    let workspace = tempfile::tempdir().unwrap();
    let harness = Harness::open(workspace.path());
    let revisions = Rc::new(RefCell::new(Vec::new()));
    let observed = Rc::clone(&revisions);
    let (notified, mut notifications) = mpsc::unbounded_channel();
    let _subscription = harness
        .journal
        .subscribe_revision(Rc::new(move |revision: u64| {
            observed.borrow_mut().push(revision);
            let _ = notified.send(revision);
        }));
    harness.block(async {
        let (entered_tx, entered_rx) = oneshot::channel();
        let (release_tx, release_rx) = sync_channel(1);
        let held = harness
            .journal
            .worker
            .reserve(Class::Normal, &CancellationToken::new())
            .await
            .unwrap()
            .submit(
                move |_| {
                    let _ = entered_tx.send(());
                    release_rx.recv().unwrap();
                    ((), None::<WorkflowCommit>)
                },
                None::<()>,
            )
            .unwrap();
        tokio::time::timeout(Duration::from_secs(10), entered_rx)
            .await
            .unwrap()
            .unwrap();
        let mut write = Box::pin(harness.journal.publish(publish_request(
            "publish-1",
            None,
            "one",
        )));
        pending(write.as_mut()).await;
        drop(write);
        release_tx.send(()).unwrap();
        let _ = held.await;
        let revision = tokio::time::timeout(Duration::from_secs(10), notifications.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(revision, 1);
        assert_eq!(harness.journal.revision(), 1);
    });
    assert_eq!(*revisions.borrow(), [1]);
}
