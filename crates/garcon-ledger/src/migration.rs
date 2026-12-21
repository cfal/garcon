use std::{rc::Rc, sync::Arc, sync::LazyLock, time::Duration};

use garcon_base::log::{ScopedLogger, create_logger};
use garcon_js::clock::{Clock, SystemClock, to_iso_string};

use crate::connection_setup::LedgerSynchronous;

mod builder;
mod control;
mod coordinator;
mod cutover;
mod digest;
mod failure;
mod files;
mod prepare;
mod progress;
mod recovery;
mod scan;
mod verifier;
mod worker;

pub use builder::{
    BuildRequest, BuiltLedger, LegacyLedgerBuilder, MigrationBuilder, MigrationReceipt,
    ReceiptRecord,
};
pub use control::BuildControl;
pub use coordinator::LedgerMigration;
pub use failure::{FailureKind, MigrationFailure};
pub use files::{ChatFiles, FileIdentity, SourceGeneration};
pub use progress::MigrationProgress;
pub(crate) use recovery::validate_pending_migration;
pub use verifier::{IndependentVerifier, MigrationVerifier};
pub use worker::{FREE_SPACE_HEADROOM_BYTES, FreeSpaceProbe};

static LOGGER: LazyLock<ScopedLogger> = LazyLock::new(|| create_logger("ledger-migration"));

const DEFAULT_STARTUP_DELAY: Duration = Duration::from_secs(20);
const DEFAULT_DUTY_CYCLE_PERCENT: u32 = 28;
const DEFAULT_LIVE_TURN_BACKOFF: Duration = Duration::from_secs(2);
const DEFAULT_BUSY_BACKOFF: Duration = Duration::from_secs(2);
const DEFAULT_LOW_DISK_PAUSE: Duration = Duration::from_secs(300);

pub struct LedgerMigrationOptions {
    pub startup_delay: Duration,
    pub duty_cycle_percent: u32,
    pub live_turn_backoff: Duration,
    pub busy_backoff: Duration,
    pub low_disk_pause: Duration,
    pub synchronous: LedgerSynchronous,
    pub builder: Arc<dyn MigrationBuilder>,
    pub verifier: Arc<dyn MigrationVerifier>,
    pub free_space: Arc<FreeSpaceProbe>,
    pub now: Rc<dyn Fn() -> String>,
    pub before_custody: Option<CustodyGate>,
    pub sync_directory: Arc<DirectorySync>,
}

pub type DirectorySync = dyn Fn(&std::path::Path) -> std::io::Result<()> + Send + Sync;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CustodyPhase {
    RecoveryAdmission,
    Recovery,
    Cutover,
}

pub type CustodyGate =
    Rc<dyn Fn(&str, CustodyPhase) -> futures::future::LocalBoxFuture<'static, ()>>;

impl Default for LedgerMigrationOptions {
    fn default() -> Self {
        Self {
            startup_delay: DEFAULT_STARTUP_DELAY,
            duty_cycle_percent: DEFAULT_DUTY_CYCLE_PERCENT,
            live_turn_backoff: DEFAULT_LIVE_TURN_BACKOFF,
            busy_backoff: DEFAULT_BUSY_BACKOFF,
            low_disk_pause: DEFAULT_LOW_DISK_PAUSE,
            synchronous: LedgerSynchronous::default(),
            builder: Arc::new(LegacyLedgerBuilder),
            verifier: Arc::new(IndependentVerifier),
            free_space: Arc::new(files::available_bytes),
            now: Rc::new(|| to_iso_string(SystemClock.now_ms()).unwrap_or_default()),
            before_custody: None,
            sync_directory: Arc::new(files::fsync_directory),
        }
    }
}

pub struct LedgerMigrationPorts {
    pub chat_exists: Rc<dyn Fn(&str) -> bool>,
    pub chat_busy: Rc<dyn Fn(&str) -> bool>,
    pub has_live_turns: Rc<dyn Fn() -> bool>,
}

impl Default for LedgerMigrationPorts {
    fn default() -> Self {
        Self {
            chat_exists: Rc::new(|_| true),
            chat_busy: Rc::new(|_| false),
            has_live_turns: Rc::new(|| false),
        }
    }
}

#[cfg(test)]
pub(crate) mod tests;
