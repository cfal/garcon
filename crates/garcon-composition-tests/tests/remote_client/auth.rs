//! Tests that agent auth status, login, and provider validation behave the same
//! through Local and remote calls.

use crate::{remote_fault_test, support::remote_faults};

use std::{cell::Cell, rc::Rc};

use async_trait::async_trait;
use garcon_contract::{
    agent_auth::{AgentAuthLoginCompleteResult, AgentAuthLoginStatus, AgentDeviceAuthInfo},
    agent_execution::{AgentAuthSource, AgentAuthStatus},
};
use garcon_interface::{
    errors::{AgentIntegrationError, AgentIntegrationErrorCode},
    resources::ExecutorResult,
    services::{
        AgentAuth, AgentAuthCompleteLogin, AgentAuthLoginCapabilities, AgentAuthLoginStatusReader,
    },
};
use remote_faults::in_both_directions_with_provider;
use tokio_util::sync::CancellationToken;

const SESSION: &str = "synthetic-session";
const REJECTED: &str = "Copy the complete authorization code.";

#[derive(Default)]
struct Login {
    completion_pending: Cell<bool>,
}

struct Auth(Rc<Login>);

#[async_trait(?Send)]
impl AgentAuth for Auth {
    async fn status(&self, _: CancellationToken) -> ExecutorResult<AgentAuthStatus> {
        Ok(AgentAuthStatus {
            authenticated: false,
            can_reauth: true,
            label: String::new(),
            source: AgentAuthSource::None,
            detail: None,
        })
    }
    fn login_capabilities(&self) -> AgentAuthLoginCapabilities {
        AgentAuthLoginCapabilities {
            login_status: Some(self.0.clone()),
            complete_login: Some(self.0.clone()),
            ..Default::default()
        }
    }
}

#[async_trait(?Send)]
impl AgentAuthCompleteLogin for Login {
    async fn complete_login(
        &self,
        session_id: &str,
        code: &str,
    ) -> ExecutorResult<AgentAuthLoginCompleteResult> {
        assert_eq!(session_id, SESSION);
        if !code.contains('#') {
            return Err(AgentIntegrationError::new(
                AgentIntegrationErrorCode::AUTH_LOGIN_CODE_INVALID,
                REJECTED,
                true,
                None,
            )
            .into());
        }
        self.completion_pending.set(true);
        Ok(AgentAuthLoginCompleteResult {
            submitted: true,
            session_id: session_id.into(),
        })
    }
}

#[async_trait(?Send)]
impl AgentAuthLoginStatusReader for Login {
    async fn login_status(
        &self,
        expected_session_id: Option<&str>,
    ) -> ExecutorResult<AgentAuthLoginStatus> {
        assert_eq!(expected_session_id, Some(SESSION));
        Ok(login_status(self.completion_pending.get()))
    }
}

fn login_status(completion_pending: bool) -> AgentAuthLoginStatus {
    AgentAuthLoginStatus::Running {
        running: true,
        session_id: SESSION.into(),
        completion_pending,
        retryable_error: (!completion_pending).then(|| REJECTED.to_owned()),
        device_auth: (!completion_pending).then(|| AgentDeviceAuthInfo {
            url: "https://auth.example/login".into(),
            code: None,
            needs_code: Some(true),
        }),
    }
}

async fn verify(auth: &dyn AgentAuth) {
    let capabilities = auth.login_capabilities();
    let status = capabilities.login_status.unwrap();
    let complete = capabilities.complete_login.unwrap();
    assert_eq!(
        status.login_status(Some(SESSION)).await.unwrap(),
        login_status(false)
    );
    let error = complete
        .complete_login(SESSION, "partial")
        .await
        .unwrap_err();
    let error = error.downcast_ref::<AgentIntegrationError>().unwrap();
    assert_eq!(
        error.code,
        AgentIntegrationErrorCode::AUTH_LOGIN_CODE_INVALID
    );
    assert_eq!(error.message, REJECTED);
    assert!(error.retryable);
    assert_eq!(
        complete
            .complete_login(SESSION, "complete#suffix")
            .await
            .unwrap(),
        AgentAuthLoginCompleteResult {
            submitted: true,
            session_id: SESSION.into()
        }
    );
    assert_eq!(
        status.login_status(Some(SESSION)).await.unwrap(),
        login_status(true)
    );
}

remote_fault_test! {
async fn login_status_and_provider_validation_survive_local_and_remote_calls() {
    verify(&Auth(Rc::default())).await;
    in_both_directions_with_provider(
        |_, integration| {
            integration.auth = Some(Rc::new(Auth(Rc::default())));
        },
        async |fixture, ()| {
            let integration = fixture.integration().await;
            verify(integration.auth.as_deref().unwrap()).await;
        },
    )
    .await;
}
}
