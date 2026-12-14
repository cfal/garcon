use std::cell::Cell;
use std::path::Path;

use garcon_base::json_file_store::ReadJsonStateError;
use garcon_js::{ManualClock, json::from_slice};
use tokio::fs;

use super::*;

fn account() -> AuthAccount {
    AuthAccount {
        owner_key: "fixture-owner".into(),
        credential_revision: 1,
        username: "fixture-owner".into(),
        password_hash: "fixture-hash".into(),
        created_at: None,
    }
}

fn session(character: char, expires_at_ms: u64) -> AuthBrowserSession {
    AuthBrowserSession {
        session_id: character.to_string().repeat(64),
        owner_key: "fixture-owner".into(),
        expires_at_ms,
    }
}

async fn assert_corrupt_on_both_opens(directory: &str, file: &Path, raw: &[u8]) {
    let clock = Rc::new(ManualClock::new(1_000));
    fs::write(file, raw).await.unwrap();
    for _ in 0..2 {
        let error: Box<dyn std::error::Error> = AuthAccountStore::open(directory, clock.clone())
            .await
            .err()
            .unwrap()
            .into();
        let Some(ReadJsonStateError::Corrupt(error)) = error.downcast_ref() else {
            panic!("expected corrupt state, got {error}");
        };
        assert_eq!(error.file_path, file.to_str().unwrap());
        let quarantine = error.quarantine_path.as_ref().unwrap();
        assert_eq!(fs::read(quarantine).await.unwrap(), raw);
    }
    assert!(!file.exists());
}

#[tokio::test]
async fn corrupt_or_partial_accounts_never_reopen_setup() {
    for raw in [
        "{",
        r#"{"username":"owner"}"#,
        r#"{"unexpectedAccount":{"username":"owner"}}"#,
        r#"{"jwtSecret":"secret","username":"owner","passwordHash":"hash","ownerKey":"owner"}"#,
        r#"{"jwtSecret":"secret","username":"owner","passwordHash":"hash","ownerKey":"owner","credentialRevision":0}"#,
    ] {
        let root = tempfile::tempdir().unwrap();
        let file = root.path().join("auth.json");
        assert_corrupt_on_both_opens(root.path().to_str().unwrap(), &file, raw.as_bytes()).await;
    }
}

#[tokio::test]
async fn corrupt_registries_remain_fail_closed_after_quarantine_and_restart() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().to_str().unwrap();
    let store = AuthAccountStore::open(dir, Rc::new(ManualClock::new(1_000)))
        .await
        .unwrap();
    store
        .register(&store.snapshot().await.unwrap(), || {
            Ok((account(), session('a', 2_000), ()))
        })
        .await
        .unwrap();
    let file = Path::new(&store.sessions_file_path);
    assert_corrupt_on_both_opens(
        dir,
        file,
        br#"{"version":1,"sessions":[{"sessionId":"bad","expiresAtMs":1}]}"#,
    )
    .await;
}

#[tokio::test]
async fn repeated_logout_needs_no_write_even_when_unrelated_registry_rows_have_expired() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().to_str().unwrap();
    let clock = Rc::new(ManualClock::new(1_000));
    let store = AuthAccountStore::open(dir, clock.clone()).await.unwrap();
    store
        .register(&store.snapshot().await.unwrap(), || {
            Ok((account(), session('a', 2_000), ()))
        })
        .await
        .unwrap();
    let registry = json!({"version": 1, "sessions": [session('b', 1)]});
    fs::write(
        &store.sessions_file_path,
        serde_json::to_vec(&registry).unwrap(),
    )
    .await
    .unwrap();
    let writer = Rc::new(FixtureWriter {
        failure: Cell::new(Some(false)),
    });
    let reopened = AuthAccountStore::open_with_writer(store.file_path.clone(), clock, writer)
        .await
        .unwrap();
    reopened
        .revoke_session("fixture-owner", &"a".repeat(64))
        .await
        .unwrap();
    assert_eq!(disk_json(&reopened.sessions_file_path).await, registry);
}

