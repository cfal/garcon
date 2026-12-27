use std::cell::Cell;
use std::path::Path;

use garcon_base::json_file_store::{
    QUARANTINE_INFIX, ReadJsonStateError,
    testing::{change_before_rename, hold_rename},
};
use garcon_js::clock::{ManualClock, SystemClock};

use super::*;
use garcon_base::json_file_store::{AtomicWriteFailure, ReplacementCheck};
use garcon_base::sensitive::SensitiveString;

fn masked(text: String) -> String {
    let text = regex::Regex::new(r#""generation": "[0-9a-f]{64}""#)
        .unwrap()
        .replace_all(&text, r#""generation": "GENERATION""#);
    regex::Regex::new(r#""pendingLinkId": "[0-9a-f-]{36}""#)
        .unwrap()
        .replace_all(&text, r#""pendingLinkId": "LINK""#)
        .into_owned()
}

fn secret(value: &str) -> SensitiveString {
    SensitiveString::new(value.into())
}

async fn token(store: &TelegramSettingsStore) -> String {
    store
        .read_bot_token(None)
        .await
        .unwrap()
        .map(|token| token.expose().to_owned())
        .unwrap_or_default()
}

async fn stored(path: &Path) -> TelegramSettings {
    match read(path).await.unwrap() {
        Some((LoadedNotifications::Current(settings), _)) => settings,
        _ => panic!("settings were not migrated"),
    }
}

fn credential_files(root: &Path) -> usize {
    std::fs::read_dir(root.join("credentials/v1/telegram"))
        .unwrap()
        .count()
}

fn identity() -> TelegramBotIdentity {
    TelegramBotIdentity {
        id: Number(123.0),
        username: " @@Garcon_BOT ".into(),
        first_name: "Garcon".into(),
    }
}

async fn link_recipient(store: &TelegramSettingsStore) {
    store.begin_recipient_link(store.revision()).await.unwrap();
    let pending = store.pending_recipient_link().unwrap();
    let linked = store.apply_recipient_link_result(&pending, recipient(1.0));
    assert!(linked.await.unwrap().is_some());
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

#[tokio::test]
async fn original_and_rust_read_and_write_each_others_notification_file() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("notifications.json");
    let config = root.path().to_str().unwrap();
    let bun_written = include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/telegram-link.json"
    ))
    .as_bytes();
    tokio::fs::write(&path, bun_written).await.unwrap();
    let store = TelegramSettingsStore::open(config, Rc::new(ManualClock::new(1_767_225_600_000)))
        .await
        .unwrap();
    let migrated = masked(tokio::fs::read_to_string(&path).await.unwrap());
    assert!(migrated.contains(r#""generation": "GENERATION""#));
    assert!(migrated.contains(r#""version": 2"#));
    assert!(!migrated.contains("fixture-token"));
    assert_eq!(credential_files(root.path()), 1);
    let pending = store.pending_recipient_link().unwrap();
    assert!(uuid::Uuid::parse_str(&pending.link_id).is_ok());
    assert_eq!(stored(&path).await.pending_link_id, pending.link_id);
    assert_eq!(
        serde_json::to_string(&store.public_status()).unwrap(),
        format!(
            r#"{{"botTokenAvailable":true,"botUsername":"garcon_bot","botFirstName":"Garcon","recipientUsername":null,"recipientDisplayName":null,"recipientLinked":false,"pendingLink":true,"pendingLinkId":"{}"}}"#,
            pending.link_id
        )
    );
    assert!(store.is_configured());
    assert_eq!(token(&store).await, "fixture-token");
    let mut superseded = pending.clone();
    superseded.link_id = "synthetic-other-link".into();
    assert!(
        store
            .apply_recipient_link_result(&superseded, recipient(7.0))
            .await
            .unwrap()
            .is_none()
    );
    assert_eq!(pending.bot_id, Some(Number(123.0)));
    assert_eq!(pending.link_code.len(), 32);
    assert!(
        store
            .apply_recipient_link_result(&pending, recipient(7.0))
            .await
            .unwrap()
            .is_some()
    );
    let linked = store.public_status();
    assert_eq!(serde_json::to_vec(&linked).unwrap(), r#"{"botTokenAvailable":true,"botUsername":"garcon_bot","botFirstName":"Garcon","recipientUsername":"alice","recipientDisplayName":"Alice A.","recipientLinked":true,"pendingLink":false,"revision":1}"#.as_bytes());
    assert_eq!(
        masked(tokio::fs::read_to_string(&path).await.unwrap()),
        include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/telegram-linked.json"
        ))
    );
    store.clear_recipient(store.revision()).await.unwrap();
    assert_eq!(
        masked(tokio::fs::read_to_string(&path).await.unwrap()),
        include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/telegram-cleared.json"
        ))
    );
    let store = TelegramSettingsStore::open(config, Rc::new(SystemClock))
        .await
        .unwrap();
    assert_eq!(store.recipient_chat_id(), "");
    assert_eq!(store.snapshot.borrow().update_offset, Some(Number(7.0)));
    assert_eq!(token(&store).await, "fixture-token");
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
        let expected = r#"{"botTokenAvailable":true,"botUsername":"bot","botFirstName":null,"recipientUsername":"alice","recipientDisplayName":"  Alice  ","recipientLinked":false,"pendingLink":false}"#.as_bytes();
        let (bot_id, offset) = match digits {
            "-1" => ("-1", "null"),
            "-0.0" => ("0", "0"),
            "9007199254740991" => (digits, digits),
            _ => ("null", "null"),
        };
        let bun_written = include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/telegram-normalized.json.template"
        ))
        .replace("BOT_ID", bot_id)
        .replace("OFFSET", offset);
        let store = TelegramSettingsStore::open(config, Rc::new(SystemClock))
            .await
            .unwrap();
        assert_eq!(
            serde_json::to_vec(&store.public_status()).unwrap(),
            expected
        );
        assert_eq!(
            masked(tokio::fs::read_to_string(&path).await.unwrap()),
            bun_written
        );
        assert_eq!(token(&store).await, "  fixture  ");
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
        let error: Box<dyn std::error::Error> =
            TelegramSettingsStore::open(config, Rc::new(SystemClock))
                .await
                .err()
                .unwrap()
                .into();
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
async fn a_repeated_legacy_bot_token_is_quarantined_instead_of_migrated() {
    for (members, migrated) in [
        (r#""botToken":"synthetic-first""#, true),
        (
            r#""botToken":"synthetic-first","botToken":"synthetic-second""#,
            false,
        ),
    ] {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("notifications.json");
        let bytes = format!(r#"{{"version":1,"telegram":{{{members}}}}}"#);
        tokio::fs::write(&path, &bytes).await.unwrap();
        let opened =
            TelegramSettingsStore::open(root.path().to_str().unwrap(), Rc::new(SystemClock)).await;
        if migrated {
            assert!(opened.unwrap().is_configured());
            assert_eq!(credential_files(root.path()), 1);
            continue;
        }
        let error: Box<dyn std::error::Error> = opened.err().unwrap().into();
        let Some(ReadJsonStateError::Corrupt(error)) = error.downcast_ref::<ReadJsonStateError>()
        else {
            panic!("{error}")
        };
        let quarantine = error.quarantine_path.as_ref().unwrap();
        assert_eq!(tokio::fs::read_to_string(quarantine).await.unwrap(), bytes);
        assert_eq!(credential_files(root.path()), 0);
    }
}

#[tokio::test]
async fn creates_and_completes_a_one_time_recipient_link_and_clears_all_settings_with_token() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("notifications.json");
    let created_at = 1_700_000_000_000;
    let clock = Rc::new(ManualClock::new(created_at));
    let store = TelegramSettingsStore::open(root.path().to_str().unwrap(), clock.clone())
        .await
        .unwrap();
    let changes = Rc::new(Cell::new(0));
    let _subscription = store.subscribe_changes(Rc::new({
        let changes = changes.clone();
        move || {
            changes.set(changes.get() + 1);
            Ok(())
        }
    }));
    assert!(!store.is_configured());
    assert_eq!(
        store
            .set_bot_token(&secret(" \u{feff} "), identity(), store.revision())
            .await
            .unwrap_err()
            .to_string(),
        "botToken is required"
    );
    assert_eq!(
        store
            .begin_recipient_link(store.revision())
            .await
            .err()
            .unwrap()
            .to_string(),
        "Telegram bot token is not configured"
    );
    store
        .set_bot_token(&secret("  fixture-token  "), identity(), store.revision())
        .await
        .unwrap();
    assert_eq!(token(&store).await, "fixture-token");
    let link = store.begin_recipient_link(store.revision()).await.unwrap();
    let expected = store.pending_recipient_link().unwrap();
    assert_eq!(
        link.url,
        format!("https://t.me/garcon_bot?start={}", expected.link_code)
    );
    assert_eq!(
        store.public_status().pending_link_id.as_deref(),
        Some(link.id.as_str())
    );
    assert!(
        expected.link_code.len() == 32
            && expected
                .link_code
                .bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
    );
    clock.set(created_at - 1);
    assert!(store.public_status().pending_link);
    clock.set(created_at + 600_000);
    assert!(store.public_status().pending_link);
    clock.advance(1);
    assert!(!store.public_status().pending_link);
    let before = tokio::fs::read(&path).await.unwrap();
    assert!(
        !store
            .apply_recipient_link_result(&expected, recipient(45.0))
            .await
            .unwrap()
            .is_some()
    );
    assert_eq!(tokio::fs::read(&path).await.unwrap(), before);
    let link = store.begin_recipient_link(store.revision()).await.unwrap();
    assert_ne!(
        link.url,
        format!("https://t.me/garcon_bot?start={}", expected.link_code)
    );
    assert!(
        !store
            .apply_recipient_link_result(&expected, recipient(45.0))
            .await
            .unwrap()
            .is_some()
    );
    let pending = store.pending_recipient_link().unwrap();
    assert!(
        store
            .apply_recipient_link_result(&pending, recipient(45.0))
            .await
            .unwrap()
            .is_some()
    );
    assert!(
        !store
            .apply_recipient_link_result(&pending, recipient(46.0))
            .await
            .unwrap()
            .is_some()
    );
    let status = store.public_status();
    assert!(status.recipient_linked);
    assert!(!status.pending_link);
    assert_eq!(status.recipient_username.as_deref(), Some("alice"));
    assert_eq!(status.recipient_display_name.as_deref(), Some("Alice A."));
    let raw = serde_json::to_string(&status).unwrap();
    for secret in ["fixture-token", &pending.link_code, "1234"] {
        assert!(!raw.contains(secret));
    }
    store
        .clear_bot_token(store.revision(), async { Ok(()) })
        .await
        .unwrap();
    assert!(!store.is_configured());
    assert_eq!(store.recipient_chat_id(), "");
    assert!(store.pending_recipient_link().is_none());
    assert_eq!(store.snapshot.borrow().update_offset, None);
    assert_eq!(changes.get(), 5);
}

#[derive(Default)]
struct FailingWriter {
    disk: JsonFileStore,
    fail_before_write: Cell<bool>,
    fail_after_write: Cell<bool>,
}

#[async_trait::async_trait(?Send)]
impl StoredJsonWriter<NotificationSettingsSnapshot> for FailingWriter {
    async fn replace_json(
        &self,
        path: &Path,
        candidate: &NotificationSettingsSnapshot,
        check: &ReplacementCheck<'_>,
    ) -> Result<(), AtomicWriteFailure> {
        if self.fail_before_write.replace(false) {
            return Err(AtomicWriteFailure::new(false, "disk full".into()));
        }
        self.disk.replace_json(path, candidate, check).await?;
        if self.fail_after_write.replace(false) {
            return Err(AtomicWriteFailure::new(
                true,
                "directory sync failed".into(),
            ));
        }
        Ok(())
    }
}

#[tokio::test]
async fn applies_offsets_monotonically_and_only_publishes_after_durability() {
    let root = tempfile::tempdir().unwrap();
    let config = root.path().to_str().unwrap();
    let writer = Rc::new(FailingWriter::default());
    let store = TelegramSettingsStore::open_with(
        config,
        Rc::new(SystemClock),
        random_link_code,
        writer.clone(),
    )
    .await
    .unwrap();
    let changes = Rc::new(Cell::new(0));
    let _subscription = store.subscribe_changes(Rc::new({
        let changes = changes.clone();
        move || {
            changes.set(changes.get() + 1);
            Ok(())
        }
    }));
    writer.fail_before_write.set(true);
    assert!(
        store
            .set_bot_token(&secret("absent-token"), identity(), store.revision())
            .await
            .is_err()
    );
    assert!(!store.is_configured());
    assert_eq!(credential_files(root.path()), 0);
    assert!(!store.public_status().storage_unavailable);
    let revision_before = store.public_status().revision;
    writer.fail_after_write.set(true);
    let uncertain = store
        .set_bot_token(&secret("uncertain-token"), identity(), store.revision())
        .await
        .err()
        .unwrap();
    assert_eq!(
        uncertain.domain_error().unwrap().code,
        garcon_contract::error_codes::ErrorCode::NOTIFICATION_STORAGE_UNAVAILABLE
    );
    assert!(!store.is_configured());
    assert_eq!(changes.get(), 1);
    assert!(stored(&store.file_path).await.bot_token.is_some());
    assert_eq!(credential_files(root.path()), 1);
    let fenced = store
        .begin_recipient_link(store.revision())
        .await
        .err()
        .unwrap();
    assert!(fenced.to_string().contains("durability is unknown"));
    assert_eq!(changes.get(), 1);
    assert!(store.read_bot_token(None).await.is_err());
    let status = store.public_status();
    assert!(status.storage_unavailable);
    assert_eq!(status.revision, revision_before);
    assert!(!status.bot_token_available);
    assert_eq!(
        serde_json::to_value(&status).unwrap()["storageUnavailable"],
        serde_json::json!(true)
    );
    drop(_subscription);
    let store = TelegramSettingsStore::open_with(
        config,
        Rc::new(SystemClock),
        random_link_code,
        writer.clone(),
    )
    .await
    .unwrap();
    assert_eq!(token(&store).await, "uncertain-token");
    assert!(!store.public_status().storage_unavailable);
    changes.set(0);
    let _subscription = store.subscribe_changes(Rc::new({
        let changes = changes.clone();
        move || {
            changes.set(changes.get() + 1);
            Ok(())
        }
    }));

    store
        .set_bot_token(&secret("confirmed-token"), identity(), store.revision())
        .await
        .unwrap();
    store.begin_recipient_link(store.revision()).await.unwrap();
    let expected = store.pending_recipient_link().unwrap();
    assert!(
        store
            .apply_recipient_link_result(&expected, offset(50.0))
            .await
            .unwrap()
            .is_some()
    );
    assert!(
        store
            .apply_recipient_link_result(&expected, offset(20.0))
            .await
            .unwrap()
            .is_some()
    );
    assert_eq!(changes.get(), 3);
    assert_eq!(
        store.pending_recipient_link().unwrap().offset,
        Some(Number(50.0))
    );

    writer.fail_before_write.set(true);
    assert!(
        store
            .apply_recipient_link_result(&expected, recipient(30.0))
            .await
            .is_err()
    );
    assert!(!store.public_status().recipient_linked);
    assert_eq!(changes.get(), 3);
    assert!(
        store
            .apply_recipient_link_result(&expected, recipient(30.0))
            .await
            .unwrap()
            .is_some()
    );
    let on_disk = stored(&store.file_path).await;
    assert_eq!(on_disk.chat_id, "1234");
    assert_eq!(on_disk.update_offset, Some(Number(50.0)));
    assert!(on_disk.pending_link_code.is_empty());
    assert_eq!(changes.get(), 4);
    store.clear_recipient(store.revision()).await.unwrap();
    assert!(!store.public_status().recipient_linked);
    assert_eq!(token(&store).await, "confirmed-token");
    assert_eq!(credential_files(root.path()), 1);
    assert_eq!(
        stored(&store.file_path).await.update_offset,
        Some(Number(50.0))
    );
    assert_eq!(changes.get(), 5);
}

#[tokio::test]
async fn token_reads_are_fenced_to_the_configuration_that_issued_them() {
    let root = tempfile::tempdir().unwrap();
    let store = TelegramSettingsStore::open(root.path(), Rc::new(SystemClock))
        .await
        .unwrap();
    assert!(store.read_bot_token(None).await.unwrap().is_none());
    store
        .set_bot_token(
            &secret("synthetic-first-token"),
            identity(),
            store.revision(),
        )
        .await
        .unwrap();
    store.begin_recipient_link(store.revision()).await.unwrap();
    let first = store.pending_recipient_link().unwrap();
    assert_eq!(
        store
            .read_bot_token(Some(&first.bot_token))
            .await
            .unwrap()
            .unwrap()
            .expose(),
        "synthetic-first-token"
    );
    store
        .set_bot_token(
            &secret("synthetic-second-token"),
            identity(),
            store.revision(),
        )
        .await
        .unwrap();
    assert!(store.pending_recipient_link().is_none());
    let stale = store
        .read_bot_token(Some(&first.bot_token))
        .await
        .err()
        .unwrap();
    assert_eq!(
        stale.domain_error().unwrap().code,
        garcon_contract::error_codes::ErrorCode::NOTIFICATION_SETTINGS_CHANGED
    );
    assert!(!stale.to_string().contains("synthetic"));
    assert!(
        !store
            .apply_recipient_link_result(&first, recipient(9.0))
            .await
            .unwrap()
            .is_some()
    );
    assert_eq!(token(&store).await, "synthetic-second-token");
    assert_eq!(credential_files(root.path()), 1);
    let settings = tokio::fs::read_to_string(root.path().join("notifications.json"))
        .await
        .unwrap();
    assert!(!settings.contains("synthetic-first-token"));
    assert!(!settings.contains("synthetic-second-token"));
    store
        .clear_bot_token(store.revision(), async { Ok(()) })
        .await
        .unwrap();
    assert_eq!(credential_files(root.path()), 0);
}

#[tokio::test]
async fn a_failing_listener_never_turns_a_committed_change_into_an_error() {
    let root = tempfile::tempdir().unwrap();
    let store = TelegramSettingsStore::open(root.path().to_str().unwrap(), Rc::new(SystemClock))
        .await
        .unwrap();
    let notified = Rc::new(Cell::new(false));
    let _failing = store.subscribe_changes(Rc::new(|| {
        Err("synthetic listener failure".to_owned().into())
    }));
    let _later = store.subscribe_changes(Rc::new({
        let notified = notified.clone();
        move || {
            notified.set(true);
            Ok(())
        }
    }));
    store
        .set_bot_token(&secret("committed-token"), identity(), store.revision())
        .await
        .unwrap();
    assert!(notified.get());
    assert_eq!(token(&store).await, "committed-token");
}

#[tokio::test]
async fn refuses_to_migrate_a_legacy_bot_token_that_is_not_exact_text() {
    for bytes in [
        &b"{\"version\":1,\"telegram\":{\"botToken\":\"synthetic-\xff-token\"}}"[..],
        &br#"{"version":1,"telegram":{"botToken":"synthetic-\ud800-token"}}"#[..],
    ] {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("notifications.json");
        tokio::fs::write(&path, bytes).await.unwrap();
        let error: Box<dyn std::error::Error> =
            TelegramSettingsStore::open(root.path().to_str().unwrap(), Rc::new(SystemClock))
                .await
                .err()
                .unwrap()
                .into();
        let Some(ReadJsonStateError::Corrupt(error)) = error.downcast_ref::<ReadJsonStateError>()
        else {
            panic!("{error}")
        };
        let quarantine = error.quarantine_path.as_ref().unwrap();
        assert_eq!(tokio::fs::read(quarantine).await.unwrap(), bytes);
        assert!(!path.exists());
        assert_eq!(credential_files(root.path()), 0);
    }
}

#[cfg(unix)]
#[tokio::test]
async fn a_replaced_credential_directory_refuses_a_new_token_and_keeps_the_saved_one() {
    let root = tempfile::tempdir().unwrap();
    let config = root.path().to_str().unwrap();
    let store = TelegramSettingsStore::open(config, Rc::new(SystemClock))
        .await
        .unwrap();
    store
        .set_bot_token(&secret("saved-token"), identity(), store.revision())
        .await
        .unwrap();
    let namespace = root.path().join("credentials/v1/telegram");
    let retired = root.path().join("retired");
    std::fs::rename(&namespace, &retired).unwrap();
    std::fs::create_dir(&namespace).unwrap();
    for entry in std::fs::read_dir(&retired).unwrap() {
        let entry = entry.unwrap();
        std::fs::copy(entry.path(), namespace.join(entry.file_name())).unwrap();
    }
    std::fs::set_permissions(
        &namespace,
        std::os::unix::fs::PermissionsExt::from_mode(0o700),
    )
    .unwrap();
    store
        .set_bot_token(&secret("unreachable-token"), identity(), store.revision())
        .await
        .err()
        .unwrap();
    let mut prepared = false;
    store
        .clear_bot_token(store.revision(), async {
            prepared = true;
            Ok(())
        })
        .await
        .err()
        .unwrap();
    assert!(!prepared);
    assert!(store.is_configured());
    assert_eq!(std::fs::read_dir(&retired).unwrap().count(), 1);
    assert_eq!(credential_files(root.path()), 1);
    drop(store);
    let reopened = TelegramSettingsStore::open(config, Rc::new(SystemClock))
        .await
        .unwrap();
    assert_eq!(token(&reopened).await, "saved-token");
}

#[tokio::test]
async fn refuses_to_migrate_a_malformed_legacy_bot_token() {
    for token in ["42", "true", "{\"value\":\"synthetic\"}", "[\"synthetic\"]"] {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("notifications.json");
        let bytes = format!(r#"{{"version":1,"telegram":{{"botToken":{token},"chatId":"7"}}}}"#);
        tokio::fs::write(&path, &bytes).await.unwrap();
        let error: Box<dyn std::error::Error> =
            TelegramSettingsStore::open(root.path().to_str().unwrap(), Rc::new(SystemClock))
                .await
                .err()
                .unwrap()
                .into();
        let Some(ReadJsonStateError::Corrupt(error)) = error.downcast_ref::<ReadJsonStateError>()
        else {
            panic!("{error}")
        };
        let quarantine = error.quarantine_path.as_ref().unwrap();
        assert_eq!(tokio::fs::read_to_string(quarantine).await.unwrap(), bytes);
        assert!(!path.exists());
        assert_eq!(credential_files(root.path()), 0);
    }
}

#[tokio::test]
async fn delayed_token_validation_cannot_replace_a_newer_token_or_undo_a_clear() {
    let root = tempfile::tempdir().unwrap();
    let store = TelegramSettingsStore::open(root.path(), Rc::new(SystemClock))
        .await
        .unwrap();
    let changed = |error: StoreError| {
        assert_eq!(
            error.domain_error().unwrap().code,
            garcon_contract::error_codes::ErrorCode::NOTIFICATION_SETTINGS_CHANGED
        );
        assert!(!error.to_string().contains("synthetic"));
    };
    let unconfigured = store.revision();
    store
        .set_bot_token(
            &secret("synthetic-newer-token"),
            identity(),
            store.revision(),
        )
        .await
        .unwrap();
    changed(
        store
            .set_bot_token(&secret("synthetic-delayed-token"), identity(), unconfigured)
            .await
            .err()
            .unwrap(),
    );
    assert_eq!(token(&store).await, "synthetic-newer-token");
    assert_eq!(credential_files(root.path()), 1);
    let before_clear = store.revision();
    store
        .clear_bot_token(store.revision(), async { Ok(()) })
        .await
        .unwrap();
    changed(
        store
            .set_bot_token(&secret("synthetic-delayed-token"), identity(), before_clear)
            .await
            .err()
            .unwrap(),
    );
    assert!(store.read_bot_token(None).await.unwrap().is_none());
    assert_eq!(credential_files(root.path()), 0);
    let settings = tokio::fs::read_to_string(root.path().join("notifications.json"))
        .await
        .unwrap();
    assert!(!settings.contains("botTokenCredential"));
    let unconfigured = store.revision();
    store
        .set_bot_token(&secret("synthetic-interim-token"), identity(), unconfigured)
        .await
        .unwrap();
    store
        .clear_bot_token(store.revision(), async { Ok(()) })
        .await
        .unwrap();
    assert!(!store.is_configured());
    changed(
        store
            .set_bot_token(&secret("synthetic-delayed-token"), identity(), unconfigured)
            .await
            .err()
            .unwrap(),
    );
    assert!(!store.is_configured());
    assert_eq!(credential_files(root.path()), 0);
    let unconfigured = store.revision();
    store
        .clear_bot_token(store.revision(), async { Ok(()) })
        .await
        .unwrap();
    assert_ne!(store.revision(), unconfigured);
    changed(
        store
            .set_bot_token(&secret("synthetic-delayed-token"), identity(), unconfigured)
            .await
            .err()
            .unwrap(),
    );
    assert!(!store.is_configured());
}

#[tokio::test]
async fn a_stale_token_clear_changes_nothing_and_never_prepares() {
    let root = tempfile::tempdir().unwrap();
    let store = TelegramSettingsStore::open(root.path(), Rc::new(SystemClock))
        .await
        .unwrap();
    let stale = store.revision();
    store
        .set_bot_token(&secret("synthetic-newer-token"), identity(), stale)
        .await
        .unwrap();
    let prepared = Cell::new(false);
    let prepare = async {
        prepared.set(true);
        Ok(())
    };
    let error = store.clear_bot_token(stale, prepare).await.err().unwrap();
    assert_eq!(
        error.domain_error().unwrap().code,
        garcon_contract::error_codes::ErrorCode::NOTIFICATION_SETTINGS_CHANGED
    );
    assert!(!prepared.get());
    assert_eq!(token(&store).await, "synthetic-newer-token");
    let failed = async { Err(StoreError::from("synthetic preparation failure")) };
    assert!(
        store
            .clear_bot_token(store.revision(), failed)
            .await
            .is_err()
    );
    assert_eq!(token(&store).await, "synthetic-newer-token");
}

#[tokio::test]
async fn delivery_targets_bind_the_recipient_to_the_token_generation() {
    let root = tempfile::tempdir().unwrap();
    let store = TelegramSettingsStore::open(root.path(), Rc::new(SystemClock))
        .await
        .unwrap();
    store
        .set_bot_token(
            &secret("synthetic-first-token"),
            identity(),
            store.revision(),
        )
        .await
        .unwrap();
    assert!(store.delivery_target().is_none());
    store.begin_recipient_link(store.revision()).await.unwrap();
    let pending = store.pending_recipient_link().unwrap();
    assert!(
        store
            .apply_recipient_link_result(&pending, recipient(3.0))
            .await
            .unwrap()
            .is_some()
    );
    let target = store.delivery_target().unwrap();
    assert_eq!(target.bot_token, pending.bot_token);
    assert!(!target.chat_id.is_empty());
    store.clear_recipient(store.revision()).await.unwrap();
    assert!(store.delivery_target().is_none());
}

#[tokio::test]
async fn a_legacy_version_carrying_a_token_reference_is_quarantined_without_sweeping() {
    let root = tempfile::tempdir().unwrap();
    let store = TelegramSettingsStore::open(root.path(), Rc::new(SystemClock))
        .await
        .unwrap();
    store
        .set_bot_token(
            &secret("synthetic-referenced-token"),
            identity(),
            store.revision(),
        )
        .await
        .unwrap();
    drop(store);
    let path = root.path().join("notifications.json");
    let mut file: Value =
        garcon_js::json::from_str(&tokio::fs::read_to_string(&path).await.unwrap()).unwrap();
    file["version"] = serde_json::json!(1);
    tokio::fs::write(&path, serde_json::to_vec(&file).unwrap())
        .await
        .unwrap();
    for _ in 0..2 {
        let error: Box<dyn std::error::Error> =
            TelegramSettingsStore::open(root.path(), Rc::new(SystemClock))
                .await
                .err()
                .unwrap()
                .into();
        assert!(matches!(
            error.downcast_ref::<ReadJsonStateError>(),
            Some(ReadJsonStateError::Corrupt(_))
        ));
        assert_eq!(credential_files(root.path()), 1);
    }
}

#[tokio::test]
async fn a_missing_or_dangling_notification_file_never_sweeps_the_token() {
    for dangling in [false, true] {
        let root = tempfile::tempdir().unwrap();
        let store = TelegramSettingsStore::open(root.path(), Rc::new(SystemClock))
            .await
            .unwrap();
        store
            .set_bot_token(
                &secret("synthetic-kept-token"),
                identity(),
                store.revision(),
            )
            .await
            .unwrap();
        drop(store);
        let path = root.path().join("notifications.json");
        let saved = root.path().join("saved-notifications.json");
        tokio::fs::rename(&path, &saved).await.unwrap();
        if dangling {
            #[cfg(unix)]
            std::os::unix::fs::symlink(root.path().join("missing.json"), &path).unwrap();
        }
        for _ in 0..2 {
            assert!(
                TelegramSettingsStore::open(root.path(), Rc::new(SystemClock))
                    .await
                    .is_err()
            );
            assert_eq!(credential_files(root.path()), 1);
        }
        let _ = tokio::fs::remove_file(&path).await;
        tokio::fs::rename(&saved, &path).await.unwrap();
        let store = TelegramSettingsStore::open(root.path(), Rc::new(SystemClock))
            .await
            .unwrap();
        assert_eq!(token(&store).await, "synthetic-kept-token");
    }
}

#[tokio::test]
async fn a_notification_file_restored_during_initialization_is_loaded_instead_of_overwritten() {
    let source = tempfile::tempdir().unwrap();
    let original = TelegramSettingsStore::open(source.path(), Rc::new(SystemClock))
        .await
        .unwrap();
    original
        .set_bot_token(
            &secret("synthetic-restored-token"),
            identity(),
            original.revision(),
        )
        .await
        .unwrap();
    drop(original);
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("notifications.json");
    let mut gate = garcon_base::json_file_store::testing::hold_rename(&path, 0);
    let restored = async {
        (&mut gate.entered).await.unwrap();
        for entry in std::fs::read_dir(source.path().join("credentials/v1/telegram")).unwrap() {
            let entry = entry.unwrap();
            std::fs::copy(
                entry.path(),
                root.path()
                    .join("credentials/v1/telegram")
                    .join(entry.file_name()),
            )
            .unwrap();
        }
        std::fs::copy(source.path().join("notifications.json"), &path).unwrap();
        gate.release.send(Ok(())).unwrap();
    };
    let (store, ()) = tokio::join!(
        TelegramSettingsStore::open(root.path(), Rc::new(SystemClock)),
        restored
    );
    let store = store.unwrap();
    assert_eq!(token(&store).await, "synthetic-restored-token");
    assert_eq!(credential_files(root.path()), 1);
}

#[tokio::test]
async fn a_notification_file_restored_just_before_publication_keeps_its_file_and_token() {
    let root = tempfile::tempdir().unwrap();
    let open = || TelegramSettingsStore::open(root.path(), Rc::new(SystemClock));
    let store = open().await.unwrap();
    store
        .set_bot_token(
            &secret("synthetic-restored-token"),
            identity(),
            store.revision(),
        )
        .await
        .unwrap();
    drop(store);
    let path = root.path().join("notifications.json");
    let restored = std::fs::read(&path).unwrap();
    let restore_at_rename = || {
        change_before_rename(hold_rename(&path, 0), || {
            std::fs::write(&path, &restored).unwrap();
        })
    };
    std::fs::write(
        &path,
        include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/telegram-link.json"
        )),
    )
    .unwrap();
    let (migrated, ()) = tokio::join!(open(), restore_at_rename());
    let error = migrated.err().unwrap().to_string();
    assert!(error.contains("changed outside Garcon"), "{error}");
    assert_eq!(std::fs::read(&path).unwrap(), restored);
    assert_eq!(credential_files(root.path()), 2);

    let store = open().await.unwrap();
    assert_eq!(credential_files(root.path()), 1);
    store.begin_recipient_link(store.revision()).await.unwrap();
    let (cleared, ()) = tokio::join!(
        store.clear_bot_token(store.revision(), async { Ok(()) }),
        restore_at_rename()
    );
    let error = cleared.err().unwrap().to_string();
    assert!(error.contains("changed outside Garcon"), "{error}");
    assert_eq!(std::fs::read(&path).unwrap(), restored);
    drop(store);
    assert_eq!(
        token(&open().await.unwrap()).await,
        "synthetic-restored-token"
    );
}

fn promote_staged_settings(path: &Path) {
    let prefix = format!(".{}.", path.file_name().unwrap().to_str().unwrap());
    let staged = std::fs::read_dir(path.parent().unwrap())
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .find(|entry| {
            let name = entry.file_name().unwrap().to_str().unwrap();
            name.starts_with(&prefix) && name.ends_with(".tmp")
        })
        .unwrap();
    std::fs::write(path, std::fs::read(staged).unwrap()).unwrap();
}

#[tokio::test]
async fn a_staged_token_survives_when_its_settings_were_published_by_someone_else() {
    let root = tempfile::tempdir().unwrap();
    let open = || TelegramSettingsStore::open(root.path(), Rc::new(SystemClock));
    let path = root.path().join("notifications.json");
    std::fs::write(
        &path,
        r#"{"version":1,"telegram":{"botToken":"synthetic-legacy-token"}}"#,
    )
    .unwrap();
    let published =
        || change_before_rename(hold_rename(&path, 0), || promote_staged_settings(&path));
    let (migrated, ()) = tokio::join!(open(), published());
    let error = migrated.err().unwrap().to_string();
    assert!(error.contains("changed outside Garcon"), "{error}");

    let store = open().await.unwrap();
    assert_eq!(token(&store).await, "synthetic-legacy-token");
    let replacement = secret("synthetic-replacement-token");
    let (saved, ()) = tokio::join!(
        store.set_bot_token(&replacement, identity(), store.revision()),
        published()
    );
    let error = saved.err().unwrap().to_string();
    assert!(error.contains("changed outside Garcon"), "{error}");
    drop(store);
    let reopened = open().await.unwrap();
    assert_eq!(token(&reopened).await, "synthetic-replacement-token");
    assert_eq!(credential_files(root.path()), 1);
}

#[tokio::test]
async fn a_backup_link_made_during_migration_never_keeps_the_plaintext_token() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("notifications.json");
    let backup = root.path().join("backup.json");
    let legacy = include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/telegram-link.json"
    ));
    std::fs::write(&path, legacy).unwrap();
    let open = || TelegramSettingsStore::open(root.path(), Rc::new(SystemClock));
    let link = change_before_rename(hold_rename(&path, 0), || {
        std::fs::hard_link(&path, &backup).unwrap();
    });
    let (migrated, ()) = tokio::join!(open(), link);
    let error = migrated.err().unwrap().to_string();
    assert!(error.contains("other hard links"), "{error}");
    assert_eq!(std::fs::read_to_string(&path).unwrap(), legacy);
    assert_eq!(credential_files(root.path()), 0);
    std::fs::remove_file(&backup).unwrap();
    assert!(!token(&open().await.unwrap()).await.is_empty());
}

