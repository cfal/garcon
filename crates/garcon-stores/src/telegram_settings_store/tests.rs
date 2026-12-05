use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use garcon_base::json_file_store::{QUARANTINE_INFIX, ReadJsonStateError};
use garcon_js::clock::{ManualClock, SystemClock};

use super::*;

fn identity() -> TelegramBotIdentity {
    TelegramBotIdentity {
        id: Number(123.0),
        username: " @@Garcon_BOT ".into(),
        first_name: "Garcon".into(),
    }
}

fn recipient(offset: f64) -> TelegramLinkResolution {
    TelegramLinkResolution {
        next_offset: Some(Number(offset)),
        recipient: Some(TelegramResolvedRecipient {
            chat_id: "1234".into(),
            username: Some("  @ALICE  ".into()),
            display_name: Some("Alice A.".into()),
        }),
    }
}

fn offset(offset: f64) -> TelegramLinkResolution {
    TelegramLinkResolution {
        next_offset: Some(Number(offset)),
        recipient: None,
    }
}

async fn oracle(action: &str, path: &Path) -> Vec<u8> {
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/telegram_settings_oracle.ts");
    let output = tokio::process::Command::new("bun")
        .arg(script)
        .arg(action)
        .arg(path)
        .output()
        .await
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let mut status = output.stdout;
    assert_eq!(status.pop(), Some(b'\n'));
    status
}

#[tokio::test]
async fn original_and_rust_read_and_write_each_others_notification_file() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("notifications.json");
    let config = root.path().to_str().unwrap();
    let initial_status = oracle("link", &path).await;
    let bun_written = tokio::fs::read(&path).await.unwrap();
    let store = TelegramSettingsStore::open(config, Arc::new(SystemClock))
        .await
        .unwrap();
    assert_eq!(tokio::fs::read(&path).await.unwrap(), bun_written);
    assert_eq!(
        serde_json::to_vec(&store.public_status()).unwrap(),
        initial_status
    );
    assert!(store.is_configured());
    assert_eq!(store.bot_token(), "fixture-token");
    let pending = store.pending_recipient_link().unwrap();
    assert_eq!(pending.bot_id, Some(Number(123.0)));
    assert_eq!(pending.link_code.len(), 32);
    assert!(
        store
            .apply_recipient_link_result(&pending, recipient(7.0))
            .await
            .unwrap()
    );
    let linked = store.public_status();
    let rust_written = tokio::fs::read(&path).await.unwrap();
    assert_eq!(
        oracle("normalize", &path).await,
        serde_json::to_vec(&linked).unwrap()
    );
    assert_eq!(tokio::fs::read(&path).await.unwrap(), rust_written);
    assert_eq!(
        oracle("clear", &path).await,
        serde_json::to_vec(&linked).unwrap()
    );
    let store = TelegramSettingsStore::open(config, Arc::new(SystemClock))
        .await
        .unwrap();
    assert_eq!(store.recipient_chat_id(), "");
    assert_eq!(store.snapshot().update_offset, Some(Number(7.0)));
    assert_eq!(store.bot_token(), "fixture-token");
    assert!(store.pending_recipient_link().is_none());

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            tokio::fs::metadata(&path)
                .await
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o600
        );
    }
}

#[tokio::test]
async fn normalizes_the_versioned_file_like_the_original() {
    let root = tempfile::tempdir().unwrap();
    let config = root.path().to_str().unwrap();
    let path = root.path().join("notifications.json");
    for digits in ["-1", "-0.0", "5.25", "9007199254740992", "9007199254740991"] {
        let raw = format!(
            r#"{{"version":1.0,"ignored":true,"telegram":{{"botId":{digits},"updateOffset":{digits},"botToken":"  fixture  ","botUsername":" @@@BOT ","recipientUsername":" @ALICE ","chatId":123,"botFirstName":null,"recipientDisplayName":"  Alice  ","pendingLinkCode":"invalid-date-code","pendingLinkCreatedAt":"not a date"}}}}"#
        );
        tokio::fs::write(&path, &raw).await.unwrap();
        let expected = oracle("normalize", &path).await;
        let bun_written = tokio::fs::read(&path).await.unwrap();
        tokio::fs::write(&path, &raw).await.unwrap();
        let store = TelegramSettingsStore::open(config, Arc::new(SystemClock))
            .await
            .unwrap();
        assert_eq!(
            serde_json::to_vec(&store.public_status()).unwrap(),
            expected
        );
        assert_eq!(tokio::fs::read(&path).await.unwrap(), bun_written);
    }
}

