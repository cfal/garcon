use garcon_chats::store::ChatMutationDurability;

use super::*;
use crate::registry_outcomes::{ID, Race, RaceOutcome, Store, run_case};
use PermissionMode::{BypassPermissions, Default as Normal, ManualBypass};
use Race::{EarlierFlush, Metadata, Rejected, Renamed, Replacement};

impl Store {
    fn admitted_host(&self, from: PermissionMode) -> Rc<Host> {
        let registry = self.registry.clone();
        let writer = self.writer.clone();
        let original = self.live();
        let mut host = Host::new();
        host.provider_mode.set(Some(from));
        host.native_turn.set(true);
        host.admitted.set(true);
        host.on_apply = Some(Box::new(move |session, mode| {
            if !mode.is_bypass() {
                return;
            }
            let authorized = |entry: &ChatRegistryEntry| {
                entry.agent_ownership_epoch == original.agent_ownership_epoch
                    && entry.executor_id == original.executor_id
                    && entry.agent_id == original.agent_id
                    && entry.agent_session_id == original.agent_session_id
                    && entry.agent_session_id.as_deref() == Some(session)
                    && entry.native_session == original.native_session
                    && entry.permission_mode == mode
            };
            let current = registry.get_chat(ID);
            let installed = writer.installed.borrow();
            let proved = registry.chat_mutation_durability(ID) == ChatMutationDurability::Confirmed
                && current.as_ref().is_some_and(authorized)
                && installed.as_ref().is_some_and(authorized);
            writer.bypass_dispatches.borrow_mut().push((mode, proved));
        }));
        Rc::new(host)
    }
}

enum AfterFlush {
    Drain,
    Retry,
}

async fn permission(race: Race, from: PermissionMode, to: PermissionMode) {
    permission_after_flush(race, from, to, AfterFlush::Drain).await;
}

async fn permission_after_flush(
    race: Race,
    from: PermissionMode,
    to: PermissionMode,
    action: AfterFlush,
) {
    let store = Store::new(from).await;
    let host = store.admitted_host(from);
    let fixture = Fixture::with_registry(host.clone(), store.registry.clone(), || DEADLINE);
    let apply = || {
        fixture.service.update_session_settings(
            ID,
            AgentSessionSettingsPatch {
                permission_mode: Some(to),
                ..Default::default()
            },
            Some("owner"),
            None,
        )
    };
    let pending = Cell::new(None);

    let RaceOutcome {
        success,
        successor_path,
    } = store
        .race(race, apply(), || {
            pending.set(Some((
                host.provider_mode.get(),
                store.live().permission_mode,
            )));
        })
        .await;
    let installed = store.writer.installed.borrow().clone();
    let confirmed = installed
        .as_ref()
        .is_some_and(|entry| entry.permission_mode == to);
    let restored = race == Renamed
        && installed.as_ref().is_some_and(|entry| {
            entry.permission_mode == from
                && entry.agent_ownership_epoch == "owner"
                && entry.agent_session_id.as_deref() == Some("native")
        });
    if !success || race == Renamed {
        assert_eq!(
            store
                .writer
                .failed_snapshot
                .borrow()
                .as_ref()
                .unwrap()
                .permission_mode,
            to
        );
    }
    let durability = store.registry.chat_mutation_durability(ID);
    let before = host.provider_mode.get().unwrap();
    let notified_before = host.effects.borrow().contains(&"committed");
    let applies = host.configurations.borrow().len();
    let (live, disk, reopened) = store.snapshots(race).await;
    let uncertain = race == Renamed && !success && !restored;
    let assert_dispatches = |expected: usize| {
        assert_eq!(host.configurations.borrow().len(), expected);
        assert_eq!(store.writer.bypass_dispatches.borrow().len(), expected);
        assert_eq!(
            host.effects
                .borrow()
                .iter()
                .filter(|&&event| event == "committed")
                .count(),
            expected
        );
        assert_eq!(
            host.provider_mode.get(),
            Some(if expected == 0 { from } else { to })
        );
    };
    let retry = uncertain && matches!(action, AfterFlush::Retry);
    if uncertain {
        assert_eq!(durability, ChatMutationDurability::Unknown);
        assert_eq!((live.permission_mode, reopened.permission_mode), (to, to));
        assert_dispatches(0);
        assert!(
            fixture
                .recovery
                .assert_registry_current(ID, &store.registry)
                .is_err()
        );
        if retry {
            assert_eq!(apply().await.unwrap().permission_mode, to);
            assert_dispatches(1);
            fixture
                .recovery
                .assert_registry_current(ID, &store.registry)
                .unwrap();
            let configurations = host.configurations.borrow();
            let (request, previous) = &configurations[0];
            assert!(request.permission_mode_explicit);
            assert_eq!(request.configuration.permission_mode, to);
            assert_eq!(previous.permission_mode, from);
        }
    }
    fixture.service.drain().await;
    if uncertain {
        assert_dispatches(usize::from(retry));
    }
    assert_eq!(store.live().permission_mode, reopened.permission_mode);
    assert_eq!(store.disk().await.permission_mode, reopened.permission_mode);
    let after = host.provider_mode.get().unwrap();
    if race != Renamed {
        assert_eq!(host.configurations.borrow().len(), applies);
        assert_eq!(host.effects.borrow().contains(&"committed"), success);
    } else if reopened.permission_mode == from {
        assert!(!host.effects.borrow().contains(&"committed"));
    }
    assert_eq!(
        disk.permission_mode,
        if confirmed || (race == Renamed && !restored) {
            to
        } else {
            from
        }
    );
    if race == Replacement {
        let path = successor_path.unwrap();
        assert_eq!(live.project_path, path);
        assert_eq!(reopened.project_path, path);
        assert_eq!(applies, 0, "stale widening dispatched");
        assert_eq!((before, after), (from, from));
    } else if success {
        assert!(confirmed && notified_before);
        assert_eq!(durability, ChatMutationDurability::Confirmed);
        assert_eq!(*store.writer.bypass_dispatches.borrow(), [(to, true)]);
        assert_eq!(
            (
                live.permission_mode,
                reopened.permission_mode,
                before,
                after
            ),
            (to, to, to, to)
        );
    } else if race == Renamed {
        assert!(!notified_before);
        assert_eq!(applies, 0);
        assert_eq!(before, from);
        if restored {
            assert_eq!(durability, ChatMutationDurability::Confirmed);
            assert_eq!(
                (live.permission_mode, reopened.permission_mode, after),
                (from, from, from)
            );
            assert!(store.writer.bypass_dispatches.borrow().is_empty());
        }
    } else if confirmed {
        assert_eq!((live.permission_mode, reopened.permission_mode), (to, to));
        assert_eq!((before, after), (to, to));
    } else {
        assert_eq!(
            (
                live.permission_mode,
                disk.permission_mode,
                reopened.permission_mode
            ),
            (from, from, from),
            "rejected mode survived"
        );
        assert_eq!((before, after), (from, from));
        if to.is_bypass() {
            assert_eq!(applies, 0);
        }
    }
    assert!(
        store
            .writer
            .bypass_dispatches
            .borrow()
            .iter()
            .all(|(_, proved)| *proved)
    );
    if to.is_bypass() {
        assert_eq!(pending.get(), Some((Some(from), from)));
    }
}

