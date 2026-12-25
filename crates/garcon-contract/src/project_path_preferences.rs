use std::borrow::Cow;

use serde::Deserialize;

use crate::{
    command_request_validation::NonBlankString,
    executors::{ExecutorId, is_executor_id_text},
};

pub const INVALID_PROJECT_PATH_REMOVAL: &str = "INVALID_PROJECT_PATH_REMOVAL";

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(try_from = "RemoveProjectPathBody")]
pub struct RemoveProjectPathRequest {
    pub executor_id: ExecutorId,
    pub project_path: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct RemoveProjectPathBody {
    executor_id: NonBlankString,
    project_path: NonBlankString,
}

impl TryFrom<RemoveProjectPathBody> for RemoveProjectPathRequest {
    type Error = &'static str;

    fn try_from(body: RemoveProjectPathBody) -> Result<Self, Self::Error> {
        let executor_id = body.executor_id.into_string();
        if !is_executor_id_text(&executor_id) {
            return Err("executorId is invalid");
        }
        Ok(Self {
            executor_id,
            project_path: body.project_path.into_string(),
        })
    }
}

pub fn project_path_key(path: &str) -> Cow<'_, str> {
    let is_drive_path = matches!(
        path.as_bytes(),
        [drive, b':', b'/' | b'\\', ..] if drive.is_ascii_alphabetic()
    );
    if is_drive_path && path.contains('\\') {
        Cow::Owned(path.replace('\\', "/"))
    } else {
        Cow::Borrowed(path)
    }
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;
    use crate::strict_json;

    const EXECUTOR: &str = "22222222-2222-4222-8222-222222222222";

    #[test]
    fn removal_requires_an_explicit_owner_and_preserves_the_exact_path() {
        for executor_id in ["local", EXECUTOR] {
            let request: RemoveProjectPathRequest = strict_json::decode(
                &json!({"executorId":executor_id,"projectPath":"/projects/name with spaces "}),
            )
            .unwrap();
            assert_eq!(request.executor_id, executor_id);
            assert_eq!(request.project_path, "/projects/name with spaces ");
        }
    }

    #[test]
    fn rejects_malformed_removals() {
        for input in [
            Value::Null,
            json!([]),
            json!({}),
            json!({"projectPath":"/project"}),
            json!({"executorId":null,"projectPath":"/project"}),
            json!({"executorId":"invalid","projectPath":"/project"}),
            json!({"executorId":" local ","projectPath":"/project"}),
            json!({"executorId":"local","projectPath":"  "}),
            json!({"executorId":"local","projectPath":3}),
            json!({"executorId":EXECUTOR,"projectPath":"/project","pinnedPaths":[]}),
        ] {
            assert!(
                strict_json::decode::<RemoveProjectPathRequest>(&input).is_err(),
                "{input}"
            );
        }
    }

    #[test]
    fn project_identity_matches_windows_slash_aliases_only() {
        assert_eq!(
            project_path_key("D:\\projects\\atlas"),
            project_path_key("D:/projects/atlas")
        );
        for (left, right) in [
            ("/projects/a\\b", "/projects/a/b"),
            ("/projects/atlas ", "/projects/atlas"),
            ("D:projects\\atlas", "D:projects/atlas"),
            ("D:/projects/atlas", "d:/projects/atlas"),
        ] {
            assert_ne!(project_path_key(left), project_path_key(right), "{left}");
        }
    }
}
