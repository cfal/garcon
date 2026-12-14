use std::{future::ready, pin::pin, time::Duration};

use garcon_base::json_file_store::testing::hold_rename;
use serde_json::{Value, json};

use super::*;

struct Rendering;

#[async_trait::async_trait(?Send)]
impl ShareRendering for Rendering {
    async fn render_share_snapshot(
        &self,
        header: ShareSnapshotHeader,
        content_start: u64,
        render: RenderShareRows,
        signal: Option<&CancellationToken>,
    ) -> TaskWorkerResult<RenderedShareSnapshot> {
        let stop = CancellationToken::new();
        Ok(render(header, content_start, signal.unwrap_or(&stop))?)
    }

    async fn upgrade_share_snapshot(
        &self,
        _: String,
        _: ShareSnapshotFormat,
        _: PathBuf,
    ) -> TaskWorkerResult<Option<RenderedShareSnapshot>> {
        panic!("new shares do not need an upgrade")
    }
}

#[tokio::test]
async fn share_revoke_reports_presence_under_the_chat_lock_and_drains_on_close() {
    const CHAT: &str = "1000000000000001";
    let root = tempfile::tempdir().unwrap();
    let store = ShareStore::new(root.path(), ShareStoreOptions::new(Rc::new(Rendering)));
    store.init().await.unwrap();
    let publication = SharePublication {
        chat_id: CHAT.into(),
        title: "Synthetic share".into(),
        agent_id: "test".into(),
        model: "synthetic-model".into(),
        project_path: "/fixture".into(),
        shared_at: "2026-01-01T00:00:00.000Z".into(),
        origin: None,
        content_start_ordinal: 1,
    };
    let persistence = store.persistence();
    let index_path = store.index_path();
    tokio::time::timeout(Duration::from_secs(5), async {
        let mut publish_hold = hold_rename(&index_path, 0);
        let render: RenderShareRows = Box::new(|header, start, _| {
            assert_eq!(start, 1);
            Ok(RenderedShareSnapshot {
                header,
                snapshot: b"synthetic snapshot".to_vec(),
                text: b"synthetic text".to_vec(),
            })
        });
        let chat = CHAT.parse().unwrap();
        let mut publish = pin!(store.publish(&chat, publication, render, None));
        let (absent, ()) = tokio::join!(
            biased;
            store.revoke_share_by_chat_id(CHAT),
            async {
                tokio::select! {
                    result = &mut publish => panic!("publish settled before rename: {result:?}"),
                    reached = &mut publish_hold.entered => reached.unwrap(),
                }
            }
        );
        assert!(!absent.unwrap());
        assert!(store.get_entry_by_chat_id(CHAT).unwrap().is_none());

        let mut revoke = pin!(store.revoke_share_by_chat_id(CHAT));
        tokio::select! {
            biased;
            result = &mut revoke => panic!("revoke bypassed the publishing chat lock: {result:?}"),
            () = ready(()) => {}
        }
        publish_hold.release.send(Ok(())).unwrap();
        let entry = publish.await.unwrap();
        assert_eq!(
            store.get_entry_by_chat_id(CHAT).unwrap(),
            Some(entry.clone())
        );
        assert!(store.artifact(&entry.share_token, "txt").is_file());

        let mut revoke_hold = hold_rename(&index_path, 0);
        tokio::select! {
            result = &mut revoke => panic!("revoke settled before rename: {result:?}"),
            reached = &mut revoke_hold.entered => reached.unwrap(),
        }
        persistence.seal();
        let mut drained = pin!(persistence.wait());
        tokio::select! {
            biased;
            () = &mut drained => panic!("close did not wait for the admitted revocation"),
            () = ready(()) => {}
        }
        assert!(store.get_entry_by_chat_id(CHAT).unwrap().is_some());
        revoke_hold.release.send(Ok(())).unwrap();
        assert!(revoke.await.unwrap());
        drained.await;

        assert!(store.get_entry_by_chat_id(CHAT).unwrap().is_none());
        assert!(!store.artifact(&entry.share_token, "txt").exists());
        assert!(!store.artifact(&entry.share_token, "ndjson").exists());
        let index: Value =
            garcon_js::json::from_slice(&fs::read(&index_path).await.unwrap()).unwrap();
        assert_eq!(index, json!({"version": 2, "shares": {}}));
    })
    .await
    .expect("share writes did not drain");
}
