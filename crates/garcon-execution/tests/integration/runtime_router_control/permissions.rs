use garcon_base::subscription::Subscription;
use garcon_chats::{
    chat_activity_status::project_chat_activity_status,
    chat_transient_feed::{ChatTransientFeedStore, PermissionActionability, PermissionControl},
};
use garcon_contract::{chat_activity::ChatActivityStatus, chat_types::ChatProcessingPhase};
use garcon_execution::runtime_router::RuntimeTranscriptLedger;
use garcon_interface::producer::AgentProducerEvent;
use garcon_ledger::{
    contracts::transcript_view_id,
    errors::LedgerError,
    producer_lease::ProducerLease,
    service::{
        PermissionActionability as LedgerActionability, RetiredPermissionControl,
        TranscriptCommitWork, TranscriptLedgerService, TranscriptLedgerServiceOptions,
    },
    store::{InitializeViewInput, TranscriptLedgerStore},
};

use super::*;

const CHAT: &str = "1783725900000300";
const RUN: &str = "run-1";
const FIRST: &str = "11111111-1111-4111-8111-111111111111";
const SECOND: &str = "22222222-2222-4222-8222-222222222222";

struct Fixture {
    _root: tempfile::TempDir,
    _subscriptions: [Subscription; 3],
    store: Rc<TranscriptLedgerStore>,
    ledger: Rc<TranscriptLedgerService>,
    lease: Rc<ProducerLease>,
    feed: Rc<ChatTransientFeedStore>,
    router: AgentRuntimeRouter,
    ports: Rc<Ports>,
    actions: Rc<RefCell<Vec<&'static str>>>,
}

fn action(occurrence: &str) -> ChatTransientControlAction {
    ChatTransientControlAction {
        chat_id: CHAT.into(),
        permission_occurrence_id: occurrence.into(),
        ..control()
    }
}

fn feed_control(control: &RetiredPermissionControl) -> PermissionControl<'_> {
    PermissionControl {
        chat_id: &control.chat_id,
        view_id: control.view_id.as_str(),
        run_id: &control.run_id,
        occurrence_id: &control.permission_occurrence_id,
    }
}

impl Fixture {
    async fn new(mode: &str) -> Self {
        let root = tempfile::tempdir().unwrap();
        let store = Rc::new(
            TranscriptLedgerStore::new(root.path().to_str().unwrap(), Default::default()).unwrap(),
        );
        store
            .initialize_current_view(
                CHAT,
                InitializeViewInput {
                    view_id: Some(transcript_view_id("view-1").unwrap()),
                    content_start_ordinal: 1,
                    rows: &[],
                },
            )
            .unwrap();
        let ledger = Rc::new(TranscriptLedgerService::new(
            store.clone(),
            TranscriptLedgerServiceOptions {
                server_instance_id: Some("server-1".into()),
                ..Default::default()
            },
        ));
        let feed = Rc::new(ChatTransientFeedStore::new("server-1".into()).unwrap());
        let transactions = feed.clone();
        let commits = ledger.subscribe(Rc::new(move |event| {
            TranscriptCommitWork::Complete(
                transactions
                    .apply_commit(&event)
                    .map(|_| ())
                    .map_err(Into::into),
            )
        }));
        let retired = feed.clone();
        let retirement = ledger.subscribe_permission_retired(Rc::new(move |control| {
            retired.retire_permission(&feed_control(control));
            Ok(())
        }));
        let actions = Rc::new(RefCell::new(Vec::new()));
        let recorded = actions.clone();
        let projected = feed.clone();
        let actionability =
            ledger.subscribe_permission_actionability_changed(Rc::new(move |event| {
                let (kind, state) = match event.actionability {
                    LedgerActionability::Claimed => ("claimed", PermissionActionability::Claimed),
                    LedgerActionability::Actionable => {
                        ("actionable", PermissionActionability::Actionable)
                    }
                };
                recorded.borrow_mut().push(kind);
                projected.apply_permission_actionability(&feed_control(&event.control), state);
                Ok(())
            }));
        let lease = ledger.open_producer(CHAT, "test").unwrap();
        ledger.begin_run(CHAT, Some(RUN)).unwrap();
        let (mut options, ports) = router_options(mode);
        options.ledger = Rc::new(RuntimeTranscriptLedger(ledger.clone()));
        let fixture = Self {
            _root: root,
            _subscriptions: [commits, retirement, actionability],
            store,
            ledger,
            lease,
            feed,
            router: AgentRuntimeRouter::new(options),
            ports,
            actions,
        };
        fixture.request(FIRST);
        fixture.ledger.drain_commit_notifications().await;
        assert_eq!(
            fixture.activity(),
            Some(ChatActivityStatus::PendingUserAction)
        );
        fixture
    }

