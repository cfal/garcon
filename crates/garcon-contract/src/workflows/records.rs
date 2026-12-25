use super::{WorkflowData, WorkflowOperationKind};
use crate::{chat_modes::ThinkingMode, request_json::RequestJson};
use serde::{Deserialize, Deserializer, Serialize, Serializer, de::Error};
use serde_json::json;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorkflowFieldType {
    Text,
    Number,
    Boolean,
    Json,
    Model,
    Project,
    ProjectAllowNew,
}

impl Serialize for WorkflowFieldType {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::ProjectAllowNew => json!({"type":"project","allowNew":true}).serialize(s),
            _ => s.serialize_str(super::record_validation::field_type_name(*self)),
        }
    }
}

impl<'de> Deserialize<'de> for WorkflowFieldType {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let value = RequestJson::deserialize(d)?.into_value();
        match value.as_str() {
            Some("text") => Ok(Self::Text),
            Some("number") => Ok(Self::Number),
            Some("boolean") => Ok(Self::Boolean),
            Some("json") => Ok(Self::Json),
            Some("model") => Ok(Self::Model),
            Some("project") => Ok(Self::Project),
            None if value == json!({"type":"project","allowNew":true}) => Ok(Self::ProjectAllowNew),
            _ => Err(D::Error::custom("invalid workflow field type")),
        }
    }
}

fn required_nullable<'de, T: Deserialize<'de>, D: Deserializer<'de>>(
    d: D,
) -> Result<Option<T>, D::Error> {
    Option::deserialize(d)
}

fn nonblank(value: &str) -> bool {
    !value.trim().is_empty()
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename = "model", rename_all = "camelCase")]
pub struct WorkflowModelSpec {
    pub executor_id: String,
    pub agent_id: String,
    pub model: String,
    pub api_provider_id: Option<String>,
    pub model_endpoint_id: Option<String>,
    pub thinking_mode: Option<ThinkingMode>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename = "project", rename_all = "camelCase")]
pub struct WorkflowProjectSpec {
    pub executor_id: String,
    pub project_path: String,
}

#[derive(Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
enum Spec {
    Model {
        executor_id: String,
        agent_id: String,
        model: String,
        #[serde(deserialize_with = "required_nullable")]
        api_provider_id: Option<String>,
        #[serde(deserialize_with = "required_nullable")]
        model_endpoint_id: Option<String>,
        #[serde(deserialize_with = "required_nullable")]
        thinking_mode: Option<ThinkingMode>,
    },
    Project {
        executor_id: String,
        project_path: String,
    },
}

impl<'de> Deserialize<'de> for WorkflowModelSpec {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let value = RequestJson::deserialize(d)?.into_value();
        if let Spec::Model {
            executor_id,
            agent_id,
            model,
            api_provider_id,
            model_endpoint_id,
            thinking_mode,
        } = Spec::deserialize(value).map_err(D::Error::custom)?
            && nonblank(&executor_id)
            && nonblank(&agent_id)
            && nonblank(&model)
            && api_provider_id.as_deref().is_none_or(nonblank)
            && model_endpoint_id
                .as_deref()
                .is_none_or(|id| nonblank(id) && api_provider_id.is_some())
        {
            return Ok(Self {
                executor_id,
                agent_id,
                model,
                api_provider_id,
                model_endpoint_id,
                thinking_mode,
            });
        }
        Err(D::Error::custom("invalid workflow model"))
    }
}

