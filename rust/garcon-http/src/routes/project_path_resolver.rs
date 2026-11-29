//! Shared project resolution rules from `server/controller/routes/project-path-resolver.ts`.

use garcon_base::{
    domain_error::DomainError,
    http_error::json_error,
    path_boundary::{PROJECT_BOUNDARY_ERROR_CODE, PROJECT_BOUNDARY_ERROR_MESSAGE},
};
use garcon_chats::store::ChatRegistry;
use garcon_contract::{
    error_codes::ErrorCode, executors::effective_executor_id,
    project_resolution::ProjectUnavailableReason,
};
use url::Url;

use crate::http_route_types::RouteResult;

use super::executor_target::{CapturedExecutor, query_value};

pub(super) fn project_path(target: &CapturedExecutor, url: &Url) -> Result<String, DomainError> {
    match &target.chat {
        Some(chat) if chat.project_path.is_empty() => Err(DomainError::new(
            ErrorCode::VALIDATION_FAILED,
            "Chat not found or missing projectPath",
            404,
            false,
        )),
        Some(chat) => Ok(chat.project_path.clone()),
        None => query_value(url, "projectPath")
            .filter(|path| !path.is_empty())
            .map(|path| path.into_owned())
            .ok_or_else(|| DomainError::new_validation("chatId or projectPath is required")),
    }
}

pub(super) fn check_binding(
    registry: &ChatRegistry,
    target: &CapturedExecutor,
) -> Result<(), DomainError> {
    if let Some(captured) = &target.chat
        && !registry.get_chat(&captured.chat_id).is_some_and(|current| {
            current.project_path == captured.project_path
                && effective_executor_id(current.executor_id.as_deref()) == target.executor_id
        })
    {
        return Err(DomainError::new(
            ErrorCode::PROJECT_PATH_CHANGED,
            "Project target changed during inspection",
            409,
            true,
        ));
    }
    Ok(())
}

pub(super) struct UnavailableProject {
    pub path: String,
    pub reason: ProjectUnavailableReason,
}

impl UnavailableProject {
    pub fn response(self) -> RouteResult {
        let path = self.path;
        let (message, status, code) = match self.reason {
            ProjectUnavailableReason::NotFound => {
                (format!("Project path not found: {path}"), 404.0, None)
            }
            ProjectUnavailableReason::OutsideBase => (
                PROJECT_BOUNDARY_ERROR_MESSAGE.to_owned(),
                403.0,
                Some(PROJECT_BOUNDARY_ERROR_CODE),
            ),
            ProjectUnavailableReason::NotADirectory => (
                format!("Project path is not a directory: {path}"),
                400.0,
                Some("PROJECT_PATH_NOT_DIRECTORY"),
            ),
            ProjectUnavailableReason::PermissionDenied => (
                format!("Project folder cannot be accessed: {path}"),
                403.0,
                Some("VALIDATION_FAILED"),
            ),
        };
        Ok(json_error(message, status, code, Some(false), None)?.map(Some))
    }
}

#[cfg(test)]
mod tests {
    use garcon_chats::store::{ChatRegistryPatch, NewChatRegistryEntry};
    use garcon_contract::{chat_id::ChatId, preambles::ChatPreambleSelection};
    use http::StatusCode;
    use serde_json::Value;
    use tokio::task::LocalSet;

    use super::*;
    use crate::routes::executor_target::capture_executor;

    const PROJECT: &str = "/workspace/project";

    fn unavailable(reason: ProjectUnavailableReason) -> (StatusCode, Value) {
        let response = UnavailableProject {
            path: PROJECT.into(),
            reason,
        }
        .response()
        .unwrap();
        (
            response.status(),
            garcon_js::json::from_slice(response.body().as_deref().unwrap()).unwrap(),
        )
    }

    #[test]
    fn rejects_non_directory_project_roots_with_a_typed_response() {
        let (status, body) = unavailable(ProjectUnavailableReason::NotADirectory);
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(body["errorCode"], "PROJECT_PATH_NOT_DIRECTORY");
        assert_eq!(body["retryable"], false);
    }

    #[test]
    fn preserves_the_permission_denied_response_contract() {
        let (status, body) = unavailable(ProjectUnavailableReason::PermissionDenied);
        assert_eq!(status, StatusCode::FORBIDDEN);
        assert_eq!(
            body["error"],
            format!("Project folder cannot be accessed: {PROJECT}")
        );
        assert_eq!(body["errorCode"], "VALIDATION_FAILED");
        assert_eq!(body["retryable"], false);
    }

    #[tokio::test]
    async fn rejects_inspection_crossing_a_same_path_executor_handoff() {
        LocalSet::new()
            .run_until(async {
                const CHAT: &str = "1787471053739199";
                let workspace = tempfile::tempdir().unwrap();
                let registry = ChatRegistry::open(workspace.path()).await.unwrap();
                assert!(
                    registry
                        .add_chat(NewChatRegistryEntry::new(
                            ChatId::parse_str(CHAT).unwrap(),
                            "claude".into(),
                            "sonnet".into(),
                            PROJECT.into(),
                            ChatPreambleSelection {
                                revision: 0,
                                ordered_preamble_ids: Vec::new()
                            },
                        ))
                        .unwrap()
                );
                let url =
                    Url::parse(&format!("http://localhost/api/v1/commands?chatId={CHAT}")).unwrap();
                let captured = capture_executor(&url, &registry).unwrap();
                assert_eq!(project_path(&captured, &url).unwrap(), PROJECT);
                check_binding(&registry, &captured).unwrap();
                registry
                    .install_agent_ownership(
                        CHAT,
                        Some("11111111-1111-4111-8111-111111111111".into()),
                        PROJECT.into(),
                        ChatRegistryPatch::default(),
                    )
                    .await
                    .unwrap()
                    .unwrap();
                let failure = check_binding(&registry, &captured).unwrap_err();
                let response = crate::json_route::unknown_error_response(&failure).unwrap();
                let body: Value =
                    garcon_js::json::from_slice(response.body().as_deref().unwrap()).unwrap();
                assert_eq!(response.status(), StatusCode::CONFLICT);
                assert_eq!(body["errorCode"], "PROJECT_PATH_CHANGED");
                assert_eq!(body["retryable"], true);
                registry.drain().await;
            })
            .await;
    }
}
