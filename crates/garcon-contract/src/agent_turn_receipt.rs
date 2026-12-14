use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::error_codes::{ErrorCode, registered_error_code};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum AgentTurnOutputCompleteness {
    Complete,
    BestEffort,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum AgentTurnOutputUnavailableReason {
    NoFinalResponse,
    TooLarge,
    RetentionPressure,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Availability {
    Available,
    Unavailable,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AgentTurnOutputAvailable {
    availability: Availability,
    pub completeness: AgentTurnOutputCompleteness,
    pub text: String,
}

impl AgentTurnOutputAvailable {
    pub fn new(completeness: AgentTurnOutputCompleteness, text: String) -> Self {
        Self {
            availability: Availability::Available,
            completeness,
            text,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct AgentTurnOutputUnavailable {
    availability: Availability,
    pub reason: AgentTurnOutputUnavailableReason,
}

impl AgentTurnOutputUnavailable {
    pub fn new(reason: AgentTurnOutputUnavailableReason) -> Self {
        Self {
            availability: Availability::Unavailable,
            reason,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum AgentTurnOutput {
    Available(AgentTurnOutputAvailable),
    Unavailable(AgentTurnOutputUnavailable),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AgentTurnNoFinalResponse;

impl Serialize for AgentTurnNoFinalResponse {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        AgentTurnOutputUnavailable::new(AgentTurnOutputUnavailableReason::NoFinalResponse)
            .serialize(serializer)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentTurnReceiptBase {
    pub chat_id: String,
    pub turn_id: String,
    pub client_request_id: String,
    pub accepted_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum ReceiptState {
    Pending,
    Completed,
    Failed,
    Interrupted,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PendingAgentTurnReceipt {
    #[serde(flatten)]
    pub base: AgentTurnReceiptBase,
    state: ReceiptState,
}

impl PendingAgentTurnReceipt {
    pub fn new(base: AgentTurnReceiptBase) -> Self {
        Self {
            base,
            state: ReceiptState::Pending,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CompletedAgentTurnReceipt {
    #[serde(flatten)]
    pub base: AgentTurnReceiptBase,
    state: ReceiptState,
    pub settled_at: String,
    pub output: AgentTurnOutput,
}

impl CompletedAgentTurnReceipt {
    pub fn new(base: AgentTurnReceiptBase, settled_at: String, output: AgentTurnOutput) -> Self {
        Self {
            base,
            state: ReceiptState::Completed,
            settled_at,
            output,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FailedAgentTurnReceipt {
    #[serde(flatten)]
    pub base: AgentTurnReceiptBase,
    state: ReceiptState,
    pub settled_at: String,
    pub error: String,
    #[serde(serialize_with = "serialize_error_code")]
    pub error_code: ErrorCode,
    pub output: AgentTurnNoFinalResponse,
}

fn serialize_error_code<S: serde::Serializer>(
    code: &ErrorCode,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    serializer.serialize_str(code.as_str())
}

impl FailedAgentTurnReceipt {
    pub fn new(
        base: AgentTurnReceiptBase,
        settled_at: String,
        error: String,
        error_code: ErrorCode,
    ) -> Self {
        Self {
            base,
            state: ReceiptState::Failed,
            settled_at,
            error,
            error_code,
            output: AgentTurnNoFinalResponse,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum AgentTurnInterruptionReason {
    UserStop,
    ChatDeleted,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InterruptedAgentTurnReceipt {
    #[serde(flatten)]
    pub base: AgentTurnReceiptBase,
    state: ReceiptState,
    pub settled_at: String,
    pub reason: AgentTurnInterruptionReason,
    pub output: AgentTurnNoFinalResponse,
}

impl InterruptedAgentTurnReceipt {
    pub fn new(
        base: AgentTurnReceiptBase,
        settled_at: String,
        reason: AgentTurnInterruptionReason,
    ) -> Self {
        Self {
            base,
            state: ReceiptState::Interrupted,
            settled_at,
            reason,
            output: AgentTurnNoFinalResponse,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum AgentTurnReceipt {
    Pending(PendingAgentTurnReceipt),
    Completed(CompletedAgentTurnReceipt),
    Failed(FailedAgentTurnReceipt),
    Interrupted(InterruptedAgentTurnReceipt),
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct AgentTurnReceiptContractError(String);

impl AgentTurnReceiptContractError {
    pub fn new(message: impl Into<String>) -> Self {
        Self(message.into())
    }
}

impl<'de> Deserialize<'de> for AgentTurnReceipt {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        AgentTurnReceiptBody::deserialize(deserializer)?
            .try_into()
            .map_err(serde::de::Error::custom)
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct AgentTurnReceiptBody {
    chat_id: String,
    turn_id: String,
    client_request_id: String,
    accepted_at: String,
    updated_at: String,
    state: ReceiptState,
    settled_at: Option<String>,
    output: Option<AgentTurnOutputBody>,
    error: Option<String>,
    error_code: Option<String>,
    reason: Option<AgentTurnInterruptionReason>,
}

#[derive(Deserialize)]
struct AgentTurnOutputBody {
    availability: Availability,
    completeness: Option<AgentTurnOutputCompleteness>,
    reason: Option<AgentTurnOutputUnavailableReason>,
    text: Option<String>,
}

impl TryFrom<AgentTurnReceiptBody> for AgentTurnReceipt {
    type Error = AgentTurnReceiptContractError;

    fn try_from(body: AgentTurnReceiptBody) -> Result<Self, Self::Error> {
        use AgentTurnReceiptContractError as Error;
        let base = AgentTurnReceiptBase {
            chat_id: nonempty(body.chat_id, "chatId")?,
            turn_id: nonempty(body.turn_id, "turnId")?,
            client_request_id: nonempty(body.client_request_id, "clientRequestId")?,
            accepted_at: nonempty(body.accepted_at, "acceptedAt")?,
            updated_at: nonempty(body.updated_at, "updatedAt")?,
        };
        let settled_at = || nonempty(body.settled_at.unwrap_or_default(), "settledAt");
        Ok(match body.state {
            ReceiptState::Pending => Self::Pending(PendingAgentTurnReceipt::new(base)),
            ReceiptState::Completed => {
                let settled_at = settled_at()?;
                Self::Completed(CompletedAgentTurnReceipt::new(
                    base,
                    settled_at,
                    AgentTurnOutput::try_from(body.output)?,
                ))
            }
            ReceiptState::Failed => {
                let settled_at = settled_at()?;
                let error_code = body
                    .error_code
                    .as_deref()
                    .and_then(registered_error_code)
                    .ok_or_else(|| Error::new("errorCode must be a registered error code"))?;
                let error = nonempty(body.error.unwrap_or_default(), "error")?;
                require_no_final_response(body.output)?;
                Self::Failed(FailedAgentTurnReceipt::new(
                    base, settled_at, error, error_code,
                ))
            }
            ReceiptState::Interrupted => {
                let settled_at = settled_at()?;
                let reason = body
                    .reason
                    .ok_or_else(|| Error::new("interruption reason is invalid"))?;
                require_no_final_response(body.output)?;
                Self::Interrupted(InterruptedAgentTurnReceipt::new(base, settled_at, reason))
            }
        })
    }
}

impl TryFrom<Option<AgentTurnOutputBody>> for AgentTurnOutput {
    type Error = AgentTurnReceiptContractError;

    fn try_from(body: Option<AgentTurnOutputBody>) -> Result<Self, Self::Error> {
        use AgentTurnReceiptContractError as Error;
        let body = body.ok_or_else(|| Error::new("turn output must be an object"))?;
        match body.availability {
            Availability::Unavailable => body
                .reason
                .map(|reason| Self::Unavailable(AgentTurnOutputUnavailable::new(reason)))
                .ok_or_else(|| Error::new("turn output reason is invalid")),
            Availability::Available => {
                let completeness = body
                    .completeness
                    .ok_or_else(|| Error::new("turn output completeness is invalid"))?;
                let text = body
                    .text
                    .ok_or_else(|| Error::new("text must be a string"))?;
                Ok(Self::Available(AgentTurnOutputAvailable::new(
                    completeness,
                    text,
                )))
            }
        }
    }
}

fn require_no_final_response(
    body: Option<AgentTurnOutputBody>,
) -> Result<(), AgentTurnReceiptContractError> {
    match AgentTurnOutput::try_from(body)? {
        AgentTurnOutput::Unavailable(output)
            if output.reason == AgentTurnOutputUnavailableReason::NoFinalResponse =>
        {
            Ok(())
        }
        _ => Err(AgentTurnReceiptContractError::new(
            "unsuccessful turns cannot expose a final response",
        )),
    }
}

fn nonempty(text: String, field: &str) -> Result<String, AgentTurnReceiptContractError> {
    if text.is_empty() {
        return Err(AgentTurnReceiptContractError::new(format!(
            "{field} must be a non-empty string"
        )));
    }
    Ok(text)
}
