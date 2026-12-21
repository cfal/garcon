use super::{AgentHandoffRequest, QueueDestination};
use crate::{command_request_validation::NonBlankString, executors::is_executor_id_text};
use garcon_js::trim;
use serde::Deserialize;

use super::{
    QueueEntryCreateCommandRequest, QueueEntryDeleteCommandRequest, QueueEntryMoveCommandRequest,
    QueueEntryPlacement, QueueEntryReplaceCommandRequest, QueueEntrySteerCommandRequest,
    ValidationError,
};
use crate::{
    chat_input_command_parsing::NoQuestionReply,
    command_request_validation::{
        CommandChatId, CommandCorrelationId, PositiveSafeInteger, QueueEntryId, TrimmedString,
        sorted_unique_ordinals,
    },
    js_safe_u64::JsSafeU64,
    permission_review::PermissionConfirmation,
    trimmed_string::NonEmptyTrimmedString,
    ws_requests::AgentCommandImage,
};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct QueueDestinationBody {
    agent_id: NonEmptyTrimmedString,
    executor_id: NonEmptyTrimmedString,
    project_path: NonBlankString,
    #[serde(deserialize_with = "Option::deserialize")]
    tail_entry_id: Option<QueueEntryId>,
}

impl TryFrom<QueueDestinationBody> for QueueDestination {
    type Error = ValidationError;
    fn try_from(body: QueueDestinationBody) -> Result<Self, ValidationError> {
        if !is_executor_id_text(body.executor_id.as_str()) {
            return Err(ValidationError::new(
                "expectedQueueDestination.executorId is invalid",
            ));
        }
        Ok(Self {
            agent_id: body.agent_id.into_string(),
            executor_id: body.executor_id.into_string(),
            project_path: body.project_path.into_string(),
            tail_entry_id: body.tail_entry_id.map(QueueEntryId::into_string),
        })
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct QueueEntryCreateBody {
    #[serde(
        default,
        deserialize_with = "crate::command_request_validation::present"
    )]
    permission_confirmation: Option<Box<PermissionConfirmation>>,
    #[serde(default)]
    expected_queue_destination: Option<QueueDestinationBody>,
    #[serde(
        default,
        deserialize_with = "crate::command_request_validation::present"
    )]
    handoff: Option<AgentHandoffRequest>,
    client_request_id: CommandCorrelationId,
    client_message_id: CommandCorrelationId,
    chat_id: CommandChatId,
    transcript_view_id: NonEmptyTrimmedString,
    #[serde(default)]
    excluded_resend_ordinals: Option<Vec<PositiveSafeInteger>>,
    content: String,
    #[serde(default)]
    images: Option<Vec<AgentCommandImage>>,
    #[serde(default)]
    expected_model: Option<TrimmedString>,
    #[serde(default)]
    expected_agent_id: Option<NonEmptyTrimmedString>,
    #[serde(default)]
    expected_agent_ownership_epoch: Option<NonEmptyTrimmedString>,
    #[serde(default)]
    question_reply: NoQuestionReply,
}

impl TryFrom<QueueEntryCreateBody> for QueueEntryCreateCommandRequest {
    type Error = ValidationError;

