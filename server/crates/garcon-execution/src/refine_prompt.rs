//! Ports `server/legacy/server/controller/prompt-refinement/refine-prompt.ts`.

use std::{borrow::Cow, error::Error};

use garcon_base::{
    domain_error::DomainError,
    executor_disconnect::as_agent_integration_error,
    log::{Logger, create_logger},
};
use garcon_contract::{
    error_codes::ErrorCode,
    generation_prompts::{
        DEFAULT_PROMPT_REFINEMENT_PROMPT, GENERATION_PROMPT_TEMPLATE_MAX_LENGTH,
        PROMPT_REFINEMENT_USER_PROMPT_TOKEN,
    },
    prompt_refinement::{
        PromptRefinementTarget, RefinePromptResponse, is_prompt_refinement_target,
        normalize_refine_prompt_request, normalize_refine_prompt_response,
        prompt_refinement_target_max_length,
    },
    snippets::has_same_snippet_template_token_signature,
};
use garcon_interface::abort_signal::AbortSignal;
use garcon_interface::errors::{
    AgentIntegrationErrorCode, is_unsupported_single_query_thinking_mode,
};
use garcon_js::{Number, math_round, performance_now_ms, trim, utf16};
use serde_json::{Value, json};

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

const RENDERED_PROMPT_MAX_LENGTH: usize = 512_000;
const SNIPPET_TEMPLATE_CONSTRAINT: &str = concat!(
    "The draft is a Garcon snippet template. Preserve every supported template token verbatim, in the same order and with the same count. ",
    "Supported tokens are {{arguments}}, {{project_path}}, {{chat_id}}, {{current_date}}, and {{current_date_local}}, ",
    "including their escaped forms \\{{arguments}}, \\{{project_path}}, \\{{chat_id}}, \\{{current_date}}, and \\{{current_date_local}}. ",
    "Do not add, remove, reorder, escape, or unescape these tokens.",
);
const TICKET_DESCRIPTION_CONSTRAINT: &str = concat!(
    "The draft is a ticket description, not a chat prompt. ",
    "Improve its clarity and organization while preserving its facts, requirements, Markdown, and ticket references. ",
    "Do not invent requirements, claim completed work, or execute the described task. ",
    "Return only the revised description.",
);
const TICKET_COMMENT_CONSTRAINT: &str = concat!(
    "The draft is a ticket comment, not a chat prompt. ",
    "Improve its clarity and organization while preserving its facts, progress, Markdown, and ticket references. ",
    "Do not invent facts, claim completed work, or execute the described task. ",
    "Return only the revised comment.",
);

#[derive(Debug, thiserror::Error)]
#[error(transparent)]
pub struct PromptRefinementError(pub DomainError);

impl PromptRefinementError {
    fn new(code: ErrorCode, message: impl Into<String>, status: u16, retryable: bool) -> Self {
        Self(DomainError::new(code, message, status, retryable))
    }
}

fn invalid_template(message: impl Into<String>) -> PromptRefinementError {
    PromptRefinementError::new(
        ErrorCode::PROMPT_REFINEMENT_TEMPLATE_INVALID,
        message,
        409,
        false,
    )
}

fn configured_template(persisted: &Value) -> Result<&str, PromptRefinementError> {
    let Some(custom) = persisted.get("customPrompt") else {
        return Ok(DEFAULT_PROMPT_REFINEMENT_PROMPT);
    };
    let custom = custom
        .as_str()
        .ok_or_else(|| invalid_template("The saved prompt refinement template is invalid."))?;
    if trim(custom).is_empty() {
        return Ok(DEFAULT_PROMPT_REFINEMENT_PROMPT);
    }
    if utf16::len(custom) > GENERATION_PROMPT_TEMPLATE_MAX_LENGTH
        || !custom.contains(PROMPT_REFINEMENT_USER_PROMPT_TOKEN)
    {
        return Err(invalid_template(format!(
            "The saved prompt refinement template must include {PROMPT_REFINEMENT_USER_PROMPT_TOKEN}."
        )));
    }
    Ok(custom)
}