#[cfg(unix)]
#[tokio::test]
async fn a_token_directory_displaced_just_before_publication_refuses_the_change() {
    let root = tempfile::tempdir().unwrap();
    let store = TelegramSettingsStore::open(root.path(), Rc::new(SystemClock))
        .await
        .unwrap();
    store
        .set_bot_token(
            &secret("synthetic-kept-token"),
            identity(),
            store.revision(),
        )
        .await
        .unwrap();
    let path = root.path().join("notifications.json");
    let settings = std::fs::read(&path).unwrap();
    let namespace = root.path().join("credentials/v1/telegram");
    let displace = change_before_rename(hold_rename(&path, 0), || {
        std::fs::rename(&namespace, root.path().join("moved")).unwrap();
        std::fs::create_dir(&namespace).unwrap();
    });
    let replacement = secret("synthetic-replacement-token");
    let (replaced, ()) = tokio::join!(
        store.set_bot_token(&replacement, identity(), store.revision()),
        displace
    );
    let error = replaced.err().unwrap().to_string();
    assert!(error.contains("moved, replaced"), "{error}");
    assert_eq!(std::fs::read(&path).unwrap(), settings);
}

#[tokio::test]
async fn a_staged_token_removed_just_before_publication_refuses_the_change() {
    let root = tempfile::tempdir().unwrap();
    let open = || TelegramSettingsStore::open(root.path(), Rc::new(SystemClock));
    let path = root.path().join("notifications.json");
    let namespace = root.path().join("credentials/v1/telegram");
    let files = || -> std::collections::BTreeSet<std::path::PathBuf> {
        std::fs::read_dir(&namespace)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .collect()
    };
    let legacy = r#"{"version":1,"telegram":{"botToken":"synthetic-legacy-token"}}"#;
    std::fs::write(&path, legacy).unwrap();
    let remove = change_before_rename(hold_rename(&path, 0), || {
        for staged in files() {
            std::fs::remove_file(staged).unwrap();
        }
    });
    let (migrated, ()) = tokio::join!(open(), remove);
    let error = migrated.err().unwrap().to_string();
    assert!(error.contains("removed or altered"), "{error}");
    assert_eq!(std::fs::read_to_string(&path).unwrap(), legacy);

    let store = open().await.unwrap();
    let committed = files();
    let settings = std::fs::read(&path).unwrap();
    let remove = change_before_rename(hold_rename(&path, 0), || {
        for staged in files().difference(&committed) {
            std::fs::remove_file(staged).unwrap();
        }
    });
    let replacement = secret("synthetic-replacement-token");
    let (replaced, ()) = tokio::join!(
        store.set_bot_token(&replacement, identity(), store.revision()),
        remove
    );
    let error = replaced.err().unwrap().to_string();
    assert!(error.contains("could not be saved"), "{error}");
    assert_eq!(std::fs::read(&path).unwrap(), settings);
    assert_eq!(files(), committed);
    assert_eq!(token(&store).await, "synthetic-legacy-token");
}

