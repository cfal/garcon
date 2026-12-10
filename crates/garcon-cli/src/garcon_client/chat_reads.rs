//! Reads of a chat: its snapshot, transcript page, export, handoff artifact,
//! turn receipt, and the chat list.

use garcon_contract::{
    agent_turn_receipt::{AgentTurnReceipt, parse_agent_turn_receipt},
    chat_export_contracts::{
        TranscriptExportCategory, TranscriptExportFormat, TranscriptExportResponse,
        parse_transcript_export_response,
    },
    chat_handoff_artifact_contracts::{
        ChatHandoffArtifactResponse, parse_chat_handoff_artifact_response,
    },
    chat_list::{ChatListResponse, parse_chat_list_response},
    chat_snapshot::{ChatSnapshotResponse, parse_chat_snapshot_response},
    chat_view::{
        ChatHistoryResponse, ChatMessagesRequest, TranscriptReadPurpose,
        parse_chat_history_response,
    },
};
use garcon_js::json;
use http::Method;
use tokio_util::sync::CancellationToken;

use crate::{
    chat_export::{export_category_name, format_name},
    errors::{CliError, CliErrorPhase, CliExitCode},
};

use super::{DOCUMENT_REQUEST_TIMEOUT, GarconClient, GarconClientError, REQUEST_TIMEOUT};

impl GarconClient {
    pub async fn get_chat_snapshot(
        &self,
        chat_id: &str,
        message_limit: u64,
        signal: Option<&CancellationToken>,
    ) -> Result<ChatSnapshotResponse, GarconClientError> {
        let phase = CliErrorPhase::ChatStatus;
        let query = url::form_urlencoded::Serializer::new(String::new())
            .append_pair("chatId", chat_id)
            .append_pair("limit", &message_limit.to_string())
            .finish();
        let value = self
            .request(
                phase,
                Method::GET,
                &format!("/api/v1/chats/snapshot?{query}"),
                None,
                signal,
                Some(REQUEST_TIMEOUT),
            )
            .await?;
        let snapshot = parse_chat_snapshot_response(&value).map_err(|error| {
            CliError::new(
                phase,
                "server returned an invalid chat snapshot",
                CliExitCode::ConnectionFailure,
            )
            .with_cause(error)
        })?;
        if snapshot.chat.id.as_str() != chat_id
            || snapshot.message_limit != message_limit
            || snapshot.control.server_instance_id != self.instance_id
        {
            return Err(CliError::new(
                phase,
                "server returned an uncorrelated chat snapshot",
                CliExitCode::ConnectionFailure,
            )
            .into());
        }
        Ok(snapshot)
    }

    pub async fn get_chat_messages(
        &self,
        request: &ChatMessagesRequest,
        signal: Option<&CancellationToken>,
    ) -> Result<ChatHistoryResponse, GarconClientError> {
        let phase = CliErrorPhase::ChatRead;
        let mut query = url::form_urlencoded::Serializer::new(String::new());
        query.append_pair("chatId", &request.chat_id).append_pair(
            "limit",
            &garcon_js::number_to_string(request.limit.map_or(50.0, |limit| limit.0)),
        );
        if let Some(before) = request.before_ordinal {
            query.append_pair("beforeOrdinal", &garcon_js::number_to_string(before.0));
        }
        if let Some(view) = &request.transcript_view_id {
            query.append_pair("transcriptViewId", view);
        }
        if let Some(TranscriptReadPurpose::Activation) = request.purpose {
            query.append_pair("purpose", "activation");
        }
        let route = format!("/api/v1/chats/messages?{}", query.finish());
        let value = self
            .request(
                phase,
                Method::GET,
                &route,
                None,
                signal,
                Some(REQUEST_TIMEOUT),
            )
            .await?;
        let history = parse_chat_history_response(request, &value);
        json::drop_value(value);
        Ok(history.map_err(|error| {
            CliError::new(
                phase,
                "server returned an invalid transcript page",
                CliExitCode::ConnectionFailure,
            )
            .with_cause(error)
        })?)
    }

