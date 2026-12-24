use std::{
    cell::{Cell, RefCell},
    collections::VecDeque,
    error::Error,
    rc::Rc,
    sync::Arc,
    task::Poll,
    time::Duration,
};

use async_trait::async_trait;
use garcon_base::keyed_lock::LockAborted;
use garcon_chats::{
    carryover::{
        compaction::{
            CarryOverCompaction, CarryOverCompactionAgents, CarryOverCompactionDeps,
            CarryOverCompactionInput, CarryOverCompactionOperation, CarryOverCompactionService,
            CompactionSelection,
        },
        context::{CreateCarriedContextInput, create_carried_context},
        outcome::{CarryOverOutcome, resolve_carry_over_outcome},
        prepared_store::{PreparedCarryover, PreparedCarryoverStore, TakePreparedCarryover},
    },
    token_fitting::{
        carryover::{
            CarryoverAssessment, CompactionBudget, CompactionDestination, CompactionPrompt,
        },
        client::{TokenFitting, TokenFittingError},
    },
};
use garcon_contract::{
    chat_id::ChatId,
    chat_modes::ThinkingMode,
    chat_types::{AssistantMessage, ChatMessage},
    error_codes::ErrorCode,
    settings::{GenerationSelectionUiSettings, normalize_agent_switch_compaction_ui_settings},
    transcript_seed::{CarriedContext, RecentTranscript},
};
use garcon_interface::{
    domain_error::{DomainError, as_domain_error},
    model_discovery_error::ModelDiscoveryUnavailableError,
};
use garcon_js::json;
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

type Calls = Rc<RefCell<Vec<Value>>>;

struct Fitting {
    calls: Calls,
    has_history: bool,
    can_reduce: bool,
}

#[async_trait(?Send)]
impl TokenFitting for Fitting {
    async fn assess_carryover(
        &self,
        _: Arc<Vec<ChatMessage>>,
        _: Option<&CancellationToken>,
    ) -> Result<CarryoverAssessment, TokenFittingError> {
        self.calls.borrow_mut().push(json!(["assess"]));
        Ok(if self.has_history {
            CarryoverAssessment::NeedsCompaction
        } else {
            CarryoverAssessment::NoHistory
        })
    }

    async fn fit_compaction_prompt(
        &self,
        _: Arc<Vec<ChatMessage>>,
        _: CompactionDestination,
        window: f64,
        budget: CompactionBudget,
        _: Option<&CancellationToken>,
    ) -> Result<Option<CompactionPrompt>, TokenFittingError> {
        let maximum = budget.maximum_entry_tokens();
        self.calls.borrow_mut().push(json!([
            "fit",
            window as u32,
            maximum.map(|budget| budget as u32)
        ]));
        if maximum.is_some() && !self.can_reduce {
            return Ok(None);
        }
        let messages = [ChatMessage::Assistant(AssistantMessage {
            timestamp: "2026-01-01T00:00:00Z".into(),
            content: "recent".into(),
            questions: None,
        })];
        Ok(Some(CompactionPrompt {
            prompt: match budget {
                CompactionBudget::Initial => "first",
                CompactionBudget::ReducedHistory(_) => "reduced",
                CompactionBudget::ShorterSummary => "shorter summary",
            }
            .into(),
            entry_budget_tokens: maximum.unwrap_or(101.0),
            recent: RecentTranscript::complete(&messages, 1_000).unwrap(),
        }))
    }
}

struct Agents {
    calls: Calls,
    uses_tools: bool,
    replies: RefCell<VecDeque<String>>,
    stalled_lookup: Option<Rc<RefCell<Option<CancellationToken>>>>,
    echo_prompt_on_failure: bool,
    query_timeout: Option<QueryTimeout>,
}

#[derive(Clone, Copy, Debug)]
enum QueryTimeout {
    Standard,
    Discovery,
}

#[async_trait(?Send)]
impl CarryOverCompactionAgents for Agents {
    async fn resolve_compaction_selection(
        &self,
        _: &GenerationSelectionUiSettings,
        signal: Option<&CancellationToken>,
    ) -> Result<Option<CompactionSelection>, Box<dyn Error>> {
        if let Some(seen) = &self.stalled_lookup {
            *seen.borrow_mut() = signal.cloned();
            return std::future::pending().await;
        }
        Ok(Some(CompactionSelection {
            executor_id: "local".into(),
            agent_id: "claude".into(),
            model: "haiku".into(),
            thinking_mode: ThinkingMode::None,
            api_provider_id: None,
            model_endpoint_id: None,
            model_protocol: None,
        }))
    }