#[tokio::test]
async fn an_unrecognized_external_field_refuses_changes_before_any_side_effect() {
    let root = tempfile::tempdir().unwrap();
    let store = TelegramSettingsStore::open(root.path(), Rc::new(SystemClock))
        .await
        .unwrap();
    store
        .set_bot_token(
            &secret("synthetic-kept-token"),
            identity(),
            store.revision(),
        )
        .await
        .unwrap();
    link_recipient(&store).await;
    let path = root.path().join("notifications.json");
    let mut foreign: Value =
        garcon_js::json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    foreign["telegram"]["synthetic"] = Value::Bool(true);
    std::fs::write(&path, foreign.to_string()).unwrap();
    let effects = Cell::new(0);
    let effect = || async {
        effects.set(effects.get() + 1);
        Ok(())
    };
    for refused in [
        store
            .clear_bot_token(store.revision(), effect())
            .await
            .err(),
        store
            .while_deliverable(store.revision(), effect())
            .await
            .err(),
    ] {
        let error = refused.unwrap().to_string();
        assert!(error.contains("changed outside Garcon"), "{error}");
    }
    assert_eq!(effects.get(), 0);
    assert!(store.is_configured());
}

#[tokio::test]
async fn a_live_store_refuses_mutations_while_its_notification_file_is_missing_or_replaced() {
    let root = tempfile::tempdir().unwrap();
    let store = TelegramSettingsStore::open(root.path(), Rc::new(SystemClock))
        .await
        .unwrap();
    store
        .set_bot_token(
            &secret("synthetic-live-token"),
            identity(),
            store.revision(),
        )
        .await
        .unwrap();
    let path = root.path().join("notifications.json");
    let saved = root.path().join("saved-notifications.json");
    tokio::fs::rename(&path, &saved).await.unwrap();
    assert!(store.clear_recipient(store.revision()).await.is_err());
    assert!(!path.exists());
    let other = tempfile::tempdir().unwrap();
    let foreign = TelegramSettingsStore::open(other.path(), Rc::new(SystemClock))
        .await
        .unwrap();
    foreign
        .set_bot_token(
            &secret("synthetic-foreign-token"),
            identity(),
            foreign.revision(),
        )
        .await
        .unwrap();
    tokio::fs::copy(other.path().join("notifications.json"), &path)
        .await
        .unwrap();
    assert!(store.clear_recipient(store.revision()).await.is_err());
    tokio::fs::rename(&saved, &path).await.unwrap();
    store.clear_recipient(store.revision()).await.unwrap();
    assert!(stored(&path).await.bot_token.is_some());
    assert_eq!(token(&store).await, "synthetic-live-token");
    assert_eq!(credential_files(root.path()), 1);
}

