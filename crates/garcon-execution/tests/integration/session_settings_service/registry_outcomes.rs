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
    let store = Store::new(from).await;
    let host = store.admitted_host(from);
    let fixture = Fixture::with_registry(host.clone(), store.registry.clone(), || DEADLINE);
    let request = |mode| {
        fixture.service.update_session_settings(
            ID,
            AgentSessionSettingsPatch {
                permission_mode: mode,
                ..Default::default()
            },
            Some("owner"),
            None,
        )
    };
    host.failure.set(Some(phase));
    request(Some(to)).await.unwrap_err();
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
    let refresh = request(None).await.unwrap_err();
    assert_eq!(
        as_domain_error(refresh.as_ref()).unwrap().code,
        ErrorCode::SESSION_BUSY
    );
    assert_eq!(host.configurations.borrow().len(), 1);
    assert_eq!(store.live().permission_mode, to);
    request(Some(from)).await.unwrap();
    {
        let configurations = host.configurations.borrow();
        assert_eq!(configurations.len(), 2);
        assert_eq!(configurations[1].1.permission_mode, to);
    }
    request(Some(to)).await.unwrap();
    let configurations = host.configurations.borrow();
    assert_eq!(configurations.len(), 3);
    assert_eq!(configurations[2].1.permission_mode, from);
    assert_eq!(host.provider_mode.get(), Some(to));
    assert!(
        store
            .writer
            .bypass_dispatches
            .borrow()
            .iter()
            .all(|(_, proved)| *proved)
    );
    fixture
        .recovery
        .assert_registry_current(ID, &store.registry)
        .unwrap();
}