    fn publish(&self, event: Value) {
        self.lease
            .sink()
            .publish(serde_json::from_value::<AgentProducerEvent>(event).unwrap())
            .unwrap();
    }

    fn request(&self, occurrence: &str) {
        self.publish(json!({
            "type": "permission", "runId": RUN,
            "lifecycle": {
                "kind": "requested", "permissionOccurrenceId": occurrence, "options": [],
                "requestedTool": {"type":"bash-tool-use", "timestamp":"2026-08-16T00:00:00.000Z",
                    "toolId": "fixture", "command": "pwd"}
            },
            "decision": {"permissionOccurrenceId": occurrence, "response": {
                "executorId": REMOTE, "instanceId": "instance-a", "integrationId":"test",
                "kind": "permission-response", "id": occurrence
            }}
        }));
    }

    fn cancel(&self, occurrence: &str) {
        self.publish(json!({
            "type": "permission", "runId": RUN,
            "lifecycle": {"kind": "cancelled", "permissionOccurrenceId": occurrence, "reason": "delayed terminal"}
        }));
    }

    async fn resolve(&self, occurrence: &str) -> ExecutionOperationResult<()> {
        self.resolve_with(occurrence, true).await
    }

    async fn resolve_with(&self, occurrence: &str, allow: bool) -> ExecutionOperationResult<()> {
        self.router
            .resolve_permission(
                CHAT,
                occurrence,
                PermissionDecisionPayload {
                    allow,
                    ..decision()
                },
                &action(occurrence),
                1000.0,
            )
            .await
    }

    fn delay_response(&self) -> oneshot::Sender<()> {
        let (release, wait) = oneshot::channel();
        self.ports.pending.replace(Some(wait));
        release
    }

    fn activity(&self) -> Option<ChatActivityStatus> {
        project_chat_activity_status(
            self.ledger
                .is_run_active(CHAT, Some(RUN))
                .then_some(ChatProcessingPhase::Running),
            self.feed.has_pending_user_action(CHAT),
            None,
        )
    }

    fn rows(&self) -> Vec<&'static str> {
        self.store
            .current_rows(CHAT)
            .unwrap()
            .iter()
            .map(|row| row.data.kind())
            .collect()
    }

    fn responses(&self) -> Vec<Value> {
        self.ports
            .effects
            .borrow()
            .iter()
            .filter(|event| event[0] == "respond")
            .cloned()
            .collect()
    }
}

fn assert_not_actionable(error: Box<dyn std::error::Error>) {
    assert!(
        matches!(
            error.downcast_ref::<LedgerError>(),
            Some(LedgerError::PermissionNotActionable)
        ),
        "{error}"
    );
}

#[tokio::test]
async fn responds_through_the_exact_claimed_permission_occurrence_capability() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::new("success").await;
            assert_not_actionable(f.resolve(SECOND).await.unwrap_err());
            assert!(f.responses().is_empty());
            f.request(SECOND);
            f.resolve(FIRST).await.unwrap();
            f.resolve_with(SECOND, false).await.unwrap();
            assert_eq!(
                f.responses(),
                [
                    json!(["respond", FIRST, REMOTE, {"allow":true}, 1000.0]),
                    json!(["respond", SECOND, REMOTE, {"allow":false}, 1000.0]),
                ]
            );
            let scopes = f.ports.response_scopes.borrow();
            assert_eq!(scopes.len(), 2);
            for (response, occurrence) in scopes.iter().zip([FIRST, SECOND]) {
                assert_eq!(
                    wire(response),
                    json!({
                        "executorId": REMOTE, "instanceId": "instance-a", "integrationId": "test",
                        "kind": "permission-response", "id": occurrence
                    })
                );
            }
        })
        .await;
}

