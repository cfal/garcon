use std::path::Path;

use garcon_cases::{CaseError, replay, round_tripped, text};
use garcon_contract::{
    chat_command_contracts::{ForkChatCommandRequest, ForkRunCommandRequest},
    chat_id::parse_chat_id,
};
use tokio::task::LocalSet;

use crate::{
    command_ledger::CommandLedger,
    fork_chat::tests::{ForkMode, TARGET, fixture},
    managed_operation::ManagedAttemptFence,
};

use super::*;

#[test]
fn fork_command_identities_match_bun_without_handoff_consent() {
    replay(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/cases/fork-commands"),
        |name, args| {
            if name != "forkCommandIdentity" {
                return Err(CaseError::unhandled(name));
            }
            let input = round_tripped(name, args.get(1))?
                .ok_or_else(|| CaseError::undeliverable("missing fork input"))?;
            let payload = match text(name, args.first())? {
                Some("fork") => fork_chat_payload(
                    &serde_json::from_value::<ForkChatCommandRequest>(input.into_owned()).unwrap(),
                ),
                Some("fork-run") => {
                    let request: ForkRunCommandRequest =
                        serde_json::from_value(input.into_owned()).unwrap();
                    fork_run_payload(&request, &request.client_message_id, None).unwrap()
                }
                _ => return Err(CaseError::undeliverable("unknown fork request")),
            };
            Ok(
                json!({ "payload": payload, "wire": garcon_js::json::stringify(payload.as_value()) }),
            )
        },
    );
}

#[test]
fn only_idle_whole_and_verified_point_preparation_request_deferred_forks() {
    let source = garcon_chats::store::NewChatRegistryEntry::new(
        parse_chat_id(&json!("1795810498301000")).unwrap(),
        "test".into(),
        "model".into(),
        "/fixture".into(),
        garcon_contract::preambles::ChatPreambleSelection {
            revision: 0,
            ordered_preamble_ids: vec![],
        },
    )
    .entry;
    let selection = |up_to_ordinal, fidelity| ForkSelection {
        source_chat_id: parse_chat_id(&json!("1795810498301000")).unwrap(),
        target_chat_id: parse_chat_id(&json!(TARGET)).unwrap(),
        source: source.clone(),
        up_to_ordinal,
        fidelity,
    };
    let ordinary = |up_to_ordinal| {
        selection(
            up_to_ordinal,
            ForkFidelity::Ordinary {
                allow_handoff_fork: false,
            },
        )
    };
    assert!(ordinary(None).prompted_for_fork_run(false));
    assert!(!ordinary(None).prompted_for_fork_run(true));
    assert!(!ordinary(Some(3)).prompted_for_fork_run(false));
    assert!(
        selection(
            Some(3),
            ForkFidelity::RequiredNativePoint {
                transcript_view_id: "source-view".into(),
                anchor_ordinal: 2,
            },
        )
        .prompted_for_fork_run(true)
    );
}

