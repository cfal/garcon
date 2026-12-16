use garcon_contract::{
    preambles::{PreamblesSnapshot, normalize_preambles_snapshot},
    settings::CliExecutionSettings,
    strict_json,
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

impl GarconClient {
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
        signal: Option<&CancellationToken>,
    ) -> Result<PreamblesSnapshot, GarconClientError> {
        let phase = CliErrorPhase::CatalogResolution;
        let value = self
            .request(
                phase,
                Method::GET,
                "/api/v1/preambles",
                None,
                signal,
                Some(REQUEST_TIMEOUT),
            )
            .await?;
        normalize_preambles_snapshot(&value).ok_or_else(|| {
            CliError::new(
                phase,
                "server returned an invalid preamble catalog",
                CliExitCode::ConnectionFailure,
            )
            .into()
        })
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