#[tokio::test]
async fn failed_claim_restoration_does_not_make_the_permission_actionable() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::new("lost").await;
            let release = f.delay_response();
            let (result, ()) = tokio::join!(f.resolve(FIRST), async {
                f.ports.response_started.notified().await;
                f.store.close_chat(CHAT).unwrap();
                std::fs::write(
                    f._root.path().join(CHAT).join("ledger.sqlite"),
                    b"invalid synthetic ledger",
                )
                .unwrap();
                release.send(()).unwrap();
            });
            let error = result.unwrap_err();
            assert!(error.is::<ExecutorSessionLostError>(), "{error}");
            assert_eq!(*f.actions.borrow(), ["claimed"]);
            assert_not_actionable(f.resolve(FIRST).await.unwrap_err());
            assert_eq!(f.responses().len(), 1);
        })
        .await;
}

#[tokio::test]
async fn tlv5_perm_05_routes_a_response_only_to_the_occurrence_left_live_by_a_delayed_terminal() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::new("success").await;
            f.request(SECOND);
            f.cancel(FIRST);
            f.resolve(SECOND).await.unwrap();
            assert_not_actionable(f.resolve(FIRST).await.unwrap_err());
            assert_eq!(
                f.responses(),
                [json!(["respond", SECOND, REMOTE, {"allow":true}, 1000.0])]
            );
            assert_eq!(
                f.rows(),
                [
                    "permission-requested",
                    "permission-requested",
                    "permission-cancelled",
                    "permission-resolved"
                ]
            );
        })
        .await;
}

#[tokio::test]
async fn does_not_resolve_or_restore_a_permission_whose_run_ends_while_the_response_is_pending() {
    LocalSet::new()
        .run_until(async {
            for mode in ["success", "not-dispatched"] {
                let f = Fixture::new(mode).await;
                let release = f.delay_response();
                let (result, ()) = tokio::join!(f.resolve(FIRST), async {
                    f.ports.response_started.notified().await;
                    assert!(f.ledger.interrupt_run(CHAT).unwrap().is_some());
                    release.send(()).unwrap();
                });
                let error = result.unwrap_err();
                if mode == "success" {
                    assert_not_actionable(error);
                } else {
                    assert_eq!(error.to_string(), "Provider failure");
                }
                f.ledger.drain_commit_notifications().await;
                assert_eq!(f.activity(), None);
                assert!(f.feed.current_snapshot(CHAT).unwrap().rows.is_empty());
                assert_eq!(*f.actions.borrow(), ["claimed"]);
                assert_eq!(f.responses().len(), 1);
                assert_eq!(f.rows(), ["permission-requested", "run-ended"]);
            }
        })
        .await;
}

#[tokio::test]
async fn advertises_working_throughout_a_claimed_response_and_never_restores_a_completed_control() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::new("success").await;
            let release = f.delay_response();
            let (result, ()) = tokio::join!(f.resolve(FIRST), async {
                f.ports.response_started.notified().await;
                assert_eq!(f.activity(), Some(ChatActivityStatus::Working));
                assert_eq!(f.feed.current_snapshot(CHAT).unwrap().rows.len(), 1);
                assert_eq!(
                    f.feed
                        .validate_action(&action(FIRST))
                        .unwrap()
                        .permission_occurrence_id,
                    FIRST
                );
                assert_not_actionable(f.resolve(FIRST).await.unwrap_err());
                release.send(()).unwrap();
            });
            result.unwrap();
            f.ledger.drain_commit_notifications().await;
            assert_eq!(f.activity(), Some(ChatActivityStatus::Working));
            assert_eq!(*f.actions.borrow(), ["claimed"]);
            assert!(f.feed.current_snapshot(CHAT).unwrap().rows.is_empty());
            assert_eq!(f.rows(), ["permission-requested", "permission-resolved"]);
        })
        .await;
}

