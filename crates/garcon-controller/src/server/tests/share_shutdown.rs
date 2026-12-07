use std::{future::ready, io::ErrorKind, net::SocketAddr, time::Duration};

use garcon_base::{
    domain_error::DomainError,
    json_file_store::testing::hold_rename,
    workspace_lease::{
        AcquireWorkspaceLeaseError, WORKSPACE_LOCK_NAME, WorkspaceLeaseOptions,
        acquire_workspace_lease,
    },
};
use garcon_chats::{
    shares::render_share_rows,
    store::{ChatRemovalReason, RegistryError},
};
use garcon_contract::{error_codes::ErrorCode, share_types::SharedChatOrigin};
use garcon_interface::resources::ExecutorResult;
use garcon_ledger::store::InitializeViewInput;
use garcon_stores::shares::{ShareIndexEntry, SharePublication};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
    sync::oneshot,
    task::{JoinHandle, LocalSet},
};

use super::{
    add_chat, start_with_chats,
    workspace_write_shutdown::{start_with_http_chats, wait_for_held_rename},
};
use crate::server::{Controller, SHUTDOWN_TIMEOUT, TEST_SHUTDOWN_TIMEOUT};

const CHAT: &str = "1787000000000001";

#[tokio::test]
async fn quiesce_closes_metadata_before_a_held_repair_can_resume() {
    LocalSet::new()
        .run_until(async {
            let (_root, _, _, mut controller) = start_with_chats(&[CHAT]).await;
            let surface = controller.resources.chats.take().unwrap();
            let metadata = surface.metadata_for_test();
            let mut repair = std::pin::pin!(metadata.repair());
            assert!(futures::poll!(&mut repair).is_pending());
            let quiesced = surface.quiesce_execution();
            let mut late_repair = std::pin::pin!(metadata.repair());
            assert!(futures::poll!(&mut late_repair).is_ready());
            repair.await;
            surface.dispose(quiesced).await.unwrap();
            controller.shutdown().await.unwrap();
        })
        .await;
}

fn share_publication() -> SharePublication {
    SharePublication {
        chat_id: CHAT.into(),
        title: "Synthetic share".into(),
        agent_id: "codex".into(),
        model: "fixture-model".into(),
        project_path: "/fixture".into(),
        shared_at: "2026-01-01T00:00:00.000Z".into(),
        origin: None,
        content_start_ordinal: 1,
    }
}

#[tokio::test]
async fn shutdown_keeps_the_lease_for_a_revoke_held_past_chat_disposal() {
    LocalSet::new()
        .run_until(async {
            let (_root, workspace, controller) = start_with_http_chats(&[CHAT]).await;
            let controller = controller.with_test_shutdown_timeout(SHUTDOWN_TIMEOUT);
            let (shares, _) = controller.chats().share_test_handles()();
            let share = shares.publish(CHAT, share_publication(), render_share_rows(vec![]), None).await.unwrap();
            let artifact = shares.get_text_path(&share.share_token).await.unwrap().unwrap();
            let mut rename = hold_rename(&workspace.join("shared-chats.json"), 0);
            let address = SocketAddr::from(([127, 0, 0, 1], controller.address.port()));
            let mut client = TcpStream::connect(address).await.unwrap();
            client
                .write_all(format!("DELETE /fixture/api/v1/chats/share?chatId={CHAT} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n").as_bytes())
                .await
                .unwrap();
            // DELETE ignores the body; the real revoke is already parked in its write.
            wait_for_held_rename(&mut client, &mut rename).await;
            let lock = workspace.join(WORKSPACE_LOCK_NAME);
            let closed = controller.resources.closed.clone();
            let order = controller.chats().order_tasks().clone();
            let mut shutdown = Box::pin(controller.shutdown());
            tokio::time::pause();
            tokio::select! {
                biased;
                _ = &mut shutdown => panic!("shutdown released the lease under an admitted revoke"),
                () = async {
                    while !order.is_closed() {
                        tokio::task::yield_now().await;
                    }
                } => {}
            }
            tokio::time::advance(SHUTDOWN_TIMEOUT).await;
            tokio::time::resume();
            let mut response = String::new();
            tokio::time::timeout(TEST_SHUTDOWN_TIMEOUT, async {
                tokio::select! {
                    biased;
                    _ = &mut shutdown => panic!("shutdown released the lease under an admitted revoke"),
                    result = client.read_to_string(&mut response) => {
                        if let Err(error) = result {
                            assert!(
                                matches!(error.kind(), ErrorKind::ConnectionReset | ErrorKind::ConnectionAborted),
                                "{error}"
                            );
                        }
                        assert!(response.is_empty(), "{response}");
                    }
                }
            }).await.expect("listener did not stop while the durable revoke was held");
            tokio::select! {
                biased;
                _ = &mut shutdown => panic!("shutdown skipped the admitted revoke"),
                () = async {
                    while !closed.borrow().contains(&"workspace writes drain") {
                        tokio::task::yield_now().await;
                    }
                } => {}
            }
            assert!(
                !closed.borrow().iter().any(|phase| matches!(*phase, "features" | "tickets")),
                "workspace stores closed under an admitted revoke: {:?}", closed.borrow()
            );
            assert!(closed.borrow().contains(&"chats"));
            assert!(futures::poll!(&mut shutdown).is_pending());
            assert!(lock.exists());
            rename.release.send(Ok(())).unwrap();
            assert_eq!(shutdown.await.unwrap_err().to_string(), "server: shutdown background phases timed out");
            assert!(shares.get_entry_by_chat_id(CHAT).unwrap().is_none());
            assert!(!artifact.exists());
            assert!(!lock.exists());
        })
        .await;
}

