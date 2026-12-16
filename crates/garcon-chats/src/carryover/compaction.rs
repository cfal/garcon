use std::{borrow::Cow, error::Error, rc::Rc, sync::Arc, time::Duration};

use async_trait::async_trait;
use garcon_base::{
    errors::abort_error,
    log::{Logger, create_logger},
};
use garcon_contract::{
    api_providers::ApiProtocol,
    chat_modes::ThinkingMode,
    chat_row_contracts::CHAT_ROW_CONTENT_MAX_BYTES,
    chat_types::ChatMessage,
    error_codes::ErrorCode,
    executors::ExecutorId,
    handoff_sizing::{AgentSwitchContextWindowTokens, DEFAULT_HANDOFF_CONTEXT_WINDOW_TOKENS},
    settings::{AgentSwitchCompactionUiSettings, GenerationSelectionUiSettings},
    transcript_seed::CARRYOVER_INJECTION_MAX_CHARS,
};
use garcon_interface::{
    diagnostics::{is_abort_error, is_timeout_error},
    errors::executor_disconnect::as_agent_call_error,
};
use garcon_interface::{
    domain_error::{DomainError, as_domain_error},
    errors::AgentIntegrationError,
};
use garcon_js::trim;
use tokio_util::sync::CancellationToken;

use crate::token_fitting::{
    budget::{COMPACTION_QUERY_ATTEMPTS, reduced_compaction_entry_budget},
    carryover::{
        CarryoverAssessment, CompactionDestination, CompactionPromptFit,
        CompactionPromptUnavailableReason,
    },
    client::TokenFitting,
};

use super::{check_signal, outcome::CarryOverOutcome};
use crate::generation_limits::{GENERATION_PROVIDER_TIMEOUT_MS, create_generation_request_signal};

const CARRYOVER_COMPACTION_TIMEOUT: Duration = Duration::from_secs(15 * 60);
pub const CARRYOVER_COMPACTION_STARTED_NOTICE: &str =
    "Compacting earlier chat history. This could take a while depending on the agent and model.";

const SUMMARY_OPEN: &str = "<summary>";
const SUMMARY_CLOSE: &str = "</summary>";

#[derive(Debug, Clone)]
pub struct CompactionSelection {
    pub executor_id: ExecutorId,
    pub agent_id: String,
    pub model: String,
    pub thinking_mode: ThinkingMode,
    pub api_provider_id: Option<String>,
    pub model_endpoint_id: Option<String>,
    pub model_protocol: Option<ApiProtocol>,
}

#[async_trait(?Send)]
pub trait CarryOverCompactionAgents {
    async fn resolve_compaction_selection(
        &self,
        selection: &GenerationSelectionUiSettings,
        signal: Option<&CancellationToken>,
    ) -> Result<Option<CompactionSelection>, Box<dyn Error>>;

    fn single_query_runs_tools_without_permission(&self, agent_id: &str, executor_id: &str)
    -> bool;

    async fn run_single_query_with_session_loss_retry(
        &self,
        prompt: &str,
        selection: &CompactionSelection,
        timeout_ms: u64,
        signal: Option<&CancellationToken>,
    ) -> Result<String, Box<dyn Error>>;
}

type CompactionSettings =
    dyn Fn() -> Result<Option<AgentSwitchCompactionUiSettings>, Box<dyn Error>>;
type CompactionStarted = dyn Fn(&str) -> Result<(), Box<dyn Error>>;
pub(crate) type CompactionStartedObserver<'a> = dyn Fn() -> Result<(), Box<dyn Error>> + 'a;

pub struct CarryOverCompactionDeps {
    pub agents: Rc<dyn CarryOverCompactionAgents>,
    pub fitting: Rc<dyn TokenFitting>,
    pub get_compaction_settings: Rc<CompactionSettings>,
    pub on_compaction_started: Option<Rc<CompactionStarted>>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum CarryOverCompactionOperation {
    AgentSwitch,
    FreshStart,
}

pub struct CarryOverCompactionInput<'a> {
    pub on_compaction_started: Option<&'a CompactionStartedObserver<'a>>,
    pub operation: CarryOverCompactionOperation,
    pub chat_id: &'a str,
    pub messages: Arc<Vec<ChatMessage>>,
    pub destination: CompactionDestination,
    pub signal: Option<&'a CancellationToken>,
}