    pub async fn get_transcript_export(
        &self,
        chat_id: &str,
        format: TranscriptExportFormat,
        exclusions: &[TranscriptExportCategory],
        signal: Option<&CancellationToken>,
    ) -> Result<TranscriptExportResponse, GarconClientError> {
        let phase = CliErrorPhase::Export;
        let mut query = url::form_urlencoded::Serializer::new(String::new());
        query
            .append_pair("chatId", chat_id)
            .append_pair("format", format_name(format));
        for category in exclusions {
            query.append_pair("exclude", export_category_name(*category));
        }
        let route = format!("/api/v1/chats/export?{}", query.finish());
        let response = self
            .request(
                phase,
                Method::GET,
                &route,
                None,
                signal,
                Some(DOCUMENT_REQUEST_TIMEOUT),
            )
            .await?;
        let response = parse_transcript_export_response(&response).map_err(|error| {
            CliError::new(
                phase,
                "server returned an invalid transcript export",
                CliExitCode::ConnectionFailure,
            )
            .with_cause(error)
        })?;
        if response.chat_id.as_str() != chat_id
            || response.format != format
            || response.exclusions != exclusions
        {
            return Err(CliError::new(
                phase,
                "server returned an uncorrelated transcript export",
                CliExitCode::ConnectionFailure,
            )
            .into());
        }
        Ok(response)
    }

    pub async fn get_chat_handoff_artifact(
        &self,
        chat_id: &str,
        context_window_tokens: u32,
        signal: Option<&CancellationToken>,
    ) -> Result<ChatHandoffArtifactResponse, GarconClientError> {
        let phase = CliErrorPhase::HandoffArtifact;
        let query = url::form_urlencoded::Serializer::new(String::new())
            .append_pair("chatId", chat_id)
            .append_pair("contextWindowTokens", &context_window_tokens.to_string())
            .finish();
        let response = self
            .request(
                phase,
                Method::GET,
                &format!("/api/v1/chats/handoff-artifact?{query}"),
                None,
                signal,
                Some(DOCUMENT_REQUEST_TIMEOUT),
            )
            .await?;
        let response = parse_chat_handoff_artifact_response(&response).map_err(|error| {
            CliError::new(
                phase,
                "server returned an invalid handoff artifact",
                CliExitCode::ConnectionFailure,
            )
            .with_cause(error)
        })?;
        if response.chat_id.as_str() != chat_id
            || response.context_window_tokens != context_window_tokens
        {
            return Err(CliError::new(
                phase,
                "server returned an uncorrelated handoff artifact",
                CliExitCode::ConnectionFailure,
            )
            .into());
        }
        Ok(response)
    }

    pub async fn list_chats(
        &self,
        signal: Option<&CancellationToken>,
    ) -> Result<ChatListResponse, GarconClientError> {
        let phase = CliErrorPhase::ChatDiscovery;
        let value = self
            .request(
                phase,
                Method::GET,
                "/api/v1/chats",
                None,
                signal,
                Some(REQUEST_TIMEOUT),
            )
            .await?;
        parse_chat_list_response(&value).map_err(|error| {
            CliError::new(
                phase,
                "server returned an invalid chat list",
                CliExitCode::ConnectionFailure,
            )
            .with_cause(error)
            .into()
        })
    }

    pub async fn get_turn_receipt(
        &self,
        chat_id: &str,
        turn_id: &str,
        signal: Option<&CancellationToken>,
    ) -> Result<AgentTurnReceipt, GarconClientError> {
        let phase = CliErrorPhase::ReceiptPolling;
        let query = url::form_urlencoded::Serializer::new(String::new())
            .append_pair("chatId", chat_id)
            .append_pair("turnId", turn_id)
            .finish();
        let value = self
            .request(
                phase,
                Method::GET,
                &format!("/api/v1/chats/turn-receipt?{query}"),
                None,
                signal,
                Some(REQUEST_TIMEOUT),
            )
            .await?;
        Ok(parse_agent_turn_receipt(&value).map_err(|error| {
            CliError::new(
                phase,
                "server returned an invalid turn receipt",
                CliExitCode::ConnectionFailure,
            )
            .with_cause(error)
        })?)
    }
}

#[cfg(test)]
mod tests;
