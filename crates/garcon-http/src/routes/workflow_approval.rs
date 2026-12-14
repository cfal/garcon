use std::rc::Rc;

use garcon_base::subscription::Subscription;
use garcon_contract::workflows::WorkflowBrowserActor;
use garcon_interface::resources::ExecutorResult;
use garcon_stores::auth::{
    service::invalid_principal,
    store::{AuthAccountStore, AuthChange},
};

use crate::http_route_types::ServerPrincipal;

#[derive(Clone)]
pub struct TriggerAuthority(Option<Rc<AuthAccountStore>>);

pub struct TriggerApprover {
    pub actor: String,
    pub username: Option<String>,
    pub credential_revision: Option<u64>,
}

impl TriggerAuthority {
    pub fn new(auth: Option<Rc<AuthAccountStore>>) -> Self {
        Self(auth)
    }

    pub fn capture(&self, principal: Option<&ServerPrincipal>) -> ExecutorResult<TriggerApprover> {
        match (&self.0, principal) {
            (None, Some(ServerPrincipal::Local)) => Ok(TriggerApprover {
                actor: WorkflowBrowserActor::Local.to_string(),
                username: None,
                credential_revision: None,
            }),
            (
                Some(store),
                Some(ServerPrincipal::Authenticated {
                    owner_key,
                    username,
                    credential_revision,
                    expires_at_ms,
                    session_id,
                }),
            ) if store.is_current(owner_key, *credential_revision)
                && store.is_session_current(owner_key, session_id, *expires_at_ms) =>
            {
                Ok(TriggerApprover {
                    actor: WorkflowBrowserActor::Account(owner_key).to_string(),
                    username: Some(username.clone()),
                    credential_revision: Some(*credential_revision),
                })
            }
            _ => Err(invalid_principal().into()),
        }
    }

    pub fn is_current(&self, actor: &str, credential_revision: Option<u64>) -> bool {
        match (
            &self.0,
            credential_revision,
            WorkflowBrowserActor::parse(actor),
        ) {
            (None, None, Some(WorkflowBrowserActor::Local)) => true,
            (Some(store), Some(revision), Some(WorkflowBrowserActor::Account(owner))) => {
                store.is_current(owner, revision)
            }
            _ => false,
        }
    }

    pub fn on_revocation(&self, callback: impl Fn() + 'static) -> Option<Subscription> {
        let store = self.0.as_ref()?;
        Some(store.on_change(Rc::new(move |change| {
            if matches!(
                change,
                AuthChange::Credentials | AuthChange::StorageUnavailable
            ) {
                callback();
            }
            Ok(())
        })))
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use garcon_js::ManualClock;
    use garcon_stores::auth::{sessions::AuthBrowserSession, store::AuthAccount};
    use tokio::task::LocalSet;

    use super::*;

    #[test]
    fn local_grants_require_the_local_browser_and_unchanged_auth_mode() {
        let authority = TriggerAuthority::new(None);
        assert!(authority.capture(None).is_err());
        let local = authority.capture(Some(&ServerPrincipal::Local)).unwrap();
        assert!(authority.is_current(&local.actor, local.credential_revision));
        assert!(!authority.is_current(&local.actor, Some(1)));
        assert!(!authority.is_current("account:operator", Some(1)));
    }

    #[tokio::test]
    async fn logout_ends_new_consent_but_only_credential_changes_revoke_durable_consent() {
        LocalSet::new()
            .run_until(async {
                let root = tempfile::tempdir().unwrap();
                let auth = AuthAccountStore::open(
                    root.path().to_str().unwrap(),
                    Rc::new(ManualClock::new(1000)),
                )
                .await
                .unwrap();
                let snapshot = auth.snapshot().await.unwrap();
                let mut account = AuthAccount {
                    owner_key: "owner".into(),
                    credential_revision: 1,
                    username: "operator".into(),
                    password_hash: "synthetic".into(),
                    created_at: None,
                };
                let session = AuthBrowserSession {
                    session_id: "c".repeat(64),
                    owner_key: account.owner_key.clone(),
                    expires_at_ms: 50_000,
                };
                let principal = ServerPrincipal::Authenticated {
                    owner_key: account.owner_key.clone(),
                    username: account.username.clone(),
                    credential_revision: 1,
                    expires_at_ms: session.expires_at_ms,
                    session_id: session.session_id.clone(),
                };
                let authority = TriggerAuthority::new(Some(auth.clone()));
                assert!(authority.capture(Some(&ServerPrincipal::Local)).is_err());
                assert!(!authority.is_current("browser:local", None));
                assert!(authority.capture(Some(&principal)).is_err());
                auth.register(&snapshot, || Ok((account.clone(), session.clone(), ())))
                    .await
                    .unwrap();
                let approval = authority.capture(Some(&principal)).unwrap();
                assert_eq!(approval.actor, "account:owner");
                let revoked = Rc::new(Cell::new(false));
                let _subscription = authority.on_revocation({
                    let revoked = revoked.clone();
                    move || revoked.set(true)
                });
                auth.revoke_session(&session.owner_key, &session.session_id)
                    .await
                    .unwrap();
                assert!(authority.capture(Some(&principal)).is_err());
                assert!(authority.is_current(&approval.actor, approval.credential_revision));
                assert!(!revoked.get());
                let current = auth.snapshot().await.unwrap();
                account.credential_revision += 1;
                auth.commit(&current, || Ok((account, ()))).await.unwrap();
                assert!(!authority.is_current(&approval.actor, approval.credential_revision));
                assert!(revoked.get());
            })
            .await;
    }
}