impl<'de> Deserialize<'de> for WorkflowProjectSpec {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let value = RequestJson::deserialize(d)?.into_value();
        if let Spec::Project {
            executor_id,
            project_path,
        } = Spec::deserialize(value).map_err(D::Error::custom)?
            && nonblank(&executor_id)
            && nonblank(&project_path)
        {
            return Ok(Self {
                executor_id,
                project_path,
            });
        }
        Err(D::Error::custom("invalid workflow project"))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum WorkflowTurnKind {
    Chat,
    Shell,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum WorkflowDelivery {
    Started,
    Steered,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum WorkflowTurnStatus {
    Running,
    Completed,
    Failed,
    Interrupted,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorkflowTurnDisposition {
    Return,
    Failed,
    Unknown,
}

impl WorkflowTurnStatus {
    pub const fn disposition(self, check: bool) -> WorkflowTurnDisposition {
        match (self, check) {
            (_, false) | (Self::Running | Self::Completed, true) => WorkflowTurnDisposition::Return,
            (Self::Failed | Self::Interrupted, true) => WorkflowTurnDisposition::Failed,
            (Self::Unknown, true) => WorkflowTurnDisposition::Unknown,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowTurnReceipt {
    pub receipt_id: String,
    pub chat_id: String,
    pub turn_id: String,
    pub kind: WorkflowTurnKind,
    pub delivery: WorkflowDelivery,
}

impl WorkflowOperationKind {
    pub fn blocks_on_turn(self, data: &WorkflowData) -> bool {
        match self {
            Self::StartAgent => false,
            Self::ResumeAgent => data.get("blocking") == Some(&serde_json::Value::Bool(true)),
            _ => true,
        }
    }

    pub fn allows_steering(self, data: &WorkflowData) -> bool {
        self == Self::ResumeAgent && data.get("allow_steer") == Some(&serde_json::Value::Bool(true))
    }

    pub fn checks_turn(data: &WorkflowData) -> bool {
        data.get("check") != Some(&serde_json::Value::Bool(false))
    }

    pub fn waits_for_turn(data: &WorkflowData) -> bool {
        data.get("wait") != Some(&serde_json::Value::Bool(false))
    }
}

impl WorkflowTurnReceipt {
    pub fn without_outcome(
        &self,
        status: WorkflowTurnStatus,
        error: Option<String>,
    ) -> WorkflowTurnResult {
        let chat_id = self.chat_id.clone();
        let turn_id = self.turn_id.clone();
        let delivery = self.delivery;
        match self.kind {
            WorkflowTurnKind::Chat => WorkflowTurnResult::Chat {
                chat_id,
                turn_id,
                delivery,
                status,
                error,
                text: None,
                checkpoint: None,
            },
            WorkflowTurnKind::Shell => WorkflowTurnResult::Shell {
                chat_id,
                turn_id,
                delivery,
                status,
                error,
                exit_code: None,
                output: None,
                complete: None,
            },
        }
    }
}
impl<'de> Deserialize<'de> for WorkflowTurnReceipt {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase", deny_unknown_fields)]
        struct Receipt {
            receipt_id: String,
            chat_id: String,
            turn_id: String,
            kind: WorkflowTurnKind,
            delivery: WorkflowDelivery,
        }
        let Receipt {
            receipt_id,
            chat_id,
            turn_id,
            kind,
            delivery,
        } = Receipt::deserialize(d)?;
        if !nonblank(&receipt_id)
            || !nonblank(&chat_id)
            || !nonblank(&turn_id)
            || (kind == WorkflowTurnKind::Shell && delivery != WorkflowDelivery::Started)
        {
            return Err(D::Error::custom("invalid workflow receipt"));
        }
        Ok(Self {
            receipt_id,
            chat_id,
            turn_id,
            kind,
            delivery,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum WorkflowTurnResult {
    Chat {
        chat_id: String,
        turn_id: String,
        delivery: WorkflowDelivery,
        status: WorkflowTurnStatus,
        error: Option<String>,
        text: Option<String>,
        checkpoint: Option<String>,
    },
    Shell {
        chat_id: String,
        turn_id: String,
        delivery: WorkflowDelivery,
        status: WorkflowTurnStatus,
        error: Option<String>,
        exit_code: Option<i32>,
        output: Option<String>,
        complete: Option<bool>,
    },
}

impl WorkflowTurnResult {
    pub fn kind(&self) -> WorkflowTurnKind {
        match self {
            Self::Chat { .. } => WorkflowTurnKind::Chat,
            Self::Shell { .. } => WorkflowTurnKind::Shell,
        }
    }

    pub fn chat_id(&self) -> &str {
        match self {
            Self::Chat { chat_id, .. } | Self::Shell { chat_id, .. } => chat_id,
        }
    }

    pub fn turn_id(&self) -> &str {
        match self {
            Self::Chat { turn_id, .. } | Self::Shell { turn_id, .. } => turn_id,
        }
    }

    pub fn delivery(&self) -> WorkflowDelivery {
        match self {
            Self::Chat { delivery, .. } | Self::Shell { delivery, .. } => *delivery,
        }
    }

    pub fn status(&self) -> WorkflowTurnStatus {
        match self {
            Self::Chat { status, .. } | Self::Shell { status, .. } => *status,
        }
    }

    pub fn error(&self) -> Option<&str> {
        match self {
            Self::Chat { error, .. } | Self::Shell { error, .. } => error.as_deref(),
        }
    }

    pub fn matches_receipt(&self, receipt: &WorkflowTurnReceipt) -> bool {
        self.kind() == receipt.kind
            && self.chat_id() == receipt.chat_id
            && self.turn_id() == receipt.turn_id
            && self.delivery() == receipt.delivery
    }

    pub fn is_valid(&self) -> bool {
        use WorkflowTurnStatus::{Completed, Running};
        if !nonblank(self.chat_id())
            || !nonblank(self.turn_id())
            || !match self.status() {
                Running | Completed => self.error().is_none(),
                _ => self.error().is_some_and(nonblank),
            }
        {
            return false;
        }
        match self {
            Self::Chat {
                status,
                text,
                checkpoint,
                ..
            } => match status {
                Completed => text.is_some() && checkpoint.as_deref().is_none_or(nonblank),
                _ => text.is_none() && checkpoint.is_none(),
            },
            Self::Shell {
                status,
                delivery,
                exit_code,
                output,
                complete,
                ..
            } => {
                *delivery == WorkflowDelivery::Started
                    && match status {
                        Completed => {
                            *exit_code == Some(0) && output.is_some() && complete.is_some()
                        }
                        Running => exit_code.is_none() && output.is_none() && complete.is_none(),
                        _ => true,
                    }
            }
        }
    }
}

fn read_exit_code<'de, D: Deserializer<'de>>(d: D) -> Result<Option<i32>, D::Error> {
    let Some(code) = Option::<f64>::deserialize(d)? else {
        return Ok(None);
    };
    if code.fract() != 0.0 || code < f64::from(i32::MIN) || code > f64::from(i32::MAX) {
        return Err(D::Error::custom("invalid workflow exit code"));
    }
    Ok(Some(code as i32))
}

impl<'de> Deserialize<'de> for WorkflowTurnResult {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(
            remote = "WorkflowTurnResult",
            tag = "kind",
            rename_all = "camelCase",
            rename_all_fields = "camelCase",
            deny_unknown_fields
        )]
        enum Turn {
            Chat {
                chat_id: String,
                turn_id: String,
                delivery: WorkflowDelivery,
                status: WorkflowTurnStatus,
                #[serde(deserialize_with = "required_nullable")]
                error: Option<String>,
                #[serde(deserialize_with = "required_nullable")]
                text: Option<String>,
                #[serde(deserialize_with = "required_nullable")]
                checkpoint: Option<String>,
            },
            Shell {
                chat_id: String,
                turn_id: String,
                delivery: WorkflowDelivery,
                status: WorkflowTurnStatus,
                #[serde(deserialize_with = "required_nullable")]
                error: Option<String>,
                #[serde(deserialize_with = "read_exit_code")]
                exit_code: Option<i32>,
                #[serde(deserialize_with = "required_nullable")]
                output: Option<String>,
                #[serde(deserialize_with = "required_nullable")]
                complete: Option<bool>,
            },
        }
        let value = RequestJson::deserialize(d)?.into_value();
        let result = Turn::deserialize(value).map_err(D::Error::custom)?;
        if !result.is_valid() {
            return Err(D::Error::custom("invalid workflow turn result"));
        }
        Ok(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn turn_flags_follow_compiled_operation_defaults_and_overrides() {
        use WorkflowOperationKind as Kind;
        for (input, check, wait, blocking, steer) in [
            (json!({}), true, true, false, false),
            (
                json!({"check":true,"wait":false,"blocking":true,"allow_steer":false}),
                true,
                false,
                true,
                false,
            ),
            (
                json!({"check":false,"wait":true,"blocking":false,"allow_steer":true}),
                false,
                true,
                false,
                true,
            ),
        ] {
            let data: WorkflowData = serde_json::from_value(input).unwrap();
            assert_eq!(Kind::checks_turn(&data), check);
            assert_eq!(Kind::waits_for_turn(&data), wait);
            assert_eq!(Kind::ResumeAgent.blocks_on_turn(&data), blocking);
            assert_eq!(Kind::ResumeAgent.allows_steering(&data), steer);
            assert!(!Kind::StartAgent.blocks_on_turn(&data));
            for kind in [Kind::Agent, Kind::Shell] {
                assert!(kind.blocks_on_turn(&data));
                assert!(!kind.allows_steering(&data));
            }
        }
    }

    #[test]
    fn completed_shell_results_require_success_output_and_a_capture_boolean() {
        let completed = json!({
            "kind": "shell",
            "chatId": "c",
            "turnId": "t",
            "delivery": "started",
            "status": "completed",
            "error": null,
            "exitCode": 0,
            "output": "retained",
            "complete": true,
        });
        for complete in [true, false] {
            let mut value = completed.clone();
            value["complete"] = json!(complete);
            let result: WorkflowTurnResult = serde_json::from_value(value).unwrap();
            assert!(result.is_valid());
        }
        for (field, replacement) in [
            ("exitCode", json!(1)),
            ("exitCode", serde_json::Value::Null),
            ("output", serde_json::Value::Null),
            ("complete", serde_json::Value::Null),
        ] {
            let mut value = completed.clone();
            value[field] = replacement;
            assert!(serde_json::from_value::<WorkflowTurnResult>(value).is_err());
        }
    }

    #[test]
    fn snapshots_preserve_receipt_identity_without_fabricating_output() {
        for (kind, delivery, fields) in [
            (
                WorkflowTurnKind::Chat,
                WorkflowDelivery::Steered,
                &["text", "checkpoint"][..],
            ),
            (
                WorkflowTurnKind::Shell,
                WorkflowDelivery::Started,
                &["exitCode", "output", "complete"][..],
            ),
        ] {
            let receipt = WorkflowTurnReceipt {
                receipt_id: "r".into(),
                chat_id: "c".into(),
                turn_id: "t".into(),
                kind,
                delivery,
            };
            for (status, error) in [
                (WorkflowTurnStatus::Running, None),
                (WorkflowTurnStatus::Unknown, Some("missing")),
            ] {
                let result = receipt.without_outcome(status, error.map(str::to_owned));
                assert!(result.is_valid());
                assert!(result.matches_receipt(&receipt));
                assert_eq!(result.status(), status);
                assert_eq!(result.error(), error);
                let value = json!(result);
                for field in fields {
                    assert_eq!(value.get(*field), Some(&serde_json::Value::Null));
                }
            }
        }
    }
}