#[tokio::test]
async fn a_restored_earlier_file_with_the_same_token_never_revives_a_removed_recipient() {
    let root = tempfile::tempdir().unwrap();
    let store = TelegramSettingsStore::open(root.path(), Rc::new(SystemClock))
        .await
        .unwrap();
    store
        .set_bot_token(
            &secret("synthetic-restored-token"),
            identity(),
            store.revision(),
        )
        .await
        .unwrap();
    store.begin_recipient_link(store.revision()).await.unwrap();
    let pending = store.pending_recipient_link().unwrap();
    let linked = TelegramLinkResolution {
        recipient: Some(TelegramResolvedRecipient {
            chat_id: "synthetic-removed-recipient".into(),
            username: Some("synthetic_user".into()),
            display_name: None,
        }),
        next_offset: Some(Number(f64::NAN)),
    };
    assert!(
        store
            .apply_recipient_link_result(&pending, linked)
            .await
            .unwrap()
            .is_some()
    );
    let path = root.path().join("notifications.json");
    let earlier = tokio::fs::read(&path).await.unwrap();
    store.clear_recipient(store.revision()).await.unwrap();
    let current = tokio::fs::read(&path).await.unwrap();
    tokio::fs::write(&path, &earlier).await.unwrap();
    let revision = store.revision();
    assert!(store.begin_recipient_link(revision).await.is_err());
    let prepared = std::cell::Cell::new(false);
    let prepare = async {
        prepared.set(true);
        Ok(())
    };
    assert!(store.clear_bot_token(revision, prepare).await.is_err());
    let enable = async {
        prepared.set(true);
        Ok(())
    };
    assert!(store.while_deliverable(revision, enable).await.is_err());
    assert!(!prepared.get());
    assert_eq!(tokio::fs::read(&path).await.unwrap(), earlier);
    assert_eq!(store.recipient_chat_id(), "");
    assert_eq!(store.revision(), revision);
    tokio::fs::write(&path, &current).await.unwrap();
    store.begin_recipient_link(revision).await.unwrap();
    assert_eq!(store.recipient_chat_id(), "");
    assert_eq!(credential_files(root.path()), 1);
}