#[tokio::test]
async fn fork_run_retry_defers_cleanup_to_the_recorded_native_instance_without_reforking() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let (fork, sessions, source) =
                fixture(root.path(), ForkMode::PendingRelease, true).await;
            let fork = Rc::new(fork);
            let ledger =
                Rc::new(CommandLedger::new(Default::default(), fork.clock.clone()).unwrap());
            let target = parse_chat_id(&json!(TARGET)).unwrap();
            let (record, duplicate) = accepted_record(
                ledger
                    .accept(&LedgerAcceptInput {
                        command_type: "fork-run".into(),
                        chat_id: TARGET.into(),
                        client_request_id: "fixture-request".into(),
                        payload: json!({}).into(),
                        turn_id: Some("fixture-turn".into()),
                        entry_id: None,
                    })
                    .await
                    .unwrap(),
            )
            .unwrap();
            assert!(!duplicate);
            let preparation = ForkRunPreparation {
                fork: fork.clone(),
                ledger: ledger.clone(),
                command_key: record.key,
                prompted: false,
                selection: ForkSelection {
                    source_chat_id: source.id,
                    target_chat_id: target,
                    source: source.entry,
                    up_to_ordinal: None,
                    fidelity: ForkFidelity::Ordinary {
                        allow_handoff_fork: false,
                    },
                },
                already_created: false,
                fence: None,
                project: None,
                authority: None,
                dispatch_fence: None,
                materialization_unknown: Cell::new(false),
                rollback: RefCell::default(),
                deferred_native_fork: None,
            };
            let stop = CancellationToken::new();
            let context = || DirectInputPreparationContext {
                signal: &stop,
                assert_admission_active: &|| Ok(()),
            };
            preparation.prepare(context()).await.unwrap();
            let stored = ledger.get_record(&preparation.command_key).await.unwrap();
            let state = stored.fork_preparation().unwrap();
            assert_eq!(state.phase, ForkPreparationPhase::Created);
            assert_eq!(
                state.native_cleanup.as_option().unwrap().scope.instance_id,
                "fork-fixture"
            );
            let selection = &preparation.selection;
            let snapshot = &selection.source;
            let expected = garcon_contract::chat_command_contracts::ForkSourceExpectation {
                agent_id: snapshot.agent_id.clone(),
                agent_ownership_epoch: snapshot.agent_ownership_epoch.clone(),
                transcript_view_id: "source-view".into(),
                executor_id: "local".into(),
                project_path: snapshot.project_path.clone(),
                permission_mode: snapshot.permission_mode,
                model: snapshot.model.clone(),
                api_provider_id: None,
                model_endpoint_id: None,
                model_protocol: None,
                provider_revision: None,
            };
            fork.registry
                .update_chat(
                    &selection.source_chat_id,
                    garcon_chats::store::ChatRegistryPatch {
                        model: Some("changed-parent".into()),
                        ..Default::default()
                    },
                )
                .unwrap();
            let mut child = fork.registry.get_chat(TARGET).unwrap();
            let check = |child: &ChatRegistryEntry| {
                source::check_registered_child(state, &selection.source_chat_id, &expected, child)
            };
            check(&child).unwrap();
            for snapshot in [selection.source.clone(), child.clone()] {
                let guard = ForkDispatchFence::for_child(
                    &fork,
                    selection.source_chat_id.clone(),
                    selection.target_chat_id.clone(),
                    snapshot,
                    expected.clone(),
                    |_, _| Ok(()),
                );
                guard
                    .bind(crate::fork_chat::ForkChildBinding::capture(&child))
                    .unwrap();
                guard.check_project(&expected.project_path).unwrap();
                let error = guard.check_project("/different-project").unwrap_err();
                assert_eq!(error.status, 409);
                assert_eq!(error.code, ErrorCode::STALE_CHAT_OWNERSHIP);
            }
            child.agent_ownership_epoch.push('2');
            assert_eq!(check(&child).unwrap_err().status, 409);
            child.agent_ownership_epoch = state.child_ownership_epoch.clone().unwrap();
            child.agent_session_id = Some("replacement".into());
            assert_eq!(check(&child).unwrap_err().status, 409);
            let retry = ForkRunPreparation {
                already_created: true,
                rollback: RefCell::new(Some(fork.rollback_for(
                    &preparation.selection.target_chat_id,
                    state.native_cleanup.as_option().cloned(),
                ))),
                ..preparation
            };
            retry.prepare(context()).await.unwrap();
            assert_eq!(sessions.calls.borrow().len(), 2);
            assert!(retry.compensate().await.is_ok());
            assert!(fork.ownership.has_pending(TARGET));
            assert!(retry.compensate().await.is_ok());
            assert_eq!(sessions.calls.borrow().len(), 3);
            assert!(!fork.registry.has_chat(TARGET));
            assert!(
                fork.ledger
                    .probe_current_view_for_test(TARGET)
                    .await
                    .unwrap()
                    .is_none()
            );
            assert_eq!(
                sessions.calls.borrow()[2],
                json!({"discard":"forked-session","instance":"fork-fixture"})
            );
        })
        .await;
}