    fn single_query_runs_tools_without_permission(
        &self,
        agent_id: &str,
        executor_id: &str,
    ) -> bool {
        self.calls
            .borrow_mut()
            .push(json!(["gate", agent_id, executor_id]));
        self.uses_tools
    }

    async fn run_single_query_with_session_loss_retry(
        &self,
        prompt: &str,
        _: &CompactionSelection,
        timeout_ms: u64,
        _: Option<&CancellationToken>,
    ) -> Result<String, Box<dyn Error>> {
        assert_eq!(timeout_ms, 900_000);
        self.calls
            .borrow_mut()
            .push(json!(["query", prompt, timeout_ms]));
        if let Some(timeout) = self.query_timeout {
            return Err(match timeout {
                QueryTimeout::Standard => garcon_base::errors::timeout_error(),
                QueryTimeout::Discovery => {
                    ModelDiscoveryUnavailableError::new("Synthetic discovery details", Vec::new())
                        .with_diagnostic("TimeoutError", "DISCOVERY_TIMEOUT")
                        .into()
                }
            });
        }
        if self.echo_prompt_on_failure {
            return Err(DomainError::new(
                ErrorCode::INTERNAL_ERROR,
                format!("synthetic-private-compaction-prompt: {prompt}"),
                502,
                true,
            )
            .with_cause(std::io::Error::other("synthetic-private-compaction-cause").into())
            .into());
        }
        self.replies
            .borrow_mut()
            .pop_front()
            .ok_or_else(|| "unexpected extra query".into())
    }
}

#[tokio::test]
async fn compaction_progress_permission_gate_and_retry_trace() {
    tokio::task::LocalSet::new()
        .run_until(check_compaction_trace())
        .await;
}

async fn check_compaction_trace() {
    let oracle: Vec<Value> = json::from_str(include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/carryover-compaction.json"
    )))
    .unwrap();
    let oversized = format!("<summary>{}</summary>", "x".repeat(65_537));
    let escaped = format!("<summary>{}</summary>", "&".repeat(50_000));
    let oversized_replies = [oversized.as_str(), escaped.as_str()];
    for probe in oracle {
        let name = probe["name"].as_str().unwrap().to_owned();
        let calls: Calls = Rc::default();
        let replies: &[&str] = match name.as_str() {
            "oversized" => &oversized_replies,
            "retry" => &[
                "unframed summary",
                "\u{feff}<summary>Objective & next step\nKeep spacing</summary>\u{00a0}",
            ],
            "failed" => &[
                "<summary>\u{00a0}</summary>",
                "<summary>first <summary\u{00a0}nested></summary>",
            ],
            "reduced-does-not-fit" => &["bad prompt output"],
            "no-history" | "disabled" | "unsafe" => &[],
            _ => panic!("unexpected original case {name}"),
        };
        let service = CarryOverCompactionService::new(CarryOverCompactionDeps {
            agents: Rc::new(Agents {
                calls: calls.clone(),
                uses_tools: name == "unsafe",
                stalled_lookup: None,
                echo_prompt_on_failure: false,
                query_timeout: None,
                replies: RefCell::new(replies.iter().map(|reply| (*reply).to_owned()).collect()),
            }),
            fitting: Rc::new(Fitting {
                calls: calls.clone(),
                has_history: name != "no-history",
                can_reduce: name != "reduced-does-not-fit",
            }),
            get_compaction_settings: {
                let calls = calls.clone();
                let enabled = name != "disabled";
                Rc::new(move || {
                    calls.borrow_mut().push(json!(["settings"]));
                    Ok(normalize_agent_switch_compaction_ui_settings(&json!({
                        "enabled": enabled, "agentId": "claude", "model": "haiku", "contextWindowTokens": 200_000,
                    })))
                })
            },
            on_compaction_started: Some({
                let calls = calls.clone();
                Rc::new(move |_| {
                    calls
                        .borrow_mut()
                        .push(json!(["unexpected-global-progress"]));
                    Ok(())
                })
            }),
        });
        let started = || {
            calls.borrow_mut().push(json!(["started"]));
            Ok(())
        };
        let outcome = service
            .plan_for(CarryOverCompactionInput {
                on_compaction_started: Some(&started),
                operation: if name == "disabled" {
                    CarryOverCompactionOperation::FreshStart
                } else {
                    CarryOverCompactionOperation::AgentSwitch
                },
                chat_id: "synthetic",
                messages: Arc::default(),
                destination: CompactionDestination {
                    agent_id: "codex".into(),
                    model: "next".into(),
                    prompt: Some("continue".into()),
                },
                signal: None,
            })
            .await;
        let result = match outcome {
            Ok(outcome) => {
                let resolved = resolve_carry_over_outcome(outcome.clone());
                json!({ "outcome": outcome, "resolved": resolved })
            }
            Err(error) => {
                let domain = as_domain_error(error.as_ref()).unwrap();
                json!({ "code": domain.code.as_str(), "message": domain.message, "status": domain.status, "retryable": domain.retryable })
            }
        };
        assert_eq!(
            serde_json::to_vec(&result).unwrap(),
            serde_json::to_vec(&probe["result"]).unwrap(),
            "{name}: {result}"
        );
        assert_eq!(
            Value::Array(calls.borrow().clone()),
            probe["calls"],
            "{name}"
        );
    }
}

