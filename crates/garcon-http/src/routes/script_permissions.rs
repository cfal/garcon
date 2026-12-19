use std::rc::Rc;

use async_trait::async_trait;
use garcon_contract::{
    chat_id::ChatId,
    error_codes::ErrorCode,
    executors::is_remote_executor_id,
    script_permissions::{
        ChatScriptPolicySnapshot, DecideScriptApprovalRequest, ExecutorScriptPolicySnapshot,
        RevokeScriptGrantRequest, SetChatScriptPermissionsRequest,
        SetExecutorScriptPermissionsRequest, SetScriptPermissionProfileRequest,
        SetWorkspaceScriptPermissionsRequest, WorkspaceScriptPolicyEditor,
    },
};
use garcon_interface::domain_error::DomainError;
use garcon_interface::resources::ExecutorResult;
use http::{Method, StatusCode};
use http_body_util::{LengthLimitError, Limited};
use serde::de::DeserializeOwned;
use tokio_util::sync::CancellationToken;

use crate::{
    compose_routes::RouteMap,
    http_route_types::{Route, RouteMetadata, RouteResult},
    json_route::{json_response, read_json_request},
    listener::HttpRequest,
};

use super::executor_target::query_value;

#[cfg(test)]
mod tests;

const POLICY_BODY_MAX_BYTES: usize = 8 * 1024;

#[async_trait(?Send)]
pub trait ScriptPermissionRoutes {
    fn workspace(&self) -> ExecutorResult<WorkspaceScriptPolicyEditor>;
    async fn set_workspace(
        &self,
        request: SetWorkspaceScriptPermissionsRequest,
    ) -> ExecutorResult<WorkspaceScriptPolicyEditor>;
    async fn set_profile(
        &self,
        request: SetScriptPermissionProfileRequest,
    ) -> ExecutorResult<WorkspaceScriptPolicyEditor>;
    fn executor(&self, id: &str) -> ExecutorResult<ExecutorScriptPolicySnapshot>;
    async fn set_executor(
        &self,
        id: String,
        request: SetExecutorScriptPermissionsRequest,
    ) -> ExecutorResult<ExecutorScriptPolicySnapshot>;
    async fn chat(
        &self,
        id: &ChatId,
        cancellation: &CancellationToken,
    ) -> ExecutorResult<ChatScriptPolicySnapshot>;
    async fn set_chat(
        &self,
        request: SetChatScriptPermissionsRequest,
    ) -> ExecutorResult<ChatScriptPolicySnapshot>;
    async fn decide(
        &self,
        request: DecideScriptApprovalRequest,
    ) -> ExecutorResult<ChatScriptPolicySnapshot>;
    async fn revoke(
        &self,
        request: RevokeScriptGrantRequest,
    ) -> ExecutorResult<ChatScriptPolicySnapshot>;
}

#[derive(Clone, Copy)]
enum Action {
    Workspace,
    SetWorkspace,
    SetProfile,
    Executor,
    SetExecutor,
    Chat,
    SetChat,
    Decide,
    Revoke,
}