#[tokio::test]
async fn shutdown_keeps_the_lease_for_a_registry_triggered_share_revoke() {
    LocalSet::new()
        .run_until(async {
            let (_root, workspace, controller) = start_with_http_chats(&[CHAT]).await;
            let (shares, writes) = controller.chats().share_test_handles()();
            let share = shares
                .publish(CHAT, share_publication(), render_share_rows(vec![]), None)
                .await
                .unwrap();
            let artifact = shares
                .get_text_path(&share.share_token)
                .await
                .unwrap()
                .unwrap();
            let mut rename = hold_rename(&workspace.join("shared-chats.json"), 0);
            controller
                .chats()
                .registry()
                .remove_chat(CHAT, ChatRemovalReason::UserDeletion)
                .unwrap();
            tokio::select! {
                biased;
                result = &mut rename.entered => result.unwrap(),
                () = async {
                    while !writes.is_empty() {
                        tokio::task::yield_now().await;
                    }
                } => panic!("registry revocation finished before entering its held rename"),
            }

            let closed = controller.resources.closed.clone();
            let controller = controller.with_test_shutdown_timeout(SHUTDOWN_TIMEOUT);
            let mut shutdown = Box::pin(controller.shutdown());
            tokio::time::pause();
            let early = tokio::time::timeout(SHUTDOWN_TIMEOUT * 6, &mut shutdown).await;
            tokio::time::resume();
            assert!(
                early.is_err(),
                "shutdown completed with a detached writer held"
            );
            assert!(closed.borrow().contains(&"chats"));
            let options = || WorkspaceLeaseOptions {
                retries: Some(0),
                ..Default::default()
            };
            assert!(matches!(
                acquire_workspace_lease(&workspace, options()).await,
                Err(AcquireWorkspaceLeaseError::InUse(_))
            ));

            rename.release.send(Ok(())).unwrap();
            assert_eq!(
                shutdown.await.unwrap_err().to_string(),
                "server: shutdown background phases timed out"
            );
            assert!(shares.get_entry_by_chat_id(CHAT).unwrap().is_none());
            assert!(!artifact.exists());
            acquire_workspace_lease(&workspace, options())
                .await
                .unwrap()
                .release()
                .await
                .unwrap();
        })
        .await;
}

async fn park_share_creation(
    controller: &Controller,
) -> (
    oneshot::Sender<()>,
    JoinHandle<ExecutorResult<ShareIndexEntry>>,
) {
    let surface = controller.chats();
    let store = &surface.execution.start_commands.transcript_store;
    let pin = if store.uses_managed_residency() {
        let key = store.register_chat_key(CHAT).unwrap();
        Some(store.ensure_open_pinned(&key).await.unwrap())
    } else {
        None
    };
    store
        .initialize_current_view(
            CHAT,
            InitializeViewInput {
                view_id: None,
                content_start_ordinal: 1,
                rows: &[],
            },
        )
        .unwrap();
    drop(pin);
    let (shares, writes) = surface.share_test_handles()();
    let reader = surface.transcript_reader();
    let (park, parked) = oneshot::channel();
    let (release, held) = oneshot::channel();
    let creation = writes.spawn_local(async move {
        reader
            .with_stored_snapshot(
                CHAT,
                |capture| async move {
                    // As in the share POST, publication holds the snapshot's writer pin.
                    park.send(()).unwrap();
                    held.await.unwrap();
                    let publication = SharePublication {
                        origin: Some(SharedChatOrigin {
                            transcript_view_id: capture.transcript_view_id.as_str().into(),
                            last_ordinal: capture.last_ordinal,
                        }),
                        content_start_ordinal: capture.content_start_ordinal,
                        ..share_publication()
                    };
                    shares
                        .publish(CHAT, publication, render_share_rows(capture.rows), None)
                        .await
                },
                None,
            )
            .await
    });
    parked.await.unwrap();
    (release, creation)
}

