use std::error::Error;
use std::io;
use std::sync::{
    Arc, Mutex, MutexGuard, PoisonError,
    atomic::{AtomicBool, Ordering},
};

use garcon_base::domain_error::DomainError;
use garcon_base::event_loop::microtask_hop;
use garcon_base::json_file_store::{JsonFileStore, JsonWriteOptions, WriteFileError};
use garcon_base::keyed_lock::KeyedLock;
use garcon_base::log::{Logger, ScopedLogger, create_logger};
use garcon_base::persistence::Persistence;
use garcon_base::{listener_set::SendListenerSet, subscription::SendSubscription};
use garcon_contract::error_codes::ErrorCode;
use garcon_js::{Clock, is_safe_integer, json::as_number, path::native};
use serde::Serialize;
use serde_json::{Value, json};

use super::sessions::{AUTH_SESSION_LIMIT, AuthBrowserSession, parse_stored_sessions};

type BoxError = Box<dyn Error>;

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AuthAccount {
    pub owner_key: String,
    pub credential_revision: u64,
    pub username: String,
    pub password_hash: String,
    pub created_at: Option<String>,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AuthSnapshot {
    pub jwt_secret: String,
    #[serde(flatten, skip_serializing_if = "Option::is_none")]
    pub account: Option<AuthAccount>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuthChange {
    Credentials,
    Sessions,
    StorageUnavailable,
}

#[derive(Debug, thiserror::Error)]
#[error("Credentials changed")]
pub struct AuthSnapshotChangedError;

pub fn account_already_configured() -> DomainError {
    DomainError::new(
        ErrorCode::VALIDATION_FAILED,
        "Account already configured",
        409,
        false,
    )
}

struct ParsedAuth {
    jwt_secret: Option<String>,
    account: Option<AuthAccount>,
    initialize: bool,
}

fn parse_stored_auth(value: &Value) -> Result<ParsedAuth, BoxError> {
    const ACCOUNT_FIELDS: [&str; 5] = [
        "username",
        "passwordHash",
        "createdAt",
        "ownerKey",
        "credentialRevision",
    ];
    let record = value.as_object().ok_or("Auth state must be an object")?;
    if record
        .keys()
        .any(|key| key != "jwtSecret" && !ACCOUNT_FIELDS.contains(&key.as_str()))
    {
        return Err("Unknown auth state fields".into());
    }
    let nonempty = |key| {
        record
            .get(key)
            .and_then(Value::as_str)
            .filter(|value| !value.is_empty())
    };
    let jwt_secret = nonempty("jwtSecret");
    if record.contains_key("jwtSecret") && jwt_secret.is_none() {
        return Err("Invalid auth secret".into());
    }
    if !ACCOUNT_FIELDS.iter().any(|key| record.contains_key(*key)) {
        return Ok(ParsedAuth {
            jwt_secret: jwt_secret.map(str::to_owned),
            account: None,
            initialize: jwt_secret.is_none(),
        });
    }
    let incomplete = "Incomplete auth account";
    let jwt_secret = jwt_secret.ok_or(incomplete)?;
    let username = nonempty("username").ok_or(incomplete)?;
    let password_hash = nonempty("passwordHash").ok_or(incomplete)?;
    let created_at = match record.get("createdAt") {
        None | Some(Value::Null) => None,
        Some(Value::String(date)) => Some(date.clone()),
        _ => return Err(incomplete.into()),
    };
    let initialize = !record.contains_key("ownerKey") && !record.contains_key("credentialRevision");
    let (owner_key, revision) = if initialize {
        (username, 1.0)
    } else {
        let invalid = "Invalid auth identity";
        let owner_key = nonempty("ownerKey").ok_or(invalid)?;
        let revision = record
            .get("credentialRevision")
            .and_then(as_number)
            .filter(|revision| is_safe_integer(*revision) && *revision >= 1.0)
            .ok_or(invalid)?;
        (owner_key, revision)
    };
    Ok(ParsedAuth {
        jwt_secret: Some(jwt_secret.into()),
        account: Some(AuthAccount {
            owner_key: owner_key.into(),
            username: username.into(),
            credential_revision: revision as u64,
            password_hash: password_hash.into(),
            created_at,
        }),
        initialize,
    })
}

pub(super) fn random_hex() -> io::Result<String> {
    let mut bytes = [0; 32];
    getrandom::fill(&mut bytes).map_err(|error| io::Error::other(error.to_string()))?;
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut result = String::with_capacity(64);
    for byte in bytes {
        result.push(char::from(HEX[usize::from(byte >> 4)]));
        result.push(char::from(HEX[usize::from(byte & 0xf)]));
    }
    Ok(result)
}

/// Distinguishes a definite failure from a write that could already be durable.
#[derive(Debug)]
pub struct AuthWriteFailure {
    pub renamed: bool,
}

struct PendingWrite<'a>(&'a AtomicBool);

impl Drop for PendingWrite<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Relaxed);
    }
}

