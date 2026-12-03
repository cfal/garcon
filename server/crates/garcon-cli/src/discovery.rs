use std::{path::Path, time::Duration};

use garcon_contract::{cli_runtime_paths::RuntimeSelection, server_runtime::parse_cli_context};
use garcon_ipc::{Endpoint, Error, Generation, RuntimeKind};
use http::{HeaderMap, Method};
use tokio_util::sync::CancellationToken;

use crate::{
    errors::{CliError, CliErrorPhase, CliExitCode},
    ipc_http,
};

const CONTEXT_TIMEOUT: Duration = Duration::from_secs(10);

pub struct RuntimeConnection {
    pub(crate) endpoint: Endpoint,
    pub(crate) generation: Generation,
    pub(crate) instance_id: String,
    pub(crate) default_executor_id: String,
    pub(crate) workspace_name: Option<String>,
}

pub struct RuntimeDiscoveryOptions<'a> {
    pub config_dir: &'a str,
    pub runtime: RuntimeSelection,
    pub signal: Option<&'a CancellationToken>,
}

pub struct DiscoveredRuntime {
    pub connection: RuntimeConnection,
    pub runtime: RuntimeKind,
}

fn discovery_error(message: impl Into<String>) -> CliError {
    CliError::new(
        CliErrorPhase::Discovery,
        message,
        CliExitCode::ConnectionFailure,
    )
}

pub(crate) fn runtime_name(role: RuntimeKind) -> &'static str {
    match role {
        RuntimeKind::Controller => "controller",
        RuntimeKind::Executor => "executor",
    }
}

async fn present(root: &Path, role: RuntimeKind) -> Result<Option<Endpoint>, Error> {
    let endpoint = Endpoint::resolve(root, role).await?;
    Ok(endpoint.is_present().await?.then_some(endpoint))
}

async fn select(root: &Path, selection: RuntimeSelection) -> Result<Endpoint, CliError> {
    let error = |role, cause: Error| {
        discovery_error(format!("{} runtime: {cause}", runtime_name(role))).with_cause(cause)
    };
    let (controller, executor) = match selection {
        RuntimeSelection::Controller | RuntimeSelection::Executor => {
            let role = match selection {
                RuntimeSelection::Controller => RuntimeKind::Controller,
                _ => RuntimeKind::Executor,
            };
            return Endpoint::resolve(root, role)
                .await
                .map_err(|cause| error(role, cause));
        }
        RuntimeSelection::Auto => (RuntimeKind::Controller, RuntimeKind::Executor),
    };
    let (a, b) = tokio::join!(present(root, controller), present(root, executor));
    match (a, b) {
        (Ok(Some(_)), Ok(Some(_))) => Err(discovery_error(
            "both controller and executor endpoints are present; select --runtime controller or --runtime executor",
        )),
        (Ok(Some(endpoint)), Ok(None) | Err(Error::PathTooLong { .. }))
        | (Ok(None) | Err(Error::PathTooLong { .. }), Ok(Some(endpoint))) => Ok(endpoint),
        (Err(cause), _) => Err(error(controller, cause)),
        (_, Err(cause)) => Err(error(executor, cause)),
        (Ok(None), Ok(None)) => Err(discovery_error(
            "no controller or executor CLI endpoint is present; start the intended runtime",
        )),
    }
}

pub async fn discover_runtime(
    options: RuntimeDiscoveryOptions<'_>,
) -> Result<DiscoveredRuntime, CliError> {
    let interrupted = async {
        if let Some(signal) = options.signal {
            signal.cancelled().await
        } else {
            std::future::pending().await
        }
    };
    tokio::select! {
        biased;
        () = interrupted => Err(CliError::new(
            CliErrorPhase::Discovery, "terminal interrupted", CliExitCode::Interrupted,
        )),
        result = async {
            let endpoint = select(Path::new(options.config_dir), options.runtime).await?;
            let locator = endpoint.locator();
            let role = endpoint.role();
            let label = || format!("{} runtime at {locator}", runtime_name(role));
            tokio::time::timeout(CONTEXT_TIMEOUT, connect_runtime(endpoint))
                .await
                .map_err(|cause| discovery_error(format!("{}: CLI context timed out", label())).with_cause(cause))?
                .map(|connection| DiscoveredRuntime { connection, runtime: role })
                .map_err(|cause| discovery_error(format!("{}: {cause}. No fallback was attempted.", label())).with_cause(cause))
        } => result,
    }
}

async fn connect_runtime(
    endpoint: Endpoint,
) -> Result<RuntimeConnection, Box<dyn std::error::Error>> {
    let connected = endpoint.connect(None).await?;
    let generation = connected.generation;
    let response = ipc_http::send(
        connected.stream,
        Method::GET,
        "/api/v1/cli/context",
        HeaderMap::new(),
        None,
    )
    .await?;
    if !response.head.status().is_success() {
        let status = response.head.status();
        let text = response.text().await?;
        let value: serde_json::Value = garcon_js::json::from_str(&text).unwrap_or_default();
        let detail = value
            .get("error")
            .and_then(serde_json::Value::as_str)
            .map(|message| format!(": {message}"))
            .unwrap_or_default();
        return Err(format!("CLI context unavailable (HTTP {}){detail}", status.as_u16()).into());
    }
    let text = response.text().await?;
    let value: serde_json::Value = garcon_js::json::from_str(&text)?;
    if value.get("role").and_then(serde_json::Value::as_str) != Some(runtime_name(endpoint.role()))
        || value
            .get("endpointGeneration")
            .and_then(serde_json::Value::as_str)
            != Some(generation.to_string().as_str())
    {
        return Err("CLI context does not match the selected role and endpoint generation".into());
    }
    let context = parse_cli_context(&value)?;
    // Validate the fence at bootstrap, not after a command has begun.
    http::HeaderValue::from_str(&context.server_instance_id)?;
    Ok(RuntimeConnection {
        endpoint,
        generation,
        instance_id: context.server_instance_id,
        default_executor_id: context.default_executor_id,
        workspace_name: context.workspace_name,
    })
}
