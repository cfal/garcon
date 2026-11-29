use std::{future::ready, time::Duration};

use garcon_chats::store::ChatRemovalReason;
use garcon_stores::shares::SharePublication;
use tokio::{sync::oneshot, task::LocalSet};

use super::start_with_chats;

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
                        vec![],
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
async fn shutdown_revokes_the_share_of_a_chat_deleted_during_the_drain() {
    const CHAT: &str = "1787000000000001";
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
                    vec![],
                    None,
                )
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
            let reserved = surface.quiesce_execution();
            let mut dispose = Box::pin(surface.dispose(reserved));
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
            registry
                .remove_chat(LATE_CHAT, ChatRemovalReason::UserDeletion)
                .unwrap();
            assert!(
                inspect_artifacts().1.is_empty(),
                "a removal after close spawned a revocation"
            );
            controller.shutdown().await.unwrap();
        })
        .await;
}