#[tokio::test]
async fn prepared_deferred_fork_retry_restores_the_same_launch_plan() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let (fork, sessions, source) = fixture(root.path(), ForkMode::Deferred, true).await;
            let fork = Rc::new(fork);
            let ledger =
                Rc::new(CommandLedger::new(Default::default(), fork.clock.clone()).unwrap());
            let (record, _) = accepted_record(
                ledger
                    .accept(&LedgerAcceptInput {
                        command_type: "fork-run".into(),
                        chat_id: TARGET.into(),
                        client_request_id: "deferred-request".into(),
                        payload: json!({}).into(),
                        turn_id: Some("deferred-turn".into()),
                        entry_id: None,
                    })
                    .await
                    .unwrap(),
            )
            .unwrap();
            let preparation = ForkRunPreparation {
                fork: fork.clone(),
                ledger: ledger.clone(),
                command_key: record.key,
                prompted: true,
                selection: ForkSelection {
                    source_chat_id: source.id,
                    target_chat_id: parse_chat_id(&json!(TARGET)).unwrap(),
                    source: source.entry,
                    up_to_ordinal: None,
                    fidelity: ForkFidelity::Ordinary {
                        allow_handoff_fork: false,
                    },
                },
                already_created: false,
                fence: None,
                project: None,
                authority: None,
                dispatch_fence: None,
                materialization_unknown: Cell::new(false),
                rollback: RefCell::default(),
                deferred_native_fork: None,
            };
            let stop = CancellationToken::new();
            let context = || DirectInputPreparationContext {
                signal: &stop,
                assert_admission_active: &|| Ok(()),
            };
            let first = preparation.prepare(context()).await.unwrap();
            let expected = first.native_fork.unwrap().deferred().clone();
            let stored = ledger.get_record(&preparation.command_key).await.unwrap();
            let state = stored.fork_preparation().unwrap();
            assert_eq!(state.deferred_native_fork.as_ref(), Some(&expected));
            let retry = ForkRunPreparation {
                already_created: true,
                rollback: RefCell::new(Some(
                    fork.rollback_for(&preparation.selection.target_chat_id, None),
                )),
                deferred_native_fork: state.deferred_native_fork.clone(),
                ..preparation
            };
            let restored = retry.prepare(context()).await.unwrap();
            let restored = restored.native_fork.unwrap();
            assert_eq!(
                restored.deferred(),
                &expected,
                "a prepared retry must not become a blank start"
            );
            let restored = RunAgentTurnOptions {
                native_fork: Some(restored),
                ..Default::default()
            };
            let binding = garcon_interface::resources::create_agent_resource_ref(
                garcon_interface::resources::AgentResourceScope {
                    executor_id: "local".into(),
                    instance_id: "replacement".into(),
                    integration_id: "test".into(),
                },
                garcon_interface::resources::AgentProducerBindingKind::Producer,
                || "binding".into(),
            );
            let error =
                crate::runtime_router::launch::assert_deferred_fork_binding(&restored, &binding)
                    .unwrap_err();
            assert_eq!(
                error
                    .downcast_ref::<garcon_interface::errors::AgentCallError>()
                    .unwrap()
                    .code,
                garcon_interface::errors::AgentIntegrationErrorCode::STALE_RESOURCE
            );
            assert_eq!(sessions.calls.borrow().len(), 1);
            let source_id = retry.selection.source_chat_id.clone();
            fork.registry
                .update_chat(
                    &source_id,
                    garcon_chats::store::ChatRegistryPatch {
                        model: Some("drifted-model".into()),
                        ..Default::default()
                    },
                )
                .unwrap();
            let drifted = ForkRunPreparation {
                deferred_native_fork: state.deferred_native_fork.clone(),
                ..retry
            };
            let error = drifted.prepare(context()).await.unwrap_err();
            assert_eq!(
                error.downcast_ref::<DomainError>().unwrap().code,
                ErrorCode::STALE_TRANSCRIPT_VIEW
            );
            drifted.compensate().await.unwrap();
            assert!(!fork.registry.has_chat(TARGET));
            assert_eq!(sessions.calls.borrow().len(), 1);
        })
        .await;
}