#[tokio::test]
async fn settings_prior_writer() {
    run_case(permission(EarlierFlush, Normal, ManualBypass)).await;
}

#[tokio::test]
async fn settings_metadata() {
    run_case(permission(Metadata, Normal, BypassPermissions)).await;
}

#[tokio::test]
async fn settings_replacement() {
    run_case(permission(Replacement, Normal, ManualBypass)).await;
}

#[tokio::test]
async fn settings_renamed() {
    run_case(permission(Renamed, Normal, BypassPermissions)).await;
}

#[tokio::test]
async fn settings_renamed_with_explicit_retry() {
    run_case(permission_after_flush(
        Renamed,
        Normal,
        BypassPermissions,
        AfterFlush::Retry,
    ))
    .await;
}

#[tokio::test]
async fn manual_widen() {
    run_case(permission(Rejected, Normal, ManualBypass)).await;
}

#[tokio::test]
async fn manual_narrow() {
    run_case(permission(Rejected, ManualBypass, Normal)).await;
}

#[tokio::test]
async fn automatic_widen() {
    run_case(permission(Rejected, Normal, BypassPermissions)).await;
}

#[tokio::test]
async fn automatic_narrow() {
    run_case(permission(Rejected, BypassPermissions, Normal)).await;
}

enum HeldOutcome {
    NotificationFailure,
    CancelledWaiter,
}