#[async_trait(?Send)]
pub trait CarryOverCompaction {
    async fn plan_for(
        &self,
        input: CarryOverCompactionInput<'_>,
    ) -> Result<CarryOverOutcome, Box<dyn Error>>;
}

pub struct CarryOverCompactionService {
    deps: CarryOverCompactionDeps,
}

enum Selection {
    Disabled,
    Unresolved,
    Resolved {
        selection: CompactionSelection,
        context_window_tokens: AgentSwitchContextWindowTokens,
    },
}

impl CarryOverCompactionService {
    pub fn new(deps: CarryOverCompactionDeps) -> Self {
        Self { deps }
    }

    async fn selection(
        &self,
        signal: Option<&CancellationToken>,
    ) -> Result<Selection, Box<dyn Error>> {
        let Some(settings) = (self.deps.get_compaction_settings)()?
            .filter(|settings| settings.enabled == Some(true))
        else {
            return Ok(Selection::Disabled);
        };
        let selection_signal =
            create_generation_request_signal(signal, GENERATION_PROVIDER_TIMEOUT_MS);
        let selected = tokio::select! {
            biased;
            () = selection_signal.token().cancelled() => return Err(selection_signal.abort_error()),
            result = self.deps.agents.resolve_compaction_selection(
                &settings.selection, Some(selection_signal.token()),
            ) => result?,
        };
        let Some(selection) = selected
            .filter(|selection| !selection.agent_id.is_empty() && !selection.model.is_empty())
        else {
            return Ok(Selection::Unresolved);
        };
        Ok(Selection::Resolved {
            selection,
            context_window_tokens: settings
                .context_window_tokens
                .unwrap_or(DEFAULT_HANDOFF_CONTEXT_WINDOW_TOKENS),
        })
    }