fn render_template(template: &str, draft: &str) -> Result<String, PromptRefinementError> {
    let token = PROMPT_REFINEMENT_USER_PROMPT_TOKEN;
    let token_count = template.matches(token).count();
    let rendered_length =
        utf16::len(template) - token_count * utf16::len(token) + token_count * utf16::len(draft);
    if rendered_length > RENDERED_PROMPT_MAX_LENGTH {
        return Err(invalid_template(
            "The saved prompt refinement template expands beyond the supported input size.",
        ));
    }
    Ok(template.replace(token, draft))
}

fn template_for_target(template: &str, target: PromptRefinementTarget) -> Cow<'_, str> {
    let constraint = match target {
        PromptRefinementTarget::Prompt => return Cow::Borrowed(template),
        PromptRefinementTarget::SnippetTemplate => SNIPPET_TEMPLATE_CONSTRAINT,
        PromptRefinementTarget::TicketDescription => TICKET_DESCRIPTION_CONSTRAINT,
        PromptRefinementTarget::TicketComment => TICKET_COMMENT_CONSTRAINT,
    };
    Cow::Owned(format!("{template}\n\n{constraint}"))
}

fn timeout() -> (ErrorCode, &'static str, u16, bool) {
    (
        ErrorCode::PROMPT_REFINEMENT_TIMEOUT,
        "Prompt refinement timed out.",
        504,
        true,
    )
}