#[tokio::test]
async fn every_committed_telegram_mutation_advances_a_persisted_status_revision() {
    let root = tempfile::tempdir().unwrap();
    let store = TelegramSettingsStore::open(root.path(), Rc::new(SystemClock))
        .await
        .unwrap();
    assert_eq!(store.public_status().revision, 0);
    store
        .set_bot_token(
            &secret("synthetic-revision-token"),
            identity(),
            store.revision(),
        )
        .await
        .unwrap();
    let first = store.begin_recipient_link(store.revision()).await.unwrap();
    let after_first = store.public_status().revision;
    let second = store.begin_recipient_link(store.revision()).await.unwrap();
    let after_second = store.public_status().revision;
    assert!(after_first > 0);
    assert!(after_second > after_first);
    assert_ne!(first.id, second.id);
    assert_eq!(stored(&store.file_path).await.revision, after_second);
    drop(store);
    let reopened = TelegramSettingsStore::open(root.path(), Rc::new(SystemClock))
        .await
        .unwrap();
    assert_eq!(reopened.public_status().revision, after_second);
    reopened.clear_recipient(reopened.revision()).await.unwrap();
    assert!(reopened.public_status().revision > after_second);
}

#[cfg(unix)]
#[tokio::test]
async fn an_undeletable_telegram_orphan_never_blocks_startup_or_the_live_token() {
    let root = tempfile::tempdir().unwrap();
    let store = TelegramSettingsStore::open(root.path(), Rc::new(SystemClock))
        .await
        .unwrap();
    store
        .set_bot_token(
            &secret("synthetic-live-orphan-token"),
            identity(),
            store.revision(),
        )
        .await
        .unwrap();
    drop(store);
    let orphan = root
        .path()
        .join("credentials/v1/telegram")
        .join(format!("{}.json", "cd".repeat(32)));
    std::fs::create_dir(&orphan).unwrap();
    for _ in 0..2 {
        let store = TelegramSettingsStore::open(root.path(), Rc::new(SystemClock))
            .await
            .unwrap();
        assert_eq!(token(&store).await, "synthetic-live-orphan-token");
        assert!(orphan.is_dir());
    }
}

