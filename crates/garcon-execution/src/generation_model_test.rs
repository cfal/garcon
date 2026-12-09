//! Tests the configured model of one generation target, such as chat titles or
//! commit messages.

use std::error::Error;

use garcon_base::{
    domain_error::{DomainError, as_domain_error},
    executor_disconnect::{as_agent_call_error, as_agent_integration_error},
    log::{Logger, create_logger},
};
use garcon_contract::{
    error_codes::ErrorCode,
    generation_test_contracts::{
        GenerationModelTestRequest, GenerationModelTestResponse, GenerationTestTarget,
        generation_model_test_configuration_key,
    },
};
use garcon_interface::errors::{
    AgentDeliveryOutcome, AgentIntegrationErrorCode, is_unsupported_single_query_thinking_mode,
};
use garcon_js::{Number, math_round, performance_now_ms, trim};
use serde_json::Value;
use tokio_util::sync::CancellationToken;

use crate::{
    generation_config_source::resolve_generation_context_for_selection,
    generation_effective::{
        EffectiveGenerationConfig, GenerationConfigSource, resolve_effective_generation_config,
    },
    generation_limits::{
        GENERATION_PROVIDER_TIMEOUT_MS, create_generation_request_signal,
        is_generation_timeout_error,
    },
    generation_services::{GenerationServices, query_options},
    types::ExecutionOperationResult,
};

const GENERATION_TEST_PROMPT: &str = "Reply with exactly OK. Do not use tools.";

#[derive(Debug, thiserror::Error)]
#[error(transparent)]
pub struct GenerationModelTestError(pub DomainError);

impl GenerationModelTestError {
    fn new(code: ErrorCode, message: &str, status: u16, retryable: bool) -> Self {
        Self(DomainError::new(code, message, status, retryable))
    }
}

fn classify(error: Box<dyn Error>) -> GenerationModelTestError {
    let error = match error.downcast::<GenerationModelTestError>() {
        Ok(error) => return *error,
        Err(error) => error,
    };
    let (code, message, status, retryable) = if as_domain_error(error.as_ref())
        .is_some_and(|error| error.code == ErrorCode::EXECUTOR_UNAVAILABLE)
        || as_agent_call_error(error.as_ref()).is_some_and(|error| {
            error.outcome == AgentDeliveryOutcome::NotDispatched
                && matches!(
                    error.code,
                    AgentIntegrationErrorCode::UNAVAILABLE
                        | AgentIntegrationErrorCode::EXECUTOR_BUSY
                )
        }) {
        (
            ErrorCode::GENERATION_TEST_UNAVAILABLE,
            "The selected executor is unavailable.",
            503,
            true,
        )
    } else if as_agent_integration_error(error.as_ref())
        .is_some_and(is_unsupported_single_query_thinking_mode)
    {
        (
            ErrorCode::GENERATION_TEST_UNSUPPORTED_EFFORT,
            "This agent cannot use the selected effort for one-shot generation.",
            422,
            false,
        )
    } else if is_generation_timeout_error(error.as_ref()) {
        (
            ErrorCode::GENERATION_TEST_TIMEOUT,
            "The model test timed out.",
            504,
            true,
        )
    } else {
        (
            ErrorCode::GENERATION_TEST_FAILED,
            "Model test failed. Check the provider, model, protocol, and effort.",
            502,
            true,
        )
    };
    GenerationModelTestError(DomainError::new(code, message, status, retryable).with_cause(error))
}

fn configuration_key(value: &Value) -> String {
    generation_model_test_configuration_key(&value.as_object().cloned().unwrap_or_default())
}

fn target_key(target: GenerationTestTarget) -> &'static str {
    match target {
        GenerationTestTarget::ChatTitle => "chatTitle",
        GenerationTestTarget::AgentSwitchCompaction => "agentSwitchCompaction",
        GenerationTestTarget::CommitMessage => "commitMessage",
        GenerationTestTarget::PromptRefinement => "promptRefinement",
    }
}

fn changed_configuration() -> GenerationModelTestError {
    GenerationModelTestError::new(
        ErrorCode::GENERATION_TEST_CONFIGURATION_CHANGED,
        "Generation settings changed before the test started.",
        409,
        false,
    )
}

pub async fn test_generation_model(
    input: &GenerationModelTestRequest,
    services: &GenerationServices,
    external: Option<&CancellationToken>,
) -> Result<GenerationModelTestResponse, GenerationModelTestError> {
    let started = performance_now_ms();
    let signal = create_generation_request_signal(external, GENERATION_PROVIDER_TIMEOUT_MS);
    let target = target_key(input.target);
    let ui = services.settings.ui_settings();
    let persisted = &ui[target];
    let persisted_key = configuration_key(persisted);
    let mut selection = None;
    let outcome: ExecutionOperationResult<()> = async {
        let context = resolve_generation_context_for_selection(
            services.discovery.clone(),
            persisted,
            Some(&signal),
        )
        .await?;
        let config = selection.insert(resolve_effective_generation_config(persisted, &context)?);

        if configuration_key(&services.settings.ui_settings()[target]) != persisted_key {
            return Err(changed_configuration().into());
        }
        if config.agent_id.is_empty()
            || config.model.is_empty()
            || (config.source == GenerationConfigSource::Auto && !config.enabled)
        {
            return Err(GenerationModelTestError::new(
                ErrorCode::GENERATION_TEST_UNAVAILABLE,
                "No generation model is configured or ready.",
                409,
                false,
            )
            .into());
        }
        if configuration_key(&serde_json::to_value(&*config)?) != input.configuration_key {
            return Err(changed_configuration().into());
        }
        if input.target == GenerationTestTarget::PromptRefinement
            && services
                .query
                .runs_tools_without_permission(&config.agent_id, &config.executor_id)
        {
            return Err(GenerationModelTestError::new(
                ErrorCode::GENERATION_TEST_UNSAFE_AGENT,
                "This agent cannot safely refine untrusted prompt text.",
                422,
                false,
            )
            .into());
        }
        signal.check()?;
        let output = services
            .query
            .run(GENERATION_TEST_PROMPT, &query_options(config, &signal))
            .await?;
        if trim(&output).is_empty() {
            return Err(GenerationModelTestError::new(
                ErrorCode::GENERATION_TEST_EMPTY_RESPONSE,
                "The model returned an empty response.",
                502,
                true,
            )
            .into());
        }
        Ok(())
    }
    .await;
    let duration_ms = Number(math_round(performance_now_ms() - started));
    let logger = create_logger("settings:generation-model-test");
    let diagnostic = |selection: Option<&EffectiveGenerationConfig>, outcome: &str| {
        let (agent, model, thinking) =
            selection.map_or(("unresolved", "unresolved", "none"), |selection| {
                (
                    selection.agent_id.as_str(),
                    selection.model.as_str(),
                    selection.thinking_mode.as_str(),
                )
            });
        format!(
            "target={target} agentId={agent} model={model} thinkingMode={thinking} durationMs={duration_ms} outcome={outcome}"
        )
    };
    match outcome {
        Ok(()) => {
            logger.info(&format!(
                "generation model test completed {}",
                diagnostic(selection.as_ref(), "success")
            ));
            Ok(GenerationModelTestResponse {
                success: true,
                target: input.target,
                duration_ms,
            })
        }
        Err(error) => {
            let failure = classify(error);
            let outcome = failure
                .0
                .code
                .as_str()
                .to_lowercase()
                .replace("generation_test_", "")
                .replace('_', "-");
            logger.warn(&format!(
                "generation model test failed {}",
                diagnostic(selection.as_ref(), &outcome)
            ));
            Err(failure)
        }
    }
}