async fn held_permission(outcome: HeldOutcome) {
    let callback_failure = matches!(outcome, HeldOutcome::NotificationFailure);
    let store = Store::new(Normal).await;
    let host = store.admitted_host(Normal);
    host.blocked.set(true);
    let fixture = Fixture::with_registry(host.clone(), store.registry.clone(), || DEADLINE);
    store.writer.hold.set(true);
    if callback_failure {
        host.failure.set(Some("committed"));
    } else {
        store.writer.failure.set(Some(Rejected));
    }
    let service = fixture.service.clone();
    let mut waiter = tokio::task::spawn_local(async move {
        service
            .update_session_settings(
                ID,
                AgentSessionSettingsPatch {
                    permission_mode: Some(ManualBypass),
                    ..Default::default()
                },
                Some("owner"),
                None,
            )
            .await
    });
    tokio::select! {
        () = host.apply_waiting.notified() => {
            assert_eq!(host.provider_mode.get(), Some(Normal));
            host.blocked.set(false);
            host.wait_for_worker.notify_one();
            tokio::select! {
                () = store.writer.entered.notified() => {},
                result = &mut waiter => panic!("ended before persistence {result:?}"),
            }
        }
        () = store.writer.entered.notified() => {}
        result = &mut waiter => panic!("ended before either gate {result:?}"),
    }
    let pending = host.provider_mode.get();
    let pending_applies = host.configurations.borrow().len();
    let pending_disk = store.disk().await.permission_mode;
    let pending_live = store.live().permission_mode;
    let key = format!("chat:{ID}");
    let mut admission = std::pin::pin!(fixture.selection_admission.run_exclusive(
        &key,
        || async {},
        None
    ));
    assert!(futures::poll!(&mut admission).is_pending());
    if callback_failure {
        store.writer.release.notify_one();
        if host.blocked.get() {
            tokio::select! {
                () = host.apply_waiting.notified() => {
                    assert_eq!(store.disk().await.permission_mode, ManualBypass);
                    assert!(futures::poll!(&mut admission).is_pending());
                    host.blocked.set(false);
                    host.wait_for_worker.notify_one();
                }
                result = &mut waiter => panic!("saved operation ended before live apply {result:?}"),
            }
        }
        let result = waiter.await.unwrap();
        let error = result.unwrap_err();
        let mut cause = error.as_ref();
        while !cause.is::<SettingsNotificationFailure>() {
            cause = cause
                .source()
                .unwrap_or_else(|| panic!("missing notification failure in {error:?}"));
        }
    } else {
        host.blocked.set(false);
        waiter.abort();
        assert!(waiter.await.unwrap_err().is_cancelled());
        assert!(futures::poll!(&mut admission).is_pending());
        store.writer.release.notify_one();
        fixture.service.drain().await;
        assert_eq!(store.writer.injected.get(), Some(false));
    }
    admission.await.unwrap();
    let before = host.provider_mode.get();
    let (live, disk, reopened) = store
        .snapshots(if callback_failure {
            Race::Saved
        } else {
            Rejected
        })
        .await;
    let expected = if callback_failure {
        ManualBypass
    } else {
        Normal
    };
    assert_eq!(
        host.effects.borrow().contains(&"committed"),
        callback_failure
    );
    assert_eq!(
        (
            live.permission_mode,
            disk.permission_mode,
            reopened.permission_mode
        ),
        (expected, expected, expected)
    );
    assert_eq!(
        (pending, pending_disk, pending_live),
        (Some(Normal), Normal, Normal)
    );
    assert!(
        store
            .writer
            .bypass_dispatches
            .borrow()
            .iter()
            .all(|(_, proved)| *proved)
    );
    assert_eq!(pending_applies, 0);
    assert_eq!(
        host.configurations.borrow().len(),
        usize::from(callback_failure)
    );
    assert_eq!(
        (before, host.provider_mode.get()),
        (Some(expected), Some(expected))
    );
}

#[tokio::test]
async fn callback_failure_preserves_saved_mode() {
    run_case(held_permission(HeldOutcome::NotificationFailure)).await;
}

#[tokio::test]
async fn dropped_waiter_never_grants_bypass() {
    run_case(held_permission(HeldOutcome::CancelledWaiter)).await;
}

async fn unadmitted_turn() {
    let store = Store::new(Normal).await;
    let host = Rc::new(Host::new());
    host.native_turn.set(true);
    host.provider_mode.set(Some(Normal));
    let fixture = Fixture::with_registry(host.clone(), store.registry.clone(), || DEADLINE);
    store.writer.failure.set(Some(Rejected));
    let result = fixture
        .service
        .update_session_settings(
            ID,
            AgentSessionSettingsPatch {
                permission_mode: Some(ManualBypass),
                ..Default::default()
            },
            Some("owner"),
            None,
        )
        .await;
    assert_eq!(
        as_domain_error(result.unwrap_err().as_ref()).unwrap().code,
        ErrorCode::SESSION_BUSY
    );
    assert_eq!(store.writer.failure.take(), Some(Rejected));
    assert!(host.configurations.borrow().is_empty());
    assert_eq!(host.provider_mode.get(), Some(Normal));
    let (live, disk, reopened) = store.snapshots(Rejected).await;
    assert_eq!(
        (
            live.permission_mode,
            disk.permission_mode,
            reopened.permission_mode
        ),
        (Normal, Normal, Normal)
    );
}

#[tokio::test]
async fn unadmitted_turn_rejects_before_apply_or_save() {
    run_case(unadmitted_turn()).await;
}

async fn pending_visibility() {
    let store = Store::new(Normal).await;
    let host = store.admitted_host(Normal);
    let fixture = Fixture::with_registry(host.clone(), store.registry.clone(), || DEADLINE);
    let operation = fixture.service.update_session_settings(
        ID,
        AgentSessionSettingsPatch {
            permission_mode: Some(ManualBypass),
            ..Default::default()
        },
        Some("owner"),
        None,
    );
    let visible = Cell::new(None);
    store
        .race(Rejected, operation, || {
            visible.set(Some((
                store.live().permission_mode,
                host.provider_mode.get(),
            )))
        })
        .await;
    let (live, disk, reopened) = store.snapshots(Rejected).await;
    assert_eq!(
        (
            live.permission_mode,
            disk.permission_mode,
            reopened.permission_mode
        ),
        (Normal, Normal, Normal)
    );
    assert_eq!(visible.get(), Some((Normal, Some(Normal))));
}

#[tokio::test]
async fn settings_visibility_before_confirmation() {
    run_case(pending_visibility()).await;
}