#[tokio::test]
async fn registry_admission_prunes_expired_sessions_and_never_evicts_unrelated_live_sessions() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().to_str().unwrap();
    let clock = Rc::new(ManualClock::new(1_000));
    let initial = AuthAccountStore::open(dir, clock.clone()).await.unwrap();
    initial
        .register(&initial.snapshot().await.unwrap(), || {
            Ok((account(), session('a', 2_000), ()))
        })
        .await
        .unwrap();
    let path = &initial.sessions_file_path;
    let mut rows: Vec<_> = (0..AUTH_SESSION_LIMIT)
        .map(|index| AuthBrowserSession {
            session_id: format!("{index:064x}"),
            ..session('0', 2_000)
        })
        .collect();
    let write = |rows: &[AuthBrowserSession]| {
        serde_json::to_vec(&json!({"version": 1, "sessions": rows})).unwrap()
    };
    let added = session('f', 3_000);
    let bytes = write(&rows);
    fs::write(path, &bytes).await.unwrap();
    let full = AuthAccountStore::open(dir, clock.clone()).await.unwrap();
    let error: Box<dyn std::error::Error> = full
        .open_session(&full.snapshot().await.unwrap(), || Ok((added.clone(), ())))
        .await
        .unwrap_err()
        .into();
    assert_eq!(
        error.downcast_ref::<DomainError>().unwrap().code,
        ErrorCode::AUTH_BUSY
    );
    assert_eq!(fs::read(path).await.unwrap(), bytes);
    rows[0].expires_at_ms = 1;
    fs::write(path, write(&rows)).await.unwrap();
    let pruned = AuthAccountStore::open(dir, clock).await.unwrap();
    pruned
        .open_session(&pruned.snapshot().await.unwrap(), || {
            Ok((added.clone(), ()))
        })
        .await
        .unwrap();
    assert_eq!(
        disk_json(path).await["sessions"],
        json!([&rows[1..], &[added]].concat())
    );
}

async fn disk_json(file: impl AsRef<Path>) -> Value {
    let bytes = fs::read(file).await.unwrap();
    from_slice(&bytes).unwrap()
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn opens_the_auth_session_sibling_under_a_non_utf8_parent() {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;

    let root = tempfile::tempdir().unwrap();
    let config = root.path().join(OsStr::from_bytes(b"config-\xff"));
    let clock = Rc::new(ManualClock::new(1_000));
    let store = AuthAccountStore::open(&config, clock.clone())
        .await
        .unwrap();
    let active = session('a', 2_000);
    store
        .register(&store.snapshot().await.unwrap(), || {
            Ok((account(), active.clone(), ()))
        })
        .await
        .unwrap();

    assert!(config.join("auth.json").is_file());
    assert_eq!(
        disk_json(config.join("auth-sessions.json")).await["sessions"],
        json!([active])
    );
    let reopened = AuthAccountStore::open(&config, clock).await.unwrap();
    assert!(reopened.is_session_current(&active.owner_key, &active.session_id, 2_000));
}

#[tokio::test]
async fn normalizes_old_ownership_once_and_preserves_secret_timestamps_and_private_permissions() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().to_str().unwrap();
    let file = root.path().join("auth.json");
    let clock = Rc::new(ManualClock::new(1000));
    let fresh = AuthAccountStore::open(dir, clock.clone()).await.unwrap();
    let initial = fresh.snapshot().await.unwrap();
    assert!(initial.account.is_none());
    assert_eq!(initial.jwt_secret.len(), 64);
    assert_eq!(
        disk_json(&file).await,
        json!({"jwtSecret": initial.jwt_secret})
    );
    fs::write(
        &file,
        br#"{"jwtSecret":"fixture","username":"fixture-owner","passwordHash":"fixture-hash","createdAt":"2020-01-01T00:00:00.000Z"}"#,
    )
    .await
    .unwrap();
    let migrated = AuthAccountStore::open(dir, clock.clone()).await.unwrap();
    assert!(migrated.is_current("fixture-owner", 1));
    assert_eq!(
        disk_json(&file).await,
        json!({
            "jwtSecret":"fixture", "ownerKey":"fixture-owner", "credentialRevision":1,
            "username":"fixture-owner", "passwordHash":"fixture-hash", "createdAt":"2020-01-01T00:00:00.000Z",
        })
    );
    #[cfg(unix)]
    garcon_base::private_file::assert_private_file(&file)
        .await
        .unwrap();
    let before = migrated.snapshot().await.unwrap();
    migrated
        .commit(&before, || {
            let mut account = before.account.clone().unwrap();
            account.username = "fixture-next".into();
            account.credential_revision += 1;
            Ok((account, ()))
        })
        .await
        .unwrap();
    let reopened = AuthAccountStore::open(dir, clock).await.unwrap();
    let snapshot = reopened.snapshot().await.unwrap();
    let account = snapshot.account.as_ref().unwrap();
    assert_eq!(snapshot.jwt_secret, "fixture");
    assert_eq!(
        account.created_at.as_deref(),
        Some("2020-01-01T00:00:00.000Z")
    );
    assert_eq!(account.username, "fixture-next");
    assert!(reopened.is_current("fixture-owner", 2));
}