    fn try_from(body: QueueEntryCreateBody) -> Result<Self, ValidationError> {
        let QueueEntryCreateBody {
            permission_confirmation,
            expected_queue_destination,
            handoff,
            client_request_id,
            client_message_id,
            chat_id,
            transcript_view_id,
            excluded_resend_ordinals,
            content,
            images,
            expected_model,
            expected_agent_id,
            expected_agent_ownership_epoch,
            question_reply: NoQuestionReply,
        } = body;
        if trim(&content).is_empty() && images.as_ref().is_none_or(Vec::is_empty) {
            return Err(ValidationError::new("content or images are required"));
        }
        Ok(Self {
            permission_confirmation,
            expected_queue_destination: expected_queue_destination
                .map(QueueDestination::try_from)
                .transpose()?,
            handoff,
            client_request_id: client_request_id.into_string(),
            client_message_id: client_message_id.into_string(),
            chat_id: chat_id.into_chat_id(),
            transcript_view_id: transcript_view_id.into_string(),
            excluded_resend_ordinals: excluded_resend_ordinals.and_then(sorted_unique_ordinals),
            content,
            images,
            expected_model: expected_model.map(TrimmedString::into_string),
            expected_agent_id: expected_agent_id.map(NonEmptyTrimmedString::into_string),
            expected_agent_ownership_epoch: expected_agent_ownership_epoch
                .map(NonEmptyTrimmedString::into_string),
        })
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct QueueEntryReplaceBody {
    client_request_id: CommandCorrelationId,
    chat_id: CommandChatId,
    entry_id: QueueEntryId,
    content: String,
    expected_revision: PositiveSafeInteger,
    #[serde(default)]
    question_reply: NoQuestionReply,
}

impl From<QueueEntryReplaceBody> for QueueEntryReplaceCommandRequest {
    fn from(body: QueueEntryReplaceBody) -> Self {
        let QueueEntryReplaceBody {
            client_request_id,
            chat_id,
            entry_id,
            content,
            expected_revision,
            question_reply: NoQuestionReply,
        } = body;
        Self {
            client_request_id: client_request_id.into_string(),
            chat_id: chat_id.into_chat_id(),
            entry_id: entry_id.into_string(),
            content,
            expected_revision: expected_revision.get(),
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct QueueEntryDeleteBody {
    client_request_id: CommandCorrelationId,
    chat_id: CommandChatId,
    entry_id: QueueEntryId,
}

impl From<QueueEntryDeleteBody> for QueueEntryDeleteCommandRequest {
    fn from(body: QueueEntryDeleteBody) -> Self {
        Self {
            client_request_id: body.client_request_id.into_string(),
            chat_id: body.chat_id.into_chat_id(),
            entry_id: body.entry_id.into_string(),
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct QueueEntryMoveBody {
    client_request_id: CommandCorrelationId,
    chat_id: CommandChatId,
    entry_id: QueueEntryId,
    target_entry_id: QueueEntryId,
    placement: QueueEntryPlacement,
    expected_reorder_revision: JsSafeU64,
    expected_source_revision: PositiveSafeInteger,
    expected_target_revision: PositiveSafeInteger,
}

impl TryFrom<QueueEntryMoveBody> for QueueEntryMoveCommandRequest {
    type Error = ValidationError;

    fn try_from(body: QueueEntryMoveBody) -> Result<Self, ValidationError> {
        if body.entry_id == body.target_entry_id {
            return Err(ValidationError::new(
                "entryId and targetEntryId must differ",
            ));
        }
        Ok(Self {
            client_request_id: body.client_request_id.into_string(),
            chat_id: body.chat_id.into_chat_id(),
            entry_id: body.entry_id.into_string(),
            target_entry_id: body.target_entry_id.into_string(),
            placement: body.placement,
            expected_reorder_revision: body.expected_reorder_revision.get(),
            expected_source_revision: body.expected_source_revision.get(),
            expected_target_revision: body.expected_target_revision.get(),
        })
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct QueueEntrySteerBody {
    client_request_id: CommandCorrelationId,
    chat_id: CommandChatId,
    transcript_view_id: NonEmptyTrimmedString,
    entry_id: QueueEntryId,
    expected_revision: PositiveSafeInteger,
    expected_reorder_revision: JsSafeU64,
    #[serde(default)]
    question_reply: NoQuestionReply,
}

impl From<QueueEntrySteerBody> for QueueEntrySteerCommandRequest {
    fn from(body: QueueEntrySteerBody) -> Self {
        let QueueEntrySteerBody {
            client_request_id,
            chat_id,
            transcript_view_id,
            entry_id,
            expected_revision,
            expected_reorder_revision,
            question_reply: NoQuestionReply,
        } = body;
        Self {
            client_request_id: client_request_id.into_string(),
            chat_id: chat_id.into_chat_id(),
            transcript_view_id: transcript_view_id.into_string(),
            entry_id: entry_id.into_string(),
            expected_revision: expected_revision.get(),
            expected_reorder_revision: expected_reorder_revision.get(),
        }
    }
}

#[cfg(test)]
mod tests {
    use serde::{Serialize, de::DeserializeOwned};
    use serde_json::{Value, json};

    use super::*;

    const CHAT: &str = "1783725900000000";

    fn read<T: DeserializeOwned>(value: Value) -> Result<T, serde_json::Error> {
        serde_json::from_value(value)
    }

    fn round_trips<T: Serialize + DeserializeOwned + PartialEq + std::fmt::Debug>(request: &T) {
        assert_eq!(
            &read::<T>(serde_json::to_value(request).unwrap()).unwrap(),
            request
        );
    }

    fn create() -> Value {
        json!({
            "clientRequestId":" request ","clientMessageId":" message ","chatId":CHAT,
            "transcriptViewId":" view ","content":" text ","excludedResendOrdinals":[3,1,3],
            "expectedModel":"  ","expectedAgentId":" codex ","ignored":true
        })
    }

    #[test]
    fn validates_and_round_trips_queue_destinations_and_handoffs() {
        let mut input = create();
        input["handoff"] = json!({
            "target": {"agentId":"synthetic","model":"next"},
            "expectedAgentOwnershipEpoch":"epoch"
        });
        input["expectedQueueDestination"] = json!({
            "agentId":"synthetic","executorId":" local ","projectPath":"/project","tailEntryId":null
        });
        let request: QueueEntryCreateCommandRequest = read(input.clone()).unwrap();
        let destination = request.expected_queue_destination.as_ref().unwrap();
        assert_eq!(destination.executor_id, "local");
        assert_eq!(destination.tail_entry_id, None);
        assert_eq!(request.handoff.as_ref().unwrap().target.model, "next");
        round_trips(&request);
        input["expectedQueueDestination"]["tailEntryId"] = json!("entry");
        round_trips(&read::<QueueEntryCreateCommandRequest>(input.clone()).unwrap());
        for (path, invalid) in [
            ("/expectedQueueDestination/executorId", json!("bogus")),
            ("/expectedQueueDestination/tailEntryId", json!("")),
            ("/handoff/target/model", json!("")),
            ("/handoff/target/agentId", Value::Null),
        ] {
            let mut bad = input.clone();
            *bad.pointer_mut(path).unwrap() = invalid;
            assert!(
                read::<QueueEntryCreateCommandRequest>(bad).is_err(),
                "{path}"
            );
        }
        input["expectedQueueDestination"]
            .as_object_mut()
            .unwrap()
            .remove("tailEntryId");
        assert!(read::<QueueEntryCreateCommandRequest>(input).is_err());
    }

    #[test]
    fn create_requests_normalize_and_require_content_or_images() {
        let request: QueueEntryCreateCommandRequest = read(create()).unwrap();
        assert_eq!(request.client_request_id, "request");
        assert_eq!(request.transcript_view_id, "view");
        assert_eq!(request.content, " text ");
        assert_eq!(request.excluded_resend_ordinals, Some(vec![1, 3]));
        assert_eq!(request.expected_model.as_deref(), Some(""));
        assert_eq!(request.expected_agent_id.as_deref(), Some("codex"));
        round_trips(&request);
        let mut input = create();
        input["excludedResendOrdinals"] = json!([]);
        input["content"] = json!(" ");
        input["images"] = json!([{"data":"x"}]);
        let request: QueueEntryCreateCommandRequest = read(input.clone()).unwrap();
        assert_eq!(request.excluded_resend_ordinals, None);
        round_trips(&request);
        for (field, value) in [
            ("images", json!([])),
            ("images", Value::Null),
            ("excludedResendOrdinals", json!([0])),
            ("expectedAgentId", json!(" ")),
            ("questionReply", Value::Null),
            ("transcriptViewId", json!(" ")),
        ] {
            let mut invalid = input.clone();
            invalid[field] = value;
            assert!(
                read::<QueueEntryCreateCommandRequest>(invalid).is_err(),
                "{field}"
            );
        }
    }

    #[test]
    fn replace_delete_and_steer_requests_check_ids_and_revisions() {
        let replace = json!({
            "clientRequestId":"request","chatId":CHAT,"entryId":" entry ","content":"",
            "expectedRevision":1
        });
        let request: QueueEntryReplaceCommandRequest = read(replace.clone()).unwrap();
        assert_eq!(
            (request.entry_id.as_str(), request.content.as_str()),
            ("entry", "")
        );
        round_trips(&request);
        let steer = json!({
            "clientRequestId":"request","chatId":CHAT,"transcriptViewId":"view","entryId":"entry",
            "expectedRevision":2,"expectedReorderRevision":0
        });
        let request: QueueEntrySteerCommandRequest = read(steer.clone()).unwrap();
        assert_eq!(request.expected_reorder_revision, 0);
        round_trips(&request);
        let delete = json!({"clientRequestId":"request","chatId":CHAT,"entryId":"entry"});
        round_trips(&read::<QueueEntryDeleteCommandRequest>(delete.clone()).unwrap());
        let long_id = json!("x".repeat(129));
        for (field, value) in [
            ("expectedRevision", json!(0)),
            ("questionReply", json!({})),
            ("entryId", long_id.clone()),
        ] {
            let mut invalid = replace.clone();
            invalid[field] = value.clone();
            assert!(
                read::<QueueEntryReplaceCommandRequest>(invalid).is_err(),
                "{field}"
            );
            let mut invalid = steer.clone();
            invalid[field] = value;
            assert!(
                read::<QueueEntrySteerCommandRequest>(invalid).is_err(),
                "{field}"
            );
        }
        let mut invalid = delete;
        invalid["entryId"] = long_id;
        assert!(read::<QueueEntryDeleteCommandRequest>(invalid).is_err());
    }

    #[test]
    fn move_requests_need_distinct_entries_and_a_known_placement() {
        let input = json!({
            "clientRequestId":"request","chatId":CHAT,"entryId":"a","targetEntryId":"b",
            "placement":"after","expectedReorderRevision":0,"expectedSourceRevision":1,
            "expectedTargetRevision":2
        });
        let request: QueueEntryMoveCommandRequest = read(input.clone()).unwrap();
        assert_eq!(request.placement, QueueEntryPlacement::After);
        round_trips(&request);
        for (field, value) in [
            ("targetEntryId", json!(" a ")),
            ("placement", json!("middle")),
            ("expectedSourceRevision", json!(0)),
            ("expectedTargetRevision", json!(1.5)),
            ("expectedReorderRevision", json!(-1)),
        ] {
            let mut invalid = input.clone();
            invalid[field] = value;
            assert!(
                read::<QueueEntryMoveCommandRequest>(invalid).is_err(),
                "{field}"
            );
        }
    }
}