async fn managed_preparation(
    root: &Path,
    mode: ForkMode,
    fence: ManagedAttemptFence,
) -> (ForkRunPreparation, Rc<crate::fork_chat::tests::Sessions>) {
    let (fork, sessions, source) = fixture(root, mode, true).await;
    let fork = Rc::new(fork);
    let ledger = Rc::new(CommandLedger::new(Default::default(), fork.clock.clone()).unwrap());
    let (record, _) = accepted_record(
        ledger
            .accept(&LedgerAcceptInput {
                command_type: "fork-run".into(),
                chat_id: TARGET.into(),
                client_request_id: "managed-request".into(),
                payload: json!({}).into(),
                turn_id: Some("managed-turn".into()),
                entry_id: None,
            })
            .await
            .unwrap(),
    )
    .unwrap();
    let preparation = ForkRunPreparation {
        fork,
        ledger,
        command_key: record.key,
        prompted: false,
        selection: ForkSelection {
            source_chat_id: source.id,
            target_chat_id: parse_chat_id(&json!(TARGET)).unwrap(),
            source: source.entry,
            up_to_ordinal: Some(3),
            fidelity: ForkFidelity::RequiredNativePoint {
                transcript_view_id: "source-view".into(),
                anchor_ordinal: 2,
            },
        },
        already_created: false,
        fence: Some(fence),
        project: None,
        authority: None,
        dispatch_fence: None,
        materialization_unknown: Cell::new(false),
        rollback: RefCell::default(),
        deferred_native_fork: None,
    };
    (preparation, sessions)
}

#[tokio::test]
async fn a_closed_fence_stops_a_managed_fork_before_native_creation() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let fence = ManagedAttemptFence::new();
            let (preparation, sessions) =
                managed_preparation(root.path(), ForkMode::Native, fence.clone()).await;
            fence.close();
            let stop = CancellationToken::new();
            let error = preparation
                .prepare(DirectInputPreparationContext {
                    signal: &stop,
                    assert_admission_active: &|| Ok(()),
                })
                .await
                .unwrap_err();
            assert!(error.is::<crate::managed_operation::ManagedAttemptFenced>());
            assert!(sessions.calls.borrow().is_empty());
            preparation.compensate().await.unwrap();
            assert!(!preparation.fork.registry.has_chat(TARGET));
        })
        .await;
}

#[tokio::test]
async fn a_lost_native_fork_reply_leaves_compensation_unresolved() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let (preparation, sessions) =
                managed_preparation(root.path(), ForkMode::LostReply, ManagedAttemptFence::new())
                    .await;
            let stop = CancellationToken::new();
            let error = preparation
                .prepare(DirectInputPreparationContext {
                    signal: &stop,
                    assert_admission_active: &|| Ok(()),
                })
                .await
                .unwrap_err();
            assert!(error.is::<NativeForkMaterializationUnknown>());
            assert_eq!(sessions.calls.borrow().len(), 1);
            let unresolved = preparation.compensate().await.unwrap_err();
            assert!(unresolved.is::<UnresolvedNativeFork>());
            assert!(!preparation.fork.registry.has_chat(TARGET));
        })
        .await;
}

#[test]
fn prompted_fork_refuses_unsupported_permissions_before_copying() {
    use garcon_contract::chat_modes::PermissionMode;
    let error = source::check_permission(
        "test",
        PermissionMode::BypassPermissions,
        &[PermissionMode::Default],
    )
    .unwrap_err();
    assert_eq!(error.code, ErrorCode::VALIDATION_FAILED);
    assert_eq!(error.status, 422);
    source::check_permission("test", PermissionMode::Default, &[]).unwrap();
}

