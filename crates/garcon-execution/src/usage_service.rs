//! Ports `legacy/server/controller/usage/usage-service.ts`.

use std::{error::Error, future::pending, rc::Rc, time::Duration};

use futures::future::try_join_all;
use garcon_base::errors::{share_error, timeout_error};
use garcon_contract::usage::{
    AgentUsageReport, AgentUsageReportStatus, UsageAgentSummary, UsageReadRequest,
    UsageSourceCounts, UsageSourceStatus, UsageSummary, parse_agent_usage_report,
};
use garcon_interface::abort_signal::AbortSignal;
use garcon_interface::usage_history::{AgentUsageHistory, AgentUsageReadRequest};
use garcon_js::{Clock, json, to_iso_string, utf16};
use tokio::{task::spawn_local, time::sleep};

use crate::types::ExecutionOperationResult;
use garcon_remote_client::directory::AgentDirectory;

const MAX_FAILURE_MESSAGE_LENGTH: usize = 500;

pub struct UsageSource {
    pub agent_id: String,
    pub history: Rc<dyn AgentUsageHistory>,
}

pub trait UsageExecutors {
    fn sources_for(&self, executor_id: &str) -> ExecutionOperationResult<Vec<UsageSource>>;
}

impl UsageExecutors for AgentDirectory {
    fn sources_for(&self, executor_id: &str) -> ExecutionOperationResult<Vec<UsageSource>> {
        Ok(self
            .list(Some(executor_id))?
            .into_iter()
            .filter_map(|integration| {
                Some(UsageSource {
                    agent_id: integration.descriptor.id.clone(),
                    history: integration.usage_history.clone()?,
                })
            })
            .collect())
    }
}

pub struct UsageService {
    pub executors: Rc<dyn UsageExecutors>,
    pub clock: Rc<dyn Clock>,
}

impl UsageService {
    pub async fn read_summary(
        &self,
        executor_id: &str,
        request: UsageReadRequest,
        external: Option<&AbortSignal>,
        timeout_ms: u64,
    ) -> ExecutionOperationResult<UsageSummary> {
        let sources = self.executors.sources_for(executor_id)?;
        let signal = AbortSignal::new();
        let caller_aborted = async {
            if let Some(external) = external {
                external.token().cancelled().await;
                external.abort_reason()
            } else {
                pending().await
            }
        };
        let abort = async {
            tokio::select! {
                biased;
                reason = caller_aborted => reason,
                () = sleep(Duration::from_millis(timeout_ms)) => share_error(timeout_error()),
            }
        };
        let reports = try_join_all(
            sources
                .into_iter()
                .map(|source| read_agent_usage(source, request.clone(), &signal, external)),
        );
        tokio::pin!(reports);
        let reports = tokio::select! {
            biased;
            reason = abort => {
                signal.abort(reason);
                reports.await
            }
            result = &mut reports => result,
        }?;
        let mut pricing_as_of: Option<String> = None;
        let agents = reports
            .into_iter()
            .map(|(agent, pricing)| {
                if pricing.is_some() && pricing > pricing_as_of {
                    pricing_as_of = pricing;
                }
                agent
            })
            .collect();
        Ok(UsageSummary {
            executor_id: executor_id.into(),
            request,
            read_at: to_iso_string(self.clock.now_ms())?,
            pricing_as_of,
            agents,
        })
    }
}

async fn read_agent_usage(
    source: UsageSource,
    request: UsageReadRequest,
    signal: &AbortSignal,
    external: Option<&AbortSignal>,
) -> ExecutionOperationResult<(UsageAgentSummary, Option<String>)> {
    let agent_id = source.agent_id;
    let read_signal = signal.clone();
    let work = spawn_local(async move {
        source
            .history
            .read(AgentUsageReadRequest {
                request,
                signal: Some(read_signal),
            })
            .await
    });
    let report: ExecutionOperationResult<AgentUsageReport> = tokio::select! {
        biased;
        () = signal.token().cancelled() => Err(signal.abort_reason().into()),
        result = work => match result {
            Ok(Ok(report)) => validate_report(report),
            Ok(Err(error)) => Err(error),
            Err(error) => Err(error.into()),
        },
    };
    match report {
        Ok(report) => Ok((
            UsageAgentSummary {
                agent_id,
                status: match report.status {
                    AgentUsageReportStatus::Ok => UsageSourceStatus::Ok,
                    AgentUsageReportStatus::Missing => UsageSourceStatus::Missing,
                    AgentUsageReportStatus::Partial => UsageSourceStatus::Partial,
                },
                message: None,
                buckets: report.buckets,
                counts: report.counts,
            },
            Some(report.pricing_as_of),
        )),
        Err(error) => {
            if let Some(reason) = external.and_then(AbortSignal::reason) {
                return Err(reason.into());
            }
            let message = if signal.aborted() {
                "Reading usage took too long".into()
            } else {
                error.to_string()
            };
            let message = if utf16::len(&message) > MAX_FAILURE_MESSAGE_LENGTH {
                let prefix: Vec<_> = message
                    .encode_utf16()
                    .take(MAX_FAILURE_MESSAGE_LENGTH - 1)
                    .collect();
                format!("{}\u{2026}", String::from_utf16_lossy(&prefix))
            } else {
                message
            };
            Ok((
                UsageAgentSummary {
                    agent_id,
                    status: UsageSourceStatus::Failed,
                    message: Some(message),
                    buckets: Vec::new(),
                    counts: UsageSourceCounts {
                        scanned_files: 0,
                        unreadable_files: 0,
                        malformed_records: 0,
                        distinct_sessions: 0,
                    },
                },
                None,
            ))
        }
    }
}

fn validate_report(report: AgentUsageReport) -> Result<AgentUsageReport, Box<dyn Error>> {
    let encoded = serde_json::to_string(&report)?;
    parse_agent_usage_report(&json::parse(&encoded)?)
        .ok_or_else(|| "The agent returned an invalid usage report".into())
}
