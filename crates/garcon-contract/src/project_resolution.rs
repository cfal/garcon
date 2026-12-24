use std::fmt;

use garcon_js::OptionalNullable;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::executor_path::ExecutorPath;
use crate::executors::{ExecutorId, effective_executor_id};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "lowercase",
    rename_all_fields = "camelCase"
)]
pub enum ProjectTarget {
    Chat {
        chat_id: String,
        #[serde(default, skip_serializing_if = "OptionalNullable::is_absent")]
        executor_id: OptionalNullable<ExecutorId>,
        project_path: String,
    },
    Path {
        #[serde(default, skip_serializing_if = "OptionalNullable::is_absent")]
        executor_id: OptionalNullable<ExecutorId>,
        project_path: String,
    },
}

pub(crate) const PROJECT_UNAVAILABLE_REASONS: &[ProjectUnavailableReason] = &[
    ProjectUnavailableReason::NotFound,
    ProjectUnavailableReason::NotADirectory,
    ProjectUnavailableReason::OutsideBase,
    ProjectUnavailableReason::PermissionDenied,
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ProjectUnavailableReason {
    NotFound,
    NotADirectory,
    OutsideBase,
    PermissionDenied,
}

impl ProjectUnavailableReason {
    pub fn as_str(self) -> &'static str {
        match self {
            ProjectUnavailableReason::NotFound => "not-found",
            ProjectUnavailableReason::NotADirectory => "not-a-directory",
            ProjectUnavailableReason::OutsideBase => "outside-base",
            ProjectUnavailableReason::PermissionDenied => "permission-denied",
        }
    }
}

impl fmt::Display for ProjectUnavailableReason {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "lowercase",
    rename_all_fields = "camelCase"
)]
pub enum ProjectResolution {
    Available { effective_project_key: ExecutorPath },
    Unavailable { reason: ProjectUnavailableReason },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectResolutionResponse {
    pub target: ProjectTarget,
    pub resolution: ProjectResolution,
}

pub fn project_target_key(target: &ProjectTarget) -> String {
    let (kind, chat_id, executor_id, project_path) = match target {
        ProjectTarget::Chat {
            chat_id,
            executor_id,
            project_path,
        } => ("chat", Some(chat_id), executor_id, project_path),
        ProjectTarget::Path {
            executor_id,
            project_path,
        } => ("path", None, executor_id, project_path),
    };
    let mut parts = vec![Value::String(kind.to_owned())];
    parts.extend(chat_id.map(|chat_id| Value::String(chat_id.clone())));
    parts.push(Value::String(effective_executor_id(executor_id.as_deref())));
    parts.push(Value::String(project_path.clone()));
    garcon_js::json::stringify(&Value::Array(parts))
}

pub fn is_project_unavailable_reason(value: &Value) -> Option<ProjectUnavailableReason> {
    let text = value.as_str()?;
    PROJECT_UNAVAILABLE_REASONS
        .iter()
        .copied()
        .find(|reason| reason.as_str() == text)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const CHAT_ID: &str = "1783725900000800";

    fn chat_target(executor_id: OptionalNullable<ExecutorId>) -> ProjectTarget {
        ProjectTarget::Chat {
            chat_id: CHAT_ID.to_owned(),
            executor_id,
            project_path: "/project".to_owned(),
        }
    }

    #[test]
    fn keys_declared_chat_and_raw_path_targets_separately() {
        assert_ne!(
            project_target_key(&chat_target(OptionalNullable::ABSENT)),
            project_target_key(&ProjectTarget::Path {
                executor_id: OptionalNullable::ABSENT,
                project_path: "/project".to_owned(),
            })
        );
    }

    #[test]
    fn keys_name_the_effective_executor() {
        let path = |executor_id: OptionalNullable<ExecutorId>| ProjectTarget::Path {
            executor_id,
            project_path: "/project \"a\"\n".to_owned(),
        };
        assert_eq!(
            project_target_key(&path(OptionalNullable::ABSENT)),
            r#"["path","local","/project \"a\"\n"]"#
        );
        assert_eq!(
            project_target_key(&path(OptionalNullable::NULL)),
            r#"["path","local","/project \"a\"\n"]"#
        );
        let remote = "22222222-2222-4222-8222-222222222222";
        assert_eq!(
            project_target_key(&path(OptionalNullable::some(remote.to_owned()))),
            r#"["path","22222222-2222-4222-8222-222222222222","/project \"a\"\n"]"#
        );
        assert_eq!(
            project_target_key(&chat_target(OptionalNullable::NULL)),
            r#"["chat","1783725900000800","local","/project"]"#
        );
    }

    #[test]
    fn reads_each_reason_and_rejects_any_other() {
        for (reason, expected) in [
            ("not-found", Some(ProjectUnavailableReason::NotFound)),
            (
                "not-a-directory",
                Some(ProjectUnavailableReason::NotADirectory),
            ),
            ("outside-base", Some(ProjectUnavailableReason::OutsideBase)),
            (
                "permission-denied",
                Some(ProjectUnavailableReason::PermissionDenied),
            ),
        ] {
            assert_eq!(is_project_unavailable_reason(&json!(reason)), expected);
            assert_eq!(
                expected.map(|reason| reason.to_string()),
                Some(reason.to_owned())
            );
        }
        for other in [
            json!("missing"),
            json!("NotFound"),
            json!(null),
            json!(5),
            json!([]),
        ] {
            assert_eq!(is_project_unavailable_reason(&other), None, "{other}");
        }
    }

    #[test]
    fn writes_a_target_and_a_resolution_in_the_original_shape() {
        let target = ProjectTarget::Chat {
            chat_id: CHAT_ID.to_owned(),
            executor_id: OptionalNullable::NULL,
            project_path: "/w".to_owned(),
        };
        assert_eq!(
            serde_json::to_string(&target).unwrap(),
            r#"{"kind":"chat","chatId":"1783725900000800","executorId":null,"projectPath":"/w"}"#
        );
        assert_eq!(
            serde_json::to_string(&chat_target(OptionalNullable::ABSENT)).unwrap(),
            r#"{"kind":"chat","chatId":"1783725900000800","projectPath":"/project"}"#
        );
        assert_eq!(
            serde_json::to_string(&ProjectResolution::Unavailable {
                reason: ProjectUnavailableReason::NotADirectory,
            })
            .unwrap(),
            r#"{"kind":"unavailable","reason":"not-a-directory"}"#
        );
        assert_eq!(
            serde_json::to_string(&ProjectResolution::Available {
                effective_project_key: "/real".to_owned(),
            })
            .unwrap(),
            r#"{"kind":"available","effectiveProjectKey":"/real"}"#
        );
    }
}