    async fn plan(
        &self,
        input: &CarryOverCompactionInput<'_>,
    ) -> Result<CarryOverOutcome, Box<dyn Error>> {
        match self
            .deps
            .fitting
            .assess_carryover(Arc::clone(&input.messages), input.signal)
            .await
            .map_err(|error| compaction_work_failure(input, "assess-history", error))?
        {
            CarryoverAssessment::NoHistory => return Ok(CarryOverOutcome::NoHistory),
            CarryoverAssessment::Complete { context } => {
                return Ok(CarryOverOutcome::Complete { context });
            }
            CarryoverAssessment::NeedsCompaction => (),
        }

        let (selection, context_window_tokens) = match self.selection(input.signal).await {
            Ok(Selection::Resolved {
                selection,
                context_window_tokens,
            }) => (selection, context_window_tokens),
            Ok(Selection::Disabled) => return Err(compaction_required(input.operation).into()),
            Ok(Selection::Unresolved) => {
                return Err(compaction_unavailable(
                    input.operation,
                    "no generation-capable agent and model could be resolved",
                    DEFAULT_ADVICE,
                )
                .into());
            }
            Err(error) => {
                check_signal(input.signal)?;
                log_failure(input, None, "model-selection", error.as_ref());
                let reason = if is_timeout_error(error.as_ref()) {
                    "the configured model could not be resolved (The operation timed out.)"
                } else {
                    "the configured model could not be resolved"
                };
                return Err(compaction_unavailable(input.operation, reason, DEFAULT_ADVICE).into());
            }
        };
        if self
            .deps
            .agents
            .single_query_runs_tools_without_permission(&selection.agent_id, &selection.executor_id)
        {
            return Err(compaction_unavailable(
                input.operation,
                &format!(
                    "{} runs one-shot queries without a permission gate",
                    selection.agent_id
                ),
                DEFAULT_ADVICE,
            )
            .into());
        }

        let fit = |budget| {
            self.deps.fitting.fit_compaction_prompt(
                Arc::clone(&input.messages),
                input.destination.clone(),
                f64::from(context_window_tokens),
                budget,
                input.signal,
            )
        };
        let (first_prompt, first_budget) = match fit(None)
            .await
            .map_err(|error| compaction_work_failure(input, "fit-prompt", error))?
        {
            CompactionPromptFit::Fitted {
                prompt,
                entry_budget_tokens,
            } => (prompt, entry_budget_tokens.0),
            CompactionPromptFit::Unavailable { reason } => {
                return Err(compaction_prompt_unavailable(input.operation, reason).into());
            }
        };
        let mut first_prompt = Some(first_prompt);
        const QUERY_FAILURE: &str = "the compaction query could not be completed";
        let mut last_failure = Cow::Borrowed(QUERY_FAILURE);
        for attempt in 0..COMPACTION_QUERY_ATTEMPTS {
            check_signal(input.signal)?;
            let prompt = if let Some(prompt) = first_prompt.take() {
                if let Some(started) = input.on_compaction_started {
                    started()?;
                } else if let Some(started) = &self.deps.on_compaction_started {
                    started(input.chat_id)?;
                }
                prompt
            } else {
                match fit(Some(reduced_compaction_entry_budget(first_budget)))
                    .await
                    .map_err(|error| compaction_work_failure(input, "fit-reduced-prompt", error))?
                {
                    CompactionPromptFit::Fitted { prompt, .. } => prompt,
                    CompactionPromptFit::Unavailable { .. } => {
                        last_failure = Cow::Borrowed("the reduced compaction prompt does not fit");
                        break;
                    }
                }
            };
            let result = async {
                let raw = self
                    .deps
                    .agents
                    .run_single_query_with_session_loss_retry(
                        &prompt,
                        &selection,
                        u64::try_from(CARRYOVER_COMPACTION_TIMEOUT.as_millis()).unwrap_or(u64::MAX),
                        input.signal,
                    )
                    .await
                    .map_err(|error| ("provider-query", error))?;
                let summary = tokio::task::spawn_blocking(move || {
                    validate_compaction_summary(&raw).map(str::to_owned)
                })
                .await
                .map_err(|error| ("summary-worker", Box::new(error) as Box<dyn Error>))?
                .map_err(|error| ("summary-validation", Box::new(error) as Box<dyn Error>))?;
                let context = self
                    .deps
                    .fitting
                    .project_compacted_carryover(
                        Arc::clone(&input.messages),
                        summary.clone(),
                        input.signal,
                    )
                    .await
                    .map_err(|error| ("summary-projection", error))?;
                Ok(CarryOverOutcome::Compacted { context, summary })
            }
            .await;
            match result {
                Ok(outcome) => return Ok(outcome),
                Err((stage, error)) => {
                    check_signal(input.signal)?;
                    log_failure(
                        input,
                        Some((&selection, attempt + 1)),
                        stage,
                        error.as_ref(),
                    );
                    last_failure = if is_timeout_error(error.as_ref()) {
                        Cow::Borrowed("The operation timed out.")
                    } else {
                        error
                            .downcast_ref::<CompactionSummaryError>()
                            .map_or(Cow::Borrowed(QUERY_FAILURE), |summary| {
                                Cow::Owned(summary.to_string())
                            })
                    };
                }
            }
        }
        Err(compaction_failed(input.operation, &last_failure).into())
    }
}

