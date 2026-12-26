use std::rc::Rc;

use async_trait::async_trait;
use garcon_base::errors::{DiagnosticError, ErrorMetadata};
use garcon_contract::{
    chat_id::ChatId,
    chat_message_coercion::{ChatImage, ChatMessageMetadata},
    chat_types::UserMessage,
    ws_requests::AgentCommandImage,
};
use garcon_js::clock::{Clock, InvalidTimeValue, to_iso_string};
use garcon_ledger::contracts::TranscriptViewId;

use crate::types::{ExecutionOperationResult, UserInputAdmissionOptions};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AcceptedInputTranscriptResult {
    pub inserted: bool,
}

pub struct QueuedInputTranscriptResult {
    pub inserted: bool,
    pub view: Option<TranscriptViewId>,
}

impl From<AcceptedInputTranscriptResult> for QueuedInputTranscriptResult {
    fn from(result: AcceptedInputTranscriptResult) -> Self {
        Self {
            inserted: result.inserted,
            view: None,
        }
    }
}

pub struct IdentifiedUserInput<'a> {
    pub client_request_id: &'a str,
    pub options: &'a UserInputAdmissionOptions,
}

#[async_trait(?Send)]
pub trait AcceptedInputTranscriptPort {
    async fn has_matching_input(
        &self,
        chat_id: &str,
        message: &UserMessage,
        options: &UserInputAdmissionOptions,
    ) -> ExecutionOperationResult<bool>;
    async fn admit_input(
        &self,
        chat_id: &str,
        message: UserMessage,
        options: IdentifiedUserInput<'_>,
    ) -> ExecutionOperationResult<AcceptedInputTranscriptResult>;
    fn admit_queued_input(
        &self,
        chat_id: &str,
        message: UserMessage,
        options: IdentifiedUserInput<'_>,
    ) -> ExecutionOperationResult<AcceptedInputTranscriptResult>;
    fn admit_queued_input_with_view(
        &self,
        chat_id: &str,
        message: UserMessage,
        options: IdentifiedUserInput<'_>,
    ) -> ExecutionOperationResult<QueuedInputTranscriptResult> {
        self.admit_queued_input(chat_id, message, options)
            .map(Into::into)
    }
    fn discard_prepared_input(
        &self,
        chat_id: &str,
        client_message_id: Option<&str>,
    ) -> ExecutionOperationResult<()>;
}

#[derive(Debug, thiserror::Error)]
#[error("Accepted input is missing a client request ID")]
pub struct MissingAcceptedInputRequestId;

impl DiagnosticError for MissingAcceptedInputRequestId {
    fn diagnostic_metadata(&self) -> ErrorMetadata<'_> {
        ErrorMetadata {
            name: "TypeError",
            code: None,
        }
    }
}

pub struct AcceptedInputTranscript {
    transcript: Rc<dyn AcceptedInputTranscriptPort>,
    clock: Rc<dyn Clock>,
}

impl AcceptedInputTranscript {
    pub fn new(transcript: Rc<dyn AcceptedInputTranscriptPort>, clock: Rc<dyn Clock>) -> Self {
        Self { transcript, clock }
    }

    pub async fn has_matching(
        &self,
        chat_id: &str,
        content: &str,
        options: &UserInputAdmissionOptions,
    ) -> ExecutionOperationResult<bool> {
        if is_empty_input(content, options) {
            return Ok(false);
        }
        self.transcript
            .has_matching_input(chat_id, &self.input_message(content, options)?, options)
            .await
    }

    pub async fn register(
        &self,
        chat_id: &str,
        content: &str,
        options: &UserInputAdmissionOptions,
    ) -> ExecutionOperationResult<bool> {
        if is_empty_input(content, options) {
            return Ok(true);
        }
        let identified = identified(options)?;
        let message = self.input_message(content, options)?;
        Ok(self
            .transcript
            .admit_input(chat_id, message, identified)
            .await?
            .inserted)
    }