async fn failed_provider(phase: &'static str, from: PermissionMode, to: PermissionMode) {
    use garcon_execution::{
        permission_review::PermissionReviewRequired, session_types::BrowserSettingsReview,
    };
    let store = Store::new(from).await;
    let host = store.admitted_host(from);
    let fixture = Fixture::with_registry(host.clone(), store.registry.clone(), || DEADLINE);
    let request = |mode, browser_review| {
        fixture.service.update_session_settings(
            ID,
            AgentSessionSettingsPatch {
                permission_mode: mode,
                browser_review,
                ..Default::default()
            },
            Some("owner"),
            None,
        )
    };
    host.failure.set(Some(phase));
    request(Some(to), None).await.unwrap_err();
    assert_eq!(store.live().permission_mode, to);
    assert_eq!(store.disk().await.permission_mode, to);
    assert_eq!(
        host.provider_mode.get(),
        Some(if phase == "reply" { to } else { from })
    );
    host.failure.set(None);
    store.registry.flush().await.unwrap();
    assert!(
        fixture
            .recovery
            .assert_registry_current(ID, &store.registry)
            .is_err()
    );
    request(None, None).await.unwrap_err();
    if from.is_bypass() {
        request(
            Some(from),
            Some(BrowserSettingsReview { confirmation: None }),
        )
        .await
        .unwrap_err();
    }
    let mut review = BrowserSettingsReview { confirmation: None };
    if to.is_bypass() {
        let error = request(Some(to), Some(review.clone())).await.unwrap_err();
        let evidence = error
            .downcast_ref::<PermissionReviewRequired>()
            .unwrap()
            .0
            .confirmation
            .clone();
        assert_eq!(evidence.source.permission_mode, to);
        assert_eq!(evidence.target.permission_mode, to);
        let mut stale = evidence.clone();
        stale.target.permission_mode = ManualBypass;
        review.confirmation = Some(Box::new(stale));
        request(Some(to), Some(review.clone())).await.unwrap_err();
        review.confirmation = Some(Box::new(evidence));
    }
    assert_eq!(host.configurations.borrow().len(), 1);
    request(Some(to), Some(review)).await.unwrap();
    assert_eq!(host.configurations.borrow().len(), 2);
    assert_eq!(host.configurations.borrow()[1].1.permission_mode, from);
    assert_eq!(host.provider_mode.get(), Some(to));
    fixture
        .recovery
        .assert_registry_current(ID, &store.registry)
        .unwrap();
}

#[tokio::test]
async fn refusal_requires_review_from_the_actual_live_mode() {
    run_case(failed_provider("apply", Normal, BypassPermissions)).await;
}

#[tokio::test]
async fn lost_narrowing_reply_prevents_reuse_until_explicit_refresh() {
    run_case(failed_provider("reply", ManualBypass, Normal)).await;
}

#[tokio::test]
async fn a_lost_model_narrowing_requires_review_before_restoring_live_bypass() {
    use garcon_execution::{
        permission_review::PermissionReviewRequired, session_types::BrowserSettingsReview,
    };
    run_case(async {
        let store = Store::new(ManualBypass).await;
        let host = store.admitted_host(ManualBypass);
        let fixture = Fixture::with_registry(host.clone(), store.registry.clone(), || DEADLINE);
        let request = |mode, confirmation| {
            fixture.service.update_session_settings(
                ID,
                AgentSessionSettingsPatch {
                    model: Some("next".into()),
                    permission_mode: Some(mode),
                    browser_review: Some(BrowserSettingsReview { confirmation }),
                    ..Default::default()
                },
                Some("owner"),
                None,
            )
        };
        host.failure.set(Some("reply"));
        request(Normal, None).await.unwrap_err();
        host.failure.set(None);
        assert_eq!(host.provider_mode.get(), Some(Normal));
        assert_eq!(store.live().permission_mode, ManualBypass);
        assert_eq!(store.disk().await.permission_mode, ManualBypass);
        for dispatched in 1..=2 {
            let refusal = request(ManualBypass, None).await.unwrap_err();
            let review = refusal.downcast_ref::<PermissionReviewRequired>().unwrap();
            let evidence = review.0.confirmation.clone();
            assert_eq!(evidence.source.permission_mode, ManualBypass);
            assert_eq!(evidence.target.permission_mode, ManualBypass);
            assert_eq!(host.configurations.borrow().len(), dispatched);
            assert_eq!(
                store.writer.bypass_dispatches.borrow().len(),
                dispatched - 1
            );
            host.failure.set((dispatched == 1).then_some("reply"));
            let result = request(ManualBypass, Some(Box::new(evidence))).await;
            if dispatched == 1 {
                result.unwrap_err();
            } else {
                result.unwrap();
            }
        }
        assert_eq!(host.configurations.borrow().len(), 3);
        assert_eq!(host.provider_mode.get(), Some(ManualBypass));
        assert_eq!(
            &*store.writer.bypass_dispatches.borrow(),
            &[(ManualBypass, true); 2]
        );
        fixture
            .recovery
            .assert_dispatch_current(ID, &store.registry)
            .unwrap();
    })
    .await;
}