#[tokio::test]
async fn a_hard_linked_legacy_notification_file_is_refused_until_its_other_links_are_removed() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("notifications.json");
    let backup = root.path().join("backup.json");
    let legacy = include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/telegram-link.json"
    ));
    tokio::fs::write(&path, legacy).await.unwrap();
    tokio::fs::hard_link(&path, &backup).await.unwrap();
    for _ in 0..2 {
        let error = TelegramSettingsStore::open(root.path(), Rc::new(SystemClock))
            .await
            .err()
            .unwrap();
        assert!(error.to_string().contains("other hard links"), "{error}");
        assert_eq!(tokio::fs::read_to_string(&path).await.unwrap(), legacy);
        assert_eq!(credential_files(root.path()), 0);
    }
    tokio::fs::remove_file(&backup).await.unwrap();
    TelegramSettingsStore::open(root.path(), Rc::new(SystemClock))
        .await
        .unwrap();
    assert_eq!(credential_files(root.path()), 1);
}

#[cfg(unix)]
#[tokio::test]
async fn a_linked_legacy_notification_file_is_refused_before_any_migration() {
    let root = tempfile::tempdir().unwrap();
    let managed = tempfile::tempdir().unwrap();
    let target = managed.path().join("managed-notifications.json");
    let legacy = include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/telegram-link.json"
    ));
    tokio::fs::write(&target, legacy).await.unwrap();
    let path = root.path().join("notifications.json");
    std::os::unix::fs::symlink(&target, &path).unwrap();
    for _ in 0..2 {
        let error = TelegramSettingsStore::open(root.path(), Rc::new(SystemClock))
            .await
            .err()
            .unwrap();
        assert!(error.to_string().contains("is a link"), "{error}");
    }
    assert_eq!(tokio::fs::read_to_string(&target).await.unwrap(), legacy);
    assert!(
        tokio::fs::symlink_metadata(&path)
            .await
            .unwrap()
            .file_type()
            .is_symlink()
    );
    assert_eq!(credential_files(root.path()), 0);
}

