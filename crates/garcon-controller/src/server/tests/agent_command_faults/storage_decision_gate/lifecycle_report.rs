#![allow(dead_code, reason = "lifecycle leaves register against this collector")]

use std::path::PathBuf;

use super::*;

pub(super) struct LifecycleCapture {
    output: PathBuf,
    recorder: &'static Recorder,
    artifact: Value,
}

pub(super) enum ShutdownScenario {
    Normal,
    DroppedWaiter,
    StartupUnwind,
    TerminalCloseFailure { error_dropped: Instant },
}

pub(super) struct ShutdownEvidence {
    pub scenario: ShutdownScenario,
    pub entered: Instant,
    pub denied: Instant,
    pub released: Instant,
    pub retired: Instant,
    pub acquired: Instant,
    pub reopened: Instant,
}

pub(super) enum ScanRejection {
    StaleView,
    CorruptNotice { ordinal: u64 },
}

pub(super) struct ScanBoundary {
    pub view_id: String,
    pub ordinal: u64,
}

pub(super) struct ScanRejectionEvidence {
    pub rejection: ScanRejection,
    pub scanned_view_id: String,
    pub last_page_ordinal: u64,
    pub before: ScanBoundary,
    pub after: ScanBoundary,
}

impl LifecycleCapture {
    pub fn new(gate: &Gate<'_>, healthy_view: &str) -> Self {
        let output = std::env::var_os("GARCON_GATE_OUTPUT")
            .expect("set GARCON_GATE_OUTPUT to the JSON artifact path");
        let capture = Self {
            output: output.into(),
            recorder: gate.recorder,
            artifact: json!({"schemaVersion": 1, "metadata": metadata(gate.root), "ledgerLifecycleGate": true,
                "releaseBoundary": "before-unlock", "complete": false,
                "inlineControl": std::env::var("GARCON_GATE_LIFECYCLE_INLINE_CONTROL").ok().filter(|name| !name.is_empty()),
                "healthyProbe": {"chatId": HEALTHY_CHAT, "viewId": healthy_view},
                "held_io": [], "warm_latency": [], "warm_read": null, "memory": null}),
        };
        capture.write();
        capture
    }

    pub fn save_trial(&mut self, trial: Value) {
        self.push("held_io", trial);
    }

    pub fn save_shutdown(&mut self, evidence: ShutdownEvidence) {
        let at = |when| self.recorder.micros(when);
        let (scenario, retirement) = match evidence.scenario {
            ShutdownScenario::Normal => ("normal", "physical-close"),
            ShutdownScenario::DroppedWaiter => ("dropped-waiter", "physical-close"),
            ShutdownScenario::StartupUnwind => ("startup-unwind", "physical-close"),
            ShutdownScenario::TerminalCloseFailure { .. } => {
                ("terminal-close-failure", "process-exit")
            }
        };
        let mut row = json!({"scenario": scenario, "denial": "in-use", "retirement": retirement,
            "enteredUs": at(evidence.entered), "deniedUs": at(evidence.denied), "releasedUs": at(evidence.released),
            "retiredUs": at(evidence.retired), "acquiredUs": at(evidence.acquired), "reopenedUs": at(evidence.reopened)});
        if let ShutdownScenario::TerminalCloseFailure { error_dropped } = evidence.scenario {
            row["errorDroppedUs"] = json!(at(error_dropped));
        }
        self.push("shutdownLease", row);
    }

    pub fn save_scan_rejection(&mut self, evidence: ScanRejectionEvidence) {
        let (scenario, outcome) = match evidence.rejection {
            ScanRejection::StaleView => ("stale-view", "stale-view"),
            ScanRejection::CorruptNotice { .. } => ("corrupt-row", "undecodable-row"),
        };
        let mut row = json!({"scenario": scenario, "outcome": outcome, "scannedViewId": evidence.scanned_view_id,
            "lastPageOrdinal": evidence.last_page_ordinal,
            "boundaryBefore": {"viewId": evidence.before.view_id, "ordinal": evidence.before.ordinal},
            "boundaryAfter": {"viewId": evidence.after.view_id, "ordinal": evidence.after.ordinal}});
        if let ScanRejection::CorruptNotice { ordinal } = evidence.rejection {
            row["rejectedOrdinal"] = json!(ordinal);
            row["rowKind"] = json!("notice");
        }
        self.push("boundedScanRejections", row);
    }

    pub async fn capture_warm_measurements(&mut self, gate: &Gate<'_>, healthy_view: &str) {
        let idle = warm::idle(gate, healthy_view).await;
        let (read, loaded) = warm::run(gate, |round| self.push("warm_latency", round)).await;
        self.artifact["warm_read"] = read;
        self.artifact["memory"] = json!({"unit": "bytes", "scope": "controller and loopback driver in one test process",
            "idleAfterWarmup": idle, "loadedAt64Sockets": loaded,
            "loadedPeakRssBytes": loaded.iter().map(|cell| cell.peak_rss_bytes).max().unwrap()});
        self.write();
    }

    pub fn finish(mut self) {
        self.artifact["held_io_summary"] = held::summarize(&self.artifact["held_io"]);
        assert!(
            !self.artifact["warm_read"].is_null(),
            "lifecycle capture is missing warm measurements"
        );
        self.artifact["complete"] = json!(true);
        self.write();
    }

    fn push(&mut self, name: &str, row: Value) {
        let field = &mut self.artifact[name];
        if field.is_null() {
            *field = json!([]);
        }
        field.as_array_mut().unwrap().push(row);
        self.write();
    }

    fn write(&self) {
        std::fs::write(
            &self.output,
            serde_json::to_vec_pretty(&self.artifact).unwrap(),
        )
        .unwrap();
    }
}
