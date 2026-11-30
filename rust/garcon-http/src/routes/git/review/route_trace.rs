use garcon_base::log::Logger;
use garcon_contract::{
    git::{
        GitCommitSnapshotResponse, GitComparisonFreshnessResponse, GitComparisonSnapshotResponse,
        GitHistoryCommitListResponse, GitQuickSummaryResponse, GitReviewDocumentFileBodiesResponse,
        GitWorkbenchSnapshotResponse, GitWorkingTreeFingerprintResponse,
    },
    git_diagnostics::{GitOperationDiagnostics, GitReviewRoutePhaseName},
};
use garcon_js::{json::stringify, math_round};
use serde_json::json;

pub(in crate::routes::git) struct GitRouteTrace {
    route: &'static str,
    status: &'static str,
    metrics: TraceMetrics,
}

enum TraceMetrics {
    CommandsOnly,
    DocumentBodies,
    Summary(Option<(usize, f64)>),
}

pub(super) struct TraceTimings {
    pub total: f64,
    pub git: f64,
    pub call: f64,
    pub serialize: f64,
}

impl GitRouteTrace {
    fn new(route: &'static str, status: &'static str, metrics: TraceMetrics) -> Self {
        Self {
            route,
            status,
            metrics,
        }
    }

    pub(super) fn measures_summary(&self) -> bool {
        matches!(self.metrics, TraceMetrics::Summary(_))
    }

    pub(super) fn log(
        &self,
        logger: &dyn Logger,
        diagnostics: Option<&GitOperationDiagnostics>,
        response_bytes: usize,
        time: TraceTimings,
    ) {
        let metrics = diagnostics
            .filter(|_| !matches!(self.metrics, TraceMetrics::CommandsOnly))
            .map(|d| &d.metrics);
        let commands = diagnostics.map_or(&[][..], |d| d.commands.as_slice());
        let slowest = commands.iter().reduce(|left, right| {
            if right.duration_ms.0 > left.duration_ms.0 {
                right
            } else {
                left
            }
        });
        let command = slowest
            .and_then(|command| command.command.split_ascii_whitespace().next())
            .filter(|command| {
                command
                    .bytes()
                    .all(|b| b.is_ascii_alphabetic() || b == b'-')
            });
        let mut phases = Vec::new();
        let phase = |name, duration| json!({"name": name, "durationMs": math_round(duration)});
        if let Some(metrics) = metrics {
            phases.extend(
                metrics
                    .phases
                    .iter()
                    .map(|p| phase(p.name, p.duration_ms.0)),
            );
        }
        if self.measures_summary() {
            phases.push(phase(GitReviewRoutePhaseName::SummaryGit, time.call));
        }
        phases.push(phase(GitReviewRoutePhaseName::Serialize, time.serialize));
        let mut fields = json!({
            "route": self.route,
            "status": self.status,
            "durationMs": math_round(time.total),
            "commandCount": commands.len(),
            "gitDurationMs": math_round(time.git),
            "maxGitDurationMs": math_round(slowest.map_or(0.0, |cmd| cmd.duration_ms.0)),
            "slowestGitCommand": command,
            "responseBytes": response_bytes,
            "phases": phases,
        });
        let (file_count, row_count) = match self.metrics {
            TraceMetrics::Summary(Some((files, rows))) => (Some(files as f64), Some(rows)),
            _ => (
                metrics.and_then(|m| m.file_count).map(|n| n.0),
                metrics.and_then(|m| m.row_count).map(|n| n.0),
            ),
        };
        for (key, value) in [
            ("fileCount", file_count),
            ("rowCount", row_count),
            ("cacheHits", metrics.and_then(|m| m.cache_hits).map(|n| n.0)),
            (
                "batchCount",
                metrics.and_then(|m| m.batch_count).map(|n| n.0),
            ),
            (
                "bisectionCount",
                metrics.and_then(|m| m.bisection_count).map(|n| n.0),
            ),
        ] {
            if let Some(value) = value {
                fields[key] = json!(value);
            }
        }
        logger.debug(&format!("git workbench route {}", stringify(&fields)));
    }
}

