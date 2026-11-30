//! Native counterparts to the usage-rpc and cli-update-rpc transport tests.

use crate::{remote_fault_test, support::remote_faults};

use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use async_trait::async_trait;
use futures::poll;
use garcon_base::{
    abort_signal::AbortSignal,
    errors::{abort_error_with_message, share_error},
};
use garcon_contract::{
    agent_cli_update::AgentCliUpdateStatus,
    usage::{AgentUsageReport, UsageReadRequest},
};
use garcon_interface::{
    cli_updates::{AgentCliUpdateStatusRequest, AgentCliUpdates},
    errors::{AgentCallError, AgentIntegrationError, AgentIntegrationErrorCode},
    integration::AgentIntegration,
    resources::{AgentResourceScope, ExecutorResult},
    usage_history::{AgentUsageHistory, AgentUsageReadRequest},
};
use garcon_link::rpc_lane::RpcLane;
use remote_faults::in_both_directions_with_provider;
use serde_json::json;
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;

fn window() -> UsageReadRequest {
    serde_json::from_value(json!({
        "sinceDay": "2026-09-28", "untilDay": "2026-10-27", "timeZone": "America/Los_Angeles"
    }))
    .unwrap()
}

fn report() -> AgentUsageReport {
    serde_json::from_value(json!({
        "status": "partial", "buckets": [{
            "day": "2026-10-26", "model": "synthetic-model",
            "totals": {"uncachedInputTokens":12,"cachedInputTokens":3400,"cacheWriteTokens":560,"outputTokens":78,"reasoningTokens":9},
            "costUsd": 0.123456,
            "categoryCostUsd": {"input":0.000012,"cacheRead":0.0034,"cacheWrite":0.0007,"output":0.119344},
            "cacheSavingsUsd": 0.0306, "records": 4, "unpricedRecords": 0, "unpricedTokens": 0, "sessions": 2
        }],
        "scannedFiles": 3, "unreadableFiles": 1, "malformedRecords": 0, "distinctSessions": 2, "pricingAsOf": "2026-10-27"
    })).unwrap()
}

#[derive(Default)]
struct Usage {
    received: RefCell<Vec<AgentUsageReadRequest>>,
    wait: Cell<Option<oneshot::Sender<AbortSignal>>>,
}

impl Usage {
    fn install(_: AgentResourceScope, integration: &mut AgentIntegration) -> Rc<Self> {
        let usage = Rc::new(Self::default());
        integration.usage_history = Some(usage.clone());
        usage
    }
}

#[async_trait(?Send)]
impl AgentUsageHistory for Usage {
    async fn read(&self, request: AgentUsageReadRequest) -> ExecutorResult<AgentUsageReport> {
        self.received.borrow_mut().push(request.clone());
        if let Some(wait) = self.wait.take() {
            let signal = request.signal.unwrap();
            wait.send(signal.clone()).unwrap();
            signal.token().cancelled().await;
            Err(signal.abort_reason().into())
        } else {
            Ok(report())
        }
    }
}

remote_fault_test! {
async fn usage_report_and_request_cross_the_bulk_link_intact() {
    in_both_directions_with_provider(Usage::install, async |fixture, native| {
        let integration = fixture.integration().await;
        let mut requests = fixture
            .from_controller
            .observe("request", "usageHistory.read");
        let output = integration
            .usage_history
            .as_ref()
            .unwrap()
            .read(AgentUsageReadRequest {
                request: window(),
                signal: Some(AbortSignal::new()),
            })
            .await
            .unwrap();
        assert_eq!(output, report());
        assert_eq!(requests.recv().await.unwrap().session.lane, RpcLane::Bulk);
        let received = native.received.borrow();
        assert_eq!(received.len(), 1);
        assert_eq!(
            serde_json::to_value(&received[0].request).unwrap(),
            serde_json::to_value(window()).unwrap()
        );
        assert!(
            received[0]
                .signal
                .as_ref()
                .is_some_and(|signal| !signal.aborted())
        );
    })
    .await;
}
}

remote_fault_test! {
async fn cancelling_usage_read_cancels_the_workers_scan() {
    in_both_directions_with_provider(Usage::install, async |fixture, native| {
        let integration = fixture.integration().await;
        let (entered, wait) = oneshot::channel();
        native.wait.set(Some(entered));
        let signal = AbortSignal::new();
        let mut reading = Box::pin(integration.usage_history.as_ref().unwrap().read(
            AgentUsageReadRequest {
                request: window(),
                signal: Some(signal.clone()),
            },
        ));
        assert!(poll!(&mut reading).is_pending());
        let worker = wait.await.unwrap();
        signal.abort(share_error(Box::new(abort_error_with_message("Caller stopped usage"))));
        assert_eq!(reading.await.unwrap_err().to_string(), "Caller stopped usage");
        worker.token().cancelled().await;
        assert_eq!(worker.abort_reason().to_string(), "The operation was aborted.");
        assert_eq!(native.received.borrow().len(), 1);
    })
    .await;
}
}