#[tokio::test]
async fn prompted_fork_binds_settings_owner_and_view_but_replays_confirmed_receipts() {
    use garcon_contract::{
        chat_command_contracts::ForkSourceExpectation, chat_modes::PermissionMode,
    };
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let (fork, _, chat) = fixture(root.path(), ForkMode::Native, true).await;
            let mut entry = chat.entry;
            entry.permission_mode = PermissionMode::Default;
            let expected = ForkSourceExpectation {
                agent_id: entry.agent_id.clone(),
                agent_ownership_epoch: entry.agent_ownership_epoch.clone(),
                transcript_view_id: "source-view".into(),
                executor_id: "local".into(),
                project_path: entry.project_path.clone(),
                permission_mode: entry.permission_mode,
                model: entry.model.clone(),
                api_provider_id: None,
                model_endpoint_id: None,
                model_protocol: None,
                provider_revision: None,
            };
            source::check_settings(&expected, &entry).unwrap();
            source::check_view(&expected, "source-view").unwrap();
            assert_eq!(
                source::check_view(&expected, "replacement")
                    .unwrap_err()
                    .status,
                409
            );
            let mut input = ForkRunCommandRequest {
                expected_source: Some(expected.clone()),
                client_request_id: "request".into(),
                client_message_id: "message".into(),
                source_chat_id: chat.id,
                chat_id: parse_chat_id(&json!(TARGET)).unwrap(),
                command: "prompt".into(),
                allow_handoff_fork: None,
                images: None,
                permission_mode: None,
                thinking_mode: None,
                agent_settings: None,
                model: None,
                routing: garcon_contract::chat_command_contracts::CommandRoutingOverrides {
                    api_provider_id: OptionalNullable::ABSENT,
                    model_endpoint_id: OptionalNullable::ABSENT,
                    model_protocol: OptionalNullable::ABSENT,
                },
            };
            source::check_request(&input, ForkRunOrigin::Browser).unwrap();
            input.permission_mode = Some(PermissionMode::Default);
            assert_eq!(
                source::check_request(&input, ForkRunOrigin::Browser)
                    .unwrap_err()
                    .status,
                400
            );
            input.permission_mode = None;
            let ledger = CommandLedger::new(Default::default(), fork.clock.clone()).unwrap();
            let receipt = |request: &ForkRunCommandRequest| LedgerAcceptInput {
                command_type: "fork-run".into(),
                chat_id: TARGET.into(),
                client_request_id: request.client_request_id.clone(),
                payload: fork_run_payload(request, &request.client_message_id, None).unwrap(),
                turn_id: Some("turn".into()),
                entry_id: None,
            };
            let mut legacy = input.clone();
            legacy.expected_source = None;
            legacy.client_request_id = "legacy-request".into();
            legacy.permission_mode = Some(PermissionMode::BypassPermissions);
            let mut legacy_receipt = receipt(&legacy);
            legacy_receipt.turn_id = Some("legacy-turn".into());
            let needs_preparation =
                |origin, record: Option<&crate::command_ledger::CommandLedgerRecord>| {
                    requires_fork_preparation(&legacy, origin, record, &legacy_receipt.payload)
                };
            assert!(needs_preparation(ForkRunOrigin::Browser, None).is_err());
            assert!(needs_preparation(ForkRunOrigin::Programmatic, None).unwrap());
            let (pending, _) =
                accepted_record(ledger.accept(&legacy_receipt).await.unwrap()).unwrap();
            assert!(needs_preparation(ForkRunOrigin::Browser, Some(&pending)).is_err());
            ledger
                .settle_terminal(&pending.key, CommandTerminalStatus::Finished, [])
                .await
                .unwrap();
            let finished = ledger.get_record(&pending.key).await.unwrap();
            assert!(!needs_preparation(ForkRunOrigin::Browser, Some(&finished)).unwrap());
            legacy.permission_mode = None;
            assert_eq!(
                source::check_request(&legacy, ForkRunOrigin::Browser)
                    .unwrap_err()
                    .status,
                400
            );
            let (record, _) =
                accepted_record(ledger.accept(&receipt(&input)).await.unwrap()).unwrap();
            ledger
                .settle_terminal(&record.key, CommandTerminalStatus::Finished, [])
                .await
                .unwrap();
            entry.permission_mode = PermissionMode::BypassPermissions;
            assert_eq!(
                source::check_settings(&expected, &entry)
                    .unwrap_err()
                    .status,
                409
            );
            entry.permission_mode = expected.permission_mode;
            entry.agent_ownership_epoch.push('2');
            assert_eq!(
                source::check_settings(&expected, &entry).unwrap_err().code,
                ErrorCode::STALE_TRANSCRIPT_VIEW
            );
            entry
                .agent_ownership_epoch
                .clone_from(&expected.agent_ownership_epoch);
            entry.model.push('2');
            assert_eq!(
                source::check_settings(&expected, &entry)
                    .unwrap_err()
                    .status,
                409
            );
            input.allow_handoff_fork = Some(true);
            let (replayed, duplicate) =
                accepted_record(ledger.accept(&receipt(&input)).await.unwrap()).unwrap();
            assert!(duplicate);
            assert_eq!(replayed.status, CommandLedgerStatus::Finished);
            assert_eq!(replayed.turn_id, record.turn_id);
            input.expected_source.as_mut().unwrap().transcript_view_id = "replacement".into();
            assert!(matches!(
                ledger.accept(&receipt(&input)).await.unwrap(),
                LedgerAcceptResult::Conflict { .. }
            ));
        })
        .await;
}