#[tokio::test]
async fn tlv5_compaction_failure_keeps_provider_prompt_and_cause_out_of_http_and_logs() {
    const CHILD: &str = "GARCON_TEST_REDACTED_COMPACTION_CHILD";
    if std::env::var_os(CHILD).is_none() {
        let mut child = tokio::process::Command::new(std::env::current_exe().unwrap());
        child
            .args([
                "--exact",
                "carryover_compaction::tlv5_compaction_failure_keeps_provider_prompt_and_cause_out_of_http_and_logs",
                "--nocapture",
            ])
            .env(CHILD, "1")
            .env(garcon_base::log::LOG_LEVEL_VARIABLE, "warn");
        let output = garcon_cases::child_test::run_passing_child_test(child).await;
        let logs = String::from_utf8_lossy(&output.stderr);
        assert_eq!(
            logs.matches("stage=provider-query provider=claude").count(),
            2,
            "{logs}"
        );
        assert!(
            logs.contains("class=domain code=INTERNAL_ERROR status=502"),
            "{logs}"
        );
        assert!(!logs.contains("synthetic-private-compaction"), "{logs}");
        return;
    }

    let calls = Calls::default();
    let service = CarryOverCompactionService::new(CarryOverCompactionDeps {
        agents: Rc::new(Agents {
            calls: calls.clone(),
            uses_tools: false,
            stalled_lookup: None,
            echo_prompt_on_failure: true,
            query_timeout: None,
            replies: RefCell::default(),
        }),
        fitting: Rc::new(Fitting {
            calls,
            has_history: true,
            can_reduce: true,
        }),
        get_compaction_settings: Rc::new(|| {
            Ok(normalize_agent_switch_compaction_ui_settings(&json!({
                "enabled": true, "agentId": "claude", "model": "haiku",
            })))
        }),
        on_compaction_started: None,
    });
    tokio::task::LocalSet::new()
        .run_until(async {
            let error = service
                .plan_for(CarryOverCompactionInput {
                    on_compaction_started: None,
                    operation: CarryOverCompactionOperation::AgentSwitch,
                    chat_id: "synthetic",
                    messages: Arc::default(),
                    destination: CompactionDestination {
                        agent_id: "codex".into(),
                        model: "next".into(),
                        prompt: None,
                    },
                    signal: None,
                })
                .await
                .unwrap_err();
            let domain = as_domain_error(error.as_ref()).unwrap();
            assert_eq!(domain.status, 502);
            assert_eq!(domain.code.as_str(), "CARRYOVER_COMPACTION_FAILED");
            assert!(domain.retryable);
            assert!(!domain.message.contains("synthetic-private-compaction"));
            assert!(
                error.source().is_none(),
                "the public error must not carry tainted sources"
            );
        })
        .await;
}

#[tokio::test]
async fn a_timed_out_compaction_query_reports_only_the_fixed_timeout_reason() {
    for timeout in [QueryTimeout::Standard, QueryTimeout::Discovery] {
        assert_compaction_timeout_reason(timeout).await;
    }
}

