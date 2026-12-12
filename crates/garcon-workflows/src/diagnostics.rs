use garcon_contract::workflows::{WorkflowDiagnostic, WorkflowSeverity, WorkflowSourceRef};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiagnosticCode {
    BundleInvalidPath,
    BundleDuplicatePath,
    BundleMissingEntry,
    BundleEntryNotLua,
    BundleTooLarge,
    BundleDigestMismatch,
    UnsupportedSemantics,
    LuaSyntax,
    LuaRuntime,
    InvalidDeclaration,
    DuplicateAction,
    UnknownForkSource,
    MissingWorkflow,
    InvalidInputs,
    InvalidResult,
    InstructionLimit,
    MemoryLimit,
    DepthLimit,
    BranchLimit,
    SignalItemLimit,
    TraceLimit,
    FixtureLimit,
    Cancelled,
    DeadlineExceeded,
    OperationBudget,
    HistoryMismatch,
    ObservationRejected,
    SignalConflict,
    DuplicateSignal,
    DiagnosticsTruncated,
    PendingTruncated,
}

impl DiagnosticCode {
    pub fn as_str(self) -> &'static str {
        match self {
            DiagnosticCode::BundleInvalidPath => "bundle-invalid-path",
            DiagnosticCode::BundleDuplicatePath => "bundle-duplicate-path",
            DiagnosticCode::BundleMissingEntry => "bundle-missing-entry",
            DiagnosticCode::BundleEntryNotLua => "bundle-entry-not-lua",
            DiagnosticCode::BundleTooLarge => "bundle-too-large",
            DiagnosticCode::BundleDigestMismatch => "bundle-digest-mismatch",
            DiagnosticCode::UnsupportedSemantics => "unsupported-semantics",
            DiagnosticCode::LuaSyntax => "lua-syntax",
            DiagnosticCode::LuaRuntime => "lua-runtime",
            DiagnosticCode::InvalidDeclaration => "invalid-declaration",
            DiagnosticCode::DuplicateAction => "duplicate-action",
            DiagnosticCode::UnknownForkSource => "unknown-fork-source",
            DiagnosticCode::MissingWorkflow => "missing-workflow",
            DiagnosticCode::InvalidInputs => "invalid-inputs",
            DiagnosticCode::InvalidResult => "invalid-result",
            DiagnosticCode::InstructionLimit => "instruction-limit",
            DiagnosticCode::MemoryLimit => "memory-limit",
            DiagnosticCode::DepthLimit => "depth-limit",
            DiagnosticCode::BranchLimit => "branch-limit",
            DiagnosticCode::SignalItemLimit => "signal-item-limit",
            DiagnosticCode::TraceLimit => "trace-limit",
            DiagnosticCode::FixtureLimit => "fixture-limit",
            DiagnosticCode::Cancelled => "cancelled",
            DiagnosticCode::DeadlineExceeded => "deadline-exceeded",
            DiagnosticCode::OperationBudget => "operation-budget",
            DiagnosticCode::HistoryMismatch => "history-mismatch",
            DiagnosticCode::ObservationRejected => "observation-rejected",
            DiagnosticCode::SignalConflict => "signal-conflict",
            DiagnosticCode::DuplicateSignal => "duplicate-signal",
            DiagnosticCode::DiagnosticsTruncated => "diagnostics-truncated",
            DiagnosticCode::PendingTruncated => "pending-truncated",
        }
    }
}

pub(crate) fn error(
    code: DiagnosticCode,
    message: impl Into<String>,
    source: Option<WorkflowSourceRef>,
) -> WorkflowDiagnostic {
    WorkflowDiagnostic {
        severity: WorkflowSeverity::Error,
        code: code.as_str().to_owned(),
        message: bounded(message.into()),
        source,
    }
}

pub(crate) fn warning(
    code: DiagnosticCode,
    message: impl Into<String>,
    source: Option<WorkflowSourceRef>,
) -> WorkflowDiagnostic {
    WorkflowDiagnostic {
        severity: WorkflowSeverity::Warning,
        code: code.as_str().to_owned(),
        message: bounded(message.into()),
        source,
    }
}

const MAX_MESSAGE_BYTES: usize = 2048;

fn bounded(mut message: String) -> String {
    if message.len() <= MAX_MESSAGE_BYTES {
        return message;
    }
    let mut end = MAX_MESSAGE_BYTES;
    while !message.is_char_boundary(end) {
        end -= 1;
    }
    message.truncate(end);
    message.push('…');
    message
}