#[async_trait::async_trait(?Send)]
pub trait AuthWriter: Send + Sync {
    async fn write(&self, path: &str, value: &Value) -> Result<(), AuthWriteFailure>;
}

#[async_trait::async_trait(?Send)]
impl AuthWriter for JsonFileStore {
    async fn write(&self, path: &str, value: &Value) -> Result<(), AuthWriteFailure> {
        self.write_json_file_atomic(
            path,
            value,
            JsonWriteOptions {
                mode: Some(0o600),
                ..Default::default()
            },
        )
        .await
        .map_err(|error| AuthWriteFailure {
            renamed: matches!(error, WriteFileError::Atomic(error) if error.renamed),
        })
    }
}

struct StoredState {
    snapshot: Arc<AuthSnapshot>,
    sessions: Vec<AuthBrowserSession>,
    unavailable: bool,
}

pub(super) type AuthListener = dyn Fn(AuthChange) -> Result<(), BoxError>;
type SendAuthListener = dyn Fn(AuthChange) -> Result<(), BoxError> + Send + Sync;

pub struct AuthAccountStore {
    file_path: String,
    pub sessions_file_path: String,
    state: Mutex<StoredState>,
    lock: KeyedLock,
    persistence: Persistence,
    writer: Arc<dyn AuthWriter>,
    write_in_flight: AtomicBool,
    requires_local_effects: AtomicBool,
    clock: Arc<dyn Clock + Send + Sync>,
    listeners: SendListenerSet<SendAuthListener>,
    logger: ScopedLogger,
}

impl AuthAccountStore {
    pub fn persistence(&self) -> Persistence {
        self.persistence.clone()
    }

    pub async fn open(
        config_dir: &str,
        clock: Arc<dyn Clock + Send + Sync>,
    ) -> Result<Arc<Self>, BoxError> {
        let file_path = native::join(&[config_dir, "auth.json"]);
        Self::open_with_writer(file_path, clock, Arc::new(JsonFileStore::default())).await
    }

    pub async fn open_with_writer(
        file_path: String,
        clock: Arc<dyn Clock + Send + Sync>,
        writer: Arc<dyn AuthWriter>,
    ) -> Result<Arc<Self>, BoxError> {
        let sessions_file_path =
            native::join(&[&native::dirname(&file_path), "auth-sessions.json"]);
        let disk = JsonFileStore::default();
        let parsed = disk
            .read_json_state_file(
                &file_path,
                || ParsedAuth {
                    jwt_secret: None,
                    account: None,
                    initialize: true,
                },
                |value| parse_stored_auth(&value),
            )
            .await?;
        let sessions = disk
            .read_json_state_file(&sessions_file_path, Vec::new, |value| {
                Ok(parse_stored_sessions(&value)?)
            })
            .await?;
        let snapshot = Arc::new(AuthSnapshot {
            jwt_secret: match parsed.jwt_secret {
                Some(secret) => secret,
                None => random_hex()?,
            },
            account: parsed.account,
        });
        let store = Arc::new(Self {
            file_path,
            sessions_file_path,
            state: Mutex::new(StoredState {
                snapshot: Arc::clone(&snapshot),
                sessions,
                unavailable: false,
            }),
            lock: KeyedLock::new(),
            persistence: Persistence::default(),
            writer,
            write_in_flight: AtomicBool::new(false),
            requires_local_effects: AtomicBool::new(false),
            clock,
            listeners: SendListenerSet::default(),
            logger: create_logger("auth:store"),
        });
        if parsed.initialize {
            store
                .mutate_with_local_hooks(None, None, async |write| write.persist(&snapshot).await)
                .await?;
        }
        Ok(store)
    }