fn log_failure(
    input: &CarryOverCompactionInput<'_>,
    query: Option<(&CompactionSelection, usize)>,
    stage: &str,
    error: &(dyn Error + 'static),
) {
    let operation = match input.operation {
        CarryOverCompactionOperation::AgentSwitch => "agent-switch",
        CarryOverCompactionOperation::FreshStart => "fresh-start",
    };
    let (provider, attempt) = query.map_or(("-", 0), |(selection, attempt)| {
        (selection.agent_id.as_str(), attempt)
    });
    let (class, code, status) = if let Some(error) = as_agent_call_error(error) {
        ("executor-call", error.code.as_str(), 0)
    } else if let Some(error) = error.downcast_ref::<AgentIntegrationError>() {
        ("provider", error.code.as_str(), 0)
    } else if let Some(error) = as_domain_error(error) {
        ("domain", error.code.as_str(), error.status)
    } else if let Some(error) = error.downcast_ref::<CompactionSummaryError>() {
        ("invalid-summary", error.code(), 0)
    } else if is_timeout_error(error) {
        ("timeout", "TIMEOUT", 0)
    } else {
        ("unexpected", "UNKNOWN", 0)
    };
    create_logger("chats:carryover-compaction").warn(&format!(
        "Compaction failed: operation={operation} stage={stage} provider={provider} chatId={} attempt={attempt} class={class} code={code} status={status}",
        input.chat_id,
    ));
}

fn compaction_work_failure(
    input: &CarryOverCompactionInput<'_>,
    stage: &str,
    error: Box<dyn Error>,
) -> Box<dyn Error> {
    if is_abort_error(error.as_ref()) {
        return abort_error();
    }
    log_failure(input, None, stage, error.as_ref());
    if let Some(domain) = as_domain_error(error.as_ref()) {
        let message = if domain.code == ErrorCode::TRANSCRIPT_WORK_BUSY {
            "Transcript compaction capacity is full. Try again later."
        } else {
            "Transcript compaction could not prepare history."
        };
        return DomainError::new(domain.code, message, domain.status, domain.retryable).into();
    }
    DomainError::new(
        ErrorCode::INTERNAL_ERROR,
        "Internal server error",
        500,
        true,
    )
    .into()
}

#[async_trait(?Send)]
impl CarryOverCompaction for CarryOverCompactionService {
    async fn plan_for(
        &self,
        input: CarryOverCompactionInput<'_>,
    ) -> Result<CarryOverOutcome, Box<dyn Error>> {
        let result = self.plan(&input).await;
        let messages = input.messages;
        tokio::task::spawn_blocking(move || drop(messages));
        result
    }
}

#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub enum CompactionSummaryError {
    #[error("Agent-switch compaction must return exactly one <summary> element")]
    Framing,
    #[error("Agent-switch compaction returned an empty <summary>")]
    Empty,
    #[error("Agent-switch compaction returned more than one <summary> element")]
    Multiple,
    #[error(
        "Agent-switch compaction returned a summary larger than {CHAT_ROW_CONTENT_MAX_BYTES} UTF-8 bytes"
    )]
    TooLarge,
}

impl CompactionSummaryError {
    fn code(&self) -> &'static str {
        match self {
            Self::Framing => "SUMMARY_FRAMING",
            Self::Empty => "SUMMARY_EMPTY",
            Self::Multiple => "SUMMARY_MULTIPLE",
            Self::TooLarge => "SUMMARY_TOO_LARGE",
        }
    }
}

fn validate_compaction_summary(raw: &str) -> Result<&str, CompactionSummaryError> {
    let Some(inner) = trim(raw)
        .strip_prefix(SUMMARY_OPEN)
        .and_then(|tail| tail.strip_suffix(SUMMARY_CLOSE))
    else {
        return Err(CompactionSummaryError::Framing);
    };
    let inner = trim(inner);
    if inner.is_empty() {
        return Err(CompactionSummaryError::Empty);
    }
    if inner.match_indices('<').any(|(index, _)| {
        let after_open = &inner[index + 1..];
        after_open
            .strip_prefix('/')
            .unwrap_or(after_open)
            .strip_prefix("summary")
            .and_then(|after_name| after_name.chars().next())
            .is_some_and(|character| {
                matches!(character, '/' | '>')
                    || trim(character.encode_utf8(&mut [0; 4])).is_empty()
            })
    }) {
        return Err(CompactionSummaryError::Multiple);
    }
    if inner.len() > CHAT_ROW_CONTENT_MAX_BYTES {
        return Err(CompactionSummaryError::TooLarge);
    }
    Ok(inner)
}

const DEFAULT_ADVICE: &str = "Choose a different compaction model in Settings.";

fn compaction_required(operation: CarryOverCompactionOperation) -> DomainError {
    use CarryOverCompactionOperation::*;
    DomainError::new(
        ErrorCode::CARRYOVER_COMPACTION_REQUIRED,
        match operation {
            AgentSwitch => {
                "This chat's history is too large to carry directly. Enable agent-switch compaction in Settings to switch agents during long chats."
            }
            FreshStart => {
                "This chat's history is too large to carry directly. Enable agent-switch compaction in Settings to restart long chats with their history."
            }
        },
        422,
        false,
    )
}