async fn assert_compaction_timeout_reason(timeout: QueryTimeout) {
    let calls = Calls::default();
    let service = CarryOverCompactionService::new(CarryOverCompactionDeps {
        agents: Rc::new(Agents {
            calls: calls.clone(),
            uses_tools: false,
            stalled_lookup: None,
            echo_prompt_on_failure: false,
            query_timeout: Some(timeout),
            replies: RefCell::default(),
        }),
        fitting: Rc::new(Fitting {
            calls: calls.clone(),
            has_history: true,
            can_reduce: true,
        }),
        get_compaction_settings: Rc::new(|| {
            Ok(normalize_agent_switch_compaction_ui_settings(&json!({
                "enabled": true, "agentId": "claude", "model": "haiku",
            })))
        }),
        on_compaction_started: None,
    });
    tokio::task::LocalSet::new()
        .run_until(async {
            let error = service
                .plan_for(CarryOverCompactionInput {
                    on_compaction_started: None,
                    operation: CarryOverCompactionOperation::AgentSwitch,
                    chat_id: "synthetic",
                    messages: Arc::default(),
                    destination: CompactionDestination {
                        agent_id: "codex".into(),
                        model: "next".into(),
                        prompt: None,
                    },
                    signal: None,
                })
                .await
                .unwrap_err();
            let domain = as_domain_error(error.as_ref()).unwrap();
            assert_eq!(domain.code, ErrorCode::CARRYOVER_COMPACTION_FAILED);
            assert!(
                domain.message.starts_with(
                    "Agent-switch compaction failed after two attempts (The operation timed out.). "
                ),
                "{timeout:?}: {}",
                domain.message
            );
        })
        .await;
    let queries = calls
        .borrow()
        .iter()
        .filter(|call| call[0] == "query")
        .count();
    assert_eq!(queries, 2);
}

fn stalled_service(seen: Rc<RefCell<Option<CancellationToken>>>) -> CarryOverCompactionService {
    let calls = Calls::default();
    CarryOverCompactionService::new(CarryOverCompactionDeps {
        agents: Rc::new(Agents {
            calls: calls.clone(),
            uses_tools: false,
            replies: RefCell::default(),
            stalled_lookup: Some(seen),
            echo_prompt_on_failure: false,
            query_timeout: None,
        }),
        fitting: Rc::new(Fitting {
            calls,
            has_history: true,
            can_reduce: true,
        }),
        get_compaction_settings: Rc::new(|| {
            Ok(normalize_agent_switch_compaction_ui_settings(
                &json!({ "enabled": true }),
            ))
        }),
        on_compaction_started: None,
    })
}

fn selection_input(signal: &CancellationToken) -> CarryOverCompactionInput<'_> {
    CarryOverCompactionInput {
        on_compaction_started: None,
        operation: CarryOverCompactionOperation::AgentSwitch,
        chat_id: "synthetic",
        messages: Arc::default(),
        destination: CompactionDestination {
            agent_id: "codex".into(),
            model: "next".into(),
            prompt: None,
        },
        signal: Some(signal),
    }
}

#[tokio::test(start_paused = true)]
async fn a_stalled_compaction_selection_times_out_without_aborting_the_caller() {
    tokio::task::LocalSet::new()
        .run_until(check_selection_timeout())
        .await;
}

async fn check_selection_timeout() {
    let seen = Rc::default();
    let service = stalled_service(Rc::clone(&seen));
    let caller = CancellationToken::new();
    let mut plan = Box::pin(service.plan_for(selection_input(&caller)));
    assert!(futures::poll!(&mut plan).is_pending());
    let selection = seen.borrow().clone().unwrap();
    tokio::time::advance(Duration::from_millis(109_999)).await;
    assert!(futures::poll!(&mut plan).is_pending());
    assert!(!selection.is_cancelled());

    let deadline = tokio::time::Instant::now() + Duration::from_millis(1);
    let error = plan.await.unwrap_err();
    assert_eq!(tokio::time::Instant::now(), deadline);
    let domain = as_domain_error(error.as_ref()).unwrap();
    assert_eq!(domain.code, ErrorCode::CARRYOVER_COMPACTION_UNAVAILABLE);
    assert_eq!(domain.status, 422);
    assert!(!domain.retryable);
    assert_eq!(
        domain.message,
        "Agent-switch compaction is unavailable: the configured model could not be resolved (The operation timed out.). The agent switch was not performed. Choose a different compaction model in Settings."
    );
    assert!(selection.is_cancelled());
    assert!(!caller.is_cancelled());
}

