use std::{cell::RefCell, future::pending, rc::Rc};

use async_trait::async_trait;
use garcon_base::domain_error::as_domain_error;
use garcon_contract::{
    agent_cli_update::AgentCliUpdateStatus,
    error_codes::ErrorCode,
    usage::{
        AgentUsageReport, AgentUsageReportStatus, UsageReadRequest, UsageSourceCounts,
        UsageSourceStatus,
    },
};
use garcon_execution::{
    cli_update_service::{AgentCliUpdateService, CliUpdateExecutors, CliUpdateSource},
    types::ExecutionOperationResult,
    usage_service::{UsageExecutors, UsageService, UsageSource},
};
use garcon_interface::{
    cli_updates::{AgentCliUpdateStatusRequest, AgentCliUpdates},
    usage_history::{AgentUsageHistory, AgentUsageReadRequest},
};
use garcon_js::{ManualClock, json};
use tokio::task::LocalSet;
use tokio_util::sync::CancellationToken;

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
            let caller = CancellationToken::new();
            caller.cancel();
            let error = service
                .read_summary(REMOTE, window(), Some(&caller), 25)
                .await
                .unwrap_err();
            assert_eq!(
                garcon_base::errors::error_metadata(error.as_ref()).name,
                "AbortError"
            );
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
        Ok(json::from_str(include_str!(
            "fixtures/cli-update-status.json"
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
