use garcon_base::panic_containment::test_fault;
use garcon_contract::chat_activity::ChatRunOutcome;
use garcon_ledger::{contracts::RunOrigin, fault_points};

use super::{super::physical_lifecycle::seed_writer, *};

#[tokio::test]
#[ignore = "opt-in managed ledger outcome repair gate"]
async fn managed_metadata_restores_a_terminal_after_restart_but_not_on_its_successor() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let controller = start_managed_controller(root.path(), 10).await;
            let _recorder = Recorder::install(root.path());
            let gate = serving_gate(&controller, root.path()).await;
            let (key, view) = seed_writer(&gate, TARGET).await;
            let pin = gate.store.pin_installed(&key).unwrap();
            gate.store
                .append(
                    TARGET,
                    &view,
                    &[LedgerRowDraft {
                        at: AT.into(),
                        provider_meta: None,
                        data: LedgerRowData::RunEnded {
                            outcome: RunOutcome::Finished,
                            origin: RunOrigin::Provider,
                            error: None,
                        },
                    }],
                )
                .unwrap();
            drop(pin);
            controller.shutdown().await.unwrap();

            let controller = start_managed_controller(root.path(), 10).await;
            let surface = controller.chats();
            let metadata = surface.metadata_for_test();
            let chat = ChatId::parse_str(TARGET).unwrap();
            timeout(WAIT, metadata.repair()).await.unwrap();
            assert_eq!(
                metadata.get_run_outcome(&chat),
                Some(ChatRunOutcome::Finished)
            );

            let store = &surface.execution.start_commands.transcript_store;
            let key = store.capture_chat_key(TARGET).unwrap();
            store.evict_if_idle(&key).await.unwrap();
            assert!(store.pin_installed(&key).is_err());
            let mut read_joined = test_fault::hold(
                fault_points::ACTIVITY_READ_JOINED,
                &store.ledger_directory_for_test(TARGET),
            );
            let repair = tokio::task::spawn_local({
                let metadata = metadata.clone();
                let chat = chat.clone();
                async move { metadata.prepare_run_outcome_repair(&chat).await }
            });
            timeout(WAIT, read_joined.entered()).await.unwrap();
            store.evict_if_idle(&key).await.unwrap();
            drop(
                store
                    .pin_installed(&key)
                    .expect("The scan lost its writer pin before rechecking the result"),
            );

            let registry = surface.registry();
            assert!(
                registry
                    .remove_chat(TARGET, ChatRemovalReason::UserDeletion)
                    .unwrap()
            );
            timeout(WAIT, store.delete_chat(&key))
                .await
                .unwrap()
                .unwrap();
            let successor = store.register_chat_key(TARGET).unwrap();
            assert_ne!(successor, key);
            assert!(registry.add_chat(entry(root.path(), TARGET)).unwrap());
            registry.flush().await.unwrap();
            let pin = store.ensure_open_pinned(&successor).await.unwrap();
            let next = store
                .initialize_current_view(
                    TARGET,
                    InitializeViewInput {
                        view_id: Some(view.clone()),
                        content_start_ordinal: 1,
                        rows: &[],
                    },
                )
                .unwrap();
            assert_eq!(next.view_id, view);
            drop(pin);
            assert!(
                timeout(WAIT, repair).await.unwrap().unwrap().is_none(),
                "A retired outcome read produced a publication for the same-ID successor"
            );
            assert_eq!(metadata.get_run_outcome(&chat), None);
            controller.shutdown().await.unwrap();
        })
        .await;
}