#[tokio::test]
async fn reviewed_reversion_after_a_lost_widening_uses_the_refreshed_chat() {
    use garcon_contract::permission_review::{PermissionConfirmation, PermissionOperation};
    use garcon_execution::{permission_review::from_chat, session_types::BrowserSettingsReview};
    run_case(async {
        for replaced in [false, true] {
            let store = Store::new(Normal).await;
            let host = store.admitted_host(Normal);
            let fixture = Fixture::with_registry(host.clone(), store.registry.clone(), || DEADLINE);
            let request = |mode, browser_review| {
                fixture.service.update_session_settings(
                    ID,
                    AgentSessionSettingsPatch {
                        permission_mode: Some(mode),
                        browser_review,
                        ..Default::default()
                    },
                    Some("owner"),
                    None,
                )
            };
            host.failure.set(Some("reply"));
            request(ManualBypass, None).await.unwrap_err();
            host.failure.set(None);
            if replaced {
                host.worker_instance.set("replacement");
                host.native_turn.set(false);
                host.admitted.set(false);
            }
            let entry = store.live();
            let source = from_chat(&entry, None);
            assert_eq!(source.permission_mode, ManualBypass);
            let mut target = source.clone();
            target.permission_mode = Normal;
            let mut evidence = PermissionConfirmation {
                operation: PermissionOperation::Settings,
                chat_id: ID.into(),
                request_id: None,
                agent_ownership_epoch: entry.agent_ownership_epoch,
                source,
                target,
            };
            let review = |confirmation| {
                Some(BrowserSettingsReview {
                    confirmation: Some(Box::new(confirmation)),
                })
            };
            evidence.source.permission_mode = Normal;
            request(Normal, review(evidence.clone())).await.unwrap_err();
            assert!(
                fixture
                    .recovery
                    .assert_dispatch_current(ID, &store.registry)
                    .is_err()
            );
            evidence.source.permission_mode = ManualBypass;
            request(Normal, review(evidence)).await.unwrap();
            assert_eq!(store.disk().await.permission_mode, Normal);
            fixture
                .recovery
                .assert_dispatch_current(ID, &store.registry)
                .unwrap();
            if replaced {
                assert_eq!(host.configurations.borrow().len(), 1);
            } else {
                assert_eq!(host.provider_mode.get(), Some(Normal));
                assert_eq!(host.configurations.borrow().len(), 2);
            }
        }
    })
    .await;
}

#[tokio::test]
async fn reconnecting_to_the_same_worker_allows_an_explicit_refresh_with_a_new_client() {
    run_case(async {
        let store = Store::new(ManualBypass).await;
        let first = store.admitted_host(ManualBypass);
        let fixture = Fixture::with_registry(first.clone(), store.registry.clone(), || DEADLINE);
        first.failure.set(Some("reply"));
        let request = || AgentSessionSettingsPatch {
            permission_mode: Some(Normal),
            ..Default::default()
        };
        fixture
            .service
            .update_session_settings(ID, request(), Some("owner"), None)
            .await
            .unwrap_err();
        let recovery = fixture.recovery.clone();
        fixture.service.drain().await;
        drop(fixture);
        let reconnected = store.admitted_host(first.provider_mode.get().unwrap());
        assert_eq!(
            reconnected.worker_instance.get(),
            first.worker_instance.get()
        );
        drop(first);
        let fixture = Fixture::with_recovery(
            reconnected.clone(),
            store.registry.clone(),
            || DEADLINE,
            recovery.clone(),
        );
        assert!(
            recovery
                .assert_dispatch_current(ID, &store.registry)
                .is_err()
        );
        fixture
            .service
            .update_session_settings(ID, request(), Some("owner"), None)
            .await
            .unwrap();
        assert_eq!(reconnected.configurations.borrow().len(), 1);
        assert_eq!(reconnected.provider_mode.get(), Some(Normal));
        recovery
            .assert_dispatch_current(ID, &store.registry)
            .unwrap();
    })
    .await;
}

#[tokio::test]
async fn refresh_cannot_follow_a_reused_facet_to_a_replacement_worker() {
    run_case(async {
        let store = Store::new(Normal).await;
        let host = store.admitted_host(Normal);
        let fixture = Fixture::with_registry(host.clone(), store.registry.clone(), || DEADLINE);
        let request = || {
            fixture.service.update_session_settings(
                ID,
                AgentSessionSettingsPatch {
                    permission_mode: Some(ManualBypass),
                    ..Default::default()
                },
                Some("owner"),
                None,
            )
        };
        host.failure.set(Some("reply"));
        request().await.unwrap_err();
        assert_eq!(host.configurations.borrow().len(), 1);
        host.failure.set(None);
        host.worker_instance.set("replacement");
        let error = request().await.unwrap_err();
        assert_eq!(
            as_domain_error(error.as_ref()).unwrap().code,
            ErrorCode::SESSION_BUSY
        );
        assert_eq!(host.configurations.borrow().len(), 1);
        assert!(
            fixture
                .recovery
                .assert_registry_current(ID, &store.registry)
                .is_err()
        );
        let initialize = |confirmation| {
            fixture.service.update_session_settings(
                ID,
                AgentSessionSettingsPatch {
                    permission_mode: Some(ManualBypass),
                    browser_review: Some(garcon_execution::session_types::BrowserSettingsReview {
                        confirmation,
                    }),
                    ..Default::default()
                },
                Some("owner"),
                None,
            )
        };
        initialize(None).await.unwrap_err();
        host.native_turn.set(false);
        host.admitted.set(false);
        host.failure.set(Some("not-ready"));
        initialize(None).await.unwrap_err();
        host.failure.set(None);
        let review = initialize(None).await.unwrap_err();
        let evidence = review
            .downcast_ref::<garcon_execution::permission_review::PermissionReviewRequired>()
            .unwrap()
            .0
            .confirmation
            .clone();
        assert_eq!(evidence.source.permission_mode, ManualBypass);
        assert_eq!(evidence.target.permission_mode, ManualBypass);
        initialize(Some(Box::new(evidence))).await.unwrap();
        fixture.service.drain().await;
        assert_eq!(host.configurations.borrow().len(), 1);
        fixture
            .recovery
            .assert_dispatch_current(ID, &store.registry)
            .unwrap();
        assert_eq!(store.disk().await.permission_mode, ManualBypass);
    })
    .await;
}

