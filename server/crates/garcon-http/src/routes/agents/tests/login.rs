use std::{cell::RefCell, rc::Rc};

use garcon_base::{
    log::create_logger, unhandled_rejection_policy::install_unhandled_rejection_policy,
};
use garcon_contract::{
    agent_auth::{AgentAuthLoginCompleteResult, AgentAuthLoginLaunchResult, AgentDeviceAuthInfo},
    agents::AgentCatalogEntry,
    api_providers::ApiProviderCatalogEntry,
};
use garcon_execution::{model_catalog_cache::ModelCatalog, types::ExecutionOperationResult};
use garcon_interface::{
    errors::{AgentCallError, AgentDeliveryOutcome, AgentIntegrationError},
    resources::ExecutorResult,
    services::{AgentAuthCompleteLogin, AgentAuthLaunchLogin, AgentAuthLoginStatusReader},
};
use garcon_js::ManualClock;
use serde_json::json;
use tokio::task::LocalSet;

use super::*;

const SESSION: &str = "synthetic-session";
const WORKER: &str = "22222222-2222-4222-8222-222222222222";
const INSTANCE: &str = "synthetic-instance";

struct Launch(RefCell<Option<ExecutorResult<AgentAuthLoginLaunchResult>>>);

#[async_trait::async_trait(?Send)]
impl AgentAuthLaunchLogin for Launch {
    async fn launch_login(&self) -> ExecutorResult<AgentAuthLoginLaunchResult> {
        self.0.borrow_mut().take().expect("one login launch")
    }
}

struct Complete {
    outcome: RefCell<Option<ExecutorResult<AgentAuthLoginCompleteResult>>>,
    code: &'static str,
}

#[async_trait::async_trait(?Send)]
impl AgentAuthCompleteLogin for Complete {
    async fn complete_login(
        &self,
        session: &str,
        code: &str,
    ) -> ExecutorResult<AgentAuthLoginCompleteResult> {
        assert_eq!(session, SESSION);
        assert_eq!(code, self.code);
        self.outcome
            .borrow_mut()
            .take()
            .expect("one login completion")
    }
}

struct ReadStatus(AgentAuthLoginStatus);

#[async_trait::async_trait(?Send)]
impl AgentAuthLoginStatusReader for ReadStatus {
    async fn login_status(&self, session: Option<&str>) -> ExecutorResult<AgentAuthLoginStatus> {
        assert_eq!(session, Some(SESSION));
        Ok(self.0.clone())
    }
}

async fn launch(
    agent: &str,
    result: ExecutorResult<AgentAuthLoginLaunchResult>,
) -> (StatusCode, Value) {
    let body = json!({"agentId": agent});
    let response = write_login_response(&body, Login::Launch, |selected, executor| {
        assert_eq!((selected, executor), (agent, LOCAL_EXECUTOR_ID));
        Ok(Ok(AgentAuthLoginCapabilities {
            launch_login: Some(Rc::new(Launch(RefCell::new(Some(result))))),
            ..Default::default()
        }))
    })
    .await
    .unwrap();
    decode(response)
}

async fn complete(
    executor: Option<&str>,
    code: &'static str,
    outcome: ExecutorResult<AgentAuthLoginCompleteResult>,
) -> (StatusCode, Value) {
    let mut body = json!({"agentId": "claude", "sessionId": SESSION, "code": code});
    if let Some(executor) = executor {
        body["executorId"] = json!(executor);
    }
    let response = write_login_response(&body, Login::Complete, |agent, selected| {
        assert_eq!(
            (agent, selected),
            ("claude", executor.unwrap_or(LOCAL_EXECUTOR_ID))
        );
        Ok(Ok(AgentAuthLoginCapabilities {
            complete_login: Some(Rc::new(Complete {
                code,
                outcome: RefCell::new(Some(outcome)),
            })),
            ..Default::default()
        }))
    })
    .await
    .unwrap();
    decode(response)
}

fn decode(response: crate::http_route_types::RouteResponse) -> (StatusCode, Value) {
    (
        response.status(),
        garcon_js::json::from_slice(response.body().as_deref().unwrap()).unwrap(),
    )
}