    pub async fn snapshot(&self) -> Result<Arc<AuthSnapshot>, DomainError> {
        // A pending publication can fence the snapshot on the next microtask.
        if self.write_in_flight.load(Ordering::Relaxed) {
            microtask_hop().await;
        }
        self.cached_snapshot()
    }

    pub(super) fn cached_snapshot(&self) -> Result<Arc<AuthSnapshot>, DomainError> {
        let state = self.state();
        state.assert_healthy()?;
        Ok(state.snapshot.clone())
    }

    pub fn assert_healthy(&self) -> Result<(), DomainError> {
        self.state().assert_healthy()
    }

    pub fn is_unavailable(&self) -> bool {
        self.state().unavailable
    }

    pub fn is_current(&self, owner_key: &str, revision: u64) -> bool {
        self.state().is_current(owner_key, revision)
    }

    pub fn is_session_current(
        &self,
        owner_key: &str,
        session_id: &str,
        expires_at_ms: u64,
    ) -> bool {
        self.after_now(expires_at_ms)
            && self
                .state()
                .is_session_current(owner_key, session_id, expires_at_ms)
    }

    pub fn on_change(&self, listener: Arc<SendAuthListener>) -> SendSubscription {
        self.listeners.subscribe_unique(listener)
    }

    pub(super) fn is_current_browser(
        &self,
        owner_key: &str,
        revision: u64,
        session_id: &str,
        expires_at_ms: u64,
    ) -> bool {
        if !self.after_now(expires_at_ms) {
            return false;
        }
        let state = self.state();
        state.is_current(owner_key, revision)
            && state.is_session_current(owner_key, session_id, expires_at_ms)
    }

    pub(super) fn bind_local_effects(&self) {
        assert!(
            !self.requires_local_effects.swap(true, Ordering::Release),
            "auth effects already bound"
        );
    }

