//! Executor configuration and provider assignments.

use garcon_contract::executors::{
    CreateExecutorRequest, ExecutorConnection, UpdateExecutorRequest, is_remote_executor_id,
    parse_executor_connection,
};
use garcon_js::{encode_uri_component, json};
use http::Method;
use tokio_util::sync::CancellationToken;

use crate::{
    errors::CliErrorPhase,
    executor_responses::{
        ExecutorListingEntry, ExecutorProvider, executor_providers, executor_response_error,
        executor_snapshots,
    },
};

use super::{GarconClient, GarconClientError, REQUEST_TIMEOUT};

fn executor_request_body(value: &impl serde::Serialize) -> Result<json::Opaque, GarconClientError> {
    let map_error = |error| executor_response_error().with_cause(error);
    let bytes = serde_json::to_vec(value).map_err(map_error)?;
    Ok(json::from_slice(&bytes).map_err(map_error)?)
}

impl GarconClient {
    pub async fn list_executors(
        &self,
        signal: Option<&CancellationToken>,
    ) -> Result<Vec<ExecutorListingEntry>, GarconClientError> {
        let value = self
            .request(
                CliErrorPhase::Executors,
                Method::GET,
                "/api/v1/executors",
                None,
                signal,
                Some(REQUEST_TIMEOUT),
            )
            .await?;
        Ok(executor_snapshots(&value)?)
    }

    pub async fn create_executor(
        &self,
        request: &CreateExecutorRequest,
        signal: Option<&CancellationToken>,
    ) -> Result<String, GarconClientError> {
        let body = executor_request_body(request)?;
        let value = self
            .request(
                CliErrorPhase::Executors,
                Method::POST,
                "/api/v1/executors",
                Some(&body),
                signal,
                Some(REQUEST_TIMEOUT),
            )
            .await?;
        if parse_executor_connection(&value).is_none() {
            return Err(executor_response_error().into());
        }
        Ok(value["id"]
            .as_str()
            .filter(|_| is_remote_executor_id(&value["id"]))
            .ok_or_else(executor_response_error)?
            .into())
    }

    pub async fn update_executor(
        &self,
        id: &str,
        request: &UpdateExecutorRequest,
        signal: Option<&CancellationToken>,
    ) -> Result<Vec<ExecutorListingEntry>, GarconClientError> {
        let body = executor_request_body(request)?;
        let id = encode_uri_component(id);
        let value = self
            .request(
                CliErrorPhase::Executors,
                Method::PATCH,
                &format!("/api/v1/executors/{id}"),
                Some(&body),
                signal,
                Some(REQUEST_TIMEOUT),
            )
            .await?;
        Ok(executor_snapshots(&value)?)
    }

    pub async fn delete_executor(
        &self,
        id: &str,
        signal: Option<&CancellationToken>,
    ) -> Result<Vec<ExecutorListingEntry>, GarconClientError> {
        let id = encode_uri_component(id);
        let value = self
            .request(
                CliErrorPhase::Executors,
                Method::DELETE,
                &format!("/api/v1/executors/{id}"),
                None,
                signal,
                Some(REQUEST_TIMEOUT),
            )
            .await?;
        Ok(executor_snapshots(&value)?)
    }

    pub async fn get_executor_connection(
        &self,
        id: &str,
        signal: Option<&CancellationToken>,
    ) -> Result<ExecutorConnection, GarconClientError> {
        let id = encode_uri_component(id);
        let value = self
            .request(
                CliErrorPhase::Executors,
                Method::GET,
                &format!("/api/v1/executors/{id}/connection"),
                None,
                signal,
                Some(REQUEST_TIMEOUT),
            )
            .await?;
        Ok(parse_executor_connection(&value).ok_or_else(executor_response_error)?)
    }

    pub async fn get_executor_providers(
        &self,
        signal: Option<&CancellationToken>,
    ) -> Result<Vec<ExecutorProvider>, GarconClientError> {
        let value = self
            .request(
                CliErrorPhase::Executors,
                Method::GET,
                "/api/v1/api-provider-assignments",
                None,
                signal,
                Some(REQUEST_TIMEOUT),
            )
            .await?;
        Ok(executor_providers(&value)?)
    }

    pub async fn assign_executor_provider(
        &self,
        id: &str,
        provider_id: &str,
        signal: Option<&CancellationToken>,
    ) -> Result<Vec<ExecutorProvider>, GarconClientError> {
        self.executor_provider_assignment(Method::PUT, id, provider_id, signal)
            .await
    }

    pub async fn unassign_executor_provider(
        &self,
        id: &str,
        provider_id: &str,
        signal: Option<&CancellationToken>,
    ) -> Result<Vec<ExecutorProvider>, GarconClientError> {
        self.executor_provider_assignment(Method::DELETE, id, provider_id, signal)
            .await
    }

    async fn executor_provider_assignment(
        &self,
        method: Method,
        id: &str,
        provider_id: &str,
        signal: Option<&CancellationToken>,
    ) -> Result<Vec<ExecutorProvider>, GarconClientError> {
        let query = url::form_urlencoded::Serializer::new(String::new())
            .append_pair("executorId", id)
            .append_pair("apiProviderId", provider_id)
            .finish();
        let value = self
            .request(
                CliErrorPhase::Executors,
                method,
                &format!("/api/v1/api-provider-assignments?{query}"),
                None,
                signal,
                Some(REQUEST_TIMEOUT),
            )
            .await?;
        Ok(executor_providers(&value)?)
    }
}
