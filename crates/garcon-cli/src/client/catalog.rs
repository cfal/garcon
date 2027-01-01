use garcon_contract::{
    chat_preamble_selection_contracts::ChatPreambleSelectionTargetResponse, js_safe_u64::JsSafeU64,
    settings::CliExecutionSettings, strict_json,
};
use http::Method;
use serde::{Deserialize, de::IgnoredAny};
use serde_json::Value;
use tokio_util::sync::CancellationToken;

use crate::errors::{CliError, CliErrorPhase, CliExitCode};

use super::{GarconClient, GarconClientError, REQUEST_TIMEOUT};

#[derive(Deserialize)]
struct ModelCatalogReply {
    #[serde(rename = "catalog")]
    _catalog: CatalogArrays,
}

#[derive(Deserialize)]
struct CatalogArrays {
    #[serde(rename = "agents")]
    _agents: Vec<IgnoredAny>,
    #[serde(rename = "apiProviders")]
    _api_providers: Vec<IgnoredAny>,
}

pub enum LibraryQuery<'a> {
    List(&'a str),
    Show(&'a str),
}

impl GarconClient {
    pub async fn expand_prompt(
        &self,
        request: &garcon_contract::preambles::ExpandPreambleRequest,
        signal: Option<&CancellationToken>,
    ) -> Result<garcon_contract::preambles::ExpandPreambleResponse, GarconClientError> {
        let invalid = || {
            CliError::new(
                CliErrorPhase::CatalogResolution,
                "Invalid prompt expansion",
                CliExitCode::ConnectionFailure,
            )
        };
        let body = serde_json::to_value(request)
            .map_err(|e| invalid().with_cause(e))?
            .into();
        let response: garcon_contract::preambles::ExpandPreambleResponse = self
            .request_json(
                invalid(),
                Method::POST,
                "/api/v1/preambles/expand",
                Some(&body),
                signal,
                Some(REQUEST_TIMEOUT),
            )
            .await
            .map_err(|err| match err {
                GarconClientError::Http(e) if matches!(e.status, 400 | 404 | 422) => {
                    GarconClientError::from(
                        crate::errors::argument_error(
                            e.response_error.as_ref().unwrap_or(&e.diagnostic.message),
                        )
                        .with_cause(GarconClientError::Http(e)),
                    )
                }
                other => other,
            })?;
        if !response.success {
            return Err(invalid().into());
        }
        Ok(response)
    }

    pub async fn chat_selection(
        &self,
        id: &str,
        signal: Option<&CancellationToken>,
    ) -> Result<ChatPreambleSelectionTargetResponse, GarconClientError> {
        let invalid = || {
            CliError::new(
                CliErrorPhase::ChatStatus,
                "Invalid chat prompt and script selection",
                CliExitCode::ConnectionFailure,
            )
        };
        let target: ChatPreambleSelectionTargetResponse = self
            .request_json(
                invalid(),
                Method::GET,
                &format!("/api/v1/chats/preambles?chatId={id}"),
                None,
                signal,
                Some(REQUEST_TIMEOUT),
            )
            .await?;
        if !target.success || target.chat_id != id {
            return Err(invalid().into());
        }
        Ok(target)
    }

    pub async fn get_settings(
        &self,
        signal: Option<&CancellationToken>,
    ) -> Result<CliExecutionSettings, GarconClientError> {
        let phase = CliErrorPhase::CatalogResolution;
        let value = self
            .request(
                phase,
                Method::GET,
                "/api/v1/app/settings",
                None,
                signal,
                Some(REQUEST_TIMEOUT),
            )
            .await?;
        serde_json::from_value(value).map_err(|error| {
            CliError::new(
                phase,
                "server returned invalid settings",
                CliExitCode::ConnectionFailure,
            )
            .with_cause(error)
            .into()
        })
    }

    pub async fn get_preambles(
        &self,
        query: LibraryQuery<'_>,
        signal: Option<&CancellationToken>,
    ) -> Result<Value, GarconClientError> {
        let phase = CliErrorPhase::CatalogResolution;
        let (key, value) = match query {
            LibraryQuery::List(resource) => ("view", resource),
            LibraryQuery::Show(name) => ("id", name),
        };
        let params = url::form_urlencoded::Serializer::new(String::new())
            .append_pair(key, value)
            .finish();
        let value = self
            .request(
                phase,
                Method::GET,
                &format!("/api/v1/preambles?{params}"),
                None,
                signal,
                Some(REQUEST_TIMEOUT),
            )
            .await
            .map_err(|err| match err {
                GarconClientError::Http(e)
                    if e.error_code.as_deref() == Some("PREAMBLE_NOT_FOUND") =>
                {
                    GarconClientError::from(crate::errors::argument_error(format!(
                        "{} See: garcon-cli list prompts, garcon-cli list scripts",
                        e.response_error.unwrap_or(e.diagnostic.message)
                    )))
                }
                other => other,
            })?;
        let valid = match query {
            LibraryQuery::List(resource) => value[resource]
                .as_array()
                .is_some_and(|rows| rows.iter().all(|row| row["id"].is_string())),
            LibraryQuery::Show(name) => {
                ["id", "alias"].iter().any(|key| {
                    value[*key]
                        .as_str()
                        .is_some_and(|s| s.eq_ignore_ascii_case(name))
                }) && value["updatedAt"].is_string()
            }
        };
        if !valid || strict_json::decode::<JsSafeU64>(&value["revision"]).is_err() {
            return Err(CliError::new(
                phase,
                "server returned an invalid prompt and script library",
                CliExitCode::ConnectionFailure,
            )
            .into());
        }
        Ok(value)
    }

    pub async fn get_model_catalog(
        &self,
        agent_id: Option<&str>,
        signal: Option<&CancellationToken>,
        executor_id: Option<&str>,
    ) -> Result<Value, GarconClientError> {
        let mut query = url::form_urlencoded::Serializer::new(String::new());
        if let Some(agent_id) = agent_id {
            query.append_pair("agent", agent_id);
        }
        query.append_pair(
            "executorId",
            executor_id.unwrap_or(&self.default_executor_id),
        );
        let route = format!("/api/v1/models?{}", query.finish());
        let value = self
            .request(
                CliErrorPhase::CatalogResolution,
                Method::GET,
                &route,
                None,
                signal,
                Some(REQUEST_TIMEOUT),
            )
            .await?;
        if strict_json::decode::<ModelCatalogReply>(&value).is_err() {
            return Err(CliError::new(
                CliErrorPhase::CatalogResolution,
                "server returned an invalid model catalog",
                CliExitCode::ConnectionFailure,
            )
            .into());
        }
        Ok(value)
    }
}

#[cfg(test)]
mod tests {
    use crate::client::fake_runtime::{FakeRuntime, Reply, failure};
    use crate::errors::{CliErrorPhase, CliExitCode};
    use serde_json::json;

    #[tokio::test]
    async fn requests_the_prompt_list_and_checks_the_envelope() {
        let mut runtime = FakeRuntime::start().await;
        let client = runtime.client().await;
        let reply = json!({"revision":2,"prompts":[{"id":"a","about":"First line"},{"id":"b","error":"Missing"}]});
        let (result, requests) = runtime
            .serve(
                [Reply::ok(reply.clone())],
                client.get_preambles(super::LibraryQuery::List("prompts"), None),
            )
            .await;
        assert_eq!(result.unwrap(), reply);
        assert_eq!(requests[0].target, "/api/v1/preambles?view=prompts");
        for invalid in [
            json!({"revision":9007199254740992_u64,"prompts":[]}),
            json!({"revision":1.5,"prompts":[]}),
            json!({"revision":1,"prompts":{}}),
            json!({"revision":1,"prompts":[["id"]]}),
            json!({"revision":1,"prompts":[{"id":1}]}),
        ] {
            let (result, _) = runtime
                .serve(
                    [Reply::ok(invalid)],
                    client.get_preambles(super::LibraryQuery::List("prompts"), None),
                )
                .await;
            assert_eq!(failure(result).2, CliExitCode::ConnectionFailure);
        }
    }

    #[tokio::test]
    async fn preserves_catalog_extensions_and_requires_both_arrays() {
        let mut runtime = FakeRuntime::start().await;
        let client = runtime.client().await;
        let reply =
            json!({"catalog":{"agents":[null],"apiProviders":[{"id":"p"}],"extra":1},"version":3});
        let (result, _) = runtime
            .serve(
                [Reply::ok(reply.clone())],
                client.get_model_catalog(None, None, None),
            )
            .await;
        assert_eq!(result.unwrap(), reply);
        for invalid in [
            json!({"catalog":{"agents":[]}}),
            json!({"catalog":{"agents":false,"apiProviders":[]}}),
            json!({"catalog":{"agents":[],"apiProviders":null}}),
            json!({"catalog":[[],[]]}),
            json!([{"agents":[],"apiProviders":[]}]),
        ] {
            let (result, _) = runtime
                .serve(
                    [Reply::ok(invalid)],
                    client.get_model_catalog(None, None, None),
                )
                .await;
            assert_eq!(
                failure(result),
                (
                    CliErrorPhase::CatalogResolution,
                    "server returned an invalid model catalog".into(),
                    CliExitCode::ConnectionFailure
                )
            );
        }
    }
}
