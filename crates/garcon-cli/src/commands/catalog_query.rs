use std::io::Write;

use garcon_contract::{
    api_providers::ApiProtocol,
    chat_modes::{is_permission_mode, is_thinking_mode},
    execution_defaults::{
        execution_defaults_for_agent, normalize_supported_permission_mode,
        normalize_supported_thinking_mode,
    },
    settings::CliExecutionSettings,
    strict_json,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

use crate::{
    args::connection_options::CliConnectionOptions,
    client::{GarconClient, GarconClientError},
    commands::catalog_selection::{
        require_catalog_agent, require_catalog_models, require_catalog_provider,
        resolve_catalog_model_selection,
    },
    errors::{
        CliError,
        CliErrorPhase::CatalogResolution,
        CliExitCode::{ConnectionFailure, InvalidArguments},
    },
    output::{CliOutput, catalog::format_catalog_query_result},
};

pub const LIST_RESOURCES: &[&str] = &[
    "agents",
    "prompts",
    "scripts",
    "providers",
    "endpoints",
    "models",
    "permissions",
    "reasoning-efforts",
];

#[derive(Debug, Serialize)]
#[serde(tag = "kind", rename = "list", rename_all = "camelCase")]
pub struct ListCliCommand {
    pub resource: String,
    #[serde(flatten)]
    pub connection: CliConnectionOptions,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub executor_id: Option<String>,
    pub json: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub agent_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub provider_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub endpoint_id: Option<String>,
}

fn catalog_error(message: impl Into<String>) -> CliError {
    CliError::new(CatalogResolution, message, InvalidArguments)
}

fn connection_error(message: impl Into<String>) -> CliError {
    CliError::new(CatalogResolution, message, ConnectionFailure)
}

fn field<'a>(value: &'a Value, key: &str) -> &'a str {
    value[key].as_str().unwrap_or_default()
}

#[derive(Deserialize)]
struct ProviderFields {
    id: String,
    #[serde(rename = "label")]
    _label: String,
    endpoints: Vec<EndpointFields>,
}

#[derive(Deserialize)]
struct EndpointFields {
    id: String,
    #[serde(rename = "protocol")]
    _protocol: ApiProtocol,
    #[serde(rename = "defaultModel")]
    _default_model: String,
    #[serde(rename = "supportsImages")]
    _supports_images: bool,
    #[serde(rename = "hasApiKey")]
    _has_api_key: bool,
}

fn catalog_providers(catalog: &Value) -> Result<&[Value], CliError> {
    let invalid = || connection_error("API provider catalog is invalid");
    let providers = catalog["catalog"]["apiProviders"]
        .as_array()
        .ok_or_else(invalid)?;
    for provider in providers {
        let fields: ProviderFields = strict_json::decode(provider).map_err(|_| invalid())?;
        if fields.id.is_empty()
            || fields
                .endpoints
                .iter()
                .any(|endpoint| endpoint.id.is_empty())
        {
            return Err(invalid());
        }
    }
    Ok(providers)
}

fn require_endpoint<'a>(provider: &'a Value, id: &str) -> Result<&'a Value, CliError> {
    let endpoints = provider["endpoints"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default();
    endpoints
        .iter()
        .find(|endpoint| endpoint["id"] == id)
        .ok_or_else(|| {
            let available = if endpoints.is_empty() {
                "none".into()
            } else {
                endpoints
                    .iter()
                    .map(|endpoint| field(endpoint, "id"))
                    .collect::<Vec<_>>()
                    .join(", ")
            };
            catalog_error(format!(
                "unknown endpoint {id} in provider {}; available endpoints: {available}",
                field(provider, "id")
            ))
        })
}

fn compatible(agent: &Value, endpoint: &Value) -> bool {
    agent["supportedProtocols"]
        .as_array()
        .is_some_and(|ids| ids.contains(&endpoint["protocol"]))
}

fn compatible_endpoints<'a>(provider: &'a Value, agent: Option<&Value>) -> Vec<&'a Value> {
    provider["endpoints"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|endpoint| {
            agent.is_none_or(|agent| {
                agent["acceptsApiProviderEndpoints"] == true && compatible(agent, endpoint)
            })
        })
        .collect()
}

