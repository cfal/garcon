//! Reads of the catalogs a command resolves against: settings, preambles and
//! the model catalog.

use garcon_contract::{
    preambles::{PreamblesSnapshot, normalize_preambles_snapshot},
    settings::{RemoteSettingsSnapshot, normalize_remote_settings_snapshot},
};
use http::Method;
use serde_json::Value;
use tokio_util::sync::CancellationToken;

use crate::errors::{CliError, CliErrorPhase, CliExitCode};

use super::{GarconClient, GarconClientError, REQUEST_TIMEOUT};

impl GarconClient {
    pub async fn get_settings(
        &self,
        signal: Option<&CancellationToken>,
    ) -> Result<RemoteSettingsSnapshot, GarconClientError> {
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
        normalize_remote_settings_snapshot(&value)
            .map_err(|error| {
                CliError::new(
                    CliErrorPhase::Submission,
                    error.to_string(),
                    CliExitCode::ConnectionFailure,
                )
                .with_cause(error)
            })?
            .ok_or_else(|| {
                CliError::new(
                    phase,
                    "server returned invalid settings",
                    CliExitCode::ConnectionFailure,
                )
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
        let catalog = value.get("catalog");
        if !catalog
            .and_then(|value| value.get("agents"))
            .is_some_and(Value::is_array)
            || !catalog
                .and_then(|value| value.get("apiProviders"))
                .is_some_and(Value::is_array)
        {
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
