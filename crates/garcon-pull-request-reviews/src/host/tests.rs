use std::{cell::Cell, rc::Rc};

use garcon_base::domain_error::as_domain_error;
use garcon_chats::store::ChatRegistry;
use garcon_contract::{
    agent_integration::AgentDescriptor, error_codes::ErrorCode, executors::AgentExecutionTarget,
    scheduled_prompts::NewChatScheduledPromptTarget,
};
use garcon_execution::types::ExecutionOperationResult;
use garcon_interface::integration::AgentIntegration;
use garcon_js::SystemClock;
use garcon_remote_client::directory::{AgentDirectory, ExecutionIntegrationDirectory};
use garcon_stores::api_providers::{
    access::ApiProviderAccess, assignments::ApiProviderAssignmentStore,
    service::ApiProviderService, store::ApiProviderStore,
};
use serde_json::json;
use tokio::task::LocalSet;

use super::*;

struct Directory {
    ready: Cell<bool>,
}

impl ExecutionIntegrationDirectory for Directory {
    fn require_integration(
        &self,
        _: &AgentExecutionTarget,
    ) -> ExecutionOperationResult<Rc<AgentIntegration>> {
        Err("No agent is registered".into())
    }

    fn known_integration(&self, _: &AgentExecutionTarget) -> Option<Rc<AgentIntegration>> {
        None
    }

    fn integrations_for(&self, _: &str) -> ExecutionOperationResult<Vec<Rc<AgentIntegration>>> {
        Ok(vec![])
    }

    fn is_ready(&self, _: &str) -> bool {
        self.ready.get()
    }
}

fn target() -> NewChatScheduledPromptTarget {
    serde_json::from_value(json!({
        "agentId": "claude", "projectPath": "/work/app", "model": "model",
        "permissionMode": "plan", "thinkingMode": "none", "agentSettingsById": {}, "tags": [],
        "preambleChoice": { "mode": "defaults" },
    }))
    .unwrap()
}

fn descriptor(permission: &[&str], thinking: &[&str]) -> AgentDescriptor {
    serde_json::from_value(json!({
        "id": "claude", "label": "Claude", "icon": null,
        "supportedPermissionModes": permission, "supportedThinkingModes": thinking,
        "supportsImages": false, "supportsProjectPathUpdate": false,
        "requiresNativePathForProjectPathUpdate": false, "supportedEndpointProtocols": [],
        "configuration": [],
    }))
    .unwrap()
}

async fn workspace_host(
    ready: bool,
    providers: Option<Rc<ApiProviderStore>>,
) -> (tempfile::TempDir, WorkspaceReviewHost) {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().to_str().unwrap();
    ApiProviderAssignmentStore::initialize_fresh_workspace(root.path())
        .await
        .unwrap();
    let endpoints = Rc::new(ApiProviderEndpointResolver::new(
        ApiProviderAccess::new(
            ApiProviderStore::open(path, Rc::new(SystemClock))
                .await
                .unwrap(),
            ApiProviderAssignmentStore::open(path).await.unwrap(),
            Rc::new(|id| id == "local"),
        ),
        Rc::new(|_, _| vec![]),
    ));
    let host = WorkspaceReviewHost {
        directory: Rc::new(AgentDirectory::new(Rc::new(Directory {
            ready: Cell::new(ready),
        }))),
        chats: ChatRegistry::open(root.path()).await.unwrap(),
        endpoints,
        providers,
    };
    (root, host)
}

#[tokio::test]
async fn refuses_an_offline_executor_before_it_looks_for_the_agent() {
    LocalSet::new()
        .run_until(async {
            let (_root, host) = workspace_host(false, None).await;
            let error = host.validate_target(&target()).err().unwrap();
            let error = as_domain_error(error.as_ref()).unwrap();
            assert_eq!(error.code, ErrorCode::EXECUTOR_UNAVAILABLE);
            assert_eq!(error.message, "Executor is unavailable");
            assert!(
                host.retain_provider_references(&["p".into()], &[])
                    .unwrap()
                    .is_none()
            );

            let (_root, host) = workspace_host(true, None).await;
            let error = host.validate_target(&target()).err().unwrap();
            let error = as_domain_error(error.as_ref()).unwrap();
            assert_eq!(error.code, ErrorCode::PULL_REQUEST_REVIEW_VALIDATION_FAILED);
            assert_eq!(error.message, "Unsupported agent: claude");
            assert_eq!(error.status, 400);
            assert_eq!(
                host.execution_policy(&target()).unwrap_err().to_string(),
                "No agent is registered"
            );
        })
        .await;
}

#[test]
fn rejects_each_unsupported_execution_mode_with_its_own_message() {
    let target = target();
    let both = descriptor(&["default", "plan"], &["none", "high"]);
    assert!(assert_mode_selection_supported("claude", &target, &both).is_ok());
    let error =
        assert_mode_selection_supported("claude", &target, &descriptor(&["default"], &["none"]))
            .unwrap_err();
    assert_eq!(error.code, ErrorCode::VALIDATION_FAILED);
    assert_eq!(error.status, 422);
    assert_eq!(
        error.message,
        "Permission mode plan is not supported by claude"
    );
    let error =
        assert_mode_selection_supported("claude", &target, &descriptor(&["plan"], &["high"]))
            .unwrap_err();
    assert_eq!(error.code, ErrorCode::VALIDATION_FAILED);
    assert_eq!(
        error.message,
        "Thinking mode none is not supported by claude"
    );
}

#[tokio::test]
async fn holds_provider_references_only_for_the_duration_of_the_write() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let dir = root.path().to_str().unwrap();
            ApiProviderAssignmentStore::initialize_fresh_workspace(root.path())
                .await
                .unwrap();
            let profiles = ApiProviderStore::open(dir, Rc::new(SystemClock))
                .await
                .unwrap();
            let assignments = ApiProviderAssignmentStore::open(dir).await.unwrap();
            let access =
                ApiProviderAccess::new(profiles.clone(), assignments, Rc::new(|id| id == "local"));
            let provider = ApiProviderService::new(access)
                .create(
                    json!({"label":"Fixture","templateId":"custom","endpoint":{
                        "protocol":"openai-compatible","baseUrl":"provider.example.invalid/v1/",
                        "apiKey":"RustSyntheticKey","defaultModel":"base","models":[]
                    }}),
                    "local",
                )
                .await
                .unwrap()
                .entry;
            let (_root, host) = workspace_host(true, Some(profiles.clone())).await;
            let missing = host
                .retain_provider_references(&["missing".into()], &[])
                .err()
                .unwrap();
            let missing = as_domain_error(missing.as_ref()).unwrap();
            assert_eq!(missing.code, ErrorCode::API_PROVIDER_UNAVAILABLE);
            assert_eq!(
                missing.message,
                "Provider is unavailable for new saved selections."
            );
            let lease = host
                .retain_provider_references(std::slice::from_ref(&provider.id), &[])
                .unwrap();
            let refused: Box<dyn std::error::Error> = profiles
                .delete_api_provider(provider.id.clone(), |_| Ok(false))
                .await
                .err()
                .unwrap()
                .into();
            assert_eq!(
                as_domain_error(refused.as_ref()).unwrap().code,
                ErrorCode::API_PROVIDER_IN_USE
            );
            drop(lease);
            profiles
                .delete_api_provider(provider.id, |_| Ok(false))
                .await
                .unwrap();
        })
        .await;
}
