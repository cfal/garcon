use garcon_contract::{
    chat_id::ChatId,
    chat_order_contracts::{
        SetChatArchivedRequest, SetChatOrderStateResponse, SetChatPinnedRequest,
    },
    chat_parent_contracts::{SetChatParentRequest, SetChatParentResponse},
    chat_row_contracts::{AddChatRowRequest, AddChatRowResponse, ChatRowTargetResponse},
    chat_tag_mutations::RecoverChatTagsResponse,
    chat_tags_contracts::{SetChatTagsRequest, SetChatTagsResponse},
    chat_title_contracts::{UpdateChatTitleRequest, UpdateChatTitleResponse},
};
use garcon_js::json;
use http::Method;
use serde::de::DeserializeOwned;
use tokio_util::sync::CancellationToken;

use super::{
    CorrelatedSubmission, GarconClient, GarconClientError, REQUEST_TIMEOUT, decode_response_json,
    is_ambiguous_submission_error, is_definitive_mutation_rejection, one_shot_mutation,
    submission_error,
};
use crate::errors::{CliError, CliErrorPhase, CliExitCode};

impl GarconClient {
    pub async fn set_chat_pinned(
        &self,
        request: &SetChatPinnedRequest,
        signal: Option<&CancellationToken>,
    ) -> Result<SetChatOrderStateResponse, GarconClientError> {
        self.submit_chat_metadata(
            "/api/v1/chats/pin",
            request,
            signal,
            "server returned an invalid pinned-state response",
            |response: &SetChatOrderStateResponse| {
                response.is_confirmation()
                    && response.chat_id == request.chat_id
                    && response.is_pinned == request.is_pinned
            },
        )
        .await
    }

    pub async fn set_chat_archived(
        &self,
        request: &SetChatArchivedRequest,
        signal: Option<&CancellationToken>,
    ) -> Result<SetChatOrderStateResponse, GarconClientError> {
        self.submit_chat_metadata(
            "/api/v1/chats/archive",
            request,
            signal,
            "server returned an invalid archived-state response",
            |response: &SetChatOrderStateResponse| {
                response.is_confirmation()
                    && response.chat_id == request.chat_id
                    && response.is_archived == request.is_archived
            },
        )
        .await
    }

    pub async fn set_chat_parent(
        &self,
        request: &SetChatParentRequest,
        signal: Option<&CancellationToken>,
    ) -> Result<SetChatParentResponse, GarconClientError> {
        self.submit_chat_metadata(
            "/api/v1/chats/parent",
            request,
            signal,
            "server returned an invalid parent-state response",
            |response: &SetChatParentResponse| {
                response.is_confirmation()
                    && response.chat_id == request.chat_id
                    && response.parent_chat_id == request.parent_chat_id
            },
        )
        .await
    }

    pub async fn set_chat_tags(
        &self,
        request: &SetChatTagsRequest,
        signal: Option<&CancellationToken>,
    ) -> Result<SetChatTagsResponse, GarconClientError> {
        let query = url::form_urlencoded::Serializer::new(String::new())
            .append_pair("chatId", &request.chat_id)
            .finish();
        let invalid = "server returned an invalid tag recovery response";
        let recovery: RecoverChatTagsResponse = self
            .request_json(
                submission_error(invalid),
                Method::GET,
                &format!("/api/v1/chats/tags?{query}"),
                None,
                signal,
                Some(REQUEST_TIMEOUT),
            )
            .await?;
        if !recovery.success || recovery.chat_id != request.chat_id {
            return Err(submission_error(invalid).into());
        }
        self.submit_chat_metadata(
            "/api/v1/chats/tags",
            request,
            signal,
            "server returned an invalid tag-state response",
            |response: &SetChatTagsResponse| {
                response.is_confirmation()
                    && response.chat_id == request.chat_id
                    && response.tags == request.tags
            },
        )
        .await
    }

