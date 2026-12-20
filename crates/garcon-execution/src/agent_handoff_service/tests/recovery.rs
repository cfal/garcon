use super::*;

async fn registry_retry_after_write_failure(tags: &[&str]) {
    use garcon_base::json_file_store::testing::hold_rename;
    use garcon_chats::store::ChatRegistryPatch;

    let dir = tempfile::tempdir().unwrap();
    let (service, runtime) = service(dir.path()).await;
    let intent = decide(&service).await;
    let registry = &service.deps.registry;
    let request = service.roll_forward(intent.clone());
    tokio::pin!(request);
    let mut failures = 0;
    let error = loop {
        let gate = hold_rename(registry.path(), 0);
        tokio::select! {
            result = &mut request => break result.unwrap_err(),
            entered = gate.entered => {
                entered.unwrap();
                if failures == 0 && !tags.is_empty() {
                    registry.update_chat(CHAT, ChatRegistryPatch {
                        tags: Some(tags.iter().map(|tag| (*tag).to_owned()).collect()),
                        ..Default::default()
                    }).unwrap().unwrap();
                }
                failures += 1;
                gate.release.send(Err(std::io::Error::other("Synthetic registry failure"))).unwrap();
            }
        }
    };
    assert_eq!(
        as_domain_error(error.as_ref()).unwrap().code,
        ErrorCode::OWNERSHIP_TRANSFER_PENDING
    );
    assert!(failures >= REQUEST_ATTEMPTS);
    assert_eq!(
        runtime.journal.pending_handoffs().as_slice(),
        std::slice::from_ref(&intent)
    );
    assert_eq!(runtime.reopen_attempts.get(), 0);
    assert_eq!(runtime.commits.get(), 0);
    let journal: Value = garcon_js::json::from_slice(
        &std::fs::read(dir.path().join("agent-ownership-journal.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(
        journal["ownershipIntents"][0]["operationId"],
        intent.operation_id
    );
    runtime.committed.notified().await;
    assert_recovered(&service, 2).await;
    assert_eq!(runtime.reopen_attempts.get(), 1);
    assert_eq!(runtime.commits.get(), 1);
    service.drain().await;
    registry.drain().await;
    runtime.journal.drain().await;
    runtime.ledger.drain_managed_for_shutdown().await.unwrap();
    let (restarted, restarted_runtime) = super::service(dir.path()).await;
    restarted.recover_pending_handoffs().await;
    assert_eq!(restarted_runtime.reopen_attempts.get(), 0);
    assert_recovered(&restarted, 2).await;
    let entry = restarted.deps.registry.get_chat(CHAT).unwrap();
    assert_eq!(entry.agent_ownership_epoch, "target-epoch");
    assert_eq!(entry.tags, tags);
    restarted_runtime
        .ledger
        .drain_managed_for_shutdown()
        .await
        .unwrap();
}

#[tokio::test]
async fn registry_write_exhaustion_recovers_after_storage_recovers() {
    run_recovery_case(registry_retry_after_write_failure(&[])).await;
}

#[tokio::test]
async fn matching_target_after_tag_edit_still_requires_registry_confirmation() {
    run_recovery_case(registry_retry_after_write_failure(&["synthetic"])).await;
}

#[tokio::test]
async fn removal_retry_reconfirms_a_changed_binding_before_discharge() {
    use garcon_chats::store::ChatRegistryPatch;

    run_recovery_case(async {
        let dir = tempfile::tempdir().unwrap();
        let (service, runtime) = service(dir.path()).await;
        let intent = decide(&service).await;
        let writer = &runtime.journal_writer;
        writer
            .discharge
            .replace(Some((intent.operation_id.clone(), 1)));
        service.recover_pending_handoffs().await;
        assert_eq!(writer.discharge_attempts.get(), 1);
        assert!(runtime.journal.has_pending(CHAT));
        assert_eq!(runtime.reopen_attempts.get(), 0);
        let registry = &service.deps.registry;
        let changed = registry
            .update_chat(
                CHAT,
                ChatRegistryPatch {
                    model: Some("other-model".into()),
                    tags: Some(vec!["preserved".into()]),
                    ..Default::default()
                },
            )
            .unwrap()
            .unwrap();
        assert_eq!(changed.entry.model, "other-model");
        service.drain().await;
        assert_recovered(&service, 2).await;
        let installed = registry.get_chat(CHAT).unwrap();
        assert_eq!(installed.model, intent.target.execution.model);
        assert_eq!(installed.tags, ["preserved"]);
        assert_eq!(writer.discharge_attempts.get(), 2);
        assert_eq!(runtime.reopen_attempts.get(), 1);
        assert_eq!(runtime.commits.get(), 1);
        let disk = ChatRegistry::open(dir.path()).await.unwrap();
        assert_eq!(disk.get_chat(CHAT).unwrap().model, installed.model);
        runtime.ledger.drain_managed_for_shutdown().await.unwrap();
    })
    .await;
}

#[tokio::test]
async fn producer_retry_preserves_later_path_settings_and_session_edits() {
    use garcon_chats::store::{ChatRegistryPatch, ChatRegistryProjectPathUpdate};
    use garcon_contract::ws_events::ChatProjectPathUpdatedPayload;

    run_recovery_case(async {
        let dir = tempfile::tempdir().unwrap();
        let (service, runtime) = service(dir.path()).await;
        decide(&service).await;
        let registry = &service.deps.registry;
        let (release, hold) = tokio::sync::oneshot::channel();
        runtime.hold_reopen.replace(Some(hold));
        runtime.reopen_failures.set(1);
        tokio::join!(service.recover_pending_handoffs(), async {
            runtime.reopen_started.notified().await;
            assert!(!runtime.journal.has_pending(CHAT));
            assert_eq!(runtime.commits.get(), 0);
            registry
                .update_project_path(
                    CHAT,
                    ChatRegistryProjectPathUpdate {
                        path: ChatProjectPathUpdatedPayload {
                            chat_id: CHAT.into(),
                            previous_project_path: "/target".into(),
                            project_path: "/later".into(),
                            effective_project_key: "/later".into(),
                        },
                        native_session: OptionalNullable::ABSENT,
                    },
                )
                .await
                .unwrap()
                .unwrap();
            release.send(()).unwrap();
        });
        assert_eq!(runtime.reopen_attempts.get(), 1);
        assert_eq!(runtime.commits.get(), 0);
        let edited = registry
            .update_chat(
                CHAT,
                ChatRegistryPatch {
                    model: Some("later-model".into()),
                    agent_session_id: Some(Some("later-session".into())),
                    ..Default::default()
                },
            )
            .unwrap()
            .unwrap()
            .entry;
        assert_eq!(edited.project_path, "/later");
        assert_eq!(edited.model, "later-model");
        assert_eq!(edited.agent_session_id.as_deref(), Some("later-session"));
        assert_eq!(edited.agent_ownership_epoch, "target-epoch");
        service.drain().await;
        assert_eq!(runtime.reopen_attempts.get(), 2);
        assert_eq!(runtime.commits.get(), 1);
        assert_eq!(registry.get_chat(CHAT).unwrap(), edited);
        assert_producer_publishes(&service, &runtime, 3).await;
        registry.flush().await.unwrap();
        let reopened = ChatRegistry::open(dir.path()).await.unwrap();
        let persisted = reopened.get_chat(CHAT).unwrap();
        assert_eq!(
            persisted.agent_ownership_epoch,
            edited.agent_ownership_epoch
        );
        assert_eq!(persisted.executor_id, edited.executor_id);
        assert_eq!(persisted.agent_id, edited.agent_id);
        assert_eq!(persisted.project_path, edited.project_path);
        assert_eq!(persisted.model, edited.model);
        assert_eq!(persisted.agent_session_id, edited.agent_session_id);
        runtime.ledger.drain_managed_for_shutdown().await.unwrap();
    })
    .await;
}

#[tokio::test]
async fn producer_retry_leaves_a_recreated_identical_target_untouched() {
    use garcon_chats::store::ChatRemovalReason;

    run_recovery_case(async {
        let dir = tempfile::tempdir().unwrap();
        let (service, runtime) = service(dir.path()).await;
        let intent = decide(&service).await;
        runtime.reopen_failures.set(1);
        service.recover_pending_handoffs().await;
        assert!(
            service.recoveries.borrow()[&intent.operation_id]
                .scheduled
                .get()
        );
        assert!(!runtime.journal.has_pending(CHAT));
        assert_eq!(runtime.reopen_attempts.get(), 1);
        let registry = &service.deps.registry;
        let entry = registry.get_chat(CHAT).unwrap();
        let prior = registry.chat_ownership(CHAT, EXECUTOR).unwrap();
        assert!(
            registry
                .remove_chat(CHAT, ChatRemovalReason::UserDeletion)
                .unwrap()
        );
        assert!(
            registry
                .add_chat(NewChatRegistryEntry {
                    id: ChatId::parse_str(CHAT).unwrap(),
                    entry: entry.clone(),
                })
                .unwrap()
        );
        assert_eq!(registry.get_chat(CHAT).unwrap(), entry);
        assert_ne!(registry.chat_ownership(CHAT, EXECUTOR).unwrap(), prior);
        let successor = runtime.ledger.open_producer(CHAT, "codex").unwrap();
        runtime.producer.replace(Some(successor.clone()));
        service.drain().await;
        assert!(
            !service
                .recoveries
                .borrow()
                .contains_key(&intent.operation_id)
        );
        assert!(!successor.closed());
        assert_eq!(runtime.reopen_attempts.get(), 1);
        assert_eq!(runtime.commits.get(), 0);
        assert_eq!(registry.get_chat(CHAT).unwrap(), entry);
        assert_producer_publishes(&service, &runtime, 3).await;
        registry.flush().await.unwrap();
        runtime.ledger.drain_managed_for_shutdown().await.unwrap();
    })
    .await;
}

#[tokio::test]
async fn adoption_defers_conflicting_repairs_until_the_handoff_is_discharged() {
    use crate::agent_registry::AdoptionChatRegistry;
    use garcon_interface::producer::AgentEstablishedSession;
    use garcon_ledger::{
        adoption::{
            TranscriptAdoptionOptions, TranscriptAdoptionRegistry, TranscriptAdoptionService,
            TranscriptSessionCache,
        },
        view_reader::TranscriptViewAdoption,
    };

    run_recovery_case(async {
        const PEER: &str = "1795810498301001";
        let dir = tempfile::tempdir().unwrap();
        let (service, runtime) = service(dir.path()).await;
        add_configured_source(&service, PEER, |entry| {
            entry.agent_session_id = Some("peer-session".into());
        })
        .await;
        let intent = decide(&service).await;
        let registry = Rc::new(AdoptionChatRegistry::new(service.deps.registry.clone()));
        let adoption = TranscriptAdoptionService::new(TranscriptAdoptionOptions {
            store: service.deps.store.clone(),
            registry: registry.clone(),
            clock: None,
            on_adopted: None,
            logger: None,
        });
        let cached = |chat: &str| registry.get_chat(chat).unwrap().session;
        let key = adoption.capture_chat_key(CHAT).unwrap();
        let source = cached(CHAT);
        assert_eq!(source.agent_session_id.as_deref(), Some("source-native"));
        service.apply_ledger_boundary(&intent).await.unwrap();
        let view = adoption.ensure(&key, None).await.unwrap();
        assert_eq!(view.content_start_ordinal, 3);
        assert_eq!(cached(CHAT), source);
        let peer = adoption.capture_chat_key(PEER).unwrap();
        assert!(cached(PEER).agent_session_id.is_some());
        adoption.ensure(&peer, None).await.unwrap();
        assert_eq!(cached(PEER), TranscriptSessionCache::default());
        runtime
            .journal
            .apply_handoff_decision(&intent.operation_id)
            .await
            .unwrap();
        registry.update_session_cache(CHAT, source).unwrap();
        assert_eq!(cached(CHAT), TranscriptSessionCache::default());
        assert!(runtime.journal.has_pending(CHAT));
        service.recover_pending_handoffs().await;
        assert_recovered(&service, 2).await;
        let producer = runtime.producer.borrow().clone().unwrap();
        producer
            .sink()
            .publish(AgentProducerEvent::Session {
                session: AgentEstablishedSession {
                    agent_session_id: "target-session".into(),
                    native_session: None,
                    native_seed_receipt: None,
                },
            })
            .unwrap();
        assert!(cached(CHAT).agent_session_id.is_none());
        assert_eq!(
            adoption.ensure(&key, None).await.unwrap().view_id,
            view.view_id
        );
        assert_eq!(
            cached(CHAT).agent_session_id.as_deref(),
            Some("target-session")
        );
        service.deps.registry.flush().await.unwrap();
        runtime.ledger.drain_managed_for_shutdown().await.unwrap();
    })
    .await;
}

#[tokio::test]
async fn foreground_replay_waits_for_the_tracked_writer_after_startup_waiter_drops() {
    run_recovery_case(async {
        let dir = tempfile::tempdir().unwrap();
        let (service, runtime) = service(dir.path()).await;
        let intent = decide(&service).await;
        let writer = &runtime.journal_writer;
        writer
            .discharge
            .replace(Some((intent.operation_id.clone(), REQUEST_ATTEMPTS + 1)));
        let (release, hold) = tokio::sync::oneshot::channel();
        writer.hold_discharge.replace(Some(hold));
        tokio::select! {
            () = service.recover_pending_handoffs() => {
                panic!("Recovery finished before journal removal");
            }
            () = writer.discharge_held.notified() => {}
        }
        let original = service.recoveries.borrow()[&intent.operation_id].clone();
        let key = format!("chat:{CHAT}");
        let mut replay = std::pin::pin!(service.deps.chat_mutation_lock.run_exclusive(
            &key,
            || service.resume_handoff(intent.clone()),
            None,
        ));
        assert!(futures::poll!(replay.as_mut()).is_pending());
        assert!(!original.stop.is_cancelled());
        assert_eq!(writer.discharge_attempts.get(), 1);
        assert_eq!(runtime.reopen_attempts.get(), 0);
        release.send(()).unwrap();
        let error = replay.await.unwrap().unwrap_err();
        assert_eq!(
            as_domain_error(error.as_ref()).unwrap().code,
            ErrorCode::OWNERSHIP_TRANSFER_PENDING
        );
        assert!(original.stop.is_cancelled());
        assert_eq!(writer.discharge_attempts.get(), REQUEST_ATTEMPTS + 1);
        let replacement = service.recoveries.borrow()[&intent.operation_id].clone();
        assert!(!Rc::ptr_eq(&replacement, &original));
        assert!(replacement.scheduled.get());
        service.drain().await;
        assert_eq!(writer.discharge_attempts.get(), REQUEST_ATTEMPTS + 2);
        assert_eq!(runtime.reopen_attempts.get(), 1);
        assert_eq!(runtime.commits.get(), 1);
        assert_recovered(&service, 2).await;
    })
    .await;
}

#[tokio::test]
async fn foreground_winner_retires_a_waiting_recovery_without_a_second_reopen() {
    run_recovery_case(async {
        let dir = tempfile::tempdir().unwrap();
        let (service, runtime) = service(dir.path()).await;
        let intent = decide(&service).await;
        service
            .deps
            .chat_mutation_lock
            .run_exclusive(
                &format!("chat:{CHAT}"),
                || async {
                    let mut startup = std::pin::pin!(service.recover_pending_handoffs());
                    assert!(futures::poll!(startup.as_mut()).is_pending());
                    let waiting = service.recoveries.borrow()[&intent.operation_id].clone();
                    assert_eq!(waiting.step.get(), RecoveryStep::LedgerBoundary);
                    assert_eq!(runtime.reopen_attempts.get(), 0);
                    service.resume_handoff(intent).await.unwrap();
                    assert!(waiting.stop.is_cancelled());
                    startup.await;
                },
                None,
            )
            .await
            .unwrap();
        service.drain().await;
        assert!(service.recoveries.borrow().is_empty());
        assert_eq!(runtime.reopen_attempts.get(), 1);
        assert_eq!(runtime.commits.get(), 1);
        assert_recovered(&service, 2).await;
        assert_producer_publishes(&service, &runtime, 3).await;
    })
    .await;
}