pub fn create_script_permission_routes(service: Rc<dyn ScriptPermissionRoutes>) -> RouteMap<Route> {
    let route = |action| {
        let service = service.clone();
        let route = Route::new(
            RouteMetadata {
                no_store: true,
                ..Default::default()
            },
            move |request, url, context| {
                let service = service.clone();
                async move {
                    let response: RouteResult = async {
                        if context.browser_principal().is_none() {
                            return Err(DomainError::new(
                                ErrorCode::SCRIPT_BROWSER_REQUIRED,
                                "Script permissions are available only in the browser",
                                403,
                                false,
                            )
                            .into());
                        }
                        let executor_id = || {
                            let id = url.path().rsplit('/').next().unwrap_or_default();
                            is_remote_executor_id(&serde_json::Value::String(id.into()))
                                .then_some(id)
                                .ok_or_else(|| {
                                    DomainError::new_validation("Invalid remote executor ID")
                                })
                        };
                        let reply = match action {
                            Action::Workspace => {
                                json_response(StatusCode::OK, &service.workspace()?)?
                            }
                            Action::Executor => {
                                json_response(StatusCode::OK, &service.executor(executor_id()?)?)?
                            }
                            Action::Chat => {
                                let id = query_value(&url, "chatId").ok_or_else(|| {
                                    DomainError::new_validation(
                                        "chatId query parameter is required",
                                    )
                                })?;
                                let id = ChatId::parse_str(&id)
                                    .map_err(|_| DomainError::new_validation("Invalid chat ID"))?;
                                json_response(
                                    StatusCode::OK,
                                    &service.chat(&id, request.body().cancellation()).await?,
                                )?
                            }
                            Action::SetWorkspace => {
                                let input = policy_body(request).await?;
                                let outcome = context
                                    .workspace_write(
                                        async move { service.set_workspace(input).await },
                                    )
                                    .await?;
                                json_response(StatusCode::OK, &outcome)?
                            }
                            Action::SetProfile => {
                                let input = policy_body(request).await?;
                                let outcome = context
                                    .workspace_write(
                                        async move { service.set_profile(input).await },
                                    )
                                    .await?;
                                json_response(StatusCode::OK, &outcome)?
                            }
                            Action::SetExecutor => {
                                let id = executor_id()?.to_owned();
                                let input = policy_body(request).await?;
                                let outcome = context
                                    .workspace_write(async move {
                                        service.set_executor(id, input).await
                                    })
                                    .await?;
                                json_response(StatusCode::OK, &outcome)?
                            }
                            Action::SetChat => {
                                let input = policy_body(request).await?;
                                let outcome = context
                                    .workspace_write(async move { service.set_chat(input).await })
                                    .await?;
                                json_response(StatusCode::OK, &outcome)?
                            }
                            Action::Decide => {
                                let input = policy_body(request).await?;
                                let outcome = context
                                    .workspace_write(async move { service.decide(input).await })
                                    .await?;
                                json_response(StatusCode::OK, &outcome)?
                            }
                            Action::Revoke => {
                                let input = policy_body(request).await?;
                                let outcome = context
                                    .workspace_write(async move { service.revoke(input).await })
                                    .await?;
                                json_response(StatusCode::OK, &outcome)?
                            }
                        };
                        Ok(reply)
                    }
                    .await;
                    response.or_else(super::browser_error_response)
                }
            },
        );
        if matches!(action, Action::Workspace | Action::Executor | Action::Chat) {
            route
        } else {
            route.workspace_mutation()
        }
    };
    RouteMap::from([
        (
            "/api/v1/script-permissions/workspace".into(),
            [
                (Method::GET, route(Action::Workspace)),
                (Method::PUT, route(Action::SetWorkspace)),
            ]
            .into(),
        ),
        (
            "/api/v1/script-permissions/workspace/profile".into(),
            [(Method::PUT, route(Action::SetProfile))].into(),
        ),
        (
            "/api/v1/script-permissions/executors/:executorId".into(),
            [
                (Method::GET, route(Action::Executor)),
                (Method::PUT, route(Action::SetExecutor)),
            ]
            .into(),
        ),
        (
            "/api/v1/chats/script-permissions".into(),
            [
                (Method::GET, route(Action::Chat)),
                (Method::PUT, route(Action::SetChat)),
            ]
            .into(),
        ),
        (
            "/api/v1/chats/script-permissions/decision".into(),
            [(Method::POST, route(Action::Decide))].into(),
        ),
        (
            "/api/v1/chats/script-permissions/revoke".into(),
            [(Method::POST, route(Action::Revoke))].into(),
        ),
    ])
}

async fn policy_body<T: DeserializeOwned>(request: HttpRequest) -> ExecutorResult<T> {
    let request = request.map(|body| Limited::new(body, POLICY_BODY_MAX_BYTES));
    read_json_request(request, ErrorCode::VALIDATION_FAILED.as_str())
        .await
        .map_err(|error| {
            if error.is::<LengthLimitError>() {
                DomainError::new(
                    ErrorCode::VALIDATION_FAILED,
                    "Script permission request exceeds 8192 bytes",
                    413,
                    false,
                )
                .into()
            } else {
                error
            }
        })
}