fn require_compatible(
    provider: &Value,
    agent: Option<&Value>,
    endpoints: &[&Value],
) -> Result<(), CliError> {
    if let Some(agent) = agent
        && endpoints.is_empty()
    {
        return Err(catalog_error(format!(
            "provider {} has no endpoints compatible with agent {}",
            field(provider, "id"),
            field(agent, "id")
        )));
    }
    Ok(())
}

pub fn catalog_listing(
    command: &ListCliCommand,
    catalog: &Value,
    settings: Option<&CliExecutionSettings>,
) -> Result<Value, CliError> {
    let agent = command
        .agent_id
        .as_deref()
        .map(|id| require_catalog_agent(catalog, id))
        .transpose()?;
    let agent = agent.as_ref().map(|agent| agent.as_value());
    let require_agent = || {
        agent.ok_or_else(|| catalog_error(format!("list {} requires --agent", command.resource)))
    };
    let provider_id = command.provider_id.as_deref();
    let endpoint_id = command.endpoint_id.as_deref();
    let agent_id = agent.map(|agent| &agent["id"]);
    match command.resource.as_str() {
        "agents" => {
            let entries = catalog["catalog"]["agents"].as_array().into_iter().flatten().map(|entry| {
                let agent = require_catalog_agent(catalog, field(entry, "id"))?;
                let agent = agent.as_value();
                Ok(json!({"id":agent["id"], "label":agent["label"], "description":agent["description"], "defaultModel":agent["defaultModel"],
                    "executionPolicy":agent["executionPolicy"], "selectionLabel":agent["selectionLabel"], "acceptsApiProviders":agent["acceptsApiProviderEndpoints"],
                    "supportedProtocols":agent["supportedProtocols"], "permissions":agent["supportedPermissionModes"], "reasoningEfforts":agent["supportedThinkingModes"]}))
            }).collect::<Result<Vec<_>, CliError>>()?;
            Ok(json!({"agents":entries}))
        }
        "providers" => {
            let all = catalog_providers(catalog)?;
            let providers = if let Some(id) = provider_id {
                vec![require_catalog_provider(all, id)?]
            } else {
                all.iter().collect()
            };
            let mut rows = Vec::new();
            for provider in providers {
                let endpoints = compatible_endpoints(provider, agent);
                if provider_id.is_some() {
                    require_compatible(provider, agent, &endpoints)?;
                }
                if !endpoints.is_empty() || agent.is_none() {
                    rows.push(json!({"id":provider["id"], "label":provider["label"], "endpoints":endpoints.iter().map(|endpoint| &endpoint["id"]).collect::<Vec<_>>()}));
                }
            }
            Ok(json!({"agentId":agent_id, "providers":rows}))
        }
        "endpoints" => {
            let id =
                provider_id.ok_or_else(|| catalog_error("list endpoints requires --provider"))?;
            let provider = require_catalog_provider(catalog_providers(catalog)?, id)?;
            let mut endpoints = compatible_endpoints(provider, agent);
            require_compatible(provider, agent, &endpoints)?;
            if let Some(id) = endpoint_id {
                let endpoint = require_endpoint(provider, id)?;
                if let Some(agent) = agent
                    && !endpoints.contains(&endpoint)
                {
                    return Err(catalog_error(format!(
                        "endpoint {id} is not compatible with agent {}",
                        field(agent, "id")
                    )));
                }
                endpoints = vec![endpoint];
            }
            let rows = endpoints.iter().map(|endpoint| json!({"providerId":provider["id"], "id":endpoint["id"], "protocol":endpoint["protocol"],
                "defaultModel":endpoint["defaultModel"], "supportsImages":endpoint["supportsImages"], "hasApiKey":endpoint["hasApiKey"]})).collect::<Vec<_>>();
            Ok(json!({"agentId":agent_id, "endpoints":rows}))
        }
        "models" => {
            let agent = require_agent()?;
            let provider_id = if let Some(id) = provider_id {
                let provider = require_catalog_provider(catalog_providers(catalog)?, id)?;
                let agent_id = field(agent, "id");
                if agent["acceptsApiProviderEndpoints"] != true {
                    return Err(catalog_error(format!(
                        "agent {agent_id} does not accept API provider endpoints"
                    )));
                }
                if let Some(id) = endpoint_id
                    && !compatible(agent, require_endpoint(provider, id)?)
                {
                    return Err(catalog_error(format!(
                        "endpoint {id} is not compatible with agent {agent_id}"
                    )));
                }
                Some(field(provider, "id"))
            } else {
                None
            };
            let models = require_catalog_models(agent)?.iter().filter(|model| provider_id.is_none_or(|id| model["apiProviderId"] == id)
                && endpoint_id.is_none_or(|id| model["endpointId"] == id)).map(|model| {
                let selection = resolve_catalog_model_selection(catalog, agent, model)?;
                Ok(json!({"value":model["value"], "label":model["label"], "rawModel":selection.model, "providerId":selection.api_provider_id,
                    "endpointId":selection.model_endpoint_id, "protocol":selection.model_protocol, "isDefault":model["value"] == agent["defaultModel"],
                    "supportsImages":model["supportsImages"].as_bool().unwrap_or(agent["supportsImages"] == true), "isLocal":model["isLocal"].as_bool().unwrap_or(false)}))
            }).collect::<Result<Vec<_>, CliError>>()?;
            Ok(
                json!({"agentId":agent["id"], "selectionLabel":agent["selectionLabel"], "defaultModel":agent["defaultModel"], "models":models}),
            )
        }
        "permissions" | "reasoning-efforts" => {
            let agent = require_agent()?;
            let settings = settings.ok_or_else(|| connection_error("settings were not loaded"))?;
            let defaults = execution_defaults_for_agent(
                Some(&settings.execution_defaults),
                field(agent, "id"),
            );
            if command.resource == "permissions" {
                let modes = &agent["supportedPermissionModes"];
                let supported = modes
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(is_permission_mode)
                    .collect::<Vec<_>>();
                let permission = normalize_supported_permission_mode(
                    &json!(defaults.permission_mode),
                    &supported,
                );
                Ok(
                    json!({"agentId":agent["id"], "defaultPermission":permission, "permissions":modes}),
                )
            } else {
                let modes = &agent["supportedThinkingModes"];
                let supported = modes
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(is_thinking_mode)
                    .collect::<Vec<_>>();
                let thinking =
                    normalize_supported_thinking_mode(&json!(defaults.thinking_mode), &supported);
                Ok(
                    json!({"agentId":agent["id"], "defaultReasoningEffort":thinking, "reasoningEfforts":modes}),
                )
            }
        }
        _ => Err(catalog_error("unknown catalog resource")),
    }
}