#[tokio::test(start_paused = true)]
async fn caller_abort_is_not_reported_as_a_compaction_selection_timeout() {
    tokio::task::LocalSet::new()
        .run_until(check_selection_caller_abort())
        .await;
}

async fn check_selection_caller_abort() {
    let seen = Rc::default();
    let service = stalled_service(Rc::clone(&seen));
    let caller = CancellationToken::new();
    let mut plan = Box::pin(service.plan_for(selection_input(&caller)));
    assert!(futures::poll!(&mut plan).is_pending());
    caller.cancel();
    let Poll::Ready(Err(error)) = futures::poll!(&mut plan) else {
        panic!("selection was still pending after caller cancellation");
    };
    assert!(error.is::<LockAborted>());
    assert!(seen.borrow().as_ref().unwrap().is_cancelled());
}

const PREPARED_CHAT: &str = "1795810498301000";
const OTHER_CHAT: &str = "1795810498301001";

fn prepared(epoch: &str) -> PreparedCarryover {
    PreparedCarryover {
        chat_id: ChatId::parse_str(PREPARED_CHAT).unwrap(),
        transcript_view_id: "view-1".into(),
        target_agent_id: "synthetic".into(),
        target_executor_id: "local".into(),
        target_ownership_epoch: epoch.into(),
        client_request_id: "request-1".into(),
        result: CarryOverOutcome::Complete {
            context: CarriedContext {
                prefix: "prepared".into(),
                summary_truncated: None,
            },
        },
    }
}

fn take_prepared() -> TakePreparedCarryover<'static> {
    TakePreparedCarryover {
        chat_id: PREPARED_CHAT,
        transcript_view_id: "view-1",
        target_agent_id: "synthetic",
        target_executor_id: None,
        target_ownership_epoch: Some("epoch-1"),
        client_request_id: Some("request-1"),
    }
}

#[test]
fn unknown_chat_lookups_leave_prepared_context_available() {
    let store = PreparedCarryoverStore::default();
    store.deposit(prepared("epoch-1"));
    for chat_id in ["invalid", OTHER_CHAT] {
        store.discard(chat_id);
        assert!(
            store
                .take(TakePreparedCarryover {
                    chat_id,
                    ..take_prepared()
                })
                .is_none()
        );
    }
    assert!(store.take(take_prepared()).is_some());
}

#[test]
fn consumes_a_matching_result_once() {
    let store = PreparedCarryoverStore::default();
    let value = prepared("epoch-1");
    let expected = value.result.clone();
    store.deposit(value);
    assert_eq!(store.take(take_prepared()), Some(expected));
    assert_eq!(store.take(take_prepared()), None);
}

#[test]
fn discards_a_result_after_a_mismatched_fence() {
    for (field, input) in [
        (
            "view",
            TakePreparedCarryover {
                transcript_view_id: "view-2",
                ..take_prepared()
            },
        ),
        (
            "agent",
            TakePreparedCarryover {
                target_agent_id: "other-agent",
                ..take_prepared()
            },
        ),
        (
            "executor",
            TakePreparedCarryover {
                target_executor_id: Some("22222222-2222-4222-8222-222222222222"),
                ..take_prepared()
            },
        ),
        (
            "ownership",
            TakePreparedCarryover {
                target_ownership_epoch: Some("epoch-2"),
                ..take_prepared()
            },
        ),
        (
            "request",
            TakePreparedCarryover {
                client_request_id: Some("request-2"),
                ..take_prepared()
            },
        ),
        (
            "missing request",
            TakePreparedCarryover {
                client_request_id: None,
                ..take_prepared()
            },
        ),
    ] {
        let store = PreparedCarryoverStore::default();
        store.deposit(prepared("epoch-1"));
        assert_eq!(
            store.take(input),
            None,
            "{field} mismatch returned stale data"
        );
        assert_eq!(
            store.take(take_prepared()),
            None,
            "{field} mismatch did not consume the stale slot"
        );
    }
}

