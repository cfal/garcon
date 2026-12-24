use garcon_contract::{
    chat_id::ChatId,
    chat_search::{
        ChatSearchRequest, ChatSearchResponse, TranscriptSearchRebuildResponse,
        TranscriptSearchStatusResponse,
    },
    native_session_lookup::{NativeSessionLookupRequest, NativeSessionLookupResponse},
    settings::CliSearchSettings,
    workspace_reads::{CHAT_SEARCH_PAGE_PATH, SearchTranscriptsPage, SearchTranscriptsRequest},
};
use garcon_js::json;
use http::Method;
use serde::Deserialize;
use serde_json::Value;
use tokio_util::sync::CancellationToken;

use crate::errors::{CliError, CliErrorPhase, CliExitCode};

use super::{
    GarconClient, GarconClientError, REQUEST_TIMEOUT, is_definitive_mutation_rejection,
    one_shot_mutation,
};

#[derive(Deserialize)]
struct SearchSettingsReply {
    success: bool,
    settings: CliSearchSettings,
}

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
        let page: SearchTranscriptsPage = self
            .request_json(
                invalid(),
                Method::POST,
                CHAT_SEARCH_PAGE_PATH,
                Some(&body),
                signal,
                Some(REQUEST_TIMEOUT),
            )
            .await?;
        page.search
            .validate_for(&request.index_request())
            .map_err(|error| invalid().with_cause(error))?;
        if page.metadata.len() > page.search.results.len()
            || page.metadata.iter().any(|entry| {
                !page
                    .search
                    .results
                    .iter()
                    .any(|hit| hit.chat_id == entry.chat_id.as_str())
            })
        {
            return Err(invalid().into());
        }
        Ok(page)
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
        let response: ChatSearchResponse = self
            .request_json(
                response_error(phase, message),
                Method::POST,
                "/api/v1/chats/search",
                Some(&body),
                signal,
                Some(REQUEST_TIMEOUT),
            )
            .await?;
        response
            .validate_for(request)
            .map_err(|error| response_error(phase, message).with_cause(error))?;
        Ok(response)
    }

    pub async fn get_transcript_search_status(
        &self,
        signal: Option<&CancellationToken>,
    ) -> Result<TranscriptSearchStatusResponse, GarconClientError> {
        self.request_json(
            response_error(
                CliErrorPhase::ChatSearch,
                "server returned an invalid transcript search status",
            ),
            Method::GET,
            "/api/v1/chats/search/status",
            None,
            signal,
            Some(REQUEST_TIMEOUT),
        )
        .await
    }

    pub async fn rebuild_transcript_search(
        &self,
        signal: Option<&CancellationToken>,
    ) -> Result<TranscriptSearchRebuildResponse, GarconClientError> {
        let phase = CliErrorPhase::ChatSearch;
        let invalid = || {
            response_error(
                phase,
                "server returned an invalid transcript search rebuild response",
            )
        };
        one_shot_mutation(phase, signal, is_definitive_mutation_rejection, async {
            let response: TranscriptSearchRebuildResponse = self
                .request_json(
                    invalid(),
                    Method::POST,
                    "/api/v1/chats/search/rebuild",
                    None,
                    signal,
                    None,
                )
                .await?;
            if !response.success {
                return Err(invalid().into());
            }
            Ok(response)
        })
        .await
    }

    pub async fn set_transcript_search_enabled(
        &self,
        enabled: bool,
        signal: Option<&CancellationToken>,
    ) -> Result<CliSearchSettings, GarconClientError> {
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
            if !value.is_object() {
                return Err(invalid().into());
            }
            let SearchSettingsReply { success, settings } =
                serde_json::from_value(value).map_err(|error| invalid().with_cause(error))?;
            if !success || settings.features.transcript_search.enabled != enabled {
                return Err(invalid().into());
            }
            Ok(settings)
        })
        .await
    }

    pub async fn lookup_native_session(
        &self,
        request: &NativeSessionLookupRequest,
        signal: Option<&CancellationToken>,
    ) -> Result<ChatId, GarconClientError> {
        let phase = CliErrorPhase::NativeSessionLookup;
        let invalid = response_error(
            phase,
            "server returned an invalid native session lookup response",
        );
        let mut body = serde_json::json!({
            "executorId": request.executor_id.as_deref().unwrap_or(&self.default_executor_id),
            "nativeSessionId": request.native_session_id,
        });
        if let Some(agent) = &request.agent {
            body["agent"] = Value::String(agent.as_str().to_owned());
        }
        let response: NativeSessionLookupResponse = self
            .request_json(
                invalid,
                Method::POST,
                "/api/v1/chats/lookup-native-session",
                Some(&body.into()),
                signal,
                Some(REQUEST_TIMEOUT),
            )
            .await?;
        Ok(response.chat_id)
    }
}

fn response_error(phase: CliErrorPhase, message: &str) -> CliError {
    CliError::new(phase, message, CliExitCode::ConnectionFailure)
}

#[cfg(test)]
mod tests;