fn compaction_prompt_unavailable(
    operation: CarryOverCompactionOperation,
    reason: CompactionPromptUnavailableReason,
) -> DomainError {
    use CompactionPromptUnavailableReason::*;
    let reason = match reason {
        RecentTurnsFillCarryover => format!(
            "the most recent turns already fill the {CARRYOVER_INJECTION_MAX_CHARS} character carryover limit"
        ),
        HistoryInsideRecentTurns => {
            return compaction_unavailable(
                operation,
                "the complete history is inside the newest-three-turn verbatim spine and exceeds the 100,000 estimated-token uncompacted carry limit",
                match operation {
                    CarryOverCompactionOperation::AgentSwitch => {
                        "Continue with the current agent or start a new chat."
                    }
                    CarryOverCompactionOperation::FreshStart => "Start a new chat to continue.",
                },
            );
        }
        RecentTurnsUnprojectable => "the protected recent history could not be projected".into(),
        PromptExceedsWindow => "the compaction prompt does not fit the configured window".into(),
    };
    compaction_unavailable(operation, &reason, DEFAULT_ADVICE)
}

fn did_not_start(operation: CarryOverCompactionOperation) -> &'static str {
    match operation {
        CarryOverCompactionOperation::AgentSwitch => "The agent switch was not performed.",
        CarryOverCompactionOperation::FreshStart => "No fresh agent session was started.",
    }
}

fn compaction_unavailable(
    operation: CarryOverCompactionOperation,
    reason: &str,
    advice: &str,
) -> DomainError {
    let outcome = did_not_start(operation);
    DomainError::new(
        ErrorCode::CARRYOVER_COMPACTION_UNAVAILABLE,
        format!("Agent-switch compaction is unavailable: {reason}. {outcome} {advice}"),
        422,
        false,
    )
}

fn compaction_failed(operation: CarryOverCompactionOperation, reason: &str) -> DomainError {
    let outcome = did_not_start(operation);
    DomainError::new(
        ErrorCode::CARRYOVER_COMPACTION_FAILED,
        format!(
            "Agent-switch compaction failed after two attempts ({reason}). {outcome} Try again, reduce the configured context window, or choose a different compaction model in Settings."
        ),
        502,
        true,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::diagnostics::transcript_work_busy;
    use garcon_interface::diagnostics::error_metadata;

    #[test]
    fn erased_worker_overload_stays_retryable_service_unavailable() {
        let input = CarryOverCompactionInput {
            on_compaction_started: None,
            operation: CarryOverCompactionOperation::AgentSwitch,
            chat_id: "synthetic",
            messages: Arc::default(),
            destination: CompactionDestination {
                agent_id: "synthetic".into(),
                model: "synthetic".into(),
                prompt: None,
            },
            signal: None,
        };
        let busy = transcript_work_busy("Token fitting");
        assert_eq!(
            busy.to_string(),
            "Token fitting capacity is full. Try again later."
        );
        let metadata = error_metadata(busy.as_ref());
        assert_eq!(
            (metadata.name, metadata.code),
            ("DomainError", Some("TRANSCRIPT_WORK_BUSY"))
        );
        let error = compaction_work_failure(&input, "assess-history", busy);
        let domain = as_domain_error(error.as_ref()).unwrap();
        assert_eq!(
            (domain.code, domain.status, domain.retryable),
            (ErrorCode::TRANSCRIPT_WORK_BUSY, 503, true)
        );
        assert_eq!(
            domain.message,
            "Transcript compaction capacity is full. Try again later."
        );

        let error = compaction_work_failure(&input, "assess-history", "opaque".into());
        let domain = as_domain_error(error.as_ref()).unwrap();
        assert_eq!(
            (domain.code, domain.status),
            (ErrorCode::INTERNAL_ERROR, 500)
        );
    }

    #[test]
    fn validates_framing_before_size_and_keeps_the_exact_utf8_limit() {
        let content = "\u{1f642}".repeat(CHAT_ROW_CONTENT_MAX_BYTES / 4);
        let at_limit = format!("<summary>{content}</summary>");
        assert_eq!(validate_compaction_summary(&at_limit), Ok(content.as_str()));
        let too_large = format!("<summary>{content}x</summary>");
        assert_eq!(
            validate_compaction_summary(&too_large),
            Err(CompactionSummaryError::TooLarge)
        );
        let multiple = format!("<summary>{content}<summary/>x</summary>");
        assert_eq!(
            validate_compaction_summary(&multiple),
            Err(CompactionSummaryError::Multiple)
        );
        assert_eq!(
            validate_compaction_summary("<summary>valid \u{fffd}</summary>"),
            Ok("valid \u{fffd}")
        );
    }
}