#[tokio::test]
async fn launches_claude_login_via_the_agent_auth_route() {
    let (status, body) = launch(
        "claude",
        Ok(AgentAuthLoginLaunchResult {
            launched: true,
            already_running: false,
            session_id: SESSION.into(),
            device_auth: None,
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        body,
        json!({"launched": true, "alreadyRunning": false, "sessionId": SESSION})
    );
}

#[tokio::test]
async fn completes_claude_browser_code_login_via_the_agent_auth_route() {
    let (status, body) = complete(
        None,
        "synthetic-code",
        Ok(AgentAuthLoginCompleteResult {
            submitted: true,
            session_id: SESSION.into(),
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, json!({"submitted": true, "sessionId": SESSION}));
}

#[tokio::test]
async fn preserves_the_login_diagnostic_for_s() {
    for (code, message, expected_status) in [
        (
            AgentIntegrationErrorCode::OPERATION_UNSUPPORTED,
            "Synthetic unsupported flow",
            StatusCode::NOT_IMPLEMENTED,
        ),
        (
            AgentIntegrationErrorCode::BINARY_NOT_FOUND,
            "Synthetic CLI not installed",
            StatusCode::SERVICE_UNAVAILABLE,
        ),
    ] {
        let (status, body) = launch(
            "antigravity",
            Err(AgentIntegrationError::new(code, message, false, None).into()),
        )
        .await;
        assert_eq!(status, expected_status);
        assert_eq!(
            body,
            json!({
                "success": false, "error": message, "errorCode": code.as_str(), "retryable": false,
            })
        );
    }
}

#[tokio::test]
async fn returns_executor_unavailability_when_auth_completion_disconnects() {
    let (status, body) = complete(
        Some(WORKER),
        "synthetic-code",
        Err(AgentCallError::new(AgentDeliveryOutcome::Unknown, "Synthetic reply lost").into()),
    )
    .await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(body["errorCode"], "OUTCOME_UNKNOWN");
}

#[tokio::test]
async fn returns_a_retryable_validation_response_for_an_incomplete_authorization_code() {
    const MESSAGE: &str = "Copy the complete authorization code.";
    let (status, body) = complete(
        None,
        "synthetic-incomplete-code",
        Err(AgentIntegrationError::new(
            AgentIntegrationErrorCode::AUTH_LOGIN_CODE_INVALID,
            MESSAGE,
            true,
            None,
        )
        .into()),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        body,
        json!({
            "success": false, "error": MESSAGE, "errorCode": "AUTH_LOGIN_CODE_INVALID", "retryable": true,
        })
    );
}

#[tokio::test]
async fn returns_an_error_response_when_auth_launch_fails() {
    let (status, body) = launch("codex", Err("synthetic spawn failure".into())).await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(body["error"], "Internal server error");
}

async fn status(
    cache: &ModelCatalogResponseCache,
    executor: &str,
    status: AgentAuthLoginStatus,
) -> (StatusCode, Value) {
    let response = read_login_status(
        AgentAuthLoginCapabilities {
            login_status: Some(Rc::new(ReadStatus(status))),
            ..Default::default()
        },
        || Ok(INSTANCE.into()),
        Some(SESSION),
        cache,
        executor,
    )
    .await
    .unwrap();
    decode(response)
}

fn cache() -> Rc<ModelCatalogResponseCache> {
    Rc::new(ModelCatalogResponseCache::new(
        Rc::new(ManualClock::new(0)),
        Rc::new(install_unhandled_rejection_policy(Rc::new(create_logger(
            "login-test",
        )))),
    ))
}

#[tokio::test]
async fn returns_the_typed_active_login_session_contract() {
    let (response, body) = status(
        &cache(),
        LOCAL_EXECUTOR_ID,
        AgentAuthLoginStatus::Running {
            running: true,
            session_id: SESSION.into(),
            completion_pending: false,
            retryable_error: None,
            device_auth: Some(AgentDeviceAuthInfo {
                url: "https://example.test/device".into(),
                code: Some("AAAA-BBBBB".into()),
                needs_code: None,
            }),
        },
    )
    .await;
    assert_eq!(response, StatusCode::OK);
    assert_eq!(
        body,
        json!({
            "state": "running", "running": true, "completionPending": false,
            "sessionId": SESSION, "deviceAuth": {"url": "https://example.test/device", "code": "AAAA-BBBBB"},
        })
    );
}

#[tokio::test]
async fn forwards_pending_completion_and_safe_retry_errors_for_the_owned_session() {
    let cache = cache();
    for (pending, retry) in [(true, None), (false, Some("Copy the complete code."))] {
        let running = AgentAuthLoginStatus::Running {
            running: true,
            session_id: SESSION.into(),
            completion_pending: pending,
            retryable_error: retry.map(str::to_owned),
            device_auth: None,
        };
        let (response, body) = status(&cache, LOCAL_EXECUTOR_ID, running).await;
        assert_eq!(response, StatusCode::OK);
        let mut expected = json!({
            "state":"running", "running":true, "completionPending":pending, "sessionId":SESSION,
        });
        if let Some(retry) = retry {
            expected["retryableError"] = json!(retry);
        }
        assert_eq!(body, expected);
    }
}

struct Catalog;

#[async_trait::async_trait(?Send)]
impl ModelCatalog for Catalog {
    async fn get_agent_catalog_entries(
        &self,
        _: &str,
        _: Option<&[String]>,
    ) -> ExecutionOperationResult<Vec<AgentCatalogEntry>> {
        Ok(Vec::new())
    }
    fn get_catalog(&self, _: &str) -> ExecutionOperationResult<Vec<ApiProviderCatalogEntry>> {
        Ok(Vec::new())
    }
}

#[tokio::test]
async fn refreshes_only_the_signed_in_executor_catalog_after_login_succeeds_not_while_waiting_for_a_code()
 {
    LocalSet::new().run_until(async {
        let cache = cache();
        let catalog = Rc::new(Catalog);
        let snapshot = |executor| cache.get_snapshot(catalog.clone(), Some(executor), Some(INSTANCE));
        let local = snapshot(LOCAL_EXECUTOR_ID).await.unwrap();
        let remote = snapshot(WORKER).await.unwrap();
        let (response, _) = status(&cache, WORKER, AgentAuthLoginStatus::Running {
            running: true, session_id: SESSION.into(), completion_pending: false, retryable_error: None, device_auth: None,
        }).await;
        assert_eq!(response, StatusCode::OK);
        assert!(Rc::ptr_eq(&remote, &snapshot(WORKER).await.unwrap()));
        let (response, body) = status(&cache, WORKER, AgentAuthLoginStatus::Succeeded {
            running: false, session_id: SESSION.into(),
        }).await;
        assert_eq!(response, StatusCode::OK);
        assert_eq!(body, json!({"state": "succeeded", "running": false, "sessionId": SESSION, "instanceId": INSTANCE}));
        assert!(!Rc::ptr_eq(&remote, &snapshot(WORKER).await.unwrap()));
        assert!(Rc::ptr_eq(&local, &snapshot(LOCAL_EXECUTOR_ID).await.unwrap()));
    }).await;
}