#[test]
fn replaces_an_older_result_and_discards_idempotently() {
    let store = PreparedCarryoverStore::default();
    store.deposit(prepared("epoch-1"));
    let new = || PreparedCarryover {
        result: CarryOverOutcome::Complete {
            context: CarriedContext {
                prefix: "replacement".into(),
                summary_truncated: None,
            },
        },
        ..prepared("epoch-1")
    };
    let replacement = new();
    let expected = replacement.result.clone();
    store.deposit(replacement);
    assert_eq!(store.take(take_prepared()), Some(expected.clone()));

    store.deposit(new());
    store.deposit(PreparedCarryover {
        chat_id: ChatId::parse_str(OTHER_CHAT).unwrap(),
        ..new()
    });
    store.discard(PREPARED_CHAT);
    store.discard(PREPARED_CHAT);
    assert_eq!(store.take(take_prepared()), None);
    assert_eq!(
        store.take(TakePreparedCarryover {
            chat_id: OTHER_CHAT,
            ..take_prepared()
        }),
        Some(expected)
    );
}

fn context_input(signal: Option<&CancellationToken>) -> CreateCarriedContextInput<'_> {
    CreateCarriedContextInput {
        on_compaction_started: None,
        chat_id: PREPARED_CHAT,
        agent_id: "synthetic",
        executor_id: None,
        ownership_epoch: Some("epoch-1"),
        model: None,
        transcript_view_id: "view-1",
        destination_prompt: "synthetic prompt",
        client_request_id: Some("request-1"),
        signal,
    }
}

#[derive(Default)]
struct Plan(Cell<usize>);

#[async_trait(?Send)]
impl CarryOverCompaction for Plan {
    async fn plan_for(
        &self,
        input: CarryOverCompactionInput<'_>,
    ) -> Result<CarryOverOutcome, Box<dyn Error>> {
        assert!(matches!(
            input.operation,
            CarryOverCompactionOperation::FreshStart
        ));
        assert_eq!(input.destination.agent_id, "synthetic");
        assert_eq!(input.destination.model, "");
        assert_eq!(
            input.destination.prompt.as_deref(),
            Some("synthetic prompt")
        );
        self.0.set(self.0.get() + 1);
        Ok(CarryOverOutcome::NoHistory)
    }
}

#[tokio::test]
async fn uses_matching_prepared_context_once_and_discards_an_ownership_mismatch() {
    let store = PreparedCarryoverStore::default();
    let expected = prepared("epoch-1");
    let result = expected.result.clone();
    store.deposit(expected);
    let signal = CancellationToken::new();
    signal.cancel();
    let error = create_carried_context(
        context_input(Some(&signal)),
        || async { panic!("cancelled start must not read") },
        &store,
        None,
    )
    .await
    .unwrap_err();
    assert!(error.is::<LockAborted>());
    assert_eq!(
        create_carried_context(
            context_input(None),
            || async { panic!("prepared start must not read") },
            &store,
            None
        )
        .await
        .unwrap(),
        result,
    );
    store.deposit(prepared("stale"));
    let plan = Plan::default();
    assert_eq!(
        create_carried_context(
            context_input(None),
            || async { Ok(Vec::new()) },
            &store,
            Some(&plan)
        )
        .await
        .unwrap(),
        CarryOverOutcome::NoHistory
    );
    assert_eq!(plan.0.get(), 1);
    assert!(
        store
            .take(TakePreparedCarryover {
                chat_id: PREPARED_CHAT,
                transcript_view_id: "view-1",
                target_agent_id: "synthetic",
                target_executor_id: None,
                target_ownership_epoch: Some("stale"),
                client_request_id: Some("request-1"),
            })
            .is_none()
    );
}

#[tokio::test]
async fn does_not_plan_when_history_fails_or_cancellation_arrives_during_the_read() {
    let store = PreparedCarryoverStore::default();
    let plan = Plan::default();
    let signal = CancellationToken::new();
    let error = create_carried_context(
        context_input(Some(&signal)),
        || async {
            signal.cancel();
            Ok(Vec::new())
        },
        &store,
        Some(&plan),
    )
    .await
    .unwrap_err();
    assert!(error.is::<LockAborted>());
    let error = create_carried_context(
        context_input(None),
        || async { Err(std::io::Error::other("Synthetic unavailable transcript").into()) },
        &store,
        Some(&plan),
    )
    .await
    .unwrap_err();
    assert!(error.is::<std::io::Error>());
    assert_eq!(plan.0.get(), 0);
}
