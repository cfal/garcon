use std::ffi::OsString;

use garcon_agents_common::execution::resolve_endpoint::ResolvedAgentEndpoint;
use garcon_contract::api_providers::ApiProtocol;
use garcon_interface::{errors::AgentIntegrationError, resources::ExecutorResult};
use indexmap::IndexMap;
use serde::Serialize;

use crate::{config::ClaudeConfig, model_context::resolve_claude_model};

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ClaudeEndpointRuntime {
    pub env_overrides: IndexMap<String, String>,
}

pub(crate) fn build_claude_endpoint_runtime(
    endpoint: &ResolvedAgentEndpoint,
) -> Result<Option<ClaudeEndpointRuntime>, AgentIntegrationError> {
    if endpoint.selection.protocol != ApiProtocol::AnthropicMessages {
        return Ok(None);
    }
    let mut env_overrides = IndexMap::new();
    env_overrides.insert(
        "ANTHROPIC_BASE_URL".into(),
        endpoint.selection.base_url.clone(),
    );
    if let Some(credential) = endpoint
        .credential
        .as_ref()
        .filter(|credential| !credential.is_empty())
    {
        env_overrides.insert("ANTHROPIC_AUTH_TOKEN".into(), credential.clone());
    }
    env_overrides.insert("ANTHROPIC_API_KEY".into(), String::new());
    env_overrides.insert(
        "CLAUDE_CODE_SUBAGENT_MODEL".into(),
        resolve_claude_model(&endpoint.selection.model)?.model,
    );
    env_overrides.insert("CLAUDE_CODE_SUBAGENT_MODEL_FORCE".into(), "1".into());
    Ok(Some(ClaudeEndpointRuntime { env_overrides }))
}

pub(crate) fn build_claude_host_environment(
    config: &ClaudeConfig,
) -> ExecutorResult<Option<IndexMap<String, String>>> {
    let environment: IndexMap<_, _> = [
        ("ANTHROPIC_API_KEY", config.anthropic_api_key()?),
        ("ANTHROPIC_BASE_URL", config.anthropic_base_url()?),
        ("CLAUDE_CONFIG_DIR", config.config_home_dir()?),
    ]
    .into_iter()
    .filter_map(|(key, value)| value.map(|value| (key.into(), value)))
    .collect();
    Ok((!environment.is_empty()).then_some(environment))
}

pub(crate) fn build_claude_process_environment(
    config: &ClaudeConfig,
) -> ExecutorResult<IndexMap<OsString, OsString>> {
    let mut environment: IndexMap<_, _> = std::env::vars_os()
        .filter(|(key, _)| key != "CLAUDECODE")
        .collect();
    environment.extend(
        build_claude_host_environment(config)?
            .into_iter()
            .flatten()
            .map(|(key, value)| (OsString::from(key), OsString::from(value))),
    );
    Ok(environment)
}

#[cfg(test)]
mod tests {
    use std::rc::Rc;

    use garcon_cases::{CaseError, replay, unknown};
    use garcon_contract::agent_execution::AgentEndpointSelection;
    use garcon_interface::host::AgentEnvironmentReader;
    use serde_json::json;

    use super::*;
    use crate::config::create_claude_config;

    struct HostEnvironment(Option<&'static str>);

    impl AgentEnvironmentReader for HostEnvironment {
        fn get(&self, name: &str) -> ExecutorResult<Option<String>> {
            Ok(self
                .0
                .filter(|_| name == "ANTHROPIC_API_KEY")
                .map(str::to_owned))
        }
    }

    #[test]
    fn does_not_force_a_subagent_model_for_ordinary_first_party_usage() {
        let config =
            create_claude_config(Rc::new(HostEnvironment(Some("synthetic-first-party-key"))));
        assert_eq!(
            build_claude_host_environment(&config).unwrap(),
            Some(IndexMap::from([(
                "ANTHROPIC_API_KEY".into(),
                "synthetic-first-party-key".into()
            )]))
        );
    }

    #[test]
    fn leaves_native_authentication_and_model_selection_unchanged_without_host_overrides() {
        let config = create_claude_config(Rc::new(HostEnvironment(None)));
        assert_eq!(build_claude_host_environment(&config).unwrap(), None);
    }

    #[test]
    fn recorded_endpoint_environment_matches() {
        replay(
            concat!(env!("CARGO_MANIFEST_DIR"), "/tests/cases/endpoint-runtime"),
            |function, args| {
                if function != "buildClaudeEndpointRuntime" {
                    return Err(CaseError::unhandled(function));
                }
                let endpoint = unknown(function, args.first())?;
                let selection = &endpoint["selection"];
                let protocol = if selection["protocol"] == "anthropic-messages" {
                    ApiProtocol::AnthropicMessages
                } else {
                    ApiProtocol::OpenAiCompatible
                };
                let endpoint = ResolvedAgentEndpoint {
                    selection: AgentEndpointSelection {
                        proxy: Default::default(),
                        api_provider_id: selection["apiProviderId"]
                            .as_str()
                            .unwrap_or_default()
                            .to_owned(),
                        endpoint_id: selection["endpointId"]
                            .as_str()
                            .unwrap_or_default()
                            .to_owned(),
                        provider_label: String::new(),
                        protocol,
                        base_url: selection["baseUrl"].as_str().unwrap_or_default().to_owned(),
                        model: selection["model"].as_str().unwrap_or_default().to_owned(),
                        is_local: selection["isLocal"] == true,
                        capabilities: None,
                        headers: IndexMap::new(),
                        credential: None,
                    },
                    credential: endpoint["credential"].as_str().map(str::to_owned),
                };
                Ok(match build_claude_endpoint_runtime(&endpoint) {
                    Ok(runtime) => serde_json::to_value(runtime).unwrap(),
                    Err(error) => json!({
                        "$":"error", "name":"AgentIntegrationError", "message":error.message,
                        "properties":{"code":error.code.as_str(),"retryable":error.retryable}
                    }),
                })
            },
        );
    }
}
