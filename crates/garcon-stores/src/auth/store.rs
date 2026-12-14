use std::cell::{Cell, RefCell};
use std::error::Error;
use std::io;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use crate::persistence::Persistence;
use garcon_base::event_loop::microtask_hop;
use garcon_base::json_file_store::{AtomicJsonWriter, JsonFileStore};
use garcon_base::keyed_lock::KeyedLock;
use garcon_base::log::{Logger, ScopedLogger, create_logger};
use garcon_base::{listener_set::ListenerSet, subscription::Subscription};
use garcon_contract::error_codes::ErrorCode;
use garcon_contract::js_safe_u64::JsSafeU64;
use garcon_interface::domain_error::DomainError;
use garcon_js::{Clock, json::as_number};
use serde::Serialize;
use serde_json::{Value, json};

use super::sessions::{AUTH_SESSION_LIMIT, AuthBrowserSession, parse_stored_sessions};
use crate::error::StoreResult;

const WRITE_LOCK: &str = "auth";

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

pub(crate) fn account_already_configured() -> DomainError {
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

fn parse_stored_auth(value: &Value) -> StoreResult<ParsedAuth> {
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
        (username, JsSafeU64::ONE)
    } else {
        let invalid = "Invalid auth identity";
        let owner_key = nonempty("ownerKey").ok_or(invalid)?;
        let revision = record
            .get("credentialRevision")
            .and_then(as_number)
            .and_then(JsSafeU64::from_f64)
            .filter(|revision| revision.get() >= 1)
            .ok_or(invalid)?;
        (owner_key, revision)
    };
    Ok(ParsedAuth {
        jwt_secret: Some(jwt_secret.into()),
        account: Some(AuthAccount {
            owner_key: owner_key.into(),
            username: username.into(),
            credential_revision: revision.get(),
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

#[derive(Debug)]
pub struct AuthWriteFailure {
    pub renamed: bool,
}

struct PendingWrite<'a>(&'a Cell<bool>);

impl Drop for PendingWrite<'_> {
    fn drop(&mut self) {
        self.0.set(false);
    }
}

#[async_trait::async_trait(?Send)]
pub trait AuthWriter {
    async fn write(&self, path: &Path, value: &Value) -> Result<(), AuthWriteFailure>;
}

#[async_trait::async_trait(?Send)]
impl AuthWriter for JsonFileStore {
    async fn write(&self, path: &Path, value: &Value) -> Result<(), AuthWriteFailure> {
        self.write_json(path, value)
            .await
            .map_err(|failure| AuthWriteFailure {
                renamed: failure.renamed,
            })
    }
}

struct StoredState {
    snapshot: Rc<AuthSnapshot>,
    sessions: Vec<AuthBrowserSession>,
    unavailable: bool,
}

type AuthListener = dyn Fn(AuthChange) -> Result<(), BoxError>;

pub struct AuthAccountStore {
    file_path: PathBuf,
    pub sessions_file_path: PathBuf,
    state: RefCell<StoredState>,
    lock: KeyedLock,
    persistence: Persistence,
    writer: Rc<dyn AuthWriter>,
    write_in_flight: Cell<bool>,
    clock: Rc<dyn Clock>,
    listeners: ListenerSet<AuthListener>,
    logger: ScopedLogger,
}

impl AuthAccountStore {
    pub fn persistence(&self) -> Persistence {
        self.persistence.clone()
    }

    pub async fn open(config_dir: impl AsRef<Path>, clock: Rc<dyn Clock>) -> StoreResult<Rc<Self>> {
        let file_path = config_dir.as_ref().join("auth.json");
        Self::open_with_writer(file_path, clock, Rc::new(JsonFileStore::default())).await
    }

    pub async fn open_with_writer(
        file_path: impl Into<PathBuf>,
        clock: Rc<dyn Clock>,
        writer: Rc<dyn AuthWriter>,
    ) -> StoreResult<Rc<Self>> {
        let file_path = file_path.into();
        let sessions_file_path = file_path.with_file_name("auth-sessions.json");
        let disk = JsonFileStore::default();
        let parsed = disk
            .read_json_state_file(
                &file_path,
                || ParsedAuth {
                    jwt_secret: None,
                    account: None,
                    initialize: true,
                },
                |value| Ok(parse_stored_auth(&value)?),
            )
            .await?;
        let sessions = disk
            .read_json_state_file(&sessions_file_path, Vec::new, |value| {
                Ok(parse_stored_sessions(&value)?)
            })
            .await?;
        let snapshot = Rc::new(AuthSnapshot {
            jwt_secret: match parsed.jwt_secret {
                Some(secret) => secret,
                None => random_hex()?,
            },
            account: parsed.account,
        });
        let store = Rc::new(Self {
            file_path,
            sessions_file_path,
            state: RefCell::new(StoredState {
                snapshot: Rc::clone(&snapshot),
                sessions,
                unavailable: false,
            }),
            lock: KeyedLock::new(),
            persistence: Persistence::default(),
            writer,
            write_in_flight: Cell::new(false),
            clock,
            listeners: ListenerSet::default(),
            logger: create_logger("auth:store"),
        });
        if parsed.initialize {
            store.persist(&snapshot).await?;
        }
        Ok(store)
    }

    pub async fn snapshot(&self) -> Result<Rc<AuthSnapshot>, DomainError> {
        if self.write_in_flight.get() {
            microtask_hop().await;
        }
        self.cached_snapshot()
    }

    pub(super) fn cached_snapshot(&self) -> Result<Rc<AuthSnapshot>, DomainError> {
        self.assert_healthy()?;
        Ok(Rc::clone(&self.state.borrow().snapshot))
    }

    pub fn assert_healthy(&self) -> Result<(), DomainError> {
        if self.is_unavailable() {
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

    pub fn is_unavailable(&self) -> bool {
        self.state.borrow().unavailable
    }

    pub fn is_current(&self, owner_key: &str, revision: u64) -> bool {
        let state = self.state.borrow();
        !state.unavailable
            && state.snapshot.account.as_ref().is_some_and(|account| {
                account.owner_key == owner_key && account.credential_revision == revision
            })
    }

    pub fn is_session_current(
        &self,
        owner_key: &str,
        session_id: &str,
        expires_at_ms: u64,
    ) -> bool {
        let state = self.state.borrow();
        !state.unavailable
            && self.after_now(expires_at_ms)
            && state.sessions.iter().any(|session| {
                session.owner_key == owner_key
                    && session.session_id == session_id
                    && session.expires_at_ms == expires_at_ms
            })
    }

    pub fn on_change(&self, listener: Rc<AuthListener>) -> Subscription {
        self.listeners.subscribe_unique(listener)
    }

    pub async fn open_session<T>(
        &self,
        expected: &Rc<AuthSnapshot>,
        prepare: impl FnOnce() -> StoreResult<(AuthBrowserSession, T)>,
    ) -> StoreResult<T> {
        self.persistence
            .run_exclusive(&self.lock, WRITE_LOCK, || async {
                self.assert_snapshot(expected)?;
                let (session, result) = prepare()?;
                self.add_session(session).await?;
                Ok(result)
            })
            .await?
    }

    pub async fn register<T>(
        &self,
        expected: &Rc<AuthSnapshot>,
        prepare: impl FnOnce() -> StoreResult<(AuthAccount, AuthBrowserSession, T)>,
    ) -> StoreResult<T> {
        self.persistence
            .run_exclusive(&self.lock, WRITE_LOCK, || async {
                self.assert_snapshot(expected)?;
                let (account, session, result) = prepare()?;
                let candidate = Rc::new(AuthSnapshot {
                    jwt_secret: expected.jwt_secret.clone(),
                    account: Some(account),
                });
                self.add_session(session).await?;
                self.persist(&candidate).await?;
                self.state.borrow_mut().snapshot = candidate;
                self.publish(AuthChange::Credentials);
                Ok(result)
            })
            .await?
    }

    pub async fn commit<T>(
        &self,
        expected: &Rc<AuthSnapshot>,
        prepare: impl FnOnce() -> StoreResult<(AuthAccount, T)>,
    ) -> StoreResult<T> {
        self.persistence
            .run_exclusive(&self.lock, WRITE_LOCK, || async {
                self.assert_snapshot(expected)?;
                let (account, result) = prepare()?;
                let candidate = Rc::new(AuthSnapshot {
                    jwt_secret: expected.jwt_secret.clone(),
                    account: Some(account),
                });
                self.persist(&candidate).await?;
                self.state.borrow_mut().snapshot = candidate;
                self.publish(AuthChange::Credentials);
                Ok(result)
            })
            .await?
    }

    pub async fn revoke_session(&self, owner_key: &str, session_id: &str) -> StoreResult<()> {
        self.persistence
            .run_exclusive(&self.lock, WRITE_LOCK, || async {
                self.assert_healthy()?;
                let candidate = {
                    let state = self.state.borrow();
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
                    state
                        .sessions
                        .iter()
                        .filter(|session| {
                            session.session_id != session_id
                                && self.after_now(session.expires_at_ms)
                        })
                        .cloned()
                        .collect()
                };
                self.persist_sessions(candidate).await?;
                self.publish(AuthChange::Sessions);
                Ok(())
            })
            .await?
    }

    async fn add_session(&self, session: AuthBrowserSession) -> StoreResult<()> {
        let mut candidate: Vec<_> = self
            .state
            .borrow()
            .sessions
            .iter()
            .filter(|entry| self.after_now(entry.expires_at_ms))
            .cloned()
            .collect();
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

    async fn persist_sessions(&self, candidate: Vec<AuthBrowserSession>) -> StoreResult<()> {
        let data = json!({ "version": 1, "sessions": &candidate });
        match self.write(&self.sessions_file_path, &data).await {
            Ok(()) => self.state.borrow_mut().sessions = candidate,
            Err(error) if error.renamed => {
                self.state.borrow_mut().sessions = candidate;
                self.mark_unavailable(
                    "Session write durability is unknown; browser authentication fenced.",
                );
                self.assert_healthy()?;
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

    async fn persist(&self, candidate: &Rc<AuthSnapshot>) -> StoreResult<()> {
        let data = serde_json::to_value(&**candidate)?;
        match self.write(&self.file_path, &data).await {
            Ok(()) => Ok(()),
            Err(error) if error.renamed => {
                self.state.borrow_mut().snapshot = Rc::clone(candidate);
                self.mark_unavailable(
                    "Auth write durability is unknown; browser authentication fenced.",
                );
                self.assert_healthy().map_err(Into::into)
            }
            Err(_) => {
                self.logger.error("Auth write failed before publication.");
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

    async fn write(&self, path: &Path, data: &Value) -> Result<(), AuthWriteFailure> {
        self.write_in_flight.set(true);
        let _pending = PendingWrite(&self.write_in_flight);
        self.writer.write(path, data).await
    }

    fn after_now(&self, expires_at_ms: u64) -> bool {
        i128::from(expires_at_ms) > i128::from(self.clock.now_ms())
    }

    fn assert_snapshot(&self, expected: &Rc<AuthSnapshot>) -> StoreResult<()> {
        self.assert_healthy()?;
        if !Rc::ptr_eq(&self.state.borrow().snapshot, expected) {
            return Err(AuthSnapshotChangedError.into());
        }
        Ok(())
    }

    fn mark_unavailable(&self, message: &str) {
        self.state.borrow_mut().unavailable = true;
        self.publish(AuthChange::StorageUnavailable);
        self.logger.error(message);
    }

    fn publish(&self, change: AuthChange) {
        let listeners = self.listeners.snapshot();
        for listener in listeners {
            if listener(change).is_err() {
                self.logger.error("Browser authorization cleanup failed.");
            }
        }
    }
}

#[cfg(test)]
mod tests;