#[tokio::test]
async fn uncertain_without_session_needs_explicit_confirmation_after_flush() {
    run_case(async {
        let store = Store::new(Normal).await;
        store
            .registry
            .update_chat(
                ID,
                ChatRegistryPatch {
                    agent_session_id: Some(None),
                    ..Default::default()
                },
            )
            .unwrap()
            .unwrap();
        store.registry.flush().await.unwrap();
        let host = Rc::new(Host::new());
        let fixture = Fixture::with_registry(host.clone(), store.registry.clone(), || DEADLINE);
        let request = || {
            fixture.service.update_session_settings(
                ID,
                AgentSessionSettingsPatch {
                    permission_mode: Some(ManualBypass),
                    ..Default::default()
                },
                Some("owner"),
                None,
            )
        };
        store.writer.failure.set(Some(Renamed));
        request().await.unwrap_err();
        assert_eq!(store.writer.injected.get(), Some(true));
        assert_eq!(
            store.registry.chat_mutation_durability(ID),
            ChatMutationDurability::Unknown
        );
        let live = store.live();
        let disk = store.disk().await;
        store.registry.flush().await.unwrap();
        let reopened = store.disk().await;
        for entry in [live, disk, reopened] {
            assert_eq!(entry.agent_session_id, None);
            assert_eq!(entry.agent_ownership_epoch, "owner");
            assert_eq!(entry.permission_mode, ManualBypass);
        }
        assert_eq!(
            store.registry.chat_mutation_durability(ID),
            ChatMutationDurability::Confirmed
        );
        assert!(
            fixture
                .recovery
                .assert_registry_current(ID, &store.registry)
                .is_err()
        );
        request().await.unwrap();
        fixture
            .recovery
            .assert_registry_current(ID, &store.registry)
            .unwrap();
        assert!(host.configurations.borrow().is_empty());
    })
    .await;
}

#[tokio::test]
async fn native_metadata_cannot_release_a_pending_live_session() {
    run_case(async {
        let store = Store::new(ManualBypass).await;
        let fixture = Fixture::with_registry(
            store.admitted_host(ManualBypass),
            store.registry.clone(),
            || DEADLINE,
        );
        fixture
            .recovery
            .require_permission_refresh(ID, &store.registry, &store.live(), Normal);
        store
            .registry
            .update_chat(
                ID,
                ChatRegistryPatch {
                    native_session: Some(Some(
                        garcon_interface::transcript::AgentNativeSessionRef {
                            owner_id: "test".into(),
                            schema_version: 1,
                            value: Opaque::from_value(json!({"file":"other"})),
                        },
                    )),
                    ..Default::default()
                },
            )
            .unwrap()
            .unwrap();
        assert!(
            fixture
                .recovery
                .assert_registry_current(ID, &store.registry)
                .is_err()
        );
        store
            .registry
            .update_chat(
                ID,
                ChatRegistryPatch {
                    agent_session_id: Some(Some("successor".into())),
                    ..Default::default()
                },
            )
            .unwrap()
            .unwrap();
        fixture
            .recovery
            .assert_registry_current(ID, &store.registry)
            .unwrap();
    })
    .await;
}

#[tokio::test]
async fn session_replacement_during_apply_skips_successor_notification() {
    run_case(async {
        let store = Store::new(Normal).await;
        let host = store.admitted_host(Normal);
        host.blocked.set(true);
        let fixture = Fixture::with_registry(host.clone(), store.registry.clone(), || DEADLINE);
        let mut operation = std::pin::pin!(fixture.service.update_session_settings(
            ID,
            AgentSessionSettingsPatch {
                permission_mode: Some(ManualBypass),
                ..Default::default()
            },
            Some("owner"),
            None
        ));
        tokio::select! {
            () = host.apply_waiting.notified() => {},
            result = &mut operation => panic!("ended before provider dispatch {result:?}"),
        }
        store
            .registry
            .update_chat(
                ID,
                ChatRegistryPatch {
                    agent_session_id: Some(Some("successor".into())),
                    permission_mode: Some(Normal),
                    ..Default::default()
                },
            )
            .unwrap()
            .unwrap();
        host.wait_for_worker.notify_one();
        let error = operation.await.unwrap_err();
        assert_eq!(
            as_domain_error(error.as_ref()).unwrap().code,
            ErrorCode::STALE_CHAT_OWNERSHIP
        );
        assert_eq!(store.live().permission_mode, Normal);
        assert_eq!(host.configurations.borrow().len(), 1);
        assert!(!host.effects.borrow().contains(&"committed"));
        fixture
            .recovery
            .assert_registry_current(ID, &store.registry)
            .unwrap();
    })
    .await;
}