#[tokio::test]
async fn quarantines_corrupt_settings_without_overwriting_the_bot_token() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("notifications.json");
    let config = root.path().to_str().unwrap();
    let bytes = r#"{"version":2,"telegram":{"botToken":"fixture-token"}}"#;
    tokio::fs::write(&path, bytes).await.unwrap();
    for _ in 0..2 {
        let error = TelegramSettingsStore::open(config, Arc::new(SystemClock))
            .await
            .err()
            .unwrap();
        let error = error.downcast_ref::<ReadJsonStateError>().unwrap();
        let ReadJsonStateError::Corrupt(error) = error else {
            panic!("{error}")
        };
        let quarantine = error.quarantine_path.as_ref().unwrap();
        assert!(quarantine.contains(QUARANTINE_INFIX));
        assert_eq!(tokio::fs::read_to_string(quarantine).await.unwrap(), bytes);
        assert!(!path.exists());
    }
}

#[tokio::test]
async fn creates_and_completes_a_one_time_recipient_link_and_clears_all_settings_with_token() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("notifications.json");
    let clock = Arc::new(ManualClock::new(1_700_000_000_000));
    let store = TelegramSettingsStore::open(root.path().to_str().unwrap(), clock.clone())
        .await
        .unwrap();
    let changes = Arc::new(AtomicUsize::new(0));
    let _subscription = store.subscribe_changes(Arc::new({
        let changes = changes.clone();
        move || {
            changes.fetch_add(1, Ordering::Relaxed);
            Ok(())
        }
    }));
    assert!(!store.is_configured());
    assert_eq!(
        store
            .set_bot_token(" \u{feff} ", identity())
            .await
            .unwrap_err()
            .to_string(),
        "botToken is required"
    );
    assert_eq!(
        store.begin_recipient_link().await.unwrap_err().to_string(),
        "Telegram bot token is not configured"
    );
    store
        .set_bot_token("  fixture-token  ", identity())
        .await
        .unwrap();
    assert_eq!(store.bot_token(), "fixture-token");
    let link = store.begin_recipient_link().await.unwrap();
    let expected = store.pending_recipient_link().unwrap();
    assert_eq!(
        link,
        format!("https://t.me/garcon_bot?start={}", expected.link_code)
    );
    assert!(
        expected.link_code.len() == 32
            && expected
                .link_code
                .bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
    );
    clock.advance(LINK_TTL_MS);
    assert!(store.public_status().pending_link);
    clock.advance(1);
    let before = tokio::fs::read(&path).await.unwrap();
    assert!(
        !store
            .apply_recipient_link_result(&expected, recipient(45.0))
            .await
            .unwrap()
    );
    assert_eq!(tokio::fs::read(&path).await.unwrap(), before);
    let link = store.begin_recipient_link().await.unwrap();
    assert_ne!(
        link,
        format!("https://t.me/garcon_bot?start={}", expected.link_code)
    );
    assert!(
        !store
            .apply_recipient_link_result(&expected, recipient(45.0))
            .await
            .unwrap()
    );
    let pending = store.pending_recipient_link().unwrap();
    assert!(
        store
            .apply_recipient_link_result(&pending, recipient(45.0))
            .await
            .unwrap()
    );
    assert!(
        !store
            .apply_recipient_link_result(&pending, recipient(46.0))
            .await
            .unwrap()
    );
    let status = store.public_status();
    assert!(status.recipient_linked);
    assert!(!status.pending_link);
    assert_eq!(status.link_url, None);
    assert_eq!(status.recipient_username.as_deref(), Some("alice"));
    assert_eq!(status.recipient_display_name.as_deref(), Some("Alice A."));
    let raw = serde_json::to_string(&status).unwrap();
    for secret in ["fixture-token", &pending.link_code, "1234"] {
        assert!(!raw.contains(secret));
    }
    store.clear_bot_token().await.unwrap();
    assert!(!store.is_configured());
    assert_eq!(store.recipient_chat_id(), "");
    assert!(store.pending_recipient_link().is_none());
    assert_eq!(store.snapshot().update_offset, None);
    assert_eq!(changes.load(Ordering::Relaxed), 5);
}

#[derive(Default)]
struct FailingWriter {
    disk: JsonFileStore,
    fail_before_write: AtomicBool,
    fail_after_write: AtomicBool,
}

#[async_trait::async_trait(?Send)]
impl NotificationWriter for FailingWriter {
    async fn write(
        &self,
        path: &str,
        candidate: &NotificationSecretsSnapshot,
    ) -> Result<(), BoxError> {
        if self.fail_before_write.swap(false, Ordering::Relaxed) {
            return Err("disk full".into());
        }
        NotificationWriter::write(&self.disk, path, candidate).await?;
        if self.fail_after_write.swap(false, Ordering::Relaxed) {
            return Err("directory sync failed".into());
        }
        Ok(())
    }
}

