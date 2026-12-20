use serde::Deserialize;
use serde_json::Value;

use super::{ProjectPathPatchRequest, ValidationError};
use crate::{
    command_request_validation::{CommandChatId, NonBlankString},
    executors::is_executor_id,
    permission_review::PermissionConfirmation,
    trimmed_string::NonEmptyTrimmedString,
};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct ProjectPathPatchBody {
    #[serde(
        default,
        deserialize_with = "crate::command_request_validation::present"
    )]
    permission_confirmation: Option<Box<PermissionConfirmation>>,
    chat_id: CommandChatId,
    project_path: NonBlankString,
    expected_executor_id: NonEmptyTrimmedString,
    expected_agent_ownership_epoch: NonEmptyTrimmedString,
    expected_project_path: NonBlankString,
}

impl TryFrom<ProjectPathPatchBody> for ProjectPathPatchRequest {
    type Error = ValidationError;

    fn try_from(body: ProjectPathPatchBody) -> Result<Self, ValidationError> {
        let expected_executor_id = body.expected_executor_id.into_string();
        if !is_executor_id(&Value::String(expected_executor_id.clone())) {
            return Err(ValidationError::new("expectedExecutorId is invalid"));
        }
        Ok(Self {
            permission_confirmation: body.permission_confirmation,
            chat_id: body.chat_id.into_chat_id(),
            project_path: body.project_path.into_string(),
            expected_executor_id,
            expected_agent_ownership_epoch: body.expected_agent_ownership_epoch.into_string(),
            expected_project_path: body.expected_project_path.into_string(),
        })
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn patch() -> Value {
        json!({
            "chatId":"1783725900000000","projectPath":" /work ","expectedExecutorId":" local ",
            "expectedAgentOwnershipEpoch":" epoch ","expectedProjectPath":"/old"
        })
    }

    #[test]
    fn project_path_patches_keep_paths_and_check_the_executor() {
        let request: ProjectPathPatchRequest = serde_json::from_value(patch()).unwrap();
        assert_eq!(request.project_path, " /work ");
        assert_eq!(request.expected_executor_id, "local");
        assert_eq!(request.expected_agent_ownership_epoch, "epoch");
        assert_eq!(
            serde_json::from_value::<ProjectPathPatchRequest>(
                serde_json::to_value(&request).unwrap()
            )
            .unwrap(),
            request
        );
        for (field, value) in [
            ("projectPath", json!("  ")),
            ("expectedExecutorId", json!("not an executor")),
            ("expectedAgentOwnershipEpoch", json!("")),
            ("expectedProjectPath", Value::Null),
        ] {
            let mut invalid = patch();
            invalid[field] = value;
            assert!(
                serde_json::from_value::<ProjectPathPatchRequest>(invalid).is_err(),
                "{field}"
            );
        }
    }
}