#[tokio::test]
async fn rejected_model_save_keeps_the_applied_configuration_for_refresh() {
    run_case(async {
        let store = Store::new(ManualBypass).await;
        let host = store.admitted_host(ManualBypass);
        let fixture = Fixture::with_registry(host.clone(), store.registry.clone(), || DEADLINE);
        store.writer.failure.set(Some(Rejected));
        let request = |model| {
            fixture.service.update_session_settings(
                ID,
                AgentSessionSettingsPatch {
                    model,
                    permission_mode: Some(Normal),
                    ..Default::default()
                },
                Some("owner"),
                None,
            )
        };
        request(Some("next".into())).await.unwrap_err();
        assert_eq!(store.writer.injected.get(), Some(false));
        assert_eq!(host.provider_mode.get(), Some(Normal));
        assert_eq!(store.live().permission_mode, ManualBypass);
        assert_eq!(store.disk().await.permission_mode, ManualBypass);
        assert!(
            fixture
                .recovery
                .assert_registry_current(ID, &store.registry)
                .is_err()
        );
        assert!(!host.effects.borrow().contains(&"committed"));
        request(None).await.unwrap();
        let configurations = host.configurations.borrow();
        assert_eq!(configurations.len(), 2);
        assert_eq!(configurations[1].1, configurations[0].0.configuration);
        fixture
            .recovery
            .assert_registry_current(ID, &store.registry)
            .unwrap();
    })
    .await;
}

#[tokio::test]
async fn only_uncertain_delivery_or_a_saved_change_prevents_session_reuse() {
    run_case(async {
        for (failure, save_first, blocked) in [
            ("before-send", false, false),
            ("refused", false, false),
            ("incompatible", false, false),
            ("ambiguous", false, true),
            ("before-send", true, true),
            ("incompatible", true, true),
        ] {
            let store = Store::new(Normal).await;
            let host = store.admitted_host(Normal);
            let fixture = Fixture::with_registry(host.clone(), store.registry.clone(), || DEADLINE);
            host.failure.set(Some(failure));
            let patch = AgentSessionSettingsPatch {
                model: (!save_first).then(|| "next".into()),
                permission_mode: save_first.then_some(ManualBypass),
                ..Default::default()
            };
            fixture
                .service
                .update_session_settings(ID, patch, Some("owner"), None)
                .await
                .unwrap_err();
            fixture.service.drain().await;
            assert!(host.effects.borrow().contains(&"apply"));
            assert!(!host.effects.borrow().contains(&"committed"));
            assert_eq!(
                fixture
                    .recovery
                    .assert_dispatch_current(ID, &store.registry)
                    .is_err(),
                blocked,
                "{failure}"
            );
            assert_eq!(host.provider_mode.get(), Some(Normal));
            for entry in [store.live(), store.disk().await] {
                assert_eq!(entry.model, "medium");
                assert_eq!(
                    entry.permission_mode,
                    if save_first { ManualBypass } else { Normal }
                );
            }
        }
    })
    .await;
}

#[tokio::test]
async fn provider_only_edits_validate_without_replacing_turn_overrides() {
    run_case(async {
        let store = Store::new(ManualBypass).await;
        let host = store.admitted_host(Normal);
        let fixture = Fixture::with_registry(host.clone(), store.registry.clone(), || DEADLINE);
        host.failure.set(Some("session"));
        fixture
            .service
            .update_session_settings(
                ID,
                AgentSessionSettingsPatch {
                    agent_settings_patch: Some(IndexMap::from([(
                        "speed".into(),
                        Opaque::from_value(json!("fast")),
                    )])),
                    ..Default::default()
                },
                Some("owner"),
                None,
            )
            .await
            .unwrap();
        assert_eq!(host.validations.borrow().len(), 1);
        let applied = host.configurations.borrow();
        assert_eq!(applied.len(), 1);
        assert!(!applied[0].0.permission_mode_explicit);
        assert_eq!(
            applied[0].0.configuration.settings.values.as_value()["speed"],
            "fast"
        );
        assert_eq!(host.provider_mode.get(), Some(Normal));
        assert_eq!(store.live().permission_mode, ManualBypass);
    })
    .await;
}

#[tokio::test]
async fn session_refusal_preserves_the_saved_binding_and_allows_reuse() {
    run_case(async {
        for mode in [Normal, ManualBypass] {
            let store = Store::new(Normal).await;
            let host = store.admitted_host(Normal);
            let fixture = Fixture::with_registry(host.clone(), store.registry.clone(), || DEADLINE);
            host.failure.set(Some("session"));
            fixture
                .service
                .update_session_settings(
                    ID,
                    AgentSessionSettingsPatch {
                        model: Some("next".into()),
                        permission_mode: Some(mode),
                        ..Default::default()
                    },
                    Some("owner"),
                    None,
                )
                .await
                .unwrap_err();
            assert!(host.effects.borrow().contains(&"validate"));
            assert!(host.configurations.borrow().is_empty());
            assert_eq!(store.live().model, "medium");
            assert_eq!(store.disk().await.permission_mode, Normal);
            fixture
                .recovery
                .assert_registry_current(ID, &store.registry)
                .unwrap();
        }
    })
    .await;
}