#[tokio::test]
async fn applies_offsets_monotonically_and_only_publishes_after_durability() {
    let root = tempfile::tempdir().unwrap();
    let config = root.path().to_str().unwrap();
    let writer = Arc::new(FailingWriter::default());
    let store = TelegramSettingsStore::open_with(
        config,
        Arc::new(SystemClock),
        random_link_code,
        writer.clone(),
    )
    .await
    .unwrap();
    let changes = Arc::new(AtomicUsize::new(0));
    let _subscription = store.subscribe_changes(Arc::new({
        let changes = changes.clone();
        move || {
            changes.fetch_add(1, Ordering::Relaxed);
            Ok(())
        }
    }));
    writer.fail_before_write.store(true, Ordering::Relaxed);
    assert!(
        store
            .set_bot_token("absent-token", identity())
            .await
            .is_err()
    );
    assert!(!store.is_configured());
    writer.fail_after_write.store(true, Ordering::Relaxed);
    assert!(
        store
            .set_bot_token("uncertain-token", identity())
            .await
            .is_err()
    );
    assert!(!store.is_configured());
    assert_eq!(changes.load(Ordering::Relaxed), 0);
    assert_eq!(
        read(&store.file_path).await.unwrap().telegram.bot_token,
        "uncertain-token"
    );

    store
        .set_bot_token("confirmed-token", identity())
        .await
        .unwrap();
    store.begin_recipient_link().await.unwrap();
    let expected = store.pending_recipient_link().unwrap();
    assert!(
        store
            .apply_recipient_link_result(&expected, offset(50.0))
            .await
            .unwrap()
    );
    assert!(
        store
            .apply_recipient_link_result(&expected, offset(20.0))
            .await
            .unwrap()
    );
    assert_eq!(changes.load(Ordering::Relaxed), 3);
    assert_eq!(
        store.pending_recipient_link().unwrap().offset,
        Some(Number(50.0))
    );

    writer.fail_before_write.store(true, Ordering::Relaxed);
    assert!(
        store
            .apply_recipient_link_result(&expected, recipient(30.0))
            .await
            .is_err()
    );
    assert!(!store.public_status().recipient_linked);
    assert_eq!(changes.load(Ordering::Relaxed), 3);
    assert!(
        store
            .apply_recipient_link_result(&expected, recipient(30.0))
            .await
            .unwrap()
    );
    let on_disk = read(&store.file_path).await.unwrap().telegram;
    assert_eq!(on_disk.chat_id, "1234");
    assert_eq!(on_disk.update_offset, Some(Number(50.0)));
    assert!(on_disk.pending_link_code.is_empty());
    assert_eq!(changes.load(Ordering::Relaxed), 4);
    store.clear_recipient().await.unwrap();
    assert!(!store.public_status().recipient_linked);
    assert_eq!(store.bot_token(), "confirmed-token");
    assert_eq!(
        read(&store.file_path).await.unwrap().telegram.update_offset,
        Some(Number(50.0))
    );
    assert_eq!(changes.load(Ordering::Relaxed), 5);
}

#[derive(Default)]
struct HeldWriter(
    Mutex<
        Option<(
            std::sync::mpsc::Sender<()>,
            tokio::sync::oneshot::Receiver<()>,
        )>,
    >,
);

#[async_trait::async_trait(?Send)]
impl NotificationWriter for HeldWriter {
    async fn write(
        &self,
        path: &str,
        candidate: &NotificationSecretsSnapshot,
    ) -> Result<(), BoxError> {
        let hold = self.0.lock().unwrap().take();
        if let Some((entered, release)) = hold {
            entered.send(()).unwrap();
            release.await.unwrap();
        }
        NotificationWriter::write(&JsonFileStore::default(), path, candidate).await
    }
}

