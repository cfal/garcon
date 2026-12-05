use std::error::Error;
use std::future::ready;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
};

use garcon_base::domain_error::DomainError;
use garcon_base::json_file_store::JsonFileStore;
use garcon_contract::error_codes::ErrorCode;
use garcon_js::ManualClock;
use garcon_stores::auth::passwords::Passwords;
use garcon_stores::auth::service::{AuthService, CredentialOperation};
use garcon_stores::auth::store::{AuthAccountStore, AuthChange, AuthWriteFailure, AuthWriter};
use garcon_stores::auth::token::{AuthTokens, VerifiedAuthClaims};
use serde_json::{Value, json};
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;

type PasswordError = Box<dyn Error>;

const THREAD_WAIT: std::time::Duration = std::time::Duration::from_secs(10);

fn thread_runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
}

#[test]
fn threaded_auth_write_rejects_a_stale_snapshot_and_fences_uncertain_authority() {
    fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<AuthAccountStore>();
    assert_send_sync::<AuthService>();
    assert_send_sync::<AuthTokens>();
    assert_send_sync::<garcon_stores::auth::store::AuthSnapshot>();

    let fixture = thread_runtime().block_on(Fixture::new());
    let claims = thread_runtime().block_on(fixture.register());
    let store = &fixture.service.store;
    let expected = thread_runtime().block_on(store.snapshot()).unwrap();
    let (persisting, release) = Gate::install(&fixture.writer.gate);
    let (published, events) = std::sync::mpsc::channel();
    let _changes = store.on_change(Arc::new({
        let store = Arc::downgrade(store);
        move |change| {
            let store = store.upgrade().unwrap();
            assert_eq!(
                store.is_unavailable(),
                change == AuthChange::StorageUnavailable
            );
            published.send(change).unwrap();
            Ok(())
        }
    }));
    let prepared = AtomicBool::new(false);
    std::thread::scope(|scope| {
        let first = scope.spawn(|| {
            thread_runtime().block_on(async {
                let operation = store.commit(&expected, || {
                    let mut account = expected.account.clone().unwrap();
                    account.credential_revision += 1;
                    Ok((account, ()))
                });
                tokio::time::timeout(THREAD_WAIT, operation)
                    .await
                    .unwrap()
                    .unwrap();
            })
        });
        thread_runtime().block_on(async {
            tokio::time::timeout(THREAD_WAIT, persisting)
                .await
                .unwrap()
                .unwrap()
        });
        let (queued, waiting) = std::sync::mpsc::channel();
        let captured = &expected;
        let prepare = &prepared;
        let contender = scope.spawn(move || {
            thread_runtime().block_on(async {
                let operation = store.commit(captured, || {
                    prepare.store(true, Ordering::Relaxed);
                    Ok((captured.account.clone().unwrap(), ()))
                });
                let mut operation = std::pin::pin!(operation);
                assert!(
                    std::future::poll_fn(|cx| std::task::Poll::Ready(operation.as_mut().poll(cx)))
                        .await
                        .is_pending()
                );
                queued.send(()).unwrap();
                let error = tokio::time::timeout(THREAD_WAIT, operation)
                    .await
                    .unwrap()
                    .unwrap_err();
                assert!(error.is::<garcon_stores::auth::store::AuthSnapshotChangedError>());
            })
        });
        waiting.recv_timeout(THREAD_WAIT).unwrap();
        assert!(Arc::ptr_eq(
            &expected,
            &thread_runtime().block_on(store.snapshot()).unwrap()
        ));
        assert!(AuthTokens::is_current_browser_principal(store, &claims));
        assert!(events.try_recv().is_err());
        release.send(()).unwrap();
        first.join().unwrap();
        contender.join().unwrap();
        assert!(!prepared.load(Ordering::Relaxed));
    });
    assert!(!AuthTokens::is_current_browser_principal(store, &claims));
    assert_eq!(
        events.try_iter().collect::<Vec<_>>(),
        [AuthChange::Credentials]
    );
    let committed = thread_runtime().block_on(store.snapshot()).unwrap();
    assert_eq!(committed.account.as_ref().unwrap().credential_revision, 2);
    fixture.writer.uncertain.store(true, Ordering::Relaxed);
    std::thread::scope(|scope| {
        scope
            .spawn(|| {
                thread_runtime().block_on(async {
                    let error = store
                        .commit(&committed, || {
                            let mut account = committed.account.clone().unwrap();
                            account.credential_revision += 1;
                            Ok((account, ()))
                        })
                        .await
                        .unwrap_err();
                    assert_eq!(code(&*error), ErrorCode::AUTH_STORAGE_UNAVAILABLE);
                })
            })
            .join()
            .unwrap();
    });
    assert!(thread_runtime().block_on(store.snapshot()).is_err());
    assert_eq!(
        events.try_iter().collect::<Vec<_>>(),
        [AuthChange::StorageUnavailable]
    );
}