#[tokio::test]
async fn refresh_after_a_lost_reply_reapplies_the_original_settings() {
    run_case(async {
        for patch in [
            AgentSessionSettingsPatch {
                model: Some("next".into()),
                ..Default::default()
            },
            AgentSessionSettingsPatch {
                permission_mode: Some(ManualBypass),
                ..Default::default()
            },
        ] {
            let store = Store::new(Normal).await;
            let host = store.admitted_host(Normal);
            let fixture = Fixture::with_registry(host.clone(), store.registry.clone(), || DEADLINE);
            let request = |patch| {
                fixture
                    .service
                    .update_session_settings(ID, patch, Some("owner"), None)
            };
            host.failure.set(Some("reply"));
            request(patch).await.unwrap_err();
            assert!(
                fixture
                    .recovery
                    .assert_registry_current(ID, &store.registry)
                    .is_err()
            );
            host.failure.set(None);
            request(AgentSessionSettingsPatch {
                permission_mode: Some(Normal),
                ..Default::default()
            })
            .await
            .unwrap();
            let applied = host.configurations.borrow();
            assert_eq!(applied.len(), 2);
            assert_eq!(applied[1].1, applied[0].0.configuration);
            assert_ne!(applied[1].1, applied[1].0.configuration);
            assert_eq!(applied[1].0.configuration.model, "medium");
            assert_eq!(host.provider_mode.get(), Some(Normal));
            fixture
                .recovery
                .assert_registry_current(ID, &store.registry)
                .unwrap();
        }
    })
    .await;
}

#[tokio::test]
async fn explicit_plan_retry_reconciles_an_uncertain_save_before_dispatch() {
    run_case(async {
        let store = Store::new(Normal).await;
        let host = store.admitted_host(Normal);
        let fixture = Fixture::with_registry(host.clone(), store.registry.clone(), || DEADLINE);
        let request = || {
            fixture.service.update_session_settings(
                ID,
                AgentSessionSettingsPatch {
                    permission_mode: Some(PermissionMode::Plan),
                    browser_review: Some(garcon_execution::session_types::BrowserSettingsReview {
                        confirmation: None,
                    }),
                    ..Default::default()
                },
                Some("owner"),
                None,
            )
        };
        store.writer.failure.set(Some(Renamed));
        request().await.unwrap_err();
        assert_eq!(
            store.registry.chat_mutation_durability(ID),
            ChatMutationDurability::Unknown
        );
        assert!(host.configurations.borrow().is_empty());
        request().await.unwrap();
        assert_eq!(
            store.registry.chat_mutation_durability(ID),
            ChatMutationDurability::Confirmed
        );
        assert_eq!(host.provider_mode.get(), Some(PermissionMode::Plan));
        fixture
            .recovery
            .assert_registry_current(ID, &store.registry)
            .unwrap();
    })
    .await;
}

struct MetadataAfterInstall(Rc<garcon_chats::store::ChatRegistry>);

#[async_trait(?Send)]
impl SettingsChatRegistry for MetadataAfterInstall {
    fn incarnation(&self, id: &str) -> Option<ChatIncarnationToken> {
        self.0.chat_incarnation(id)
    }

    fn confirmed(&self, id: &str) -> bool {
        self.0.confirmed(id)
    }

    async fn reconcile(self: Rc<Self>, id: &str) {
        self.0.clone().reconcile(id).await;
    }

    fn get_chat(&self, id: &str) -> Option<ChatRegistryEntry> {
        self.0.get_chat(id)
    }

    async fn update_chat_flushed(
        self: Rc<Self>,
        id: &str,
        patch: ChatRegistryPatch,
    ) -> WriteOutcome {
        let mut write = std::pin::pin!(self.0.update_chat_outcome(id, patch));
        std::future::poll_fn(|cx| {
            let current = self.0.get_chat(id).unwrap();
            if current.permission_mode == Normal && current.native_session.is_none() {
                self.0
                    .update_chat(
                        id,
                        ChatRegistryPatch {
                            native_session: Some(Some(
                                garcon_interface::transcript::AgentNativeSessionRef {
                                    owner_id: "test".into(),
                                    schema_version: 1,
                                    value: Opaque::from_value(json!({"file":"later"})),
                                },
                            )),
                            ..Default::default()
                        },
                    )
                    .unwrap()
                    .unwrap();
            }
            write.as_mut().poll(cx)
        })
        .await
    }
}

#[tokio::test]
async fn installed_narrowing_superseded_by_native_metadata_stays_fenced() {
    run_case(async {
        let store = Store::new(ManualBypass).await;
        let host = store.admitted_host(ManualBypass);
        let fixture = Fixture::with_registry(
            host.clone(),
            Rc::new(MetadataAfterInstall(store.registry.clone())),
            || DEADLINE,
        );
        fixture
            .service
            .update_session_settings(
                ID,
                AgentSessionSettingsPatch {
                    permission_mode: Some(Normal),
                    ..Default::default()
                },
                Some("owner"),
                None,
            )
            .await
            .unwrap_err();
        assert_eq!(store.live().permission_mode, Normal);
        assert!(store.live().native_session.is_some());
        assert_eq!(host.provider_mode.get(), Some(ManualBypass));
        assert!(
            fixture
                .recovery
                .assert_registry_current(ID, &store.registry)
                .is_err()
        );
    })
    .await;
}
