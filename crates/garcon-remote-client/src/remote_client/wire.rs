use std::error::Error;

use garcon_contract::chat_types::{ChatMessage, parse_chat_message};
use garcon_interface::errors::executor_disconnect::as_agent_call_error;
use garcon_interface::{
    errors::AgentDeliveryOutcome, native_history::AgentImportedTranscriptRow,
    resources::ExecutorResult,
};
use garcon_js::json::{Opaque, from_slice_in_transcript_envelope, to_vec};
pub(crate) use garcon_link::rpc::own_rpc_error;
use serde::{Serialize, de::DeserializeOwned};
use serde_json::Value;

pub(crate) fn encode(value: impl Serialize) -> ExecutorResult<Opaque> {
    Ok(from_slice_in_transcript_envelope(&to_vec(&value)?)?)
}

pub(crate) fn decode<T: DeserializeOwned>(value: Option<&Opaque>) -> ExecutorResult<T> {
    match value {
        Some(value) => Ok(from_slice_in_transcript_envelope(&to_vec(value)?)?),
        None => Ok(T::deserialize(Value::Null)?),
    }
}

pub(crate) fn unknown_outcome(error: &(dyn Error + 'static)) -> bool {
    as_agent_call_error(error).is_some_and(|error| error.outcome == AgentDeliveryOutcome::Unknown)
}

pub(crate) fn decode_message(value: &Value) -> ExecutorResult<ChatMessage> {
    if !value.is_object() {
        return Err("Invalid normalized message".into());
    }
    parse_chat_message(value)?.ok_or_else(|| "Unknown normalized message".into())
}

pub(crate) fn decode_rows(value: &Value) -> ExecutorResult<Vec<AgentImportedTranscriptRow>> {
    let rows = value.as_array().ok_or("Invalid imported rows")?;
    rows.iter()
        .map(|row| {
            let message = decode_message(&row["message"])?;
            let provider_meta = match row.get("providerMeta") {
                None | Some(Value::Null) => None,
                Some(value) if value.is_object() => Some(Opaque::from_ref(value)),
                Some(_) => return Err("providerMeta must be an object".into()),
            };
            Ok(AgentImportedTranscriptRow {
                message,
                provider_meta,
            })
        })
        .collect()
}