    pub fn register_queued(
        &self,
        chat_id: &str,
        content: &str,
        options: &UserInputAdmissionOptions,
    ) -> ExecutionOperationResult<bool> {
        Ok(self
            .register_queued_with_view(chat_id, content, options)?
            .inserted)
    }

    pub(crate) fn register_queued_with_view(
        &self,
        chat_id: &str,
        content: &str,
        options: &UserInputAdmissionOptions,
    ) -> ExecutionOperationResult<QueuedInputTranscriptResult> {
        if is_empty_input(content, options) {
            return Ok(AcceptedInputTranscriptResult { inserted: true }.into());
        }
        let identified = identified(options)?;
        let images = normalize_chat_images(options.images.as_deref());
        let message = UserMessage {
            timestamp: self.timestamp(options)?,
            content: content.into(),
            images,
            metadata: None,
            presentation: None,
        };
        self.transcript
            .admit_queued_input_with_view(chat_id, message, identified)
    }

    pub fn discard(
        &self,
        chat_id: &str,
        client_message_id: Option<&str>,
    ) -> ExecutionOperationResult<()> {
        self.transcript
            .discard_prepared_input(chat_id, client_message_id)
    }

    fn timestamp(&self, options: &UserInputAdmissionOptions) -> Result<String, InvalidTimeValue> {
        match &options.created_at {
            Some(created_at) => Ok(created_at.clone()),
            None => to_iso_string(self.clock.now_ms()),
        }
    }

    fn input_message(
        &self,
        content: &str,
        options: &UserInputAdmissionOptions,
    ) -> Result<UserMessage, InvalidTimeValue> {
        Ok(UserMessage {
            timestamp: self.timestamp(options)?,
            content: content.into(),
            images: normalize_chat_images(options.images.as_deref()),
            metadata: options.question_reply.as_ref().map(|reply| {
                let mut metadata = ChatMessageMetadata::default();
                metadata.question_reply = Some(reply.clone());
                metadata
            }),
            presentation: resolve_reply_from(content, options.user_message_presentation.clone()),
        })
    }
}

fn resolve_reply_from(
    content: &str,
    presentation: Option<garcon_contract::user_message_presentation::UserMessagePresentation>,
) -> Option<garcon_contract::user_message_presentation::UserMessagePresentation> {
    use garcon_contract::user_message_presentation::UserMessagePresentation;

    match presentation {
        Some(UserMessagePresentation::ReplyFrom {
            presentation,
            title,
            collapsed,
            ..
        }) => {
            let suffix = content.strip_prefix("Reply from child chat ")?;
            let (id, _) = suffix.split_once(":\n")?;
            let from_chat_id = ChatId::parse_str(id).ok()?;
            Some(UserMessagePresentation::ReplyFrom {
                from_chat_id: Some(from_chat_id),
                presentation,
                title,
                collapsed,
            })
        }
        other => other,
    }
}

fn is_empty_input(content: &str, options: &UserInputAdmissionOptions) -> bool {
    content.is_empty() && options.images.as_ref().is_none_or(Vec::is_empty)
}

fn identified(
    options: &UserInputAdmissionOptions,
) -> Result<IdentifiedUserInput<'_>, MissingAcceptedInputRequestId> {
    let client_request_id = options
        .client_request_id
        .as_deref()
        .filter(|id| !id.is_empty())
        .ok_or(MissingAcceptedInputRequestId)?;
    Ok(IdentifiedUserInput {
        client_request_id,
        options,
    })
}

fn normalize_chat_images(images: Option<&[AgentCommandImage]>) -> Option<Vec<ChatImage>> {
    let images = images.filter(|images| !images.is_empty())?;
    Some(
        images
            .iter()
            .enumerate()
            .map(|(index, image)| ChatImage {
                data: image.data.clone(),
                name: image
                    .name
                    .as_ref()
                    .filter(|name| !name.is_empty())
                    .cloned()
                    .unwrap_or_else(|| format!("image-{}", index + 1)),
                mime_type: image
                    .mime_type
                    .as_ref()
                    .filter(|mime| !mime.is_empty())
                    .cloned(),
            })
            .collect(),
    )
}
