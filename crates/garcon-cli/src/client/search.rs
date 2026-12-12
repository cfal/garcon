use garcon_contract::{
    chat_id::ChatId,
    chat_search::{
        ChatSearchRequest, ChatSearchResponse, TranscriptSearchRebuildResponse,
        TranscriptSearchStatusResponse, parse_chat_search_response,
        parse_transcript_search_rebuild_response, parse_transcript_search_status_response,
    },
    native_session_lookup::{NativeSessionLookupRequest, parse_native_session_lookup_response},
    settings::{RemoteSettingsSnapshot, normalize_remote_settings_snapshot},
    workspace_reads::{CHAT_SEARCH_PAGE_PATH, SearchTranscriptsPage, SearchTranscriptsRequest},
};
use garcon_js::json;
use http::Method;
use serde_json::Value;
use tokio_util::sync::CancellationToken;

use crate::errors::{CliError, CliErrorPhase, CliExitCode};

use super::{
    GarconClient, GarconClientError, REQUEST_TIMEOUT, is_definitive_mutation_rejection,
    one_shot_mutation,
};

impl GarconClient {
    pub async fn search_transcripts(
        &self,
        request: &SearchTranscriptsRequest,
        signal: Option<&CancellationToken>,
    ) -> Result<SearchTranscriptsPage, GarconClientError> {
        let phase = CliErrorPhase::ChatSearch;
        let invalid = || response_error(phase, "server returned an invalid filtered search page");
        let body = serde_json::to_value(request)
            .map(json::Opaque::from)
            .map_err(|error| invalid().with_cause(error))?;
        let value = self
            .request(
                phase,
                Method::POST,
                CHAT_SEARCH_PAGE_PATH,
                Some(&body),
                signal,
                Some(REQUEST_TIMEOUT),
            )
            .await?;
        let search = parse_chat_search_response(&request.index_request(), &value["search"])
            .map_err(|error| invalid().with_cause(error))?;
        let candidate_chat_count = value["candidateChatCount"]
            .as_u64()
            .and_then(|count| usize::try_from(count).ok())
            .ok_or_else(invalid)?;
        let metadata: Vec<garcon_contract::workspace_reads::ChatCatalogItem> =
            serde_json::from_value(value["metadata"].clone())
                .map_err(|error| invalid().with_cause(error))?;
        if metadata.len() > search.results.len()
            || metadata.iter().any(|entry| {
                !search
                    .results
                    .iter()
                    .any(|hit| hit.chat_id == entry.chat_id.as_str())
            })
        {
            return Err(invalid().into());
        }
        Ok(SearchTranscriptsPage {
            search,
            candidate_chat_count,
            metadata,
        })
    }
    pub async fn search_chats(
        &self,
        request: &ChatSearchRequest,
        signal: Option<&CancellationToken>,
    ) -> Result<ChatSearchResponse, GarconClientError> {
        let phase = CliErrorPhase::ChatSearch;
        let message = "server returned an invalid search response";
        let body = serde_json::to_value(request)
            .map(json::Opaque::from)
            .map_err(|error| response_error(phase, message).with_cause(error))?;
        let value = self
            .request(
                phase,
                Method::POST,
                "/api/v1/chats/search",
                Some(&body),
                signal,
                Some(REQUEST_TIMEOUT),
            )
            .await?;
        Ok(parse_chat_search_response(request, &value)
            .map_err(|error| response_error(phase, message).with_cause(error))?)
    }

    pub async fn get_transcript_search_status(
        &self,
        signal: Option<&CancellationToken>,
    ) -> Result<TranscriptSearchStatusResponse, GarconClientError> {
        let phase = CliErrorPhase::ChatSearch;
        let value = self
            .request(
                phase,
                Method::GET,
                "/api/v1/chats/search/status",
                None,
                signal,
                Some(REQUEST_TIMEOUT),
            )
            .await?;
        Ok(
            parse_transcript_search_status_response(&value).map_err(|error| {
                response_error(phase, "server returned an invalid transcript search status")
                    .with_cause(error)
            })?,
        )
    }

    pub async fn rebuild_transcript_search(
        &self,
        signal: Option<&CancellationToken>,
    ) -> Result<TranscriptSearchRebuildResponse, GarconClientError> {
        let phase = CliErrorPhase::ChatSearch;
        one_shot_mutation(phase, signal, is_definitive_mutation_rejection, async {
            let value = self
                .request(
                    phase,
                    Method::POST,
                    "/api/v1/chats/search/rebuild",
                    None,
                    signal,
                    None,
                )
                .await?;
            Ok(
                parse_transcript_search_rebuild_response(&value).map_err(|error| {
                    response_error(
                        phase,
                        "server returned an invalid transcript search rebuild response",
                    )
                    .with_cause(error)
                })?,
            )
        })
        .await
    }

    pub async fn set_transcript_search_enabled(
        &self,
        enabled: bool,
        signal: Option<&CancellationToken>,
    ) -> Result<RemoteSettingsSnapshot, GarconClientError> {
        let phase = CliErrorPhase::ChatSearch;
        let invalid = || {
            response_error(
                phase,
                "server returned an invalid transcript search setting",
            )
        };
        one_shot_mutation(phase, signal, is_definitive_mutation_rejection, async {
            let body = json::Opaque::from(
                serde_json::json!({ "features": { "transcriptSearch": { "enabled": enabled } } }),
            );
            let value = self
                .request(
                    phase,
                    Method::PUT,
                    "/api/v1/app/settings",
                    Some(&body),
                    signal,
                    None,
                )
                .await?;
            let raw = &value["settings"];
            if value["success"] != true
                || raw["features"]["transcriptSearch"]["enabled"].as_bool() != Some(enabled)
            {
                return Err(invalid().into());
            }
            Ok(normalize_remote_settings_snapshot(raw)
                .map_err(|error| invalid().with_cause(error))?
                .filter(|value| value.features.transcript_search.enabled == enabled)
                .ok_or_else(invalid)?)
        })
        .await
    }

    pub async fn lookup_native_session(
        &self,
        request: &NativeSessionLookupRequest,
        signal: Option<&CancellationToken>,
    ) -> Result<ChatId, GarconClientError> {
        let phase = CliErrorPhase::NativeSessionLookup;
        let invalid = || {
            response_error(
                phase,
                "server returned an invalid native session lookup response",
            )
        };
        let mut body = serde_json::json!({
            "executorId": request.executor_id.as_deref().unwrap_or(&self.default_executor_id),
            "nativeSessionId": request.native_session_id,
        });
        if let Some(agent) = &request.agent {
            body["agent"] = Value::String(agent.as_str().to_owned());
        }
        let value = self
            .request(
                phase,
                Method::POST,
                "/api/v1/chats/lookup-native-session",
                Some(&body.into()),
                signal,
                Some(REQUEST_TIMEOUT),
            )
            .await?;
        Ok(parse_native_session_lookup_response(&value)
            .map_err(|error| invalid().with_cause(error))?
            .chat_id)
    }
}

fn response_error(phase: CliErrorPhase, message: &str) -> CliError {
    CliError::new(phase, message, CliExitCode::ConnectionFailure)
}
