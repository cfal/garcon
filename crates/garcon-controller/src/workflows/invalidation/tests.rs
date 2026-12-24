use std::{
    cell::RefCell,
    collections::BTreeMap,
    rc::{Rc, Weak},
    time::Duration,
};

use garcon_contract::workflows::{WorkflowBundle, WorkflowSemanticsVersion};
use garcon_js::{Clock, ManualClock};
use garcon_stores::workflows::{
    WorkflowJournalOptions,
    records::{PinnedBundle, PublishRequest, Receipt},
    store::WorkflowStoreOptions,
};
use serde_json::{Value, json};
use tokio::{sync::Notify, task::LocalSet};

use super::*;

type Reentry = Rc<RefCell<Option<(Weak<InvalidationState>, u64)>>>;

fn recording_state() -> (Rc<InvalidationState>, Rc<RefCell<Vec<u64>>>) {
    let published = Rc::new(RefCell::new(Vec::new()));
    let state = InvalidationState::new(Rc::new({
        let published = published.clone();
        move |payload| {
            let value: Value = garcon_js::json::from_slice(&payload).unwrap();
            assert_eq!(value["type"], "workflows-invalidated");
            published
                .borrow_mut()
                .push(value["revision"].as_u64().unwrap());
        }
    }));
    (state, published)
}

fn wrapped(state: Rc<InvalidationState>) -> WorkflowInvalidation {
    WorkflowInvalidation {
        state,
        subscription: RefCell::new(None),
    }
}

#[tokio::test(start_paused = true)]
async fn burst_coalesces_to_the_maximum_revision_without_sliding_the_window() {
    LocalSet::new()
        .run_until(async {
            let (state, published) = recording_state();
            state.record(3);
            state.record(9);
            state.record(4);
            assert!(published.borrow().is_empty());
            tokio::time::advance(INVALIDATION_WINDOW - Duration::from_millis(1)).await;
            tokio::task::yield_now().await;
            assert!(published.borrow().is_empty());
            state.record(6);
            tokio::time::advance(Duration::from_millis(1)).await;
            tokio::task::yield_now().await;
            assert_eq!(*published.borrow(), vec![9]);
            assert!(state.tasks.is_empty());
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn revision_recorded_during_flush_rearms_a_new_window() {
    LocalSet::new()
        .run_until(async {
            let published = Rc::new(RefCell::new(Vec::new()));
            let reenter: Reentry = Rc::new(RefCell::new(None));
            let state = InvalidationState::new(Rc::new({
                let published = published.clone();
                let reenter = reenter.clone();
                move |payload| {
                    let value: Value = garcon_js::json::from_slice(&payload).unwrap();
                    let revision = value["revision"].as_u64().unwrap();
                    published.borrow_mut().push(revision);
                    if revision == 10
                        && let Some((state, next)) = reenter.borrow_mut().take()
                        && let Some(state) = state.upgrade()
                    {
                        state.record(next);
                    }
                }
            }));
            *reenter.borrow_mut() = Some((Rc::downgrade(&state), 25));
            state.record(10);
            tokio::time::advance(INVALIDATION_WINDOW).await;
            tokio::task::yield_now().await;
            assert_eq!(*published.borrow(), vec![10]);
            state.record(12);
            tokio::time::advance(INVALIDATION_WINDOW - Duration::from_millis(1)).await;
            tokio::task::yield_now().await;
            assert_eq!(*published.borrow(), vec![10]);
            tokio::time::advance(Duration::from_millis(1)).await;
            tokio::task::yield_now().await;
            assert_eq!(*published.borrow(), vec![10, 25]);
            assert!(state.tasks.is_empty());
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn seal_cancels_pending_flush_and_ignores_later_revisions() {
    LocalSet::new()
        .run_until(async {
            let (state, published) = recording_state();
            let invalidations = wrapped(state.clone());
            state.record(7);
            invalidations.seal();
            assert!(invalidations.subscription.borrow().is_none());
            tokio::time::advance(INVALIDATION_WINDOW).await;
            tokio::task::yield_now().await;
            assert!(published.borrow().is_empty());
            state.record(8);
            tokio::time::advance(INVALIDATION_WINDOW).await;
            tokio::task::yield_now().await;
            assert!(published.borrow().is_empty());
            invalidations.close().await;
            assert!(state.tasks.is_empty());
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn close_drains_tracked_flush_tasks_and_is_idempotent() {
    LocalSet::new()
        .run_until(async {
            let (state, published) = recording_state();
            let invalidations = wrapped(state.clone());
            state.record(4);
            invalidations.close().await;
            assert!(state.tasks.is_empty());
            assert!(published.borrow().is_empty());
            invalidations.close().await;
            tokio::time::advance(INVALIDATION_WINDOW).await;
            tokio::task::yield_now().await;
            assert!(published.borrow().is_empty());
        })
        .await;
}

async fn publish_bundle(journal: &WorkflowJournal, operation_id: &str) {
    let bundle = WorkflowBundle {
        run_defaults: None,
        entry: "main.py".into(),
        files: BTreeMap::from([(
            "main.py".into(),
            "async def run(wf, inputs):\n    return 1\nworkflow(name='Example', run=run)".into(),
        )]),
        semantics_version: WorkflowSemanticsVersion::Monty,
    };
    let digest = bundle.digest();
    journal
        .publish(PublishRequest {
            receipt: Receipt {
                actor: "local".into(),
                operation_id: operation_id.into(),
                intent_digest: format!("intent-{operation_id}"),
            },
            definition_id: "definition-a".into(),
            name: "Synthetic".into(),
            expected_head: None,
            bundle: PinnedBundle { digest, bundle },
        })
        .await
        .unwrap();
}

#[tokio::test]
async fn attach_publishes_committed_journal_revisions_until_sealed() {
    LocalSet::new()
        .run_until(async {
            let dir = tempfile::tempdir().unwrap();
            let clock: Rc<dyn Clock> = Rc::new(ManualClock::new(1_790_000_000_000));
            let (journal, _) = WorkflowJournal::open(
                dir.path(),
                WorkflowJournalOptions {
                    clock,
                    retain_executor_references: None,
                    retain_provider_references: None,
                    store: WorkflowStoreOptions::default(),
                },
            )
            .await
            .unwrap();
            let published = Rc::new(RefCell::new(Vec::new()));
            let notified = Rc::new(Notify::new());
            let invalidations = WorkflowInvalidation::attach_to(
                &journal,
                Rc::new({
                    let published = published.clone();
                    let notified = notified.clone();
                    move |payload| {
                        let value: Value = garcon_js::json::from_slice(&payload).unwrap();
                        published.borrow_mut().push(value);
                        notified.notify_one();
                    }
                }),
            );
            assert!(invalidations.subscription.borrow().is_some());
            publish_bundle(&journal, "publish-1").await;
            tokio::time::timeout(Duration::from_secs(5), notified.notified())
                .await
                .unwrap();
            assert_eq!(
                *published.borrow(),
                vec![json!({"type": "workflows-invalidated", "revision": 1})]
            );
            invalidations.seal();
            assert!(invalidations.subscription.borrow().is_none());
            invalidations.close().await;
            journal.close().await;
        })
        .await;
}