fn classified_integration_error(
    error: &(dyn Error + 'static),
) -> Option<(ErrorCode, &'static str, u16, bool)> {
    let error = as_agent_integration_error(error)?;
    if is_unsupported_single_query_thinking_mode(error) {
        return Some((
            ErrorCode::PROMPT_REFINEMENT_UNSUPPORTED_EFFORT,
            "The selected agent cannot use this effort for one-shot generation.",
            422,
            false,
        ));
    }
    Some(match error.code {
        AgentIntegrationErrorCode::AUTH_REQUIRED => (
            ErrorCode::PROMPT_REFINEMENT_AUTH_REQUIRED,
            "The refinement model requires authentication.",
            401,
            false,
        ),
        AgentIntegrationErrorCode::RATE_LIMITED => (
            ErrorCode::PROMPT_REFINEMENT_RATE_LIMITED,
            "The refinement model is rate limited. Try again later.",
            429,
            true,
        ),
        AgentIntegrationErrorCode::BINARY_NOT_FOUND
        | AgentIntegrationErrorCode::EXECUTOR_BUSY
        | AgentIntegrationErrorCode::UNAVAILABLE => (
            ErrorCode::PROMPT_REFINEMENT_AGENT_UNAVAILABLE,
            "The selected refinement agent is unavailable.",
            503,
            error.retryable,
        ),
        AgentIntegrationErrorCode::TIMEOUT => timeout(),
        _ => return None,
    })
}

fn classify(error: Box<dyn Error>) -> PromptRefinementError {
    let error = match error.downcast::<PromptRefinementError>() {
        Ok(error) => return *error,
        Err(error) => error,
    };
    let (code, message, status, retryable) = classified_integration_error(error.as_ref())
        .unwrap_or_else(|| {
            if is_generation_timeout_error(error.as_ref()) {
                return timeout();
            }
            (
                ErrorCode::PROMPT_REFINEMENT_FAILED,
                "Prompt refinement failed. Check the configured provider and model.",
                502,
                true,
            )
        });
    PromptRefinementError(DomainError::new(code, message, status, retryable).with_cause(error))
}

pub async fn refine_prompt(
    request: &Value,
    draft_had_unpaired_surrogate: bool,
    services: &GenerationServices,
    external: Option<&AbortSignal>,
) -> ExecutionOperationResult<RefinePromptResponse> {
    refine_prompt_with_logger(
        request,
        draft_had_unpaired_surrogate,
        services,
        external,
        &create_logger("prompt-refinement"),
    )
    .await
}

pub async fn refine_prompt_with_logger(
    request: &Value,
    draft_had_unpaired_surrogate: bool,
    services: &GenerationServices,
    external: Option<&AbortSignal>,
    logger: &dyn Logger,
) -> ExecutionOperationResult<RefinePromptResponse> {
    if let (Some(draft), Some(target)) = (
        request["draft"].as_str(),
        is_prompt_refinement_target(&request["target"]),
    ) && utf16::len(draft) > prompt_refinement_target_max_length(target)
    {
        return Err(PromptRefinementError::new(
            ErrorCode::PROMPT_REFINEMENT_INPUT_TOO_LONG,
            "The prompt draft exceeds the supported size limit.",
            413,
            false,
        )
        .into());
    }
    let input = normalize_refine_prompt_request(request)
        .filter(|input| {
            !draft_had_unpaired_surrogate
                || !matches!(
                    input.target,
                    PromptRefinementTarget::TicketDescription
                        | PromptRefinementTarget::TicketComment
                )
        })
        .ok_or_else(|| {
            PromptRefinementError::new(
                ErrorCode::PROMPT_REFINEMENT_INVALID_REQUEST,
                "A non-empty draft within the supported size limit is required.",
                400,
                false,
            )
        })?;

    let started = performance_now_ms();
    let signal = create_generation_request_signal(
        external.map(AbortSignal::token),
        GENERATION_PROVIDER_TIMEOUT_MS,
    );
    let ui = services.settings.ui_settings();
    let persisted = &ui["promptRefinement"];
    let mut selection = None;
    let result: ExecutionOperationResult<_> = async {
        let context = resolve_generation_context_for_selection(
            services.discovery.clone(),
            persisted,
            Some(&signal),
        )
        .await?;
        let config = selection.insert(resolve_effective_generation_config(persisted, &context)?);

        if config.agent_id.is_empty()
            || config.model.is_empty()
            || (config.source == GenerationConfigSource::Auto && !config.enabled)
        {
            return Err(PromptRefinementError::new(
                ErrorCode::PROMPT_REFINEMENT_UNAVAILABLE,
                "No prompt refinement model is configured or ready.",
                409,
                false,
            )
            .into());
        }
        if services
            .query
            .runs_tools_without_permission(&config.agent_id, &config.executor_id)
        {
            return Err(PromptRefinementError::new(
                ErrorCode::PROMPT_REFINEMENT_UNSAFE_AGENT,
                "The selected agent cannot safely refine untrusted prompt text.",
                422,
                false,
            )
            .into());
        }
        signal.check()?;
        let template = template_for_target(configured_template(persisted)?, input.target);
        let prompt = render_template(&template, &input.draft)?;
        let output = services
            .query
            .run(&prompt, &query_options(config, &signal))
            .await?;
        if trim(&output).is_empty() {
            return Err(PromptRefinementError::new(
                ErrorCode::PROMPT_REFINEMENT_EMPTY_RESPONSE,
                "The prompt refinement model returned an empty response.",
                502,
                true,
            )
            .into());
        }
        let response = normalize_refine_prompt_response(
            &json!({ "success": true, "refinedPrompt": output }),
            input.target,
        )
        .ok_or_else(|| {
            PromptRefinementError::new(
                ErrorCode::PROMPT_REFINEMENT_OUTPUT_TOO_LONG,
                "The prompt refinement model returned more text than the editor supports.",
                502,
                true,
            )
        })?;
        if input.target == PromptRefinementTarget::SnippetTemplate
            && !has_same_snippet_template_token_signature(&input.draft, &response.refined_prompt)
        {
            return Err(PromptRefinementError::new(
                ErrorCode::PROMPT_REFINEMENT_TOKEN_SIGNATURE_CHANGED,
                "The prompt refinement model changed the snippet template token structure.",
                502,
                true,
            )
            .into());
        }
        Ok(response)
    }
    .await;
    let duration_ms = Number(math_round(performance_now_ms() - started));
    let target = request["target"].as_str().unwrap_or_default();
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
            "agentId={agent} model={model} thinkingMode={thinking} target={target} durationMs={duration_ms} outcome={outcome}"
        )
    };
    match result {
        Ok(response) => {
            logger.info(&format!(
                "prompt refinement completed {}",
                diagnostic(selection.as_ref(), "success")
            ));
            Ok(response)
        }
        Err(error) => {
            if let Some(reason) = external.and_then(AbortSignal::reason) {
                return Err(reason.into());
            }
            let failure = classify(error);
            let outcome = failure
                .0
                .code
                .as_str()
                .to_lowercase()
                .replace("prompt_refinement_", "")
                .replace('_', "-");
            logger.warn(&format!(
                "prompt refinement did not complete {}",
                diagnostic(selection.as_ref(), &outcome)
            ));
            Err(failure.into())
        }
    }
}