#[tokio::test]
async fn drift_after_native_creation_discards_the_session_before_registration() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let (fork, sessions, chat) = fixture(root.path(), ForkMode::Native, true).await;
            let authority: AssertAuthority = Rc::new({
                let sessions = sessions.clone();
                move || {
                    if sessions.calls.borrow().is_empty() {
                        Ok(())
                    } else {
                        Err(source::stale())
                    }
                }
            });
            let selection = ForkSelection {
                source_chat_id: chat.id,
                target_chat_id: parse_chat_id(&json!(TARGET)).unwrap(),
                source: chat.entry,
                up_to_ordinal: None,
                fidelity: ForkFidelity::Ordinary {
                    allow_handoff_fork: false,
                },
            };
            let cancel = CancellationToken::new();
            let result = selection
                .create(
                    &fork,
                    TranscriptReadSignal::new(&cancel),
                    None,
                    None,
                    Some(&authority),
                    false,
                )
                .await;
            let error = result.err().unwrap();
            assert_eq!(error.downcast_ref::<DomainError>().unwrap().status, 409);
            assert!(!fork.registry.has_chat(TARGET));
            assert_eq!(
                sessions.calls.borrow().last().unwrap()["discard"],
                "forked-session"
            );
        })
        .await;
}

#[tokio::test]
async fn fork_rollback_continues_while_provider_release_is_pending() -> ExecutionOperationResult<()>
{
    use garcon_stores::settings::SettingsChange;

    LocalSet::new()
        .run_until(async {
            for (mode, activation_fails, expected_discards) in [
                (ForkMode::PendingRelease, false, 1),
                (ForkMode::PendingRelease, true, 1),
                (ForkMode::PendingReleaseWithDiscardRetry, true, 2),
            ] {
                let root = tempfile::tempdir()?;
                let (preparation, sessions) =
                    managed_preparation(root.path(), mode, ManagedAttemptFence::new()).await;
                let fork = &preparation.fork;
                let _listener = fork.settings.on_change(Rc::new(move |change| {
                    if activation_fails
                        && matches!(change, SettingsChange::List { reason, chat_id }
                    if reason == "chat-added" && chat_id == TARGET)
                    {
                        return Err("Synthetic activation failure".into());
                    }
                    Ok(())
                }));
                let stop = CancellationToken::new();
                let result = preparation
                    .prepare(DirectInputPreparationContext {
                        signal: &stop,
                        assert_admission_active: &|| Ok(()),
                    })
                    .await;
                assert_eq!(result.is_err(), activation_fails);
                if activation_fails {
                    assert!(fork.ownership.has_pending(TARGET));
                }
                preparation.compensate().await?;
                assert!(fork.ownership.has_pending(TARGET));
                preparation.compensate().await?;
                assert!(!fork.registry.has_chat(TARGET));
                let discard = json!({"discard":"forked-session","instance":"fork-fixture"});
                let calls = sessions.calls.borrow();
                assert_eq!(&calls[2..], vec![discard; expected_discards]);
            }
            Ok(())
        })
        .await
}