    async fn submit_chat_metadata<T: DeserializeOwned>(
        &self,
        route: &str,
        request: &impl serde::Serialize,
        signal: Option<&CancellationToken>,
        invalid: &str,
        matches_request: impl FnOnce(&T) -> bool,
    ) -> Result<T, GarconClientError> {
        let phase = CliErrorPhase::Submission;
        one_shot_mutation(phase, signal, is_definitive_mutation_rejection, async {
            let body = serde_json::to_value(request)
                .map(json::Opaque::from)
                .map_err(|error| {
                    submission_error("could not encode the submitted command").with_cause(error)
                })?;
            let response = self
                .request_json(
                    submission_error(invalid),
                    Method::PUT,
                    route,
                    Some(&body),
                    signal,
                    Some(REQUEST_TIMEOUT),
                )
                .await?;
            if !matches_request(&response) {
                return Err(submission_error(invalid).into());
            }
            Ok(response)
        })
        .await
    }

    pub async fn get_chat_row_target(
        &self,
        chat_id: &ChatId,
        signal: Option<&CancellationToken>,
    ) -> Result<ChatRowTargetResponse, GarconClientError> {
        let query = url::form_urlencoded::Serializer::new(String::new())
            .append_pair("chatId", chat_id.as_str())
            .finish();
        let invalid = || submission_error("server returned an invalid chat row target");
        let response: ChatRowTargetResponse = self
            .request_json(
                invalid(),
                Method::GET,
                &format!("/api/v1/chats/rows?{query}"),
                None,
                signal,
                Some(REQUEST_TIMEOUT),
            )
            .await?;
        if !response.is_confirmation() || response.chat_id != chat_id.as_str() {
            return Err(invalid().into());
        }
        Ok(response)
    }

    pub async fn add_chat_row(
        &self,
        request: &AddChatRowRequest,
        signal: Option<&CancellationToken>,
    ) -> Result<AddChatRowResponse, GarconClientError> {
        let submit = CorrelatedSubmission {
            route: "/api/v1/chats/rows",
            timeout: Some(REQUEST_TIMEOUT),
            description: format!("the add-row command for chat {}", request.chat_id),
            ambiguous: |error| {
                !matches!(error, GarconClientError::Http(error)
                    if error.status == 503 && error.error_code.as_deref() == Some("SERVER_SHUTTING_DOWN"))
                    && is_ambiguous_submission_error(error)
            },
        };
        self.submit_correlated_decoded(submit, request, signal, |text| {
            let invalid = || submission_error("server returned an invalid add-row response");
            let response: AddChatRowResponse = decode_response_json(text, invalid())?;
            if !response.is_confirmation() {
                return Err(invalid());
            }
            if response.client_request_id != request.client_request_id
                || response.client_message_id != request.client_message_id
                || response.chat_id != request.chat_id.as_str()
                || response.transcript_view_id != request.transcript_view_id
                || response.presentation != request.presentation
                || response.format != request.format
                || response.disclosure != request.disclosure
            {
                return Err(submission_error(
                    "server returned an uncorrelated command acceptance",
                ));
            }
            Ok(response)
        })
        .await
    }

    pub async fn update_chat_title(
        &self,
        request: &UpdateChatTitleRequest,
        signal: Option<&CancellationToken>,
    ) -> Result<UpdateChatTitleResponse, GarconClientError> {
        let phase = CliErrorPhase::TitleUpdate;
        let invalid = || {
            CliError::new(
                phase,
                "server returned an invalid title update response",
                CliExitCode::ConnectionFailure,
            )
        };
        one_shot_mutation(phase, signal, is_definitive_mutation_rejection, async {
            let body = serde_json::to_value(request)
                .map(json::Opaque::from)
                .map_err(|error| {
                    CliError::new(phase, error.to_string(), CliExitCode::ConnectionFailure)
                        .with_cause(error)
                })?;
            let response: UpdateChatTitleResponse = self
                .request_json(
                    invalid(),
                    Method::PUT,
                    "/api/v1/app/session-name",
                    Some(&body),
                    signal,
                    Some(REQUEST_TIMEOUT),
                )
                .await?;
            if !response.is_confirmation()
                || response.chat_id != request.chat_id
                || response.title != garcon_js::trim(&request.title)
            {
                return Err(invalid().into());
            }
            Ok(response)
        })
        .await
    }
}

#[cfg(test)]
mod tests;
