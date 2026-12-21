pub mod compaction;
pub mod context;
pub mod outcome;
pub mod prepared_store;
pub mod segment_types;
pub mod segments;

use garcon_base::keyed_lock::LockAborted;
use tokio_util::sync::CancellationToken;

fn check_signal(signal: Option<&CancellationToken>) -> Result<(), LockAborted> {
    if signal.is_some_and(CancellationToken::is_cancelled) {
        Err(LockAborted)
    } else {
        Ok(())
    }
}
