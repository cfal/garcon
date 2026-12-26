pub use garcon_contract::workflows::{
    WORKFLOW_MAX_NAME_BYTES as MAX_NAME_BYTES, WORKFLOW_MAX_PENDING_BYTES as MAX_PENDING_BYTES,
    WORKFLOW_PENDING_ENTRY_BYTES as PENDING_ENTRY_BYTES,
};

pub const WORKFLOW_SCHEMA_VERSION: i64 = 6;
pub const MAX_ID_BYTES: usize = 256;
pub const MAX_REASON_BYTES: usize = 4 * 1024;
pub const MAX_SELECTIONS: usize = 1024;
pub const MAX_SNAPSHOT_BYTES: usize = 1024 * 1024;
pub const MAX_PAYLOAD_BYTES: usize = 256 * 1024;
pub const MAX_RUN_JOURNAL_BYTES: u64 = 16 * 1024 * 1024;
pub const MAX_RUN_TURN_OBSERVATIONS: usize = 128;
pub const MAX_TURN_EVIDENCE_BYTES: usize = MAX_RUN_TURN_OBSERVATIONS * MAX_PAYLOAD_BYTES;
pub const MAX_RUN_OPERATIONS: u64 = 4_096;
pub const MAX_RUN_SIGNALS: u64 = 1_024;
pub const MAX_ATTEMPT_SIGNAL_BYTES: usize = 1024 * 1024;
pub const MAX_BRANCH_DEPTH: usize = 32;
pub const MAX_COMMIT_ENTRIES: usize = 3_000;
pub const MAX_ATTEMPTS_PER_OPERATION: u32 = 32;
pub const MAX_LIVE_RUNS: u64 = 256;
pub const PAGE_SIZE: usize = 100;
pub const JOURNAL_PAGE_ROWS: usize = 256;
pub const JOURNAL_PAGE_BYTES: usize = 4 * 1024 * 1024;