#[tokio::test]
async fn each_login_has_a_unique_durable_session_revocation_survives_restart_without_affecting_others()
 {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().to_str().unwrap();
    let clock = Rc::new(ManualClock::new(1000));
    let store = AuthAccountStore::open(dir, clock.clone()).await.unwrap();
    let first = session('a', 50_000);
    let second = session('b', 50_000);
    store
        .register(&store.snapshot().await.unwrap(), || {
            Ok((account(), first.clone(), ()))
        })
        .await
        .unwrap();
    let snapshot = store.snapshot().await.unwrap();
    store
        .open_session(&snapshot, || Ok((second.clone(), ())))
        .await
        .unwrap();
    assert!(store.is_session_current(&first.owner_key, &first.session_id, first.expires_at_ms));
    let identical_fields = Rc::new((*snapshot).clone());
    let error: Box<dyn std::error::Error> = store
        .open_session(&identical_fields, || Ok((session('c', 50_000), ())))
        .await
        .unwrap_err()
        .into();
    assert!(error.is::<AuthSnapshotChangedError>());
    #[cfg(unix)]
    garcon_base::private_file::assert_private_file(&store.sessions_file_path)
        .await
        .unwrap();
    store
        .revoke_session(&first.owner_key, &first.session_id)
        .await
        .unwrap();
    let restarted = AuthAccountStore::open(dir, clock).await.unwrap();
    assert!(!restarted.is_session_current(
        &first.owner_key,
        &first.session_id,
        first.expires_at_ms
    ));
    assert!(restarted.is_session_current(
        &second.owner_key,
        &second.session_id,
        second.expires_at_ms
    ));
    restarted
        .revoke_session(&first.owner_key, &first.session_id)
        .await
        .unwrap();
    assert_eq!(
        disk_json(&restarted.sessions_file_path).await["sessions"],
        json!([second])
    );
}

struct FixtureWriter {
    failure: Cell<Option<bool>>,
}

#[async_trait::async_trait(?Send)]
impl AuthWriter for FixtureWriter {
    async fn write(&self, path: &Path, value: &Value) -> Result<(), AuthWriteFailure> {
        if let Some(renamed) = self.failure.get()
            && path.ends_with("auth-sessions.json")
        {
            if renamed {
                JsonFileStore::default().write(path, value).await?;
            }
            return Err(AuthWriteFailure { renamed });
        }
        JsonFileStore::default().write(path, value).await
    }
}

#[tokio::test]
async fn registry_failures_preserve_definite_versus_uncertain_logout() {
    for renamed in [false, true] {
        let root = tempfile::tempdir().unwrap();
        let file = root.path().join("auth.json");
        let clock = Rc::new(ManualClock::new(1000));
        let writer = Rc::new(FixtureWriter {
            failure: Cell::new(None),
        });
        let store = AuthAccountStore::open_with_writer(file, clock.clone(), writer.clone())
            .await
            .unwrap();
        let first = session('a', 50_000);
        store
            .register(&store.snapshot().await.unwrap(), || {
                Ok((account(), first.clone(), ()))
            })
            .await
            .unwrap();
        let observed = Rc::new(RefCell::new(Vec::new()));
        let events = Rc::clone(&observed);
        let stop = store.on_change(Rc::new(move |event| {
            events.borrow_mut().push(event);
            Ok(())
        }));
        writer.failure.set(Some(renamed));
        let error: Box<dyn std::error::Error> = store
            .revoke_session(&first.owner_key, &first.session_id)
            .await
            .unwrap_err()
            .into();
        let code = error.downcast_ref::<DomainError>().unwrap().code;
        assert_eq!(
            code,
            if renamed {
                ErrorCode::AUTH_STORAGE_UNAVAILABLE
            } else {
                ErrorCode::AUTH_SAVE_FAILED
            }
        );
        assert_eq!(store.is_unavailable(), renamed);
        assert_eq!(
            store.is_session_current(&first.owner_key, &first.session_id, first.expires_at_ms),
            !renamed
        );
        let restarted = AuthAccountStore::open(root.path().to_str().unwrap(), clock)
            .await
            .unwrap();
        assert_eq!(
            restarted.is_session_current(&first.owner_key, &first.session_id, first.expires_at_ms),
            !renamed
        );
        assert_eq!(
            &*observed.borrow(),
            if renamed {
                &[AuthChange::StorageUnavailable][..]
            } else {
                &[]
            }
        );
        drop(stop);
    }
}
