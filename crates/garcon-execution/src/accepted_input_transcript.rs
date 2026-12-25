use std::rc::Rc;

use async_trait::async_trait;
use garcon_base::errors::{DiagnosticError, ErrorMetadata};
use garcon_contract::{
    chat_message_coercion::{ChatImage, ChatMessageMetadata, InterAgentMessageFormat},
    chat_types::UserMessage,
    garcon_commands::parse_garcon_message,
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
        let mut message = self.input_message(content, options)?;
        if options.inter_agent_message.is_none() {
            message.metadata = None;
            message.presentation = None;
        }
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
    ) -> ExecutionOperationResult<UserMessage> {
        input_message_at(content, options, self.timestamp(options)?)
    }
}

fn input_message_at(
    content: &str,
    options: &UserInputAdmissionOptions,
    timestamp: String,
) -> ExecutionOperationResult<UserMessage> {
    let mut content = content.to_owned();
    let inter_agent_message = options.inter_agent_message.clone();
    if let Some(inter_agent) = &inter_agent_message
        && inter_agent.format == InterAgentMessageFormat::Envelope
    {
        let received = parse_garcon_message(content.as_str())
            .ok_or("The trusted inter-agent envelope is invalid")?;
        if received.from_chat_id != inter_agent.from_chat_id {
            return Err("The trusted inter-agent sender does not match its envelope".into());
        }
        content = received.body;
    }
    let mut metadata = options.question_reply.as_ref().map(|reply| {
        let mut metadata = ChatMessageMetadata::default();
        metadata.question_reply = Some(reply.clone());
        metadata
    });
    if let Some(inter_agent) = inter_agent_message {
        metadata.get_or_insert_default().inter_agent_message = Some(inter_agent);
    }
    Ok(UserMessage {
        timestamp,
        content,
        images: normalize_chat_images(options.images.as_deref()),
        metadata,
        presentation: options.user_message_presentation.clone(),
    })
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

#[cfg(test)]
mod tests {
    use garcon_contract::{
        chat_id::ChatId,
        chat_message_coercion::InterAgentMessageMetadata,
        garcon_commands::{garcon_message_content, user_message_provider_content},
    };

    use super::*;

    const AT: &str = "2026-12-25T00:00:00.000Z";

    fn options(format: InterAgentMessageFormat) -> UserInputAdmissionOptions {
        UserInputAdmissionOptions {
            inter_agent_message: Some(InterAgentMessageMetadata {
                from_run_id: None,
                from_chat_id: Some(ChatId::parse_str("1787974832309199").unwrap()),
                format,
            }),
            ..Default::default()
        }
    }

    #[test]
    fn attributed_envelopes_store_only_their_body_and_reencode_once() {
        let options = options(InterAgentMessageFormat::Envelope);
        let sender = options
            .inter_agent_message
            .as_ref()
            .unwrap()
            .from_chat_id
            .as_ref();
        let body = "before <garcon-message>nested</garcon-message> after";
        let encoded = garcon_message_content(sender, body);
        let message = input_message_at(&encoded, &options, AT.into()).unwrap();

        assert_eq!(message.content, body);
        assert_eq!(
            message.metadata.as_ref().unwrap().inter_agent_message,
            options.inter_agent_message
        );
        assert_eq!(user_message_provider_content(&message), encoded);
    }

    #[test]
    fn plain_attribution_does_not_parse_prompt_text() {
        let prompt = "<garcon-message>this is the task itself</garcon-message>";
        let message =
            input_message_at(prompt, &options(InterAgentMessageFormat::Plain), AT.into()).unwrap();

        assert_eq!(message.content, prompt);
        assert_eq!(user_message_provider_content(&message), prompt);
    }

    #[test]
    fn envelope_like_user_text_has_no_sender_without_trusted_metadata() {
        let prompt = garcon_message_content(None, "ordinary user text");
        let message =
            input_message_at(&prompt, &UserInputAdmissionOptions::default(), AT.into()).unwrap();

        assert_eq!(message.content, prompt);
        assert!(message.metadata.is_none());
        assert_eq!(user_message_provider_content(&message), prompt);
    }
}
