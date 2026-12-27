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

const INHERITED_AUTHENTICATION: [&str; 4] = [
    "ANTHROPIC_AUTH_TOKEN",
    "ANTHROPIC_API_KEY",
    "CLAUDE_CODE_OAUTH_TOKEN",
    "ANTHROPIC_CUSTOM_HEADERS",
];

pub(crate) fn build_claude_endpoint_runtime(
    endpoint: &ResolvedAgentEndpoint,
) -> Result<Option<ClaudeEndpointRuntime>, AgentIntegrationError> {
    if endpoint.selection.protocol != ApiProtocol::AnthropicMessages {
        return Ok(None);
    }
    endpoint.reject_private_headers("Claude")?;
    let mut env_overrides = IndexMap::new();
    env_overrides.insert(
        "ANTHROPIC_BASE_URL".into(),
        endpoint.selection.base_url.clone(),
    );
    for inherited in INHERITED_AUTHENTICATION {
        env_overrides.insert(inherited.into(), String::new());
    }
    if let Some(credential) = endpoint
        .credential
        .as_ref()
        .filter(|credential| !credential.is_empty())
    {
        env_overrides.insert("ANTHROPIC_AUTH_TOKEN".into(), credential.clone());
    }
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
    use garcon_test_doubles::TestEnvironment;
    use serde_json::json;

    use super::*;
    use crate::config::create_claude_config;

    #[test]
    fn does_not_force_a_subagent_model_for_ordinary_first_party_usage() {
        let config = create_claude_config(Rc::new(TestEnvironment::new([(
            "ANTHROPIC_API_KEY",
            "synthetic-first-party-key",
        )])));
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
        let config = create_claude_config(Rc::new(TestEnvironment::default()));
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
                    private_headers: IndexMap::new(),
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

    #[test]
    fn a_keyless_custom_endpoint_never_inherits_the_executors_authentication() {
        let endpoint = ResolvedAgentEndpoint {
            selection: AgentEndpointSelection {
                proxy: Default::default(),
                api_provider_id: "synthetic".into(),
                endpoint_id: "synthetic_anthropic".into(),
                provider_label: String::new(),
                protocol: ApiProtocol::AnthropicMessages,
                base_url: "https://custom.synthetic.invalid".into(),
                model: "sonnet".into(),
                is_local: false,
                capabilities: None,
                headers: IndexMap::new(),
                credential: None,
            },
            credential: None,
            private_headers: IndexMap::new(),
        };
        let runtime = build_claude_endpoint_runtime(&endpoint).unwrap().unwrap();
        let inherited = [
            "ANTHROPIC_AUTH_TOKEN",
            "ANTHROPIC_API_KEY",
            "CLAUDE_CODE_OAUTH_TOKEN",
            "ANTHROPIC_CUSTOM_HEADERS",
        ]
        .map(|key| {
            (
                OsString::from(key),
                OsString::from("synthetic-inherited-canary"),
            )
        });
        let environment = crate::cli_environment::build_claude_cli_environment(
            "sonnet",
            inherited,
            runtime
                .env_overrides
                .into_iter()
                .map(|(key, value)| (OsString::from(key), OsString::from(value))),
        )
        .unwrap();
        assert!(
            environment
                .values()
                .all(|value| value != "synthetic-inherited-canary")
        );
        assert_eq!(
            environment[std::ffi::OsStr::new("ANTHROPIC_BASE_URL")],
            "https://custom.synthetic.invalid"
        );
    }
}