#[tokio::test]
async fn shutdown_drains_share_creation_before_closing_rendering() {
    LocalSet::new()
        .run_until(async {
            let (_root, _, _, controller) = start_with_chats(&[CHAT]).await;
            let (shares, writes) = controller.chats().share_test_handles()();
            let (release, creation) = park_share_creation(&controller).await;

            let mut shutdown = Box::pin(controller.shutdown());
            tokio::select! {
                biased;
                _ = &mut shutdown => panic!("shutdown did not wait for the parked share creation"),
                () = async {
                    while !writes.is_closed() {
                        tokio::task::yield_now().await;
                    }
                } => {}
            }
            release.send(()).unwrap();
            shutdown.await.unwrap();

            let entry = creation.await.unwrap().unwrap();
            assert!(writes.is_empty());
            assert_eq!(
                shares
                    .get_entry_by_chat_id(CHAT)
                    .unwrap()
                    .unwrap()
                    .share_token,
                entry.share_token,
            );
            assert!(
                shares
                    .get_text_path(&entry.share_token)
                    .await
                    .unwrap()
                    .unwrap()
                    .exists()
            );
        })
        .await;
}

#[tokio::test]
async fn shutdown_bounds_a_parked_share_creation() {
    LocalSet::new()
        .run_until(async {
            let (_root, workspace, _, controller) = start_with_chats(&[CHAT]).await;
            let controller = controller.with_test_shutdown_timeout(SHUTDOWN_TIMEOUT);
            let closed = controller.resources.closed.clone();
            let managed = controller
                .chats()
                .execution
                .start_commands
                .transcript_store
                .uses_managed_residency();
            let (shares, writes) = controller.chats().share_test_handles()();
            let (release, creation) = park_share_creation(&controller).await;

            let mut shutdown = Box::pin(controller.shutdown());
            tokio::select! {
                biased;
                _ = &mut shutdown => panic!("shutdown skipped the held share creation"),
                () = async {
                    while !writes.is_closed() {
                        tokio::task::yield_now().await;
                    }
                } => {}
            }
            // Advances the background phase deadline, not a wall-clock bound
            // on subsequent disposal and filesystem flushes.
            tokio::time::pause();
            tokio::time::advance(SHUTDOWN_TIMEOUT).await;
            tokio::time::resume();
            let error = if managed {
                tokio::time::timeout(TEST_SHUTDOWN_TIMEOUT, async {
                    tokio::select! {
                        biased;
                        _ = &mut shutdown => panic!("shutdown retired a pinned share snapshot"),
                        () = async {
                            while !closed.borrow().contains(&"chats") {
                                tokio::task::yield_now().await;
                            }
                        } => {}
                    }
                })
                .await
                .expect("the snapshot pin blocked chat disposal rather than ledger retirement");
                assert!(workspace.join(WORKSPACE_LOCK_NAME).exists());
                release.send(()).unwrap();
                tokio::time::timeout(TEST_SHUTDOWN_TIMEOUT, shutdown)
                    .await
                    .expect("shutdown did not retire the released share snapshot")
                    .unwrap_err()
            } else {
                let error = shutdown.await.unwrap_err();
                release.send(()).unwrap();
                error
            };
            assert_eq!(
                error.to_string(),
                "server: shutdown background phases timed out"
            );
            assert!(writes.is_closed());
            let error = creation.await.unwrap().unwrap_err();
            let refusal = error.downcast_ref::<DomainError>().unwrap();
            assert_eq!(refusal.code, ErrorCode::SERVER_SHUTTING_DOWN);
            assert_eq!(refusal.status, 503);
            assert!(shares.get_entry_by_chat_id(CHAT).unwrap().is_none());
        })
        .await;
}