    fn state(&self) -> MutexGuard<'_, StoredState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub async fn open_session<T>(
        &self,
        expected: &Arc<AuthSnapshot>,
        prepare: impl FnOnce() -> Result<(AuthBrowserSession, T), BoxError>,
    ) -> Result<T, BoxError> {
        self.open_session_with_hooks(expected, None, prepare).await
    }

    pub(super) async fn open_session_with_hooks<T>(
        &self,
        expected: &Arc<AuthSnapshot>,
        local: Option<&LocalAuthListeners>,
        prepare: impl FnOnce() -> Result<(AuthBrowserSession, T), BoxError>,
    ) -> Result<T, BoxError> {
        self.mutate_with_local_hooks(Some(expected), local, async move |write| {
            let (session, result) = prepare()?;
            write.add_session(session).await?;
            Ok(result)
        })
        .await
    }

    pub async fn register<T>(
        &self,
        expected: &Arc<AuthSnapshot>,
        prepare: impl FnOnce() -> Result<(AuthAccount, AuthBrowserSession, T), BoxError>,
    ) -> Result<T, BoxError> {
        self.register_with_hooks(expected, None, prepare).await
    }

    pub(super) async fn register_with_hooks<T>(
        &self,
        expected: &Arc<AuthSnapshot>,
        local: Option<&LocalAuthListeners>,
        prepare: impl FnOnce() -> Result<(AuthAccount, AuthBrowserSession, T), BoxError>,
    ) -> Result<T, BoxError> {
        self.mutate_with_local_hooks(Some(expected), local, async move |write| {
            let (account, session, result) = prepare()?;
            write.add_session(session).await?;
            write.commit(expected, account).await?;
            Ok(result)
        })
        .await
    }

    pub async fn commit<T>(
        &self,
        expected: &Arc<AuthSnapshot>,
        prepare: impl FnOnce() -> Result<(AuthAccount, T), BoxError>,
    ) -> Result<T, BoxError> {
        self.commit_with_hooks(expected, None, prepare).await
    }

    pub(super) async fn commit_with_hooks<T>(
        &self,
        expected: &Arc<AuthSnapshot>,
        local: Option<&LocalAuthListeners>,
        prepare: impl FnOnce() -> Result<(AuthAccount, T), BoxError>,
    ) -> Result<T, BoxError> {
        self.mutate_with_local_hooks(Some(expected), local, async move |write| {
            let (account, result) = prepare()?;
            write.commit(expected, account).await?;
            Ok(result)
        })
        .await
    }

    pub async fn revoke_session(&self, owner_key: &str, session_id: &str) -> Result<(), BoxError> {
        self.revoke_session_with_hooks(owner_key, session_id, None)
            .await
    }

    pub(super) async fn revoke_session_with_hooks(
        &self,
        owner_key: &str,
        session_id: &str,
        local: Option<&LocalAuthListeners>,
    ) -> Result<(), BoxError> {
        self.mutate_with_local_hooks(None, local, async |write| {
            let mut candidate = {
                let state = write.store.state();
                if !state
                    .snapshot
                    .account
                    .as_ref()
                    .is_some_and(|account| account.owner_key == owner_key)
                {
                    return Err(DomainError::new(
                        ErrorCode::AUTH_SESSION_INVALID,
                        "Invalid session.",
                        401,
                        false,
                    )
                    .into());
                }
                if !state
                    .sessions
                    .iter()
                    .any(|session| session.session_id == session_id)
                {
                    return Ok(());
                }
                state.sessions.clone()
            };
            candidate.retain(|session| {
                session.session_id != session_id && write.store.after_now(session.expires_at_ms)
            });
            write.persist_sessions(candidate).await?;
            write.publish(AuthChange::Sessions);
            Ok(())
        })
        .await
    }

    async fn mutate_with_local_hooks<T>(
        &self,
        expected: Option<&Arc<AuthSnapshot>>,
        local: Option<&LocalAuthListeners>,
        work: impl AsyncFnOnce(AuthWrite<'_>) -> Result<T, BoxError>,
    ) -> Result<T, BoxError> {
        self.persistence
            .run_exclusive(&self.lock, &self.file_path, || async {
                if self.requires_local_effects.load(Ordering::Acquire) && local.is_none() {
                    return Err(
                        "Controller-bound authentication must be written through the local binding"
                            .into(),
                    );
                }
                {
                    let state = self.state();
                    state.assert_healthy()?;
                    if expected.is_some_and(|expected| !Arc::ptr_eq(&state.snapshot, expected)) {
                        return Err(AuthSnapshotChangedError.into());
                    }
                }
                work(AuthWrite { store: self, local }).await
            })
            .await?
    }

    fn after_now(&self, expires_at_ms: u64) -> bool {
        i128::from(expires_at_ms) > i128::from(self.clock.now_ms())
    }
}

impl StoredState {
    fn assert_healthy(&self) -> Result<(), DomainError> {
        if self.unavailable {
            Err(DomainError::new(
                ErrorCode::AUTH_STORAGE_UNAVAILABLE,
                "Credential durability is unknown. Resolve storage and restart the controller.",
                503,
                false,
            ))
        } else {
            Ok(())
        }
    }

