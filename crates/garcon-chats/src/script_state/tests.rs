use super::*;
use garcon_base::json_file_store::testing::{fail_directory_sync, hold_rename};
use garcon_contract::script::ScriptValue;
use garcon_ledger::{contracts::transcript_view_id, store::InitializeViewInput};
use tokio::task::LocalSet;

const CHAT: &str = "1899000000000123";

struct Fixture {
    store: Rc<ScriptStateStore>,
    key: LedgerKey,
    view: TranscriptViewId,
    path: PathBuf,
    _root: tempfile::TempDir,
}

impl Fixture {
    async fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let ledger = Rc::new(
            TranscriptLedgerStore::new_managed(root.path().to_str().unwrap(), Default::default())
                .unwrap(),
        );
        let pin = ledger.pin_chat_for_test(CHAT).await.unwrap();
        let key = ledger.capture_chat_key(CHAT).unwrap();
        let view = ledger
            .initialize_current_view(
                CHAT,
                InitializeViewInput {
                    view_id: None,
                    content_start_ordinal: 1,
                    rows: &[],
                },
            )
            .unwrap();
        let path = ledger
            .directory_for_pin(&key, &pin)
            .unwrap()
            .join("script_state.json");
        Self {
            store: ScriptStateStore::new(ledger),
            key,
            view: view.view_id,
            path,
            _root: root,
        }
    }

    async fn load(&self) -> Result<ScriptStateSnapshot, ScriptStateError> {
        self.store.load(&self.key, &self.view).await
    }

    async fn save(
        &self,
        snapshot: &ScriptStateSnapshot,
    ) -> Result<ScriptChatDataStatus, ScriptStateError> {
        self.store
            .commit(&self.key, &self.view, snapshot, data(), Rc::new(|| true))
            .await
    }
}

fn data() -> ScriptObject {
    ScriptObject::from([
        ("roster".into(), ScriptValue::Object(ScriptObject::new())),
        ("pending".into(), ScriptValue::Array(vec![])),
        ("counter".into(), ScriptValue::Number(i64::MAX.into())),
    ])
}

#[tokio::test]
async fn state_is_private_exact_and_scoped_to_the_active_view() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::new().await;
            let initial = f.load().await.unwrap();
            assert_eq!(initial.revision, 0);
            assert!(initial.data.is_empty());
            assert!(!f.path.exists());
            let other = transcript_view_id("stale").unwrap();
            assert_eq!(
                f.store.load(&f.key, &other).await,
                Err(ScriptStateError::Unavailable)
            );
            let denied = f
                .store
                .commit(&f.key, &f.view, &initial, data(), Rc::new(|| false))
                .await;
            assert_eq!(denied, Err(ScriptStateError::Cancelled));
            assert!(!f.path.exists());
            assert_eq!(f.save(&initial).await, Ok(ScriptChatDataStatus::Committed));
            assert_eq!(f.save(&initial).await, Err(ScriptStateError::Conflict));
            let loaded = f.load().await.unwrap();
            assert_eq!(loaded.revision, 1);
            assert_eq!(loaded.data, data());
            assert_eq!(f.save(&loaded).await, Ok(ScriptChatDataStatus::Unchanged));
            assert_eq!(f.load().await.unwrap(), loaded);
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                assert_eq!(
                    f.path.metadata().unwrap().permissions().mode() & 0o777,
                    0o600
                );
            }
            f.store.drain().await;
            assert_eq!(f.load().await, Err(ScriptStateError::Cancelled));
            let restarted = ScriptStateStore::new(f.store.ledger.clone());
            assert_eq!(restarted.load(&f.key, &f.view).await.unwrap(), loaded);
            restarted.drain().await;
            f.store.ledger.delete_chat(&f.key).await.unwrap();
            assert!(!f.path.exists());
        })
        .await;
}

#[tokio::test]
async fn corrupt_or_oversized_state_never_becomes_an_empty_dictionary() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::new().await;
            let empty = f.load().await.unwrap();
            for bad in [
                r#"{"version":2,"revision":1,"data":{}}"#,
                r#"{"version":1,"revision":1,"data":{"x":1,"x":2}}"#,
                r#"{"version":1,"revision":1,"data":{"x":null}}"#,
                r#"{"version":1,"revision":1,"data":{"x":"\ud800"}}"#,
                r#"{"version":1,"revision":1,"data":[]}"#,
                "{",
                &" ".repeat(MAX_FILE_BYTES + 1),
            ] {
                fs::write(&f.path, bad).unwrap();
                assert_eq!(f.load().await, Err(ScriptStateError::Corrupt));
                assert_eq!(f.save(&empty).await, Err(ScriptStateError::Corrupt));
                assert_eq!(fs::read_to_string(&f.path).unwrap(), bad);
            }
            f.store.drain().await;
            f.store.ledger.delete_chat(&f.key).await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn state_errors_distinguish_rejection_from_unconfirmed_durability() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::new().await;
            let empty = f.load().await.unwrap();
            let gate = hold_rename(&f.path, 0);
            let (failed, ()) = tokio::join!(f.save(&empty), async {
                gate.entered.await.unwrap();
                gate.release
                    .send(Err(std::io::Error::other("refused")))
                    .unwrap();
            });
            assert_eq!(failed, Err(ScriptStateError::WriteFailed));
            assert_eq!(f.load().await.unwrap(), empty);
            let _fail = fail_directory_sync(f.path.parent().unwrap());
            assert_eq!(f.save(&empty).await, Err(ScriptStateError::Unknown));
            assert_eq!(f.load().await.unwrap().revision, 1);
            assert_eq!(f.save(&empty).await, Err(ScriptStateError::Conflict));
            f.store.drain().await;
            f.store.ledger.delete_chat(&f.key).await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn cancelled_caller_does_not_release_the_pin_during_an_admitted_write() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::new().await;
            let empty = f.load().await.unwrap();
            let gate = hold_rename(&f.path, 0);
            let mut pending = Box::pin(f.save(&empty));
            assert!(futures::poll!(&mut pending).is_pending());
            gate.entered.await.unwrap();
            drop(pending);
            let mut delete = Box::pin(f.store.ledger.delete_chat(&f.key));
            assert!(futures::poll!(&mut delete).is_pending());
            let mut drain = Box::pin(f.store.drain());
            assert!(futures::poll!(&mut drain).is_pending());
            gate.release.send(Ok(())).unwrap();
            drain.await;
            delete.await.unwrap();
            assert!(!f.path.parent().unwrap().exists());
            let replacement = ScriptStateStore::new(f.store.ledger.clone());
            assert_eq!(
                replacement.load(&f.key, &f.view).await,
                Err(ScriptStateError::Unavailable)
            );
            assert!(!f.path.parent().unwrap().exists());
        })
        .await;
}