#[test]
fn threaded_auth_admission_is_shared_and_released_when_a_waiter_is_dropped() {
    let fixture = thread_runtime().block_on(Fixture::new());
    thread_runtime().block_on(fixture.register());
    let service = &fixture.service;
    let cancel = &fixture.cancel;
    std::thread::scope(|scope| {
        let (entered, _hold_first) = Gate::install(&fixture.passwords.0);
        let (cancel_first, drop_first) = oneshot::channel();
        let first = scope.spawn(move || {
            thread_runtime().block_on(async {
                let body = login();
                let result = tokio::time::timeout(THREAD_WAIT, async {
                    tokio::select! {
                        _ = drop_first => true,
                        _ = service.login(&body, cancel) => false,
                    }
                })
                .await
                .unwrap();
                assert!(result);
            })
        });
        thread_runtime().block_on(async {
            tokio::time::timeout(THREAD_WAIT, entered)
                .await
                .unwrap()
                .unwrap()
        });
        let (entered, release_second) = Gate::install(&fixture.passwords.0);
        let second = scope.spawn(|| {
            thread_runtime().block_on(async {
                tokio::time::timeout(THREAD_WAIT, service.login(&login(), cancel))
                    .await
                    .unwrap()
                    .unwrap();
            })
        });
        thread_runtime().block_on(async {
            tokio::time::timeout(THREAD_WAIT, entered)
                .await
                .unwrap()
                .unwrap()
        });
        let error = thread_runtime()
            .block_on(service.login(&login(), cancel))
            .unwrap_err();
        assert_eq!(code(&*error), ErrorCode::AUTH_BUSY);
        cancel_first.send(()).unwrap();
        first.join().unwrap();
        thread_runtime()
            .block_on(service.login(&login(), cancel))
            .unwrap();
        release_second.send(()).unwrap();
        second.join().unwrap();
    });
}

struct Gate {
    entered: oneshot::Sender<()>,
    release: oneshot::Receiver<()>,
}

impl Gate {
    async fn wait(self) {
        self.entered.send(()).unwrap();
        self.release.await.unwrap();
    }

    fn install(slot: &Mutex<Option<Self>>) -> (oneshot::Receiver<()>, oneshot::Sender<()>) {
        let (entered, entered_rx) = oneshot::channel();
        let (release_tx, release) = oneshot::channel();
        *slot.lock().unwrap() = Some(Self { entered, release });
        (entered_rx, release_tx)
    }
}

#[derive(Default)]
struct FixturePasswords(Mutex<Option<Gate>>);

#[async_trait::async_trait(?Send)]
impl Passwords for FixturePasswords {
    async fn verify(&self, password: &str, hash: &str) -> Result<bool, PasswordError> {
        let gate = self.0.lock().unwrap().take();
        if let Some(gate) = gate {
            gate.wait().await;
        }
        Ok(hash.strip_prefix("fixture:") == Some(password))
    }