    fn is_current(&self, owner_key: &str, revision: u64) -> bool {
        !self.unavailable
            && self.snapshot.account.as_ref().is_some_and(|account| {
                account.owner_key == owner_key && account.credential_revision == revision
            })
    }

    fn is_session_current(&self, owner_key: &str, session_id: &str, expires_at_ms: u64) -> bool {
        !self.unavailable
            && self.sessions.iter().any(|session| {
                session.owner_key == owner_key
                    && session.session_id == session_id
                    && session.expires_at_ms == expires_at_ms
            })
    }
}

pub(super) type LocalAuthListeners = garcon_base::listener_set::ListenerSet<AuthListener>;

struct AuthWrite<'a> {
    store: &'a AuthAccountStore,
    local: Option<&'a LocalAuthListeners>,
}

impl AuthWrite<'_> {
    async fn commit(&self, expected: &AuthSnapshot, account: AuthAccount) -> Result<(), BoxError> {
        let candidate = Arc::new(AuthSnapshot {
            jwt_secret: expected.jwt_secret.clone(),
            account: Some(account),
        });
        self.persist(&candidate).await?;
        self.store.state().snapshot = candidate;
        self.publish(AuthChange::Credentials);
        Ok(())
    }

    async fn add_session(&self, session: AuthBrowserSession) -> Result<(), BoxError> {
        let mut candidate = self.store.state().sessions.clone();
        candidate.retain(|entry| self.store.after_now(entry.expires_at_ms));
        if candidate.len() >= AUTH_SESSION_LIMIT {
            return Err(DomainError::new(
                ErrorCode::AUTH_BUSY,
                "Too many active browser sessions. Log out an existing session or wait for it to expire.",
                429, false,
            ).into());
        }
        if candidate
            .iter()
            .any(|existing| existing.session_id == session.session_id)
        {
            return Err("Duplicate auth session".into());
        }
        candidate.push(session);
        self.persist_sessions(candidate).await
    }

    async fn persist_sessions(&self, candidate: Vec<AuthBrowserSession>) -> Result<(), BoxError> {
        let data = json!({ "version": 1, "sessions": &candidate });
        match self.write(&self.store.sessions_file_path, &data).await {
            Ok(()) => self.store.state().sessions = candidate,
            Err(error) if error.renamed => {
                {
                    let mut state = self.store.state();
                    state.sessions = candidate;
                    state.unavailable = true;
                }
                self.report_unavailable(
                    "Session write durability is unknown; browser authentication fenced.",
                );
                self.store.assert_healthy()?;
            }
            Err(_) => {
                return Err(DomainError::new(
                    ErrorCode::AUTH_SAVE_FAILED,
                    "The session change could not be saved.",
                    500,
                    false,
                )
                .into());
            }
        }
        Ok(())
    }

    async fn persist(&self, candidate: &Arc<AuthSnapshot>) -> Result<(), BoxError> {
        let data = serde_json::to_value(&**candidate)?;
        match self.write(&self.store.file_path, &data).await {
            Ok(()) => Ok(()),
            Err(error) if error.renamed => {
                {
                    let mut state = self.store.state();
                    state.snapshot = candidate.clone();
                    state.unavailable = true;
                }
                self.report_unavailable(
                    "Auth write durability is unknown; browser authentication fenced.",
                );
                self.store.assert_healthy().map_err(Into::into)
            }
            Err(_) => {
                self.store
                    .logger
                    .error("Auth write failed before publication.");
                Err(DomainError::new(
                    ErrorCode::AUTH_SAVE_FAILED,
                    "Credentials were not changed.",
                    500,
                    false,
                )
                .into())
            }
        }
    }

    async fn write(&self, path: &str, data: &Value) -> Result<(), AuthWriteFailure> {
        self.store.write_in_flight.store(true, Ordering::Relaxed);
        let _pending = PendingWrite(&self.store.write_in_flight);
        self.store.writer.write(path, data).await
    }

    fn report_unavailable(&self, message: &str) {
        self.publish(AuthChange::StorageUnavailable);
        self.store.logger.error(message);
    }

    fn publish(&self, change: AuthChange) {
        let report = |result: Result<(), BoxError>| {
            if result.is_err() {
                self.store
                    .logger
                    .error("Browser authorization cleanup failed.");
            }
        };
        for listener in self.store.listeners.snapshot() {
            report(listener(change));
        }
        if let Some(local) = self.local {
            for listener in local.snapshot() {
                report(listener(change));
            }
        }
    }
}