#[cfg(unix)]
#[tokio::test]
async fn a_live_store_refuses_mutations_once_its_notification_file_becomes_a_link() {
    let root = tempfile::tempdir().unwrap();
    let store = TelegramSettingsStore::open(root.path(), Rc::new(SystemClock))
        .await
        .unwrap();
    store
        .set_bot_token(
            &secret("synthetic-linked-live-token"),
            identity(),
            store.revision(),
        )
        .await
        .unwrap();
    let path = root.path().join("notifications.json");
    let target = root.path().join("moved-notifications.json");
    tokio::fs::rename(&path, &target).await.unwrap();
    std::os::unix::fs::symlink(&target, &path).unwrap();
    let before = tokio::fs::read_to_string(&target).await.unwrap();
    assert!(store.clear_recipient(store.revision()).await.is_err());
    assert!(
        tokio::fs::symlink_metadata(&path)
            .await
            .unwrap()
            .file_type()
            .is_symlink()
    );
    assert_eq!(tokio::fs::read_to_string(&target).await.unwrap(), before);
}

#[tokio::test]
async fn an_exhausted_telegram_revision_refuses_mutation_and_malformed_revisions_are_corrupt() {
    let root = tempfile::tempdir().unwrap();
    let store = TelegramSettingsStore::open(root.path(), Rc::new(SystemClock))
        .await
        .unwrap();
    store
        .set_bot_token(
            &secret("synthetic-exhausted-token"),
            identity(),
            store.revision(),
        )
        .await
        .unwrap();
    drop(store);
    let path = root.path().join("notifications.json");
    let saved: Value =
        garcon_js::json::from_str(&tokio::fs::read_to_string(&path).await.unwrap()).unwrap();
    let mut exhausted = saved.clone();
    exhausted["telegram"]["revision"] = serde_json::json!(9_007_199_254_740_991_u64);
    tokio::fs::write(&path, serde_json::to_vec(&exhausted).unwrap())
        .await
        .unwrap();
    let store = TelegramSettingsStore::open(root.path(), Rc::new(SystemClock))
        .await
        .unwrap();
    assert_eq!(store.public_status().revision, 9_007_199_254_740_991);
    let before = tokio::fs::read_to_string(&path).await.unwrap();
    let error = store
        .begin_recipient_link(store.revision())
        .await
        .err()
        .unwrap();
    assert!(error.to_string().contains("revision exhausted"), "{error}");
    let prepared = Cell::new(false);
    let prepare = async {
        prepared.set(true);
        Ok(())
    };
    let error = store.clear_bot_token(store.revision(), prepare).await;
    let error = error.err().unwrap();
    assert!(error.to_string().contains("revision exhausted"), "{error}");
    assert!(!prepared.get());
    assert_eq!(tokio::fs::read_to_string(&path).await.unwrap(), before);
    assert_eq!(store.public_status().revision, 9_007_199_254_740_991);
    assert_eq!(credential_files(root.path()), 1);
    drop(store);

    for malformed in [
        serde_json::json!(9_007_199_254_740_992_u64),
        serde_json::json!(-1),
        serde_json::json!(1.5),
        serde_json::json!("3"),
        Value::Null,
    ] {
        let dir = tempfile::tempdir().unwrap();
        let mut file = saved.clone();
        file["telegram"]["revision"] = malformed.clone();
        tokio::fs::write(
            dir.path().join("notifications.json"),
            serde_json::to_vec(&file).unwrap(),
        )
        .await
        .unwrap();
        let error: Box<dyn std::error::Error> =
            TelegramSettingsStore::open(dir.path(), Rc::new(SystemClock))
                .await
                .err()
                .unwrap()
                .into();
        assert!(
            matches!(
                error.downcast_ref::<ReadJsonStateError>(),
                Some(ReadJsonStateError::Corrupt(_))
            ),
            "{malformed}: {error}"
        );
    }
}