async fn model_retry_repair(saved: PermissionMode, supported: Vec<PermissionMode>, lost: bool) {
    let store = Store::new(saved).await;
    let host = store.admitted_host(saved);
    *host.supported_modes.borrow_mut() = supported;
    let fixture = Fixture::with_registry(host.clone(), store.registry.clone(), || DEADLINE);
    let request = |patch| {
        fixture
            .service
            .update_session_settings(ID, patch, Some("owner"), None)
    };
    let model = || AgentSessionSettingsPatch {
        model: Some("next".into()),
        ..Default::default()
    };
    let fenced = || {
        fixture
            .recovery
            .assert_dispatch_current(ID, &store.registry)
            .is_err()
    };
    if lost {
        host.failure.set(Some("reply"));
    } else {
        store.writer.failure.set(Some(Rejected));
    }
    request(model()).await.unwrap_err();
    host.failure.set(None);
    assert_eq!(host.configurations.borrow().len(), 1);
    assert!(!host.configurations.borrow()[0].0.permission_mode_explicit);
    assert_eq!(store.live().model, "medium");
    assert!(fenced());
    for patch in [
        AgentSessionSettingsPatch::default(),
        AgentSessionSettingsPatch {
            thinking_mode: Some(ThinkingMode::None),
            ..Default::default()
        },
    ] {
        let error = request(patch).await.unwrap_err();
        assert_eq!(
            as_domain_error(error.as_ref()).unwrap().code,
            ErrorCode::SESSION_BUSY
        );
    }
    assert!(fenced());
    assert_eq!(store.live().model, "medium");
    request(model()).await.unwrap();
    assert_eq!(store.live().model, "next");
    assert_eq!(store.disk().await.model, "next");
    assert_eq!(store.live().permission_mode, saved);
    assert_eq!(host.provider_mode.get(), Some(saved));
    {
        let configurations = host.configurations.borrow();
        assert_eq!(configurations.len(), 2);
        assert!(!configurations[0].0.permission_mode_explicit);
        assert!(configurations[1].0.permission_mode_explicit);
        assert_eq!(
            configurations[1].0.configuration,
            configurations[0].0.configuration
        );
        assert_eq!(configurations[1].0.configuration.permission_mode, saved);
        if !lost {
            assert_eq!(configurations[1].1, configurations[0].0.configuration);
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
    assert!(!fenced());
    fixture
        .recovery
        .assert_registry_current(ID, &store.registry)
        .unwrap();
}

#[tokio::test]
async fn a_model_retry_on_a_single_mode_agent_repairs_settings_left_pending_by_a_rejected_write() {
    run_case(model_retry_repair(Normal, Vec::new(), false)).await;
}

#[tokio::test]
async fn a_model_retry_on_a_single_bypass_mode_agent_repairs_settings_after_a_lost_reply() {
    run_case(model_retry_repair(ManualBypass, vec![ManualBypass], true)).await;
}

#[tokio::test]
async fn a_model_retry_never_restores_a_mode_broader_than_the_recorded_live_mode() {
    run_case(async {
        let store = Store::new(ManualBypass).await;
        let host = store.admitted_host(Normal);
        *host.supported_modes.borrow_mut() = vec![ManualBypass];
        let fixture = Fixture::with_registry(host.clone(), store.registry.clone(), || DEADLINE);
        fixture
            .recovery
            .require_permission_refresh(ID, &store.registry, &store.live(), Normal);
        let error = fixture
            .service
            .update_session_settings(
                ID,
                AgentSessionSettingsPatch {
                    model: Some("next".into()),
                    ..Default::default()
                },
                Some("owner"),
                None,
            )
            .await
            .unwrap_err();
        assert_eq!(
            as_domain_error(error.as_ref()).unwrap().code,
            ErrorCode::SETTINGS_RECOVERY_REQUIRED
        );
        assert!(host.configurations.borrow().is_empty());
        assert_eq!(store.live().model, "medium");
        assert!(
            fixture
                .recovery
                .assert_dispatch_current(ID, &store.registry)
                .is_err()
        );
        fixture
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
            .await
            .unwrap();
        let configurations = host.configurations.borrow();
        assert_eq!(configurations.len(), 1);
        assert!(configurations[0].0.permission_mode_explicit);
        assert_eq!(configurations[0].1.permission_mode, Normal);
        assert_eq!(host.provider_mode.get(), Some(ManualBypass));
        assert_eq!(
            &*store.writer.bypass_dispatches.borrow(),
            &[(ManualBypass, true)]
        );
        fixture
            .recovery
            .assert_dispatch_current(ID, &store.registry)
            .unwrap();
    })
    .await;
}

#[tokio::test]
async fn refusal_needs_an_explicit_mode_matching_the_actual_live_state() {
    run_case(failed_provider("apply", Normal, BypassPermissions)).await;
}

#[tokio::test]
async fn lost_narrowing_reply_prevents_reuse_until_explicit_refresh() {
    run_case(failed_provider("reply", ManualBypass, Normal)).await;
}

#[tokio::test]
async fn a_lost_model_narrowing_needs_an_explicit_mode_before_restoring_live_bypass() {
    run_case(async {
        let store = Store::new(ManualBypass).await;
        let host = store.admitted_host(ManualBypass);
        let fixture = Fixture::with_registry(host.clone(), store.registry.clone(), || DEADLINE);
        let request = |model, mode| {
            fixture.service.update_session_settings(
                ID,
                AgentSessionSettingsPatch {
                    model,
                    permission_mode: mode,
                    ..Default::default()
                },
                Some("owner"),
                None,
            )
        };
        host.failure.set(Some("reply"));
        request(Some("next".into()), Some(Normal))
            .await
            .unwrap_err();
        host.failure.set(None);
        assert_eq!(host.provider_mode.get(), Some(Normal));
        assert_eq!(store.live().permission_mode, ManualBypass);
        assert_eq!(store.disk().await.permission_mode, ManualBypass);
        let selection = request(Some("next".into()), None).await.unwrap_err();
        assert_eq!(
            as_domain_error(selection.as_ref()).unwrap().code,
            ErrorCode::SETTINGS_RECOVERY_REQUIRED
        );
        assert_eq!(host.configurations.borrow().len(), 1);
        assert!(
            fixture
                .recovery
                .assert_dispatch_current(ID, &store.registry)
                .is_err()
        );
        for dispatched in 1..=2 {
            host.failure.set((dispatched == 1).then_some("reply"));
            let result = request(Some("next".into()), Some(ManualBypass)).await;
            if dispatched == 1 {
                result.unwrap_err();
            } else {
                result.unwrap();
            }
            assert_eq!(host.configurations.borrow().len(), dispatched + 1);
            assert_eq!(store.writer.bypass_dispatches.borrow().len(), dispatched);
            assert_eq!(store.live().model, "next");
        }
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
async fn a_model_change_awaits_a_mode_selection_while_settings_recovery_is_pending() {
    run_case(async {
        let store = Store::new(Normal).await;
        let host = store.admitted_host(Normal);
        let fixture = Fixture::with_registry(host.clone(), store.registry.clone(), || DEADLINE);
        let request = |patch| {
            fixture
                .service
                .update_session_settings(ID, patch, Some("owner"), None)
        };
        let fenced = || {
            fixture
                .recovery
                .assert_dispatch_current(ID, &store.registry)
                .is_err()
        };
        host.failure.set(Some("reply"));
        request(AgentSessionSettingsPatch {
            permission_mode: Some(ManualBypass),
            ..Default::default()
        })
        .await
        .unwrap_err();
        host.failure.set(None);
        assert!(fenced());
        let selection = request(AgentSessionSettingsPatch {
            model: Some("next".into()),
            ..Default::default()
        })
        .await
        .unwrap_err();
        let selection = as_domain_error(selection.as_ref()).unwrap();
        assert_eq!(selection.code, ErrorCode::SETTINGS_RECOVERY_REQUIRED);
        assert_eq!(selection.status, 409);
        assert!(!selection.retryable);
        let mode_less = request(AgentSessionSettingsPatch::default())
            .await
            .unwrap_err();
        assert_eq!(
            as_domain_error(mode_less.as_ref()).unwrap().code,
            ErrorCode::SESSION_BUSY
        );
        host.admitted.set(false);
        let unadmitted = request(AgentSessionSettingsPatch {
            model: Some("next".into()),
            ..Default::default()
        })
        .await
        .unwrap_err();
        let unadmitted = as_domain_error(unadmitted.as_ref()).unwrap();
        assert_eq!(unadmitted.code, ErrorCode::SESSION_BUSY);
        assert!(unadmitted.retryable);
        host.admitted.set(true);
        assert_eq!(host.configurations.borrow().len(), 1);
        assert_eq!(store.live().model, "medium");
        assert_eq!(store.live().permission_mode, ManualBypass);
        assert!(fenced());
        request(AgentSessionSettingsPatch {
            model: Some("next".into()),
            permission_mode: Some(ManualBypass),
            ..Default::default()
        })
        .await
        .unwrap();
        assert_eq!(store.live().model, "next");
        assert_eq!(store.disk().await.model, "next");
        assert_eq!(store.live().permission_mode, ManualBypass);
        assert_eq!(host.provider_mode.get(), Some(ManualBypass));
        {
            let configurations = host.configurations.borrow();
            assert_eq!(configurations.len(), 2);
            assert!(configurations[1].0.permission_mode_explicit);
            assert_eq!(configurations[1].0.configuration.model, "next");
            assert_eq!(
                configurations[1].0.configuration.permission_mode,
                ManualBypass
            );
        }
        assert_eq!(
            &*store.writer.bypass_dispatches.borrow(),
            &[(ManualBypass, true); 2]
        );
        assert!(!fenced());
        fixture
            .recovery
            .assert_registry_current(ID, &store.registry)
            .unwrap();
    })
    .await;
}

#[tokio::test]
async fn a_conditional_recovery_request_is_stale_once_another_selection_resolved_recovery() {
    run_case(async {
        let store = Store::new(Normal).await;
        let host = store.admitted_host(Normal);
        let fixture = Fixture::with_registry(host.clone(), store.registry.clone(), || DEADLINE);
        let request = |patch| {
            fixture
                .service
                .update_session_settings(ID, patch, Some("owner"), None)
        };
        let fenced = || {
            fixture
                .recovery
                .assert_dispatch_current(ID, &store.registry)
                .is_err()
        };
        let conditional = |model, mode| AgentSessionSettingsPatch {
            model,
            permission_mode: mode,
            if_settings_recovery_pending: true,
            ..Default::default()
        };
        host.failure.set(Some("reply"));
        request(AgentSessionSettingsPatch {
            permission_mode: Some(ManualBypass),
            ..Default::default()
        })
        .await
        .unwrap_err();
        host.failure.set(None);
        assert!(fenced());
        request(conditional(Some("next".into()), Some(ManualBypass)))
            .await
            .unwrap();
        assert_eq!(store.live().model, "next");
        assert!(!fenced());
        host.failure.set(Some("reply"));
        request(AgentSessionSettingsPatch {
            permission_mode: Some(Normal),
            ..Default::default()
        })
        .await
        .unwrap_err();
        host.failure.set(None);
        assert!(fenced());
        request(AgentSessionSettingsPatch {
            permission_mode: Some(ManualBypass),
            ..Default::default()
        })
        .await
        .unwrap();
        let dispatched = host.configurations.borrow().len();
        assert!(!fenced());
        let stale = request(conditional(Some("other".into()), Some(Normal)))
            .await
            .unwrap_err();
        let stale = as_domain_error(stale.as_ref()).unwrap();
        assert_eq!(stale.code, ErrorCode::STALE_CHAT_OWNERSHIP);
        assert_eq!(stale.status, 409);
        for invalid in [
            conditional(None, Some(Normal)),
            conditional(Some("other".into()), None),
        ] {
            let error = request(invalid).await.unwrap_err();
            let error = as_domain_error(error.as_ref()).unwrap();
            assert_eq!(error.code, ErrorCode::VALIDATION_FAILED);
        }
        assert_eq!(host.configurations.borrow().len(), dispatched);
        assert_eq!(host.provider_mode.get(), Some(ManualBypass));
        assert_eq!(store.live().model, "next");
        assert_eq!(store.live().permission_mode, ManualBypass);
        assert_eq!(store.disk().await.model, "next");
        assert_eq!(store.disk().await.permission_mode, ManualBypass);
        assert!(!fenced());
    })
    .await;
}

#[tokio::test]
async fn explicit_reversion_after_a_lost_widening_uses_the_refreshed_chat() {
    run_case(async {
        for replaced in [false, true] {
            let store = Store::new(Normal).await;
            let host = store.admitted_host(Normal);
            let fixture = Fixture::with_registry(host.clone(), store.registry.clone(), || DEADLINE);
            let request = |mode| {
                fixture.service.update_session_settings(
                    ID,
                    AgentSessionSettingsPatch {
                        permission_mode: mode,
                        ..Default::default()
                    },
                    Some("owner"),
                    None,
                )
            };
            host.failure.set(Some("reply"));
            request(Some(ManualBypass)).await.unwrap_err();
            host.failure.set(None);
            let blocked = || {
                fixture
                    .recovery
                    .assert_dispatch_current(ID, &store.registry)
                    .is_err()
            };
            assert!(blocked());
            let refresh = request(None).await.unwrap_err();
            assert_eq!(
                as_domain_error(refresh.as_ref()).unwrap().code,
                ErrorCode::SESSION_BUSY
            );
            assert!(blocked());
            if replaced {
                host.worker_instance.set("replacement");
                host.native_turn.set(false);
                host.admitted.set(false);
            }
            assert_eq!(store.live().permission_mode, ManualBypass);
            request(Some(Normal)).await.unwrap();
            assert_eq!(store.disk().await.permission_mode, Normal);
            assert!(!blocked());
            if replaced {
                assert_eq!(host.configurations.borrow().len(), 1);
            } else {
                let configurations = host.configurations.borrow();
                assert_eq!(configurations.len(), 2);
                assert_eq!(configurations[1].1.permission_mode, ManualBypass);
                assert_eq!(host.provider_mode.get(), Some(Normal));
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
        let request = |mode| {
            fixture.service.update_session_settings(
                ID,
                AgentSessionSettingsPatch {
                    permission_mode: mode,
                    ..Default::default()
                },
                Some("owner"),
                None,
            )
        };
        host.failure.set(Some("reply"));
        request(Some(ManualBypass)).await.unwrap_err();
        assert_eq!(host.configurations.borrow().len(), 1);
        host.failure.set(None);
        host.worker_instance.set("replacement");
        let model = || {
            fixture.service.update_session_settings(
                ID,
                AgentSessionSettingsPatch {
                    model: Some("next".into()),
                    ..Default::default()
                },
                Some("owner"),
                None,
            )
        };
        let worker_busy = |error: Box<dyn std::error::Error>| {
            assert_eq!(
                as_domain_error(error.as_ref()).unwrap().code,
                ErrorCode::SESSION_BUSY
            );
        };
        for mode in [Some(ManualBypass), None] {
            worker_busy(request(mode).await.unwrap_err());
        }
        worker_busy(model().await.unwrap_err());
        assert_eq!(host.configurations.borrow().len(), 1);
        assert!(
            fixture
                .recovery
                .assert_registry_current(ID, &store.registry)
                .is_err()
        );
        let initialize = || request(Some(ManualBypass));
        worker_busy(initialize().await.unwrap_err());
        host.native_turn.set(false);
        host.admitted.set(false);
        worker_busy(request(None).await.unwrap_err());
        let selection = model().await.unwrap_err();
        assert_eq!(
            as_domain_error(selection.as_ref()).unwrap().code,
            ErrorCode::SETTINGS_RECOVERY_REQUIRED
        );
        host.failure.set(Some("not-ready"));
        assert!(as_domain_error(model().await.unwrap_err().as_ref()).is_none());
        let unavailable = initialize().await.unwrap_err();
        assert_eq!(unavailable.to_string(), "synthetic failure");
        assert!(
            fixture
                .recovery
                .assert_dispatch_current(ID, &store.registry)
                .is_err()
        );
        host.failure.set(None);
        initialize().await.unwrap();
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
async fn model_edits_reconcile_an_uncertain_save_but_the_fence_needs_a_mode_reselection() {
    run_case(async {
        let store = Store::new(Normal).await;
        let host = store.admitted_host(Normal);
        let fixture = Fixture::with_registry(host.clone(), store.registry.clone(), || DEADLINE);
        let request = |patch| {
            fixture
                .service
                .update_session_settings(ID, patch, Some("owner"), None)
        };
        store.writer.failure.set(Some(Renamed));
        request(AgentSessionSettingsPatch {
            permission_mode: Some(ManualBypass),
            ..Default::default()
        })
        .await
        .unwrap_err();
        assert_eq!(store.writer.injected.get(), Some(true));
        assert_eq!(
            store.registry.chat_mutation_durability(ID),
            ChatMutationDurability::Unknown
        );
        assert!(host.configurations.borrow().is_empty());
        let selection = request(AgentSessionSettingsPatch {
            model: Some("next".into()),
            ..Default::default()
        })
        .await
        .unwrap_err();
        assert_eq!(
            as_domain_error(selection.as_ref()).unwrap().code,
            ErrorCode::SETTINGS_RECOVERY_REQUIRED
        );
        assert_eq!(
            store.registry.chat_mutation_durability(ID),
            ChatMutationDurability::Confirmed
        );
        assert!(
            fixture
                .recovery
                .assert_dispatch_current(ID, &store.registry)
                .is_err()
        );
        assert!(host.configurations.borrow().is_empty());
        assert_eq!(store.live().model, "medium");
        request(AgentSessionSettingsPatch {
            permission_mode: Some(ManualBypass),
            ..Default::default()
        })
        .await
        .unwrap();
        assert_eq!(host.provider_mode.get(), Some(ManualBypass));
        assert_eq!(host.configurations.borrow().len(), 1);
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

enum DrainDuring {
    Validation,
    Save,
}

async fn race_permission_change_with_drain(phase: DrainDuring) -> ExecutorResult<()> {
    let store = Store::new(Normal).await;
    let host = store.admitted_host(Normal);
    let (execution, ports) = crate::execution_coordinator::fixture("provider");
    let fixture = Fixture::with_execution(
        host.clone(),
        store.registry.clone(),
        || DEADLINE,
        Rc::default(),
        execution.clone(),
        ports.selection_lock.clone(),
    );
    execution
        .create_chat_queue_entry(ID, "next".into(), None)
        .await?;
    match phase {
        DrainDuring::Validation => host.failure.set(Some("hold-validation")),
        DrainDuring::Save => store.writer.hold.set(true),
    }
    let mut update = std::pin::pin!(fixture.service.update_session_settings(
        ID,
        AgentSessionSettingsPatch {
            permission_mode: Some(ManualBypass),
            ..Default::default()
        },
        Some("owner"),
        None,
    ));
    assert!(futures::poll!(&mut update).is_pending());
    match phase {
        DrainDuring::Validation => assert!(host.effects.borrow().contains(&"validate")),
        DrainDuring::Save => store.writer.entered.notified().await,
    }
    host.admitted.set(false);
    ports.running.set(false);
    assert!(!execution.owns_execution(ID));
    let mut drain = std::pin::pin!(execution.trigger_drain(ID));
    assert!(futures::poll!(&mut drain).is_pending());
    assert!(execution.owns_execution(ID));
    let expected = match phase {
        DrainDuring::Validation => {
            host.wait_for_worker.notify_one();
            let error = update.await.err().ok_or("expected admission refusal")?;
            assert_eq!(
                as_domain_error(error.as_ref()).map(|err| err.code),
                Some(ErrorCode::SESSION_BUSY)
            );
            Normal
        }
        DrainDuring::Save => {
            store.writer.release.notify_one();
            update.await?;
            ManualBypass
        }
    };
    assert_eq!(store.live().permission_mode, expected);
    assert_eq!(store.disk().await.permission_mode, expected);
    assert_eq!(host.provider_mode.get(), Some(expected));
    fixture
        .recovery
        .assert_dispatch_current(ID, &store.registry)?;
    tokio::try_join!(drain, ports.finish_queued_turn(&execution, ID))?;
    let control = execution.read_chat_execution_control(ID).await?;
    assert!(control.entries.is_empty());
    assert_eq!(control.recently_dispatched.len(), 1);
    Ok(())
}

#[tokio::test]
async fn drain_during_validation_refuses_before_saving_and_runs_the_queue() -> ExecutorResult<()> {
    LocalSet::new()
        .run_until(tokio::time::timeout(
            Duration::from_secs(15),
            race_permission_change_with_drain(DrainDuring::Validation),
        ))
        .await?
}

#[tokio::test]
async fn drain_during_save_allows_confirmation_and_runs_the_queue() -> ExecutorResult<()> {
    LocalSet::new()
        .run_until(tokio::time::timeout(
            Duration::from_secs(15),
            race_permission_change_with_drain(DrainDuring::Save),
        ))
        .await?
}