    async fn hash(&self, password: &str) -> Result<String, PasswordError> {
        Ok(format!("fixture:{password}"))
    }
}

#[derive(Default)]
struct FixtureWriter {
    gate: Mutex<Option<Gate>>,
    reject_before_rename: AtomicBool,
    uncertain: AtomicBool,
}

#[async_trait::async_trait(?Send)]
impl AuthWriter for FixtureWriter {
    async fn write(&self, path: &str, value: &Value) -> Result<(), AuthWriteFailure> {
        let gate = self.gate.lock().unwrap().take();
        if let Some(gate) = gate {
            gate.wait().await;
        }
        if self.reject_before_rename.load(Ordering::Relaxed) {
            return Err(AuthWriteFailure { renamed: false });
        }
        AuthWriter::write(&JsonFileStore::default(), path, value).await?;
        if self.uncertain.load(Ordering::Relaxed) {
            return Err(AuthWriteFailure { renamed: true });
        }
        Ok(())
    }
}

struct Fixture {
    _dir: tempfile::TempDir,
    service: AuthService,
    passwords: Arc<FixturePasswords>,
    writer: Arc<FixtureWriter>,
    cancel: CancellationToken,
}

impl Fixture {
    async fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("auth.json");
        let clock = Arc::new(ManualClock::new(1_700_000_000_000));
        let writer = Arc::new(FixtureWriter::default());
        let store = AuthAccountStore::open_with_writer(
            path.to_string_lossy().into_owned(),
            clock.clone(),
            writer.clone(),
        )
        .await
        .unwrap();
        let passwords = Arc::new(FixturePasswords::default());
        let service = AuthService::new(
            store,
            AuthTokens::new("30d".into(), clock.clone()),
            passwords.clone(),
            clock,
        );
        Self {
            _dir: dir,
            service,
            passwords,
            writer,
            cancel: CancellationToken::new(),
        }
    }

    async fn register(&self) -> VerifiedAuthClaims {
        let response = self.service.register(&login(), &self.cancel).await.unwrap();
        self.service
            .tokens
            .verify_auth_token_claims(&self.service.store, Some(&response.token))
            .await
            .unwrap()
            .unwrap()
    }

    async fn rename(
        &self,
        principal: &VerifiedAuthClaims,
        signal: &CancellationToken,
    ) -> Result<garcon_contract::auth::AuthSessionResponse, Box<dyn Error>> {
        self.service
            .change_credentials(
                CredentialOperation::Username,
                principal,
                ready(Ok(json!({
                    "currentPassword":"password-before", "username":" owner-next ",
                }))),
                signal,
            )
            .await
    }
}

fn login() -> Value {
    json!({"username":"owner-before", "password":"password-before"})
}