#[cfg(unix)]
#[tokio::test]
async fn a_special_notification_file_is_refused_without_waiting_or_sweeping() {
    let root = tempfile::tempdir().unwrap();
    let store = TelegramSettingsStore::open(root.path(), Rc::new(SystemClock))
        .await
        .unwrap();
    store
        .set_bot_token(
            &secret("synthetic-fifo-token"),
            identity(),
            store.revision(),
        )
        .await
        .unwrap();
    let path = root.path().join("notifications.json");
    let saved = root.path().join("saved-notifications.json");
    tokio::fs::rename(&path, &saved).await.unwrap();
    let status = std::process::Command::new("mkfifo")
        .arg(&path)
        .status()
        .unwrap();
    assert!(status.success());
    let within = std::time::Duration::from_secs(10);
    let mutation = tokio::time::timeout(within, store.clear_recipient(store.revision()))
        .await
        .expect("the mutation waited for a FIFO writer");
    assert!(
        mutation
            .err()
            .unwrap()
            .to_string()
            .contains("is not a regular file")
    );
    drop(store);
    for _ in 0..2 {
        let error = tokio::time::timeout(
            within,
            TelegramSettingsStore::open(root.path(), Rc::new(SystemClock)),
        )
        .await
        .expect("startup waited for a FIFO writer")
        .err()
        .unwrap();
        assert!(
            error.to_string().contains("is not a regular file"),
            "{error}"
        );
        assert_eq!(credential_files(root.path()), 1);
    }
    tokio::fs::remove_file(&path).await.unwrap();
    tokio::fs::rename(&saved, &path).await.unwrap();
    let reopened = TelegramSettingsStore::open(root.path(), Rc::new(SystemClock))
        .await
        .unwrap();
    assert_eq!(token(&reopened).await, "synthetic-fifo-token");
}

#[cfg(unix)]
#[tokio::test]
async fn an_unreadable_token_is_reported_and_blocks_deliverable_work_until_it_is_saved_again() {
    let root = tempfile::tempdir().unwrap();
    let store = TelegramSettingsStore::open(root.path(), Rc::new(SystemClock))
        .await
        .unwrap();
    store
        .set_bot_token(&secret("damaged-token"), identity(), store.revision())
        .await
        .unwrap();
    link_recipient(&store).await;
    let revision = store.revision();
    assert!(!store.public_status().bot_token_unreadable);
    let changes = Rc::new(Cell::new(0));
    let _subscription = store.subscribe_changes(Rc::new({
        let changes = changes.clone();
        move || {
            changes.set(changes.get() + 1);
            Ok(())
        }
    }));
    let namespace = root.path().join("credentials/v1/telegram");
    let saved = std::fs::read_dir(&namespace)
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let hidden = root.path().join("hidden.json");
    std::fs::rename(&saved, &hidden).unwrap();
    let enabled = Cell::new(false);
    let enable = async |store: &TelegramSettingsStore, revision| {
        store
            .while_deliverable(revision, async {
                enabled.set(true);
                Ok(())
            })
            .await
    };
    for _ in 0..2 {
        let error = enable(&store, revision).await.err().unwrap();
        assert_eq!(
            error.domain_error().unwrap().code,
            garcon_contract::error_codes::ErrorCode::NOTIFICATION_CREDENTIAL_UNREADABLE
        );
    }
    assert!(!enabled.get());
    assert_eq!(changes.get(), 1);
    let status = store.public_status();
    assert!(status.bot_token_available && status.bot_token_unreadable);
    assert_eq!(status.revision, revision);

    std::fs::rename(&hidden, &saved).unwrap();
    enable(&store, revision).await.unwrap();
    assert!(enabled.get());
    assert_eq!(changes.get(), 2);
    assert!(!store.public_status().bot_token_unreadable);

    std::fs::remove_file(&saved).unwrap();
    drop(store);
    let reopened = TelegramSettingsStore::open(root.path(), Rc::new(SystemClock))
        .await
        .unwrap();
    assert!(reopened.public_status().bot_token_unreadable);
    reopened
        .set_bot_token(&secret("repaired-token"), identity(), reopened.revision())
        .await
        .unwrap();
    assert!(!reopened.public_status().bot_token_unreadable);
    assert_eq!(token(&reopened).await, "repaired-token");
}

#[tokio::test]
async fn deliverable_work_requires_a_configured_bot_and_a_linked_recipient() {
    let root = tempfile::tempdir().unwrap();
    let store = TelegramSettingsStore::open(root.path(), Rc::new(SystemClock))
        .await
        .unwrap();
    let ran = Cell::new(false);
    let enable = || {
        store.while_deliverable(store.revision(), async {
            ran.set(true);
            Ok(())
        })
    };
    let refused = |error: StoreError| {
        assert_eq!(
            error.domain_error().unwrap().code,
            garcon_contract::error_codes::ErrorCode::VALIDATION_FAILED
        );
        assert!(!ran.get());
    };
    refused(enable().await.err().unwrap());
    store
        .set_bot_token(&secret("synthetic-token"), identity(), store.revision())
        .await
        .unwrap();
    refused(enable().await.err().unwrap());
    store.begin_recipient_link(store.revision()).await.unwrap();
    refused(enable().await.err().unwrap());
    link_recipient(&store).await;
    enable().await.unwrap();
    assert!(ran.get());
}

#[tokio::test]
async fn work_bound_to_a_revision_waits_for_a_running_clear_and_is_then_refused() {
    let root = tempfile::tempdir().unwrap();
    let store = TelegramSettingsStore::open(root.path(), Rc::new(SystemClock))
        .await
        .unwrap();
    store
        .set_bot_token(&secret("synthetic-token"), identity(), store.revision())
        .await
        .unwrap();
    link_recipient(&store).await;
    let shown = store.revision();
    let enabled = Cell::new(false);
    let enable = || {
        store.while_deliverable(shown, async {
            enabled.set(true);
            Ok(())
        })
    };
    enable().await.unwrap();
    assert!(enabled.get());
    let (release, held) = tokio::sync::oneshot::channel::<()>();
    let clear = store.clear_bot_token(shown, async {
        enabled.set(false);
        held.await.unwrap();
        Ok(())
    });
    let delayed = enable();
    tokio::pin!(clear, delayed);
    assert!(futures::poll!(clear.as_mut()).is_pending());
    while enabled.get() {
        assert!(futures::poll!(clear.as_mut()).is_pending());
        tokio::task::yield_now().await;
    }
    assert!(futures::poll!(delayed.as_mut()).is_pending());
    release.send(()).unwrap();
    clear.await.unwrap();
    let error = delayed.await.err().unwrap();
    assert_eq!(
        error.domain_error().unwrap().code,
        garcon_contract::error_codes::ErrorCode::NOTIFICATION_SETTINGS_CHANGED
    );
    assert!(!enabled.get());
}