impl From<&GitHistoryCommitListResponse> for GitRouteTrace {
    fn from(_: &GitHistoryCommitListResponse) -> Self {
        Self::new("history-commits", "ready", TraceMetrics::CommandsOnly)
    }
}

impl From<&GitCommitSnapshotResponse> for GitRouteTrace {
    fn from(response: &GitCommitSnapshotResponse) -> Self {
        let (status, counts) = match response {
            GitCommitSnapshotResponse::Ready(snapshot) => (
                "ready",
                Some((
                    snapshot.files.len(),
                    snapshot
                        .files
                        .iter()
                        .map(|file| file.estimated_rows.0)
                        .sum(),
                )),
            ),
            GitCommitSnapshotResponse::NotFound { .. } => ("not-found", None),
        };
        Self::new(
            "history-commit-snapshot",
            status,
            TraceMetrics::Summary(counts),
        )
    }
}

impl From<&GitWorkbenchSnapshotResponse> for GitRouteTrace {
    fn from(response: &GitWorkbenchSnapshotResponse) -> Self {
        let (status, counts) = match response {
            GitWorkbenchSnapshotResponse::Ready(snapshot) => (
                "ready",
                Some((
                    snapshot.review_summary.files.len(),
                    snapshot
                        .review_summary
                        .files
                        .iter()
                        .map(|file| file.estimated_rows.0)
                        .sum(),
                )),
            ),
            GitWorkbenchSnapshotResponse::NotGitRepository { .. } => ("not-git-repository", None),
        };
        Self::new("workbench-snapshot", status, TraceMetrics::Summary(counts))
    }
}

impl From<&GitWorkingTreeFingerprintResponse> for GitRouteTrace {
    fn from(response: &GitWorkingTreeFingerprintResponse) -> Self {
        use GitWorkingTreeFingerprintResponse::*;
        let status = match response {
            Ready { .. } => "ready",
            NotGitRepository { .. } => "not-git-repository",
            Unknown { .. } => "unknown",
        };
        Self::new(
            "working-tree-fingerprint",
            status,
            TraceMetrics::CommandsOnly,
        )
    }
}

impl From<&GitQuickSummaryResponse> for GitRouteTrace {
    fn from(response: &GitQuickSummaryResponse) -> Self {
        use GitQuickSummaryResponse::*;
        let status = match response {
            Ready { .. } => "ready",
            NotGitRepository { .. } => "not-git-repository",
            Unknown { .. } => "unknown",
        };
        Self::new("quick-summary", status, TraceMetrics::CommandsOnly)
    }
}

impl From<&GitReviewDocumentFileBodiesResponse> for GitRouteTrace {
    fn from(response: &GitReviewDocumentFileBodiesResponse) -> Self {
        use GitReviewDocumentFileBodiesResponse::*;
        let status = match response {
            Ready { .. } => "ready",
            Stale { .. } => "stale",
            DocumentExpired { .. } => "document-expired",
        };
        Self::new(
            "review-document-files",
            status,
            TraceMetrics::DocumentBodies,
        )
    }
}

impl From<&GitComparisonSnapshotResponse> for GitRouteTrace {
    fn from(response: &GitComparisonSnapshotResponse) -> Self {
        use GitComparisonSnapshotResponse::*;
        let (status, counts) = match response {
            Ready(snapshot) => (
                "ready",
                Some((
                    snapshot.files.len(),
                    snapshot
                        .files
                        .iter()
                        .map(|file| file.estimated_rows.0)
                        .sum(),
                )),
            ),
            NotFound { .. } => ("not-found", None),
            NoMergeBase { .. } => ("no-merge-base", None),
            WorkingTreeChanging { .. } => ("working-tree-changing", None),
        };
        Self::new("comparison-snapshot", status, TraceMetrics::Summary(counts))
    }
}

impl From<&GitComparisonFreshnessResponse> for GitRouteTrace {
    fn from(response: &GitComparisonFreshnessResponse) -> Self {
        use GitComparisonFreshnessResponse::*;
        let status = match response {
            Ready { .. } => "ready",
            NotFound { .. } => "not-found",
        };
        Self::new("comparison-freshness", status, TraceMetrics::CommandsOnly)
    }
}