#[tokio::test]
async fn retries_the_exact_live_capability_only_after_definite_non_dispatch() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::new("retry").await;
            let before = f.feed.validate_action(&action(FIRST)).unwrap();
            let release = f.delay_response();
            let (result, ()) = tokio::join!(f.resolve(FIRST), async {
                f.ports.response_started.notified().await;
                assert_eq!(f.activity(), Some(ChatActivityStatus::Working));
                release.send(()).unwrap();
            });
            assert_eq!(result.unwrap_err().to_string(), "Provider failure");
            assert_eq!(f.activity(), Some(ChatActivityStatus::PendingUserAction));
            assert_eq!(f.feed.validate_action(&action(FIRST)).unwrap(), before);
            assert_eq!(f.rows(), ["permission-requested"]);
            assert_eq!(*f.actions.borrow(), ["claimed", "actionable"]);
            f.resolve(FIRST).await.unwrap();
            f.ledger.drain_commit_notifications().await;
            assert_eq!(f.activity(), Some(ChatActivityStatus::Working));
            let expected = json!(["respond", FIRST, REMOTE, {"allow":true}, 1000.0]);
            assert_eq!(f.responses(), [expected.clone(), expected]);
            assert_eq!(f.rows(), ["permission-requested", "permission-resolved"]);
        })
        .await;
}

#[tokio::test]
async fn retires_the_permission_control_without_recording_success_after_uncertain_or_rejected_responses()
 {
    LocalSet::new()
        .run_until(async {
            for mode in ["rejected", "unknown", "untyped-error"] {
                let f = Fixture::new(mode).await;
                let release = f.delay_response();
                let (result, ()) = tokio::join!(f.resolve(FIRST), async {
                    f.ports.response_started.notified().await;
                    assert_eq!(f.activity(), Some(ChatActivityStatus::Working));
                    release.send(()).unwrap();
                });
                assert_eq!(
                    result.unwrap_err().to_string(),
                    if mode == "untyped-error" {
                        "Interrupted response"
                    } else {
                        "Provider failure"
                    }
                );
                assert_not_actionable(f.resolve(FIRST).await.unwrap_err());
                assert_eq!(f.responses().len(), 1);
                assert_eq!(f.activity(), Some(ChatActivityStatus::Working));
                assert_eq!(*f.actions.borrow(), ["claimed"]);
                assert!(f.feed.current_snapshot(CHAT).unwrap().rows.is_empty());
                assert_eq!(f.rows(), ["permission-requested"]);
                f.cancel(FIRST);
                assert_eq!(f.rows(), ["permission-requested", "permission-cancelled"]);
            }
        })
        .await;
}

#[tokio::test]
async fn releases_actionability_subscriptions_on_unsubscribe_and_ledger_close() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::new("success").await;
            let called = Rc::new(std::cell::Cell::new(0));
            let listener = {
                let called = called.clone();
                Rc::new(
                    move |_: &garcon_ledger::service::PermissionActionabilityChange| {
                        called.set(called.get() + 1);
                        Ok(())
                    },
                )
            };
            let subscription = f
                .ledger
                .subscribe_permission_actionability_changed(listener.clone());
            let first = f
                .ledger
                .claim_permission_resolution(&action(FIRST))
                .unwrap();
            f.ledger.abandon_permission_resolution(&first).unwrap();
            drop(subscription);
            let second = f
                .ledger
                .claim_permission_resolution(&action(FIRST))
                .unwrap();
            f.ledger.abandon_permission_resolution(&second).unwrap();
            assert_eq!(called.get(), 2);
            let weak = Rc::downgrade(&listener);
            let _subscription = f
                .ledger
                .subscribe_permission_actionability_changed(listener);
            assert!(weak.upgrade().is_some());
            f.ledger.close().unwrap();
            let _ = f.ledger.abandon_permission_resolution(&second);
            assert_eq!(called.get(), 2);
            assert!(weak.upgrade().is_none());
        })
        .await;
}