#[cfg(test)]
mod tests {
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
        let clock = Arc::new(ManualClock::new(1_000));
        fs::write(file, raw).await.unwrap();
        for _ in 0..2 {
            let error = AuthAccountStore::open(directory, clock.clone())
                .await
                .err()
                .unwrap();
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
            assert_corrupt_on_both_opens(root.path().to_str().unwrap(), &file, raw.as_bytes())
                .await;
        }
    }

    #[tokio::test]
    async fn corrupt_registries_remain_fail_closed_after_quarantine_and_restart() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().to_str().unwrap();
        let store = AuthAccountStore::open(dir, Arc::new(ManualClock::new(1_000)))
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
        let clock = Arc::new(ManualClock::new(1_000));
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
        let writer = Arc::new(FixtureWriter {
            failure: Mutex::new(Some(false)),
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
        let clock = Arc::new(ManualClock::new(1_000));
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
        let error = full
            .open_session(&full.snapshot().await.unwrap(), || Ok((added.clone(), ())))
            .await
            .unwrap_err();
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

    #[tokio::test]
    async fn normalizes_old_ownership_once_and_preserves_secret_timestamps_and_private_permissions()
    {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().to_str().unwrap();
        let file = root.path().join("auth.json");
        let clock = Arc::new(ManualClock::new(1000));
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
        let clock = Arc::new(ManualClock::new(1000));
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
        let identical_fields = Arc::new((*snapshot).clone());
        let error = store
            .open_session(&identical_fields, || Ok((session('c', 50_000), ())))
            .await
            .unwrap_err();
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
        failure: Mutex<Option<bool>>,
    }

    #[async_trait::async_trait(?Send)]
    impl AuthWriter for FixtureWriter {
        async fn write(&self, path: &str, value: &Value) -> Result<(), AuthWriteFailure> {
            let failure = *self.failure.lock().unwrap();
            if let Some(renamed) = failure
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
            let clock = Arc::new(ManualClock::new(1000));
            let writer = Arc::new(FixtureWriter {
                failure: Mutex::new(None),
            });
            let store = AuthAccountStore::open_with_writer(
                file.to_string_lossy().into_owned(),
                clock.clone(),
                writer.clone(),
            )
            .await
            .unwrap();
            let first = session('a', 50_000);
            store
                .register(&store.snapshot().await.unwrap(), || {
                    Ok((account(), first.clone(), ()))
                })
                .await
                .unwrap();
            let observed = Arc::new(Mutex::new(Vec::new()));
            let events = Arc::clone(&observed);
            let stop = store.on_change(Arc::new(move |event| {
                events.lock().unwrap().push(event);
                Ok(())
            }));
            *writer.failure.lock().unwrap() = Some(renamed);
            let error = store
                .revoke_session(&first.owner_key, &first.session_id)
                .await
                .unwrap_err();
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
                restarted.is_session_current(
                    &first.owner_key,
                    &first.session_id,
                    first.expires_at_ms
                ),
                !renamed
            );
            assert_eq!(
                &*observed.lock().unwrap(),
                if renamed {
                    &[AuthChange::StorageUnavailable][..]
                } else {
                    &[]
                }
            );
            drop(stop);
        }
    }
}