async fn interrupted_preparation(
    root: &Path,
    mode: ForkMode,
    cleanup: OptionalNullable<NativeForkCleanup>,
) -> ExecutionOperationResult<(ForkRunPreparation, Rc<crate::fork_chat::tests::Sessions>)> {
    let (preparation, sessions) = managed_preparation(root, mode, ManagedAttemptFence::new()).await;
    preparation
        .record(ForkPreparationPhase::Creating, None, cleanup, None)
        .await?;
    let record = preparation
        .ledger
        .get_record(&preparation.command_key)
        .await
        .ok_or("Missing command")?;
    let prepared = record.fork_preparation().ok_or("Missing preparation")?;
    preparation
        .rollback
        .replace(preparation.fork.pending_discard(
            &preparation.selection.target_chat_id,
            prepared.native_cleanup.as_option().cloned(),
        ));
    Ok((preparation, sessions))
}

#[tokio::test]
async fn interrupted_preparation_skips_stale_deletion() -> ExecutionOperationResult<()> {
    use garcon_stores::settings::SettingsChange;
    LocalSet::new().run_until(async {
        let root = tempfile::tempdir()?;
        let (preparation, sessions) = interrupted_preparation(root.path(), ForkMode::PendingRelease, OptionalNullable::ABSENT).await?;
        let _listener = preparation.fork.settings.on_change(Rc::new(|change| {
            if matches!(change, SettingsChange::List { reason, chat_id } if reason == "chat-added" && chat_id == TARGET) {
                return Err("Synthetic activation failure".into());
            }
            Ok(())
        }));
        let stop = CancellationToken::new();
        assert!(preparation.prepare(DirectInputPreparationContext {
            signal: &stop,
            assert_admission_active: &|| Ok(()),
        }).await.is_err());
        assert!(preparation.fork.ownership.has_pending(TARGET));
        preparation.compensate().await?;
        assert_eq!(sessions.calls.borrow().len(), 3);
        Ok(())
    }).await
}

#[tokio::test]
async fn interrupted_preparation_retries_discard_before_creation() -> ExecutionOperationResult<()> {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir()?;
            let native = NativeForkCleanup {
                scope: garcon_interface::resources::AgentResourceScope {
                    executor_id: "local".into(),
                    instance_id: "previous-instance".into(),
                    integration_id: "test".into(),
                },
                session: crate::session_types::StartedAgentSession {
                    agent_session_id: "previous-session".into(),
                    native_session: None,
                    native_seed_receipt: None,
                },
            };
            let (preparation, sessions) = interrupted_preparation(
                root.path(),
                ForkMode::PendingReleaseWithDiscardRetry,
                OptionalNullable::some(native.clone()),
            )
            .await?;
            let stop = CancellationToken::new();
            let context = || DirectInputPreparationContext {
                signal: &stop,
                assert_admission_active: &|| Ok(()),
            };
            assert!(preparation.prepare(context()).await.is_err());
            let record = preparation
                .ledger
                .get_record(&preparation.command_key)
                .await
                .ok_or("Missing command")?;
            assert_eq!(
                record
                    .fork_preparation()
                    .and_then(|state| state.native_cleanup.as_option()),
                Some(&native)
            );
            let discard = json!({"discard":"previous-session","instance":"previous-instance"});
            assert_eq!(
                sessions.calls.borrow().as_slice(),
                std::slice::from_ref(&discard)
            );
            preparation.prepare(context()).await?;
            preparation.compensate().await?;
            let calls = sessions.calls.borrow();
            assert_eq!(&calls[..2], &[discard.clone(), discard]);
            assert!(calls[2].get("fork").is_some());
            assert_eq!(
                calls[4],
                json!({"discard":"forked-session","instance":"fork-fixture"})
            );
            Ok(())
        })
        .await
}