pub async fn run_catalog_query(
    command: &ListCliCommand,
    client: &GarconClient,
    output: &mut CliOutput<impl Write, impl Write>,
    signal: Option<&CancellationToken>,
) -> Result<(), GarconClientError> {
    let data = if matches!(command.resource.as_str(), "prompts" | "scripts") {
        client
            .get_preambles(crate::client::LibraryQuery::List(&command.resource), signal)
            .await?
    } else {
        let agent_id = if command.resource == "models" {
            command.agent_id.as_deref()
        } else {
            None
        };
        let (catalog, settings) = tokio::try_join!(biased;
            client.get_model_catalog(agent_id, signal, command.executor_id.as_deref()),
            async {
                if matches!(command.resource.as_str(), "permissions" | "reasoning-efforts") { client.get_settings(signal).await.map(Some) } else { Ok(None) }
            },
        )?;
        catalog_listing(command, &catalog, settings.as_ref())?
    };
    let text = format_catalog_query_result(&command.resource, &data, command.json)
        .map_err(|error| connection_error(error.to_string()).with_cause(error))?;
    output
        .result(&text)
        .map_err(|error| connection_error(error.to_string()).with_cause(error))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_listing_fields_and_preserves_provider_extensions() {
        let mut reply = json!({"catalog":{"apiProviders":[{
            "id":"provider","label":"","extension":42,"endpoints":[{
                "id":"endpoint","protocol":"anthropic-messages","defaultModel":"",
                "supportsImages":false,"hasApiKey":true
            }]
        }]}});
        assert_eq!(catalog_providers(&reply).unwrap()[0]["extension"], 42);
        for (key, bad) in [
            ("protocol", json!({"anthropic-messages":null})),
            ("defaultModel", Value::Null),
            ("id", json!("")),
            ("hasApiKey", json!(1)),
            ("supportsImages", json!("false")),
        ] {
            let mut invalid = reply.clone();
            invalid["catalog"]["apiProviders"][0]["endpoints"][0][key] = bad;
            assert!(catalog_providers(&invalid).is_err());
        }
        reply["catalog"]["apiProviders"][0]["id"] = json!("");
        assert!(catalog_providers(&reply).is_err());
    }
}