#[tokio::test]
async fn shutdown_keeps_the_renderer_open_for_an_accepted_share() {
    const CHAT: &str = "1787000000000001";

    LocalSet::new()
        .run_until(async {
            let (_root, _, _, controller) = start_with_chats(&[CHAT]).await;
            let (shares, writes) = controller.chats().share_test_handles()();
            let (release, held) = oneshot::channel();
            let pending = writes.spawn_local(async move {
                held.await.unwrap();
                shares
                    .publish(
                        CHAT,
                        SharePublication {
                            chat_id: CHAT.into(),
                            title: "Synthetic share".into(),
                            agent_id: "codex".into(),
                            model: "fixture-model".into(),
                            project_path: "/fixture".into(),
                            shared_at: "2026-01-01T00:00:00.000Z".into(),
                            origin: None,
                            content_start_ordinal: 1,
                        },
                        render_share_rows(vec![]),
                        None,
                    )
                    .await
            });
            let shutdown = tokio::task::spawn_local(controller.shutdown());
            tokio::time::timeout(Duration::from_secs(2), async {
                while !writes.is_closed() {
                    tokio::task::yield_now().await;
                }
            })
            .await
            .unwrap();
            release.send(()).unwrap();
            pending.await.unwrap().unwrap();
            shutdown.await.unwrap().unwrap();
        })
        .await;
}

#[tokio::test]
async fn revokes_a_deleted_chats_share_before_its_replacement_can_publish() {
    LocalSet::new()
        .run_until(async {
            let (_root, _, _, controller) = start_with_chats(&[CHAT]).await;
            let surface = controller.chats();
            let registry = surface.registry();
            let (shares, _) = surface.share_test_handles()();
            assert!(!shares.revoke_share_by_chat_id(CHAT).await.unwrap());
            let original = shares
                .publish(CHAT, share_publication(), render_share_rows(vec![]), None)
                .await
                .unwrap();

            assert!(
                registry
                    .remove_chat(CHAT, ChatRemovalReason::UserDeletion)
                    .unwrap()
            );
            add_chat(&registry, CHAT);
            let replacement = shares
                .publish(CHAT, share_publication(), render_share_rows(vec![]), None)
                .await
                .unwrap();
            assert_ne!(replacement.share_token, original.share_token);

            controller.shutdown().await.unwrap();
            assert_eq!(
                shares.get_entry_by_chat_id(CHAT).unwrap(),
                Some(replacement)
            );
            assert!(
                shares
                    .get_text_path(&original.share_token)
                    .await
                    .unwrap()
                    .is_none()
            );
        })
        .await;
}

#[tokio::test]
async fn shutdown_revokes_the_share_of_a_chat_deleted_during_the_drain() {
    const LATE_CHAT: &str = "1787000000000002";

    LocalSet::new()
        .run_until(async {
            let (_root, _, _, mut controller) = start_with_chats(&[CHAT, LATE_CHAT]).await;
            let surface = controller.resources.chats.take().unwrap();
            let registry = surface.registry();
            let ownership = surface.ownership.clone();
            let inspect_artifacts = surface.share_test_handles();
            let (shares, writes) = inspect_artifacts();
            let published = shares
                .publish(CHAT, share_publication(), render_share_rows(vec![]), None)
                .await
                .unwrap();
            let path = shares
                .get_text_path(&published.share_token)
                .await
                .unwrap()
                .unwrap();

            let (finish_deletion, held) = oneshot::channel();
            let deletion = surface.startup_tasks().spawn_local(async move {
                held.await.unwrap();
                ownership.delete(CHAT).await.unwrap();
            });
            let quiesced = surface.quiesce_execution();
            let mut dispose = Box::pin(surface.dispose(quiesced));
            tokio::select! {
                biased;
                _ = &mut dispose => panic!("shutdown did not wait for the deletion"),
                () = ready(()) => {}
            }
            assert!(!writes.is_closed(), "share writes closed before the drain");
            finish_deletion.send(()).unwrap();
            dispose.await.unwrap();
            deletion.await.unwrap();

            assert!(!registry.has_chat(CHAT));
            assert!(shares.get_entry_by_chat_id(CHAT).unwrap().is_none());
            assert!(!path.exists());
            assert!(writes.is_closed() && writes.is_empty());
            let error = registry
                .remove_chat(LATE_CHAT, ChatRemovalReason::UserDeletion)
                .unwrap_err();
            let RegistryError::Domain(refusal) = error else {
                panic!("unexpected refusal: {error}");
            };
            assert_eq!(refusal.code, ErrorCode::SERVER_SHUTTING_DOWN);
            assert!(registry.has_chat(LATE_CHAT));
            assert!(
                inspect_artifacts().1.is_empty(),
                "a removal after close spawned a revocation"
            );
            controller.shutdown().await.unwrap();
        })
        .await;
}
