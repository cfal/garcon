use garcon_interface::domain_error::as_domain_error;
use garcon_ledger::{directories::ensure_ledger_root_directory, store::InitializeViewInput};

use super::*;

const CHAT: &str = "1000000000000001";

#[tokio::test]
async fn ledger_views_probe_without_creating_a_ledger_and_answer_not_found_after_deletion() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let directory = ensure_ledger_root_directory(root.path().to_str().unwrap()).unwrap();
            let store = Rc::new(
                TranscriptLedgerStore::new_managed(&directory, Default::default()).unwrap(),
            );
            let key = store.register_chat_key(CHAT).unwrap();
            let views = LedgerViews(store.clone());

            assert!(!views.has_current_view(CHAT).await.unwrap());
            assert!(!Path::new(&directory).join(CHAT).exists());

            store
                .seed_current_view(
                    &key,
                    InitializeViewInput {
                        view_id: Some(transcript_view_id("details-view").unwrap()),
                        content_start_ordinal: 1,
                        rows: &[],
                    },
                )
                .await
                .unwrap();
            assert!(views.has_current_view(CHAT).await.unwrap());

            store.delete_chat(&key).await.unwrap();
            let error = views.has_current_view(CHAT).await.unwrap_err();
            let domain = as_domain_error(error.as_ref()).unwrap();
            assert_eq!(domain.code, ErrorCode::SESSION_NOT_FOUND);
            assert_eq!(domain.status, 404);
            TranscriptLedgerService::new(store, Default::default())
                .drain_managed_for_shutdown()
                .await
                .unwrap();
        })
        .await;
}