remote_fault_test! {
async fn controller_rejects_a_malformed_usage_report() {
    in_both_directions_with_provider(Usage::install, async |fixture, _| {
        let integration = fixture.integration().await;
        let mut frames = fixture.from_worker.hold("result", "usageHistory.read");
        let mut reading = Box::pin(integration.usage_history.as_ref().unwrap().read(
            AgentUsageReadRequest {
                request: window(),
                signal: None,
            },
        ));
        assert!(poll!(&mut reading).is_pending());
        frames
            .recv()
            .await
            .unwrap()
            .release_edited(|frame| frame["value"]["scannedFiles"] = json!(-1));
        let error = reading.await.unwrap_err();
        assert_eq!(
            error.downcast_ref::<AgentIntegrationError>().unwrap().code,
            AgentIntegrationErrorCode::PROVIDER_FAILURE
        );
    })
    .await;
}
}

fn status(running: bool) -> AgentCliUpdateStatus {
    let run = if running {
        json!({"state":"running","startedAt":"2026-11-20T00:00:01.000Z","finishedAt":null,"message":"Checking for the latest version","output":null})
    } else {
        json!({"state":"idle","startedAt":null,"finishedAt":null,"message":null,"output":null})
    };
    serde_json::from_value(json!({
        "cliLabel":"Synthetic CLI","installMethod":"npm","installPath":"/opt/synthetic/cli.js",
        "currentVersion":"2.1.238","latestVersion":"2.1.300","advisory":"behind-latest",
        "updateCommand":"synthetic update","canUpdate":true,"message":null,
        "checkedAt":"2026-11-20T00:00:00.000Z","run":run,
    }))
    .unwrap()
}

#[derive(Default)]
struct Updates {
    seen: RefCell<Vec<AgentCliUpdateStatusRequest>>,
    starts: Cell<usize>,
    unsupported: Cell<bool>,
}

impl Updates {
    fn install(_: AgentResourceScope, integration: &mut AgentIntegration) -> Rc<Self> {
        let updates = Rc::new(Self::default());
        integration.cli_updates = Some(updates.clone());
        updates
    }
}

#[async_trait(?Send)]
impl AgentCliUpdates for Updates {
    async fn status(
        &self,
        request: AgentCliUpdateStatusRequest,
    ) -> ExecutorResult<AgentCliUpdateStatus> {
        self.seen.borrow_mut().push(request);
        Ok(status(false))
    }
    async fn start_update(&self) -> ExecutorResult<AgentCliUpdateStatus> {
        self.starts.set(self.starts.get() + 1);
        if self.unsupported.get() {
            Err(AgentIntegrationError::new(
                AgentIntegrationErrorCode::OPERATION_UNSUPPORTED,
                "Update it with the tool that installed it.",
                false,
                None,
            )
            .into())
        } else {
            Ok(status(true))
        }
    }
}

remote_fault_test! {
async fn cli_update_status_and_start_cross_the_primary_link() {
    in_both_directions_with_provider(Updates::install, async |fixture, native| {
        let integration = fixture.integration().await;
        let updates = integration.cli_updates.as_ref().unwrap();
        let mut read = fixture
            .from_controller
            .observe("request", "cliUpdates.status");
        let mut start = fixture
            .from_controller
            .observe("request", "cliUpdates.startUpdate");
        assert_eq!(
            updates
                .status(AgentCliUpdateStatusRequest {
                    refresh: true,
                    signal: Some(CancellationToken::new())
                })
                .await
                .unwrap(),
            status(false)
        );
        assert_eq!(updates.start_update().await.unwrap(), status(true));
        assert_eq!(native.starts.get(), 1);
        assert_eq!(read.recv().await.unwrap().session.lane, RpcLane::Primary);
        assert_eq!(start.recv().await.unwrap().session.lane, RpcLane::Primary);
        let calls = native.seen.borrow();
        let [call] = calls.as_slice() else {
            panic!("expected one status read");
        };
        assert!(call.refresh);
        assert!(
            call.signal
                .as_ref()
                .is_some_and(|signal| !signal.is_cancelled())
        );
    })
    .await;
}
}

remote_fault_test! {
async fn controller_rejects_a_malformed_cli_update_status() {
    in_both_directions_with_provider(Updates::install, async |fixture, _| {
        let integration = fixture.integration().await;
        let mut frames = fixture.from_worker.hold("result", "cliUpdates.status");
        let mut reading = Box::pin(integration.cli_updates.as_ref().unwrap().status(
            AgentCliUpdateStatusRequest {
                refresh: false,
                signal: None,
            },
        ));
        assert!(poll!(&mut reading).is_pending());
        frames
            .recv()
            .await
            .unwrap()
            .release_edited(|frame| frame["value"]["advisory"] = json!("stale"));
        let error = reading.await.unwrap_err();
        assert_eq!(
            error.downcast_ref::<AgentIntegrationError>().unwrap().code,
            AgentIntegrationErrorCode::PROVIDER_FAILURE
        );
    })
    .await;
}
}

remote_fault_test! {
async fn unsupported_cli_update_preserves_the_provider_error() {
    in_both_directions_with_provider(Updates::install, async |fixture, native| {
        let integration = fixture.integration().await;
        native.unsupported.set(true);
        let error = integration
            .cli_updates
            .as_ref()
            .unwrap()
            .start_update()
            .await
            .unwrap_err();
        let provider = error
            .downcast_ref::<AgentIntegrationError>()
            .or_else(|| error.downcast_ref::<AgentCallError>().map(|error| &**error))
            .unwrap();
        assert_eq!(
            provider.code,
            AgentIntegrationErrorCode::OPERATION_UNSUPPORTED
        );
        assert_eq!(
            provider.message,
            "Update it with the tool that installed it."
        );
        assert_eq!(native.starts.get(), 1);
    })
    .await;
}
}
