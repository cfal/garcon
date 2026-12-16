use garcon_base::path_boundary::{PROJECT_BOUNDARY_ERROR_CODE, PROJECT_BOUNDARY_ERROR_MESSAGE};
use garcon_chats::store::ChatRegistry;
use garcon_contract::{
    error_codes::ErrorCode, executors::effective_executor_id,
    project_resolution::ProjectUnavailableReason,
};
use garcon_interface::domain_error::DomainError;
use http::StatusCode;
use url::Url;

use crate::{http_route_types::RouteResult, route_error::RouteError};

use super::executor_target::{CapturedExecutor, query_value};

pub(super) struct ProjectPath(pub(super) String);

pub(super) fn project_path(
    target: &CapturedExecutor,
    url: &Url,
) -> Result<ProjectPath, DomainError> {
    match &target.chat {
        Some(chat) if chat.project_path.is_empty() => Err(DomainError::new(
            ErrorCode::VALIDATION_FAILED,
            "Chat not found or missing projectPath",
            404,
            false,
        )),
        Some(chat) => Ok(ProjectPath(chat.project_path.clone())),
        None => query_value(url, "projectPath")
            .filter(|path| !path.is_empty())
            .map(|path| ProjectPath(path.into_owned()))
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
    pub path: ProjectPath,
    pub reason: ProjectUnavailableReason,
}

impl UnavailableProject {
    pub(crate) fn response(self) -> RouteResult {
        let path = self.path.0;
        let (message, status, code) = match self.reason {
            ProjectUnavailableReason::NotFound => (
                format!("Project path not found: {path}"),
                StatusCode::NOT_FOUND,
                ErrorCode::VALIDATION_FAILED.as_str(),
            ),
            ProjectUnavailableReason::OutsideBase => (
                PROJECT_BOUNDARY_ERROR_MESSAGE.to_owned(),
                StatusCode::FORBIDDEN,
                PROJECT_BOUNDARY_ERROR_CODE,
            ),
            ProjectUnavailableReason::NotADirectory => (
                format!("Project path is not a directory: {path}"),
                StatusCode::BAD_REQUEST,
                ErrorCode::PROJECT_PATH_NOT_DIRECTORY.as_str(),
            ),
            ProjectUnavailableReason::PermissionDenied => (
                format!("Project folder cannot be accessed: {path}"),
                StatusCode::FORBIDDEN,
                ErrorCode::VALIDATION_FAILED.as_str(),
            ),
        };
        RouteError::envelope(status, code, message, false).into_response()
    }
}

#[cfg(test)]
mod tests {
    use http::StatusCode;
    use serde_json::Value;

    use super::*;

    const PROJECT: &str = "/workspace/project";

    fn unavailable(reason: ProjectUnavailableReason) -> (StatusCode, Value) {
        let response = UnavailableProject {
            path: ProjectPath(PROJECT.into()),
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
    fn requested_project_keeps_executor_path_spelling() {
        let target = CapturedExecutor {
            executor_id: effective_executor_id(None),
            chat: None,
        };
        let mut url = Url::parse("http://localhost/").unwrap();
        assert!(project_path(&target, &url).is_err());
        let raw = r" C:\work\folder/../project ";
        url.query_pairs_mut().append_pair("projectPath", raw);
        assert_eq!(project_path(&target, &url).unwrap().0, raw);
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
}
