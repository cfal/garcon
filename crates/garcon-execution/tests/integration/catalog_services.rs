use std::{
    cell::{Cell, RefCell},
    future::pending,
    rc::Rc,
};

use async_trait::async_trait;
use garcon_base::errors::abort_error_with_message;
use garcon_contract::{
    agent_cli_update::AgentCliUpdateStatus,
    error_codes::ErrorCode,
    usage::{
        AgentUsageReport, AgentUsageReportStatus, UsageReadRequest, UsageSourceCounts,
        UsageSourceStatus, UsageSummary, parse_agent_usage_report,
    },
};
use garcon_execution::{
    cli_update_service::{AgentCliUpdateService, CliUpdateExecutors, CliUpdateSource},
    types::ExecutionOperationResult,
    usage_service::{UsageExecutors, UsageService, UsageSource},
};
use garcon_interface::{
    abort_signal::AbortSignal,
    cli_updates::{AgentCliUpdateStatusRequest, AgentCliUpdates},
    diagnostics::share_error,
    domain_error::{DomainError, as_domain_error},
    errors::{
        AgentCallError, AgentDeliveryOutcome, AgentIntegrationError, AgentIntegrationErrorCode,
        executor_disconnect::as_agent_call_error,
    },
    usage_history::{AgentUsageHistory, AgentUsageReadRequest},
};
use garcon_js::{ManualClock, utf16};
use serde_json::json;
use tokio::{sync::oneshot, task::LocalSet};

const REMOTE: &str = "123e4567-e89b-42d3-a456-426614174000";

struct Availability {
    executor_ids: RefCell<Vec<String>>,
}