#[test]
fn threaded_token_replacement_fences_a_pending_link_before_notifying() {
    use std::{
        future::{Future, poll_fn},
        sync::mpsc,
        task::Poll,
        thread,
        time::Duration,
    };
    use tokio::{runtime::Builder, sync::oneshot};

    fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<TelegramSettingsStore>();
    fn runtime() -> tokio::runtime::Runtime {
        Builder::new_current_thread().enable_all().build().unwrap()
    }

    let root = tempfile::tempdir().unwrap();
    let writer = Arc::new(HeldWriter::default());
    let (store, expected) = runtime().block_on(async {
        let store = Arc::new(
            TelegramSettingsStore::open_with(
                root.path().to_str().unwrap(),
                Arc::new(SystemClock),
                random_link_code,
                writer.clone(),
            )
            .await
            .unwrap(),
        );
        store.set_bot_token("old-token", identity()).await.unwrap();
        store.begin_recipient_link().await.unwrap();
        let expected = store.pending_recipient_link().unwrap();
        (store, expected)
    });
    let (published, notifications) = mpsc::channel();
    let _unsubscribe = store.subscribe_changes(Arc::new({
        let store = Arc::downgrade(&store);
        move || {
            let store = store.upgrade().unwrap();
            let disk = std::fs::read_to_string(&store.file_path)?;
            assert!(disk.contains("new-token"));
            published.send(store.bot_token()).unwrap();
            Ok(())
        }
    }));
    let (entered, writing) = mpsc::channel();
    let (release, held) = oneshot::channel();
    *writer.0.lock().unwrap() = Some((entered, held));

    thread::scope(|scope| {
        let replace = scope.spawn(|| {
            runtime().block_on(async {
                store.set_bot_token("new-token", identity()).await.unwrap();
            })
        });
        writing.recv_timeout(Duration::from_secs(10)).unwrap();
        let (queued, waiting) = mpsc::channel();
        let store = &store;
        let stale = scope.spawn(move || {
            runtime().block_on(async {
                let mut result =
                    std::pin::pin!(store.apply_recipient_link_result(&expected, recipient(50.0)));
                poll_fn(|cx| {
                    assert!(result.as_mut().poll(cx).is_pending());
                    Poll::Ready(())
                })
                .await;
                queued.send(()).unwrap();
                result.await.unwrap()
            })
        });
        waiting.recv_timeout(Duration::from_secs(10)).unwrap();
        assert_eq!(store.bot_token(), "old-token");
        assert!(notifications.try_recv().is_err());
        release.send(()).unwrap();
        replace.join().unwrap();
        assert!(!stale.join().unwrap());
    });
    assert_eq!(notifications.try_iter().collect::<Vec<_>>(), ["new-token"]);
    assert!(store.pending_recipient_link().is_none());
    assert!(!store.public_status().recipient_linked);
}

#[test]
fn threaded_telegram_poll_results_cannot_regress_a_committed_offset() {
    use std::{sync::mpsc, thread, time::Duration};
    use tokio::{runtime::Builder, sync::oneshot, time::timeout};

    const WAIT: Duration = Duration::from_secs(10);
    let runtime = || Builder::new_current_thread().enable_all().build().unwrap();
    let root = tempfile::tempdir().unwrap();
    let writer = Arc::new(HeldWriter::default());
    let (store, expected) = runtime().block_on(async {
        let store = TelegramSettingsStore::open_with(
            root.path().to_str().unwrap(),
            Arc::new(SystemClock),
            random_link_code,
            writer.clone(),
        )
        .await
        .unwrap();
        store
            .set_bot_token("fixture-token", identity())
            .await
            .unwrap();
        store.begin_recipient_link().await.unwrap();
        let expected = store.pending_recipient_link().unwrap();
        (store, expected)
    });
    let (entered, writing) = mpsc::channel();
    let (release, held) = oneshot::channel();
    *writer.0.lock().unwrap() = Some((entered, held));
    thread::scope(|scope| {
        let first = scope.spawn(|| {
            runtime().block_on(async {
                assert!(
                    timeout(
                        WAIT,
                        store.apply_recipient_link_result(&expected, offset(90.0))
                    )
                    .await
                    .unwrap()
                    .unwrap()
                );
            })
        });
        writing.recv_timeout(WAIT).unwrap();
        let (queued, waiting) = mpsc::channel();
        let store = &store;
        let expected = &expected;
        let second = scope.spawn(move || {
            runtime().block_on(async {
                let mut result =
                    std::pin::pin!(store.apply_recipient_link_result(expected, offset(20.0)));
                assert!(
                    std::future::poll_fn(|cx| std::task::Poll::Ready(result.as_mut().poll(cx)))
                        .await
                        .is_pending()
                );
                queued.send(()).unwrap();
                assert!(timeout(WAIT, result).await.unwrap().unwrap());
            })
        });
        waiting.recv_timeout(WAIT).unwrap();
        release.send(()).unwrap();
        first.join().unwrap();
        second.join().unwrap();
    });
    assert_eq!(
        store.pending_recipient_link().unwrap().offset,
        Some(Number(90.0))
    );
    assert_eq!(
        runtime()
            .block_on(read(&store.file_path))
            .unwrap()
            .telegram
            .update_offset,
        Some(Number(90.0))
    );
}
