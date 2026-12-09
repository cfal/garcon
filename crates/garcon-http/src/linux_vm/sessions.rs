//! Linux VM session capabilities.
//!
//! The guest's disk reader and Wisp client cannot attach credentials, so an
//! authenticated request mints an unguessable session ID that its URLs carry.
//! Each use re-checks the minting principal, so logout, revocation, and token
//! expiry end the capability. Sessions live in memory and end at restart.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

use garcon_stores::auth::service::AuthService;
use tokio_util::sync::CancellationToken;

use crate::http_route_types::ServerPrincipal;

const MAX_SESSIONS_PER_PRINCIPAL: usize = 4;

pub(crate) struct VmSession {
    pub executor_id: String,
    principal: ServerPrincipal,
    minted: u64,
    /// Cancels the session's current network socket.
    network: RefCell<Option<CancellationToken>>,
}

impl VmSession {
    /// Claims the network for a new socket, ending the previous one, since a
    /// guest reconnects through one Wisp socket at a time.
    pub(crate) fn claim_network(&self) -> CancellationToken {
        let token = CancellationToken::new();
        if let Some(previous) = self.network.replace(Some(token.clone())) {
            previous.cancel();
        }
        token
    }

    fn end(&self) {
        if let Some(network) = self.network.take() {
            network.cancel();
        }
    }
}

pub(crate) struct LinuxVmSessions {
    auth: Option<Rc<AuthService>>,
    sessions: RefCell<HashMap<String, Rc<VmSession>>>,
    minted: Cell<u64>,
}

impl LinuxVmSessions {
    /// `auth` is absent when the server runs without authentication.
    pub(crate) fn new(auth: Option<Rc<AuthService>>) -> Self {
        Self {
            auth,
            sessions: RefCell::default(),
            minted: Cell::new(0),
        }
    }

    pub(crate) fn mint(
        &self,
        principal: ServerPrincipal,
        executor_id: String,
    ) -> std::io::Result<String> {
        let id = random_session_id()?;
        let mut sessions = self.sessions.borrow_mut();
        let owner = owner_key(&principal);
        let owned: Vec<(u64, String)> = sessions
            .iter()
            .filter(|(_, session)| owner_key(&session.principal) == owner)
            .map(|(id, session)| (session.minted, id.clone()))
            .collect();
        // The oldest session of a principal at its limit gives way, as a
        // reloaded page cannot delete the session it lost.
        if owned.len() >= MAX_SESSIONS_PER_PRINCIPAL
            && let Some((_, oldest)) = owned.into_iter().min()
            && let Some(session) = sessions.remove(&oldest)
        {
            session.end();
        }
        self.minted.set(self.minted.get() + 1);
        sessions.insert(
            id.clone(),
            Rc::new(VmSession {
                executor_id,
                principal,
                minted: self.minted.get(),
                network: RefCell::default(),
            }),
        );
        Ok(id)
    }

    /// Returns a session whose principal is still current.
    pub(crate) fn get(&self, id: &str) -> Option<Rc<VmSession>> {
        let session = self.sessions.borrow().get(id).cloned()?;
        if self.is_current(&session.principal) {
            return Some(session);
        }
        self.sessions.borrow_mut().remove(id);
        session.end();
        None
    }

    pub(crate) fn is_live(&self, id: &str, session: &Rc<VmSession>) -> bool {
        self.sessions
            .borrow()
            .get(id)
            .is_some_and(|current| Rc::ptr_eq(current, session))
            && self.is_current(&session.principal)
    }

    /// Removes a session its owner minted.
    pub(crate) fn remove(&self, id: &str, principal: &ServerPrincipal) -> bool {
        let mut sessions = self.sessions.borrow_mut();
        let owned = sessions
            .get(id)
            .is_some_and(|session| owner_key(&session.principal) == owner_key(principal));
        if owned && let Some(session) = sessions.remove(id) {
            session.end();
        }
        owned
    }

    fn is_current(&self, principal: &ServerPrincipal) -> bool {
        match (principal, &self.auth) {
            (ServerPrincipal::Local, _) => true,
            (
                ServerPrincipal::Authenticated {
                    owner_key,
                    credential_revision,
                    session_id,
                    expires_at_ms,
                    ..
                },
                Some(auth),
            ) => {
                auth.store.is_current(owner_key, *credential_revision)
                    && auth
                        .store
                        .is_session_current(owner_key, session_id, *expires_at_ms)
            }
            _ => false,
        }
    }
}

fn owner_key(principal: &ServerPrincipal) -> &str {
    match principal {
        ServerPrincipal::Local => "",
        ServerPrincipal::Authenticated { session_id, .. } => session_id,
        ServerPrincipal::Executor { key, .. } => key,
    }
}

fn random_session_id() -> std::io::Result<String> {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes).map_err(|error| std::io::Error::other(error.to_string()))?;
    Ok(bytes.iter().map(|byte| format!("{byte:02x}")).collect())
}

pub(crate) fn is_session_id(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mints_unguessable_ids_and_bounds_each_principal() {
        let sessions = LinuxVmSessions::new(None);
        let ids: Vec<String> = (0..=MAX_SESSIONS_PER_PRINCIPAL)
            .map(|_| {
                sessions
                    .mint(ServerPrincipal::Local, "local".into())
                    .unwrap()
            })
            .collect();
        assert!(ids.iter().all(|id| is_session_id(id)));
        assert!(sessions.get(&ids[0]).is_none());
        assert!(ids[1..].iter().all(|id| sessions.get(id).is_some()));
    }

    #[test]
    fn ends_the_previous_network_and_only_the_owner_removes() {
        let sessions = LinuxVmSessions::new(None);
        let id = sessions
            .mint(ServerPrincipal::Local, "local".into())
            .unwrap();
        let session = sessions.get(&id).unwrap();
        let first = session.claim_network();
        let second = session.claim_network();
        assert!(first.is_cancelled() && !second.is_cancelled());
        let other = ServerPrincipal::Executor {
            key: "worker".into(),
            executor_id: "worker".into(),
        };
        assert!(!sessions.remove(&id, &other));
        assert!(sessions.is_live(&id, &session));
        assert!(sessions.remove(&id, &ServerPrincipal::Local));
        assert!(second.is_cancelled());
        assert!(!sessions.is_live(&id, &session) && sessions.get(&id).is_none());
    }

    #[test]
    fn rejects_authenticated_principals_without_an_auth_store() {
        let sessions = LinuxVmSessions::new(None);
        let id = sessions
            .mint(
                ServerPrincipal::Authenticated {
                    owner_key: "owner".into(),
                    username: "user".into(),
                    expires_at_ms: u64::MAX,
                    credential_revision: 1,
                    session_id: "browser".into(),
                },
                "local".into(),
            )
            .unwrap();
        assert!(sessions.get(&id).is_none());
    }
}
