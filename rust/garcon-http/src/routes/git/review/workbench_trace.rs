use garcon_base::log::Logger;
use garcon_contract::{
    git::{GitWorkbenchSnapshotResponse, GitWorkingTreeFingerprintResponse},
    git_diagnostics::{GitOperationDiagnostics, GitReviewRoutePhaseName},
};
use garcon_js::{json::stringify, math_round};
use serde_json::json;

pub(in crate::routes::git) enum WorkbenchTrace {
    Snapshot { counts: Option<(usize, f64)> },
    Fingerprint { status: &'static str },
}

pub(super) struct TraceTimings {
    pub total: f64,
    pub git: f64,
    pub call: f64,
    pub serialize: f64,
}

impl WorkbenchTrace {
    pub(in crate::routes::git) fn snapshot(response: &GitWorkbenchSnapshotResponse) -> Self {
        Self::Snapshot {
            counts: match response {
                GitWorkbenchSnapshotResponse::Ready(snapshot) => Some((
                    snapshot.review_summary.files.len(),
                    snapshot
                        .review_summary
                        .files
                        .iter()
                        .map(|file| file.estimated_rows.0)
                        .sum(),
                )),
                GitWorkbenchSnapshotResponse::NotGitRepository { .. } => None,
            },
        }
    }

    pub(in crate::routes::git) fn fingerprint(
        response: &GitWorkingTreeFingerprintResponse,
    ) -> Self {
        use GitWorkingTreeFingerprintResponse::*;
        Self::Fingerprint {
            status: match response {
                Ready { .. } => "ready",
                NotGitRepository { .. } => "not-git-repository",
                Unknown { .. } => "unknown",
            },
        }
    }

    pub(super) fn log(
        &self,
        logger: &dyn Logger,
        diagnostics: Option<&GitOperationDiagnostics>,
        response_bytes: usize,
        time: TraceTimings,
    ) {
        let (route, status) = match self {
            Self::Snapshot { counts: Some(_) } => ("workbench-snapshot", "ready"),
            Self::Snapshot { counts: None } => ("workbench-snapshot", "not-git-repository"),
            Self::Fingerprint { status } => ("working-tree-fingerprint", *status),
        };
        let metrics = diagnostics
            .filter(|_| matches!(self, Self::Snapshot { .. }))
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
        if matches!(self, Self::Snapshot { .. }) {
            phases.push(phase(GitReviewRoutePhaseName::SummaryGit, time.call));
        }
        phases.push(phase(GitReviewRoutePhaseName::Serialize, time.serialize));
        let mut fields = json!({
            "route": route,
            "status": status,
            "durationMs": math_round(time.total),
            "commandCount": commands.len(),
            "gitDurationMs": math_round(time.git),
            "maxGitDurationMs": math_round(slowest.map_or(0.0, |cmd| cmd.duration_ms.0)),
            "slowestGitCommand": command,
            "responseBytes": response_bytes,
            "phases": phases,
        });
        let (file_count, row_count) = match self {
            Self::Snapshot {
                counts: Some((files, rows)),
            } => (Some(*files as f64), Some(*rows)),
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