fn code(error: &(dyn Error + 'static)) -> ErrorCode {
    error.downcast_ref::<DomainError>().unwrap().code
}

#[tokio::test]
async fn login_verification_straddling_a_commit_cannot_sign_the_new_revision() {
    let f = Fixture::new().await;
    let principal = f.register().await;
    let (entered, release) = Gate::install(&f.passwords.0);
    let input = login();
    let rotate = async {
        entered.await.unwrap();
        let result = f.rename(&principal, &f.cancel).await;
        release.send(()).unwrap();
        result
    };
    let (login, rename) = tokio::join!(f.service.login(&input, &f.cancel), rotate);
    assert_eq!(rename.unwrap().user.username, "owner-next");
    assert_eq!(
        code(&*login.unwrap_err()),
        ErrorCode::AUTH_CREDENTIALS_INVALID
    );
}

#[tokio::test]
async fn failed_login_verification_preserves_a_concurrent_storage_fence() {
    let f = Fixture::new().await;
    let principal = f.register().await;
    let (entered, release) = Gate::install(&f.passwords.0);
    let input = json!({"username": "owner-before", "password": "wrong-password"});
    let rotate = async {
        entered.await.unwrap();
        f.writer.uncertain.store(true, Ordering::Relaxed);
        let result = f.rename(&principal, &f.cancel).await;
        release.send(()).unwrap();
        result
    };
    let (login, rename) = tokio::join!(f.service.login(&input, &f.cancel), rotate);
    for result in [login, rename] {
        let failure = result.unwrap_err();
        let error = failure.downcast_ref::<DomainError>().unwrap();
        assert_eq!(error.code, ErrorCode::AUTH_STORAGE_UNAVAILABLE);
        assert_eq!(error.status, 503);
    }
    assert!(f.service.store.is_unavailable());
}

#[tokio::test]
async fn separate_changes_preserve_owner_and_atomically_issue_the_next_revision() {
    let f = Fixture::new().await;
    let first = f.register().await;
    assert_eq!(first.identity.credential_revision, 1);
    let service = &f.service;
    let claims = |response: garcon_contract::auth::AuthSessionResponse| async move {
        service
            .tokens
            .verify_auth_token_claims(&service.store, Some(&response.token))
            .await
            .unwrap()
            .unwrap()
    };
    let renamed = claims(f.rename(&first, &f.cancel).await.unwrap()).await;
    assert_eq!(renamed.identity.credential_revision, 2);
    let changed = f
        .service
        .change_credentials(
            CredentialOperation::Password,
            &renamed,
            ready(Ok(
                json!({"currentPassword": "password-before", "newPassword": "password-after"}),
            )),
            &f.cancel,
        )
        .await
        .unwrap();
    assert_eq!(changed.user.id, "owner-before");
    assert_eq!(changed.user.username, "owner-next");
    assert_eq!(claims(changed).await.identity.credential_revision, 3);
    for username in ["owner-before", "owner-next"] {
        let rejected = f
            .service
            .login(
                &json!({"username": username, "password": "password-before"}),
                &f.cancel,
            )
            .await;
        assert_eq!(
            code(&*rejected.unwrap_err()),
            ErrorCode::AUTH_CREDENTIALS_INVALID
        );
    }
    let login = f
        .service
        .login(
            &json!({"username": "owner-next", "password": "password-after"}),
            &f.cancel,
        )
        .await
        .unwrap();
    assert_eq!(login.user.id, "owner-before");
    assert_eq!(login.user.username, "owner-next");
}

async fn active(service: &AuthService, token: &str) -> Option<VerifiedAuthClaims> {
    service
        .tokens
        .verify_auth_token_claims(&service.store, Some(token))
        .await
        .unwrap()
}

#[tokio::test]
async fn credential_changes_retain_the_session_and_deadline_so_old_proofs_revoke_delayed_replacements()
 {
    let f = Fixture::new().await;
    let first_token = f.service.register(&login(), &f.cancel).await.unwrap().token;
    let first = active(&f.service, &first_token).await.unwrap();
    let replacement = f.rename(&first, &f.cancel).await.unwrap();

    let retained = active(&f.service, &replacement.token).await.unwrap();
    assert_eq!(
        (
            retained.identity.owner_key.as_str(),
            retained.identity.session_id.as_str(),
            retained.expires_at_ms
        ),
        (
            first.identity.owner_key.as_str(),
            first.identity.session_id.as_str(),
            first.expires_at_ms
        )
    );
    assert_eq!(retained.identity.credential_revision, 2);

    f.service
        .store
        .revoke_session(&first.identity.owner_key, &first.identity.session_id)
        .await
        .unwrap();
    assert_eq!(active(&f.service, &first_token).await, None);
    assert_eq!(active(&f.service, &replacement.token).await, None);
}

#[tokio::test]
async fn cancelled_verification_retains_admission_until_actual_settlement() {
    let f = Fixture::new().await;
    f.register().await;
    let (first_entered, first_release) = Gate::install(&f.passwords.0);
    let first_signal = CancellationToken::new();
    let input = login();
    let first = f.service.login(&input, &first_signal);
    let controller = async {
        first_entered.await.unwrap();
        let (second_entered, second_release) = Gate::install(&f.passwords.0);
        let second = f.service.login(&input, &f.cancel);
        let try_third = async {
            second_entered.await.unwrap();
            first_signal.cancel();
            let rejected = f.service.login(&input, &f.cancel).await.unwrap_err();
            first_release.send(()).unwrap();
            second_release.send(()).unwrap();
            assert_eq!(code(&*rejected), ErrorCode::AUTH_BUSY);
        };
        let (second, ()) = tokio::join!(second, try_third);
        assert!(second.is_ok());
    };
    let (first, ()) = tokio::join!(first, controller);
    assert_eq!(first.unwrap_err().to_string(), "The operation was aborted.");
}

#[tokio::test]
async fn cancellation_after_persistence_begins_still_publishes_and_retires_authority() {
    let f = Fixture::new().await;
    let principal = f.register().await;
    let changes = Arc::new(Mutex::new(Vec::new()));
    let recorded = Arc::clone(&changes);
    let _subscription = f.service.store.on_change(Arc::new(move |change| {
        recorded.lock().unwrap().push(change);
        Ok(())
    }));
    let (entered, release) = Gate::install(&f.writer.gate);
    let rotate = f.rename(&principal, &f.cancel);
    let blocked = async {
        entered.await.unwrap();
        f.cancel.cancel();
        let no_read = async { panic!("the second body must not be read during a mutation") };
        let error = f
            .service
            .change_credentials(
                CredentialOperation::Password,
                &principal,
                no_read,
                &CancellationToken::new(),
            )
            .await
            .unwrap_err();
        release.send(()).unwrap();
        assert_eq!(code(&*error), ErrorCode::AUTH_BUSY);
    };
    let (result, ()) = tokio::join!(rotate, blocked);
    let result = result.unwrap();
    assert_eq!(result.user.username, "owner-next");
    assert_eq!(result.user.id, principal.identity.owner_key);
    assert!(!AuthTokens::is_current_browser_principal(
        &f.service.store,
        &principal
    ));
    let new = f
        .service
        .tokens
        .verify_auth_token_claims(&f.service.store, Some(&result.token))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(new.identity.credential_revision, 2);
    assert_eq!(new.identity.session_id, principal.identity.session_id);
    assert_eq!(new.expires_at_ms, principal.expires_at_ms);
    assert_eq!(*changes.lock().unwrap(), [AuthChange::Credentials]);
}

#[tokio::test]
async fn credential_admission_precedes_upload_and_is_shared_between_both_operations() {
    let f = Fixture::new().await;
    let principal = f.register().await;
    let slot = Mutex::new(None);
    let (entered, release) = Gate::install(&slot);
    let gate = slot.into_inner().unwrap().unwrap();
    let first = f.service.change_credentials(
        CredentialOperation::Username,
        &principal,
        async {
            gate.wait().await;
            Ok(json!({"currentPassword": "password-before", "username": "next"}))
        },
        &f.cancel,
    );
    let overlap = async {
        entered.await.unwrap();
        let rejected = f
            .service
            .change_credentials(
                CredentialOperation::Password,
                &principal,
                async { panic!("rejected credential mutation polled the upload") },
                &f.cancel,
            )
            .await;
        release.send(()).unwrap();
        assert_eq!(code(&*rejected.unwrap_err()), ErrorCode::AUTH_BUSY);
    };
    let (result, ()) = tokio::join!(first, overlap);
    assert_eq!(result.unwrap().user.username, "next");
}

#[tokio::test]
async fn revision_exhaustion_cannot_sign_write_or_wrap() {
    let f = Fixture::new().await;
    let mut principal = f.register().await;
    let store = &f.service.store;
    let snapshot = store.snapshot().await.unwrap();
    const MAX_REVISION: u64 = (1 << 53) - 1;
    store
        .commit(&snapshot, || {
            let mut account = snapshot.account.clone().unwrap();
            account.credential_revision = MAX_REVISION;
            Ok((account, ()))
        })
        .await
        .unwrap();
    principal.identity.credential_revision = MAX_REVISION;
    let previous = store.snapshot().await.unwrap();
    let disk = tokio::fs::read(f._dir.path().join("auth.json"))
        .await
        .unwrap();
    f.writer.uncertain.store(true, Ordering::Relaxed);
    assert_eq!(
        code(&*f.rename(&principal, &f.cancel).await.unwrap_err()),
        ErrorCode::AUTH_REVISION_EXHAUSTED
    );
    assert!(Arc::ptr_eq(&previous, &store.snapshot().await.unwrap()));
    assert_eq!(
        tokio::fs::read(f._dir.path().join("auth.json"))
            .await
            .unwrap(),
        disk
    );
}

#[tokio::test]
async fn wrong_password_no_op_local_principal_and_expired_sessions_cannot_commit() {
    let f = Fixture::new().await;
    let principal = f.register().await;
    let mut expired = principal.clone();
    expired.expires_at_ms = 0;
    let store = &f.service.store;
    let before = store.snapshot().await.unwrap();
    for (operation, actor, input, expected) in [
        (
            CredentialOperation::Username,
            &principal,
            json!({"currentPassword": "wrong", "username": "next"}),
            ErrorCode::AUTH_CURRENT_PASSWORD_INVALID,
        ),
        (
            CredentialOperation::Username,
            &principal,
            json!({"currentPassword": "password-before", "username": "owner-before"}),
            ErrorCode::AUTH_NO_CHANGE,
        ),
        (
            CredentialOperation::Password,
            &principal,
            json!({"currentPassword": "password-before", "newPassword": "password-before"}),
            ErrorCode::AUTH_NO_CHANGE,
        ),
        (
            CredentialOperation::Username,
            &expired,
            json!({"currentPassword": "password-before", "username": "next"}),
            ErrorCode::AUTH_SESSION_INVALID,
        ),
    ] {
        let rejected = f
            .service
            .change_credentials(operation, actor, ready(Ok(input)), &f.cancel)
            .await
            .unwrap_err();
        assert_eq!(code(&*rejected), expected);
        assert!(Arc::ptr_eq(&store.snapshot().await.unwrap(), &before));
    }
}

#[tokio::test]
async fn only_current_hs256_owner_revision_tokens_authenticate_including_after_restart() {
    use garcon_stores::auth::sessions::AuthBrowserSession;

    let f = Fixture::new().await;
    let registered = f.service.register(&login(), &f.cancel).await.unwrap();
    let store = &f.service.store;
    let tokens = &f.service.tokens;
    let claims = tokens
        .verify_auth_token_claims(store, Some(&registered.token))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(claims.username, "owner-before");
    assert_eq!(claims.identity.owner_key, "owner-before");
    assert_eq!(claims.identity.credential_revision, 1);

    let reopened = AuthAccountStore::open(
        f._dir.path().to_str().unwrap(),
        Arc::new(ManualClock::new(1_700_000_000_000)),
    )
    .await
    .unwrap();
    assert_eq!(
        tokens
            .verify_auth_token_claims(&reopened, Some(&registered.token))
            .await
            .unwrap()
            .unwrap()
            .identity,
        claims.identity
    );
    let old_snapshot = store.snapshot().await.unwrap();
    let rotated = f.rename(&claims, &f.cancel).await.unwrap();
    let stale = tokens
        .sign_auth_snapshot(
            &old_snapshot,
            &AuthBrowserSession {
                owner_key: claims.identity.owner_key.clone(),
                session_id: claims.identity.session_id,
                expires_at_ms: claims.expires_at_ms,
            },
        )
        .unwrap();
    for old in [&registered.token, &stale] {
        assert!(
            tokens
                .verify_auth_token_claims(store, Some(old))
                .await
                .unwrap()
                .is_none()
        );
    }
    let after = tokens
        .verify_auth_token_claims(store, Some(&rotated.token))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(after.username, "owner-next");
    assert_eq!(after.identity.owner_key, "owner-before");
    assert_eq!(after.identity.credential_revision, 2);
}

#[tokio::test]
async fn rejects_legacy_malformed_missing_expired_and_wrong_algorithm_tokens() {
    use jsonwebtoken::{Algorithm, EncodingKey, Header, encode};

    let f = Fixture::new().await;
    let principal = f.register().await;
    let store = &f.service.store;
    let tokens = &f.service.tokens;
    let snapshot = store.snapshot().await.unwrap();
    let key = EncodingKey::from_secret(snapshot.jwt_secret.as_bytes()).unwrap();
    let valid = json!({
        "sub": "owner-before", "credentialRevision": 1,
        "sid": principal.identity.session_id, "exp": principal.expires_at_ms / 1000,
    });
    let modified = |field: &str, value: Value| {
        let mut payload = valid.clone();
        payload[field] = value;
        payload
    };
    let omit = |field: &str| {
        let mut payload = valid.clone();
        payload.as_object_mut().unwrap().remove(field);
        payload
    };
    let valid_token = encode(&Header::new(Algorithm::HS256), &valid, &key).unwrap();
    assert!(
        tokens
            .verify_auth_token_claims(store, Some(&valid_token))
            .await
            .unwrap()
            .is_some()
    );
    for (algorithm, payload) in [
        (
            Algorithm::HS256,
            json!({"username": "owner-before", "exp": valid["exp"]}),
        ),
        (Algorithm::HS256, omit("sid")),
        (Algorithm::HS256, omit("exp")),
        (Algorithm::HS256, modified("credentialRevision", json!(0))),
        (Algorithm::HS256, modified("sub", json!("another-owner"))),
        (Algorithm::HS256, modified("exp", json!(1_699_999_999_u64))),
        (Algorithm::HS384, valid),
    ] {
        let token = encode(&Header::new(algorithm), &payload, &key).unwrap();
        assert!(
            tokens
                .verify_auth_token_claims(store, Some(&token))
                .await
                .unwrap()
                .is_none(),
            "{algorithm:?}: {payload}"
        );
    }
    for invalid in [None, Some("not-a-token")] {
        assert!(
            tokens
                .verify_auth_token_claims(store, invalid)
                .await
                .unwrap()
                .is_none()
        );
    }
}

#[tokio::test]
async fn write_failure_preserves_the_correct_authority() {
    for renamed in [false, true] {
        let f = Fixture::new().await;
        let principal = f.register().await;
        let store = &f.service.store;
        let snapshot = store.snapshot().await.unwrap();
        let changes = Arc::new(Mutex::new(Vec::new()));
        let observed = Arc::clone(&changes);
        let _subscription = store.on_change(Arc::new(move |change| {
            observed.lock().unwrap().push(change);
            Ok(())
        }));
        f.writer
            .reject_before_rename
            .store(!renamed, Ordering::Relaxed);
        f.writer.uncertain.store(renamed, Ordering::Relaxed);
        let failure = f.rename(&principal, &f.cancel).await.unwrap_err();
        let error = failure.downcast_ref::<DomainError>().unwrap();
        assert!(!error.retryable);
        assert_eq!(store.is_current(&principal.identity.owner_key, 1), !renamed);
        if renamed {
            assert_eq!(error.code, ErrorCode::AUTH_STORAGE_UNAVAILABLE);
            assert_eq!(*changes.lock().unwrap(), [AuthChange::StorageUnavailable]);
            assert_eq!(store.snapshot().await.err().unwrap().code, error.code);
            let original = f.service.login(&login(), &f.cancel).await.unwrap_err();
            assert_eq!(code(&*original), error.code);
        } else {
            assert_eq!(error.code, ErrorCode::AUTH_SAVE_FAILED);
            assert!(changes.lock().unwrap().is_empty());
            assert!(Arc::ptr_eq(&snapshot, &store.snapshot().await.unwrap()));
        }
        let restarted = AuthAccountStore::open(
            f._dir.path().to_str().unwrap(),
            Arc::new(ManualClock::new(1_700_000_000_000)),
        )
        .await
        .unwrap();
        assert!(restarted.is_current(&principal.identity.owner_key, if renamed { 2 } else { 1 }));
    }
}

#[tokio::test]
async fn pre_writer_failures_retain_the_previous_snapshot() {
    let f = Fixture::new().await;
    let principal = f.register().await;
    let store = &f.service.store;
    let previous = store.snapshot().await.unwrap();
    f.writer.reject_before_rename.store(true, Ordering::Relaxed);

    let failure = f.rename(&principal, &f.cancel).await.unwrap_err();

    assert_eq!(code(&*failure), ErrorCode::AUTH_SAVE_FAILED);
    assert!(Arc::ptr_eq(&previous, &store.snapshot().await.unwrap()));
}

#[tokio::test]
async fn logout_during_password_verification_prevents_a_credential_commit() {
    let f = Fixture::new().await;
    let first = f.register().await;
    let (entered, release) = Gate::install(&f.passwords.0);
    let logout = async {
        entered.await.unwrap();
        let revoked = f
            .service
            .store
            .revoke_session(&first.identity.owner_key, &first.identity.session_id)
            .await;
        release.send(()).unwrap();
        revoked.unwrap();
    };
    let (rename, ()) = tokio::join!(f.rename(&first, &f.cancel), logout);
    assert_eq!(code(&*rename.unwrap_err()), ErrorCode::AUTH_SESSION_INVALID);
    assert!(f.service.store.is_current(&first.identity.owner_key, 1));
}

#[tokio::test]
async fn logout_queues_behind_an_admitted_credential_commit_and_revokes_its_replacement() {
    let f = Fixture::new().await;
    let first = f.register().await;
    let (entered, release) = Gate::install(&f.writer.gate);
    let logout = async {
        entered.await.unwrap();
        let mut revoke = std::pin::pin!(
            f.service
                .store
                .revoke_session(&first.identity.owner_key, &first.identity.session_id)
        );
        let poll =
            std::future::poll_fn(|cx| std::task::Poll::Ready(revoke.as_mut().poll(cx))).await;
        release.send(()).unwrap();
        assert!(poll.is_pending());
        revoke.await.unwrap();
    };
    let (renamed, ()) = tokio::join!(f.rename(&first, &f.cancel), logout);
    let replacement = renamed.unwrap();
    let claims = f
        .service
        .tokens
        .verify_logout_token(&f.service.store, Some(&replacement.token))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(claims.identity.session_id, first.identity.session_id);
    assert_eq!(claims.expires_at_ms, first.expires_at_ms);
    assert!(!AuthTokens::is_current_browser_principal(
        &f.service.store,
        &claims
    ));
}

#[tokio::test]
async fn concurrent_registration_produces_one_account_and_one_conflict() {
    let f = Fixture::new().await;
    let input = login();
    let (a, b) = tokio::join!(
        f.service.register(&input, &f.cancel),
        f.service.register(&input, &f.cancel)
    );
    let (result, error) = match (a, b) {
        (Ok(result), Err(error)) | (Err(error), Ok(result)) => (result, error),
        _ => panic!("one registration must win"),
    };
    assert_eq!(result.user.id, "owner-before");
    let error = error.downcast::<DomainError>().unwrap();
    assert_eq!(error.status, 409);
    assert_eq!(error.message, "Account already configured");
}