struct ReadUsage(&'static str);

#[async_trait(?Send)]
impl AgentUsageHistory for ReadUsage {
    async fn read(
        &self,
        request: AgentUsageReadRequest,
    ) -> ExecutionOperationResult<AgentUsageReport> {
        assert_eq!(request.request, window());
        if self.0 == "slow" {
            assert!(request.signal.is_some());
            return pending().await;
        }
        Ok(AgentUsageReport {
            status: AgentUsageReportStatus::Missing,
            buckets: Vec::new(),
            counts: UsageSourceCounts {
                scanned_files: 0,
                unreadable_files: 0,
                malformed_records: 0,
                distinct_sessions: 0,
            },
            pricing_as_of: self.0.into(),
        })
    }
}

impl UsageExecutors for Availability {
    fn sources_for(&self, executor_id: &str) -> ExecutionOperationResult<Vec<UsageSource>> {
        self.executor_ids.borrow_mut().push(executor_id.into());
        Ok([
            ("first", "2026-11-01"),
            ("broken", "invalid"),
            ("slow", "slow"),
            ("second", "2026-11-02"),
        ]
        .into_iter()
        .map(|(id, price)| UsageSource {
            agent_id: id.into(),
            history: Rc::new(ReadUsage(price)),
        })
        .collect())
    }
}

fn window() -> UsageReadRequest {
    UsageReadRequest {
        since_day: "2026-11-07".into(),
        until_day: "2026-11-08".into(),
        time_zone: "UTC".into(),
    }
}

#[tokio::test(start_paused = true)]
async fn usage_keeps_good_reports_in_roster_order_and_bounds_bad_reads() {
    LocalSet::new()
        .run_until(async {
            let executor = Rc::new(Availability {
                executor_ids: RefCell::default(),
            });
            let service = UsageService {
                executors: executor.clone(),
                clock: Rc::new(ManualClock::new(0)),
            };
            let report = service
                .read_summary(REMOTE, window(), None, 25)
                .await
                .unwrap();
            assert_eq!(&*executor.executor_ids.borrow(), &[REMOTE]);
            assert_eq!(report.executor_id, REMOTE);
            assert_eq!(report.read_at, "1970-01-01T00:00:00.000Z");
            assert_eq!(report.pricing_as_of.as_deref(), Some("2026-11-02"));
            assert_eq!(
                report
                    .agents
                    .iter()
                    .map(|agent| (agent.agent_id.as_str(), agent.status))
                    .collect::<Vec<_>>(),
                [
                    ("first", UsageSourceStatus::Missing),
                    ("broken", UsageSourceStatus::Failed),
                    ("slow", UsageSourceStatus::Failed),
                    ("second", UsageSourceStatus::Missing),
                ]
            );
            assert_eq!(
                report.agents[1].message.as_deref(),
                Some("The agent returned an invalid usage report")
            );
            assert_eq!(
                report.agents[2].message.as_deref(),
                Some("Reading usage took too long")
            );
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn usage_does_not_return_a_partial_summary_for_a_cancelled_caller() {
    LocalSet::new()
        .run_until(async {
            let service = UsageService {
                executors: Rc::new(Availability {
                    executor_ids: RefCell::default(),
                }),
                clock: Rc::new(ManualClock::new(0)),
            };
            let caller = AbortSignal::new();
            caller.abort(share_error(Box::new(abort_error_with_message(
                "Caller cancelled",
            ))));
            let error = service
                .read_summary(REMOTE, window(), Some(&caller), 25)
                .await
                .unwrap_err();
            assert_eq!(
                garcon_interface::diagnostics::error_metadata(error.as_ref()).name,
                "AbortError"
            );
            assert_eq!(error.to_string(), "Caller cancelled");
        })
        .await;
}

#[derive(Default)]
struct Update {
    requests: RefCell<Vec<bool>>,
}

#[async_trait(?Send)]
impl AgentCliUpdates for Update {
    async fn status(
        &self,
        request: AgentCliUpdateStatusRequest,
    ) -> ExecutionOperationResult<AgentCliUpdateStatus> {
        self.requests.borrow_mut().push(request.refresh);
        self.start_update().await
    }

    async fn start_update(&self) -> ExecutionOperationResult<AgentCliUpdateStatus> {
        Ok(garcon_js::json::from_str(include_str!(
            "../fixtures/cli-update-status.json"
        ))?)
    }
}

struct FailedUpdate;

#[async_trait(?Send)]
impl AgentCliUpdates for FailedUpdate {
    async fn status(
        &self,
        _: AgentCliUpdateStatusRequest,
    ) -> ExecutionOperationResult<AgentCliUpdateStatus> {
        Err("synthetic status failure".into())
    }

    async fn start_update(&self) -> ExecutionOperationResult<AgentCliUpdateStatus> {
        Err("synthetic start failure".into())
    }
}

struct SlowUpdate;

#[async_trait(?Send)]
impl AgentCliUpdates for SlowUpdate {
    async fn status(
        &self,
        request: AgentCliUpdateStatusRequest,
    ) -> ExecutionOperationResult<AgentCliUpdateStatus> {
        assert!(request.signal.is_some());
        pending().await
    }

    async fn start_update(&self) -> ExecutionOperationResult<AgentCliUpdateStatus> {
        unreachable!("the fixture only reads update status");
    }
}

struct UpdateDirectory(Rc<Update>);

impl CliUpdateExecutors for UpdateDirectory {
    fn sources_for(&self, id: &str) -> ExecutionOperationResult<Vec<CliUpdateSource>> {
        assert_eq!(id, REMOTE);
        Ok(vec![
            CliUpdateSource {
                agent_id: "one".into(),
                updates: Some(self.0.clone()),
            },
            CliUpdateSource {
                agent_id: "no-facet".into(),
                updates: None,
            },
            CliUpdateSource {
                agent_id: "failed".into(),
                updates: Some(Rc::new(FailedUpdate)),
            },
            CliUpdateSource {
                agent_id: "slow".into(),
                updates: Some(Rc::new(SlowUpdate)),
            },
        ])
    }
}

#[tokio::test(start_paused = true)]
async fn cli_updates_filter_agents_and_keep_the_error_of_an_individual_read() {
    LocalSet::new()
        .run_until(async {
            let update = Rc::new(Update::default());
            let service = AgentCliUpdateService {
                executors: Rc::new(UpdateDirectory(update.clone())),
                status_timeout_ms: 25,
            };
            let full = service.statuses(REMOTE, true, None, None).await.unwrap();
            assert_eq!(
                full.statuses.keys().map(String::as_str).collect::<Vec<_>>(),
                ["one"]
            );
            assert_eq!(full.failures["failed"], "synthetic status failure");
            assert_eq!(full.failures["slow"], "The operation timed out.");
            let filtered = service
                .statuses(REMOTE, false, Some(&["failed".into()]), None)
                .await
                .unwrap();
            assert!(filtered.statuses.is_empty());
            assert_eq!(filtered.failures["failed"], "synthetic status failure");
            assert_eq!(&*update.requests.borrow(), &[true]);
            assert_eq!(
                service.start(REMOTE, "one").await.unwrap().cli_label,
                "Synthetic CLI"
            );
            let error = service.start(REMOTE, "no-facet").await.unwrap_err();
            assert_eq!(
                as_domain_error(error.as_ref()).unwrap().code,
                ErrorCode::OPERATION_UNSUPPORTED
            );
            let error = service.start(REMOTE, "not-known").await.unwrap_err();
            assert_eq!(
                as_domain_error(error.as_ref()).unwrap().code,
                ErrorCode::UNSUPPORTED_AGENT
            );
        })
        .await;
}

struct Report(AgentUsageReport);

#[async_trait(?Send)]
impl AgentUsageHistory for Report {
    async fn read(&self, _: AgentUsageReadRequest) -> ExecutionOperationResult<AgentUsageReport> {
        Ok(self.0.clone())
    }
}

struct Failed(String);

#[async_trait(?Send)]
impl AgentUsageHistory for Failed {
    async fn read(&self, _: AgentUsageReadRequest) -> ExecutionOperationResult<AgentUsageReport> {
        Err(self.0.clone().into())
    }
}

#[derive(Default)]
struct Aborts(Cell<Option<oneshot::Sender<AbortSignal>>>);

#[async_trait(?Send)]
impl AgentUsageHistory for Aborts {
    async fn read(
        &self,
        request: AgentUsageReadRequest,
    ) -> ExecutionOperationResult<AgentUsageReport> {
        let signal = request.signal.unwrap();
        if let Some(entered) = self.0.take() {
            entered.send(signal.clone()).unwrap();
        }
        signal.token().cancelled().await;
        Err(signal.abort_reason().into())
    }
}

struct IgnoresSignal;

#[async_trait(?Send)]
impl AgentUsageHistory for IgnoresSignal {
    async fn read(&self, _: AgentUsageReadRequest) -> ExecutionOperationResult<AgentUsageReport> {
        pending().await
    }
}

struct Sources(Vec<UsageSource>);

impl UsageExecutors for Sources {
    fn sources_for(&self, _: &str) -> ExecutionOperationResult<Vec<UsageSource>> {
        Ok(self
            .0
            .iter()
            .map(|source| UsageSource {
                agent_id: source.agent_id.clone(),
                history: source.history.clone(),
            })
            .collect())
    }
}

struct Offline;

impl UsageExecutors for Offline {
    fn sources_for(&self, _: &str) -> ExecutionOperationResult<Vec<UsageSource>> {
        Err(DomainError::new(
            ErrorCode::EXECUTOR_UNAVAILABLE,
            "Executor is unavailable",
            503,
            true,
        )
        .into())
    }
}

fn source(agent: &str, history: impl AgentUsageHistory + 'static) -> UsageSource {
    UsageSource {
        agent_id: agent.into(),
        history: Rc::new(history),
    }
}

fn usage(executors: Rc<dyn UsageExecutors>) -> UsageService {
    UsageService {
        executors,
        clock: Rc::new(ManualClock::new(0)),
    }
}

fn statuses(summary: &UsageSummary) -> Vec<(&str, UsageSourceStatus)> {
    summary
        .agents
        .iter()
        .map(|agent| (agent.agent_id.as_str(), agent.status))
        .collect()
}

fn usage_report(model: &str) -> AgentUsageReport {
    parse_agent_usage_report(&json!({
        "status": "ok",
        "buckets": [{
            "day": "2026-10-26", "model": model,
            "totals": {
                "uncachedInputTokens": 1, "cachedInputTokens": 2, "cacheWriteTokens": 3,
                "outputTokens": 4, "reasoningTokens": 0,
            },
            "costUsd": 1.5,
            "categoryCostUsd": {
                "input": 0.1, "cacheRead": 0.2, "cacheWrite": 0.3, "output": 0.9,
            },
            "cacheSavingsUsd": 0.4,
            "records": 2, "unpricedRecords": 0, "unpricedTokens": 0, "sessions": 1,
        }],
        "scannedFiles": 1, "unreadableFiles": 0, "malformedRecords": 0, "distinctSessions": 1,
        "pricingAsOf": "2026-10-27",
    }))
    .unwrap()
}

#[tokio::test(start_paused = true)]
async fn validates_every_report_including_local_ones_and_bounds_failure_text() {
    LocalSet::new()
        .run_until(async {
            let mut invalid = usage_report("synthetic-model");
            invalid.buckets[0].model = "m".repeat(201);
            let service = usage(Rc::new(Sources(vec![
                source("claude", Report(invalid)),
                source("codex", Failed("x".repeat(2_000))),
            ])));

            let summary = service
                .read_summary("local", window(), None, 5_000)
                .await
                .unwrap();

            assert_eq!(
                statuses(&summary),
                [
                    ("claude", UsageSourceStatus::Failed),
                    ("codex", UsageSourceStatus::Failed),
                ]
            );
            assert_eq!(
                summary.agents[0].message.as_deref(),
                Some("The agent returned an invalid usage report")
            );
            let bounded = summary.agents[1].message.as_deref().unwrap();
            assert_eq!(utf16::len(bounded), 500);
            assert!(bounded.starts_with(&"x".repeat(499)));
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn bounds_slow_reads_and_reports_them_as_timed_out() {
    LocalSet::new()
        .run_until(async {
            let service = usage(Rc::new(Sources(vec![source("claude", Aborts::default())])));

            let summary = service
                .read_summary("local", window(), None, 20)
                .await
                .unwrap();

            assert_eq!(statuses(&summary), [("claude", UsageSourceStatus::Failed)]);
            assert_eq!(
                summary.agents[0].message.as_deref(),
                Some("Reading usage took too long")
            );
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn answers_on_time_even_when_a_read_ignores_its_signal() {
    LocalSet::new()
        .run_until(async {
            let service = usage(Rc::new(Sources(vec![
                source("claude", IgnoresSignal),
                source("codex", Report(usage_report("synthetic-model"))),
            ])));

            let summary = tokio::time::timeout(
                std::time::Duration::from_millis(1_000),
                service.read_summary("local", window(), None, 20),
            )
            .await
            .expect("a read that ignores its signal must not hold the summary")
            .unwrap();

            assert_eq!(
                statuses(&summary),
                [
                    ("claude", UsageSourceStatus::Failed),
                    ("codex", UsageSourceStatus::Ok),
                ]
            );
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn propagates_caller_cancellation_and_executor_unavailability() {
    LocalSet::new()
        .run_until(async {
            let caller = AbortSignal::new();
            let (entered, received) = oneshot::channel();
            let pending = tokio::task::spawn_local({
                let service = usage(Rc::new(Sources(vec![source(
                    "claude",
                    Aborts(Cell::new(Some(entered))),
                )])));
                let caller = caller.clone();
                async move {
                    service
                        .read_summary("local", window(), Some(&caller), 5_000)
                        .await
                }
            });
            let signal = received.await.unwrap();
            assert!(!pending.is_finished());
            caller.abort(share_error(Box::new(abort_error_with_message(
                "Caller stopped usage",
            ))));
            let error = pending.await.unwrap().unwrap_err();
            assert_eq!(
                garcon_interface::diagnostics::error_metadata(error.as_ref()).name,
                "AbortError"
            );
            assert_eq!(error.to_string(), "Caller stopped usage");
            assert_eq!(signal.reason().unwrap().to_string(), "Caller stopped usage");

            let error = usage(Rc::new(Offline))
                .read_summary("offline", window(), None, 5_000)
                .await
                .unwrap_err();
            let error = as_domain_error(error.as_ref()).unwrap();
            assert_eq!(
                (error.code, error.status, error.retryable),
                (ErrorCode::EXECUTOR_UNAVAILABLE, 503, true)
            );
        })
        .await;
}

struct Refusal(Box<dyn Fn() -> ExecutionOperationResult<AgentCliUpdateStatus>>);

#[async_trait(?Send)]
impl AgentCliUpdates for Refusal {
    async fn status(
        &self,
        _: AgentCliUpdateStatusRequest,
    ) -> ExecutionOperationResult<AgentCliUpdateStatus> {
        (self.0)()
    }

    async fn start_update(&self) -> ExecutionOperationResult<AgentCliUpdateStatus> {
        (self.0)()
    }
}

struct StartRefusals;

impl CliUpdateExecutors for StartRefusals {
    fn sources_for(&self, _: &str) -> ExecutionOperationResult<Vec<CliUpdateSource>> {
        Ok(vec![
            CliUpdateSource {
                agent_id: "claude".into(),
                updates: Some(Rc::new(Refusal(Box::new(|| {
                    Err(AgentIntegrationError::new(
                        AgentIntegrationErrorCode::OPERATION_UNSUPPORTED,
                        "Update it with the tool that installed it.",
                        false,
                        None,
                    )
                    .into())
                })))),
            },
            CliUpdateSource {
                agent_id: "codex".into(),
                updates: Some(Rc::new(Refusal(Box::new(|| {
                    Err(AgentCallError::with_code(
                        AgentDeliveryOutcome::Rejected,
                        "Integration capability unavailable",
                        AgentIntegrationErrorCode::OPERATION_UNSUPPORTED,
                    )
                    .into())
                })))),
            },
            CliUpdateSource {
                agent_id: "shell".into(),
                updates: None,
            },
        ])
    }
}

#[tokio::test(start_paused = true)]
async fn rejects_unknown_agents_and_reports_refusals_as_typed_errors() {
    LocalSet::new()
        .run_until(async {
            let service = AgentCliUpdateService {
                executors: Rc::new(StartRefusals),
                status_timeout_ms: 25,
            };
            for (agent, status, code) in [
                ("missing", 400, "UNSUPPORTED_AGENT"),
                ("shell", 422, "OPERATION_UNSUPPORTED"),
            ] {
                let error = service.start("local", agent).await.unwrap_err();
                let domain = as_domain_error(error.as_ref()).unwrap();
                assert_eq!(domain.status, status, "{agent}");
                assert_eq!(domain.code.as_str(), code, "{agent}");
            }
            let error = service.start("local", "claude").await.unwrap_err();
            assert_eq!(
                error
                    .downcast_ref::<AgentIntegrationError>()
                    .unwrap()
                    .code
                    .as_str(),
                "OPERATION_UNSUPPORTED"
            );
            let error = service.start("local", "codex").await.unwrap_err();
            assert_eq!(
                as_agent_call_error(error.as_ref()).unwrap().code.as_str(),
                "OPERATION_UNSUPPORTED"
            );
        })
        .await;
}
