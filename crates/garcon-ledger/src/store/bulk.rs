use std::rc::Rc;

use rusqlite::params;
use serde::Serialize;

use crate::{
    connection_setup::{to_view, view_record},
    contracts::{LedgerRowDraft, TranscriptView, TranscriptViewId, TranscriptViewStatus},
    errors::LedgerError,
    input_composition::ResendCache,
    sqlite_operations::{LedgerResult, next_ordinal, run_timed_transaction, with_warm_writer_io},
    staging_views::promote_staging_view,
    write_timings::measure_ledger_write,
};

use super::{
    InitializeViewInput, LedgerAdmissionError, LedgerKey, TranscriptLedgerStore, assert_current,
    validate_content_start_ordinal,
};

mod managed;
mod seed_error;
pub use managed::ManagedStagedView;
pub use seed_error::SeedError;

pub struct StageViewInput<'a> {
    pub view_id: TranscriptViewId,
    pub content_start_ordinal: u64,
    pub rows: &'a [LedgerRowDraft],
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ViewContext<'a> {
    chat_id: &'a str,
    view_id: &'a TranscriptViewId,
}

impl TranscriptLedgerStore {
    #[cfg(feature = "test-support")]
    pub fn retained_staging_count_for_test(&self, chat_id: &str) -> usize {
        self.staging.retained(chat_id).len()
    }

    pub async fn seed_current_view(
        self: &Rc<Self>,
        key: &LedgerKey,
        input: InitializeViewInput<'_>,
    ) -> Result<TranscriptView, SeedError> {
        self.seed_managed_with(
            key,
            input,
            None,
            || Ok::<(), std::convert::Infallible>(()),
            |_, _, _| Ok(()),
        )
        .await
    }

    fn promote_replacement(
        &self,
        chat_id: &str,
        expected_current_view_id: &TranscriptViewId,
        staging_view_id: &TranscriptViewId,
        resend: &mut Option<Box<ResendCache>>,
    ) -> LedgerResult<TranscriptView> {
        let tracker = self.activity_tracker();
        self.write(chat_id, |entry| {
            assert_current(entry, expected_current_view_id)?;
            let mut staging = view_record(&entry.db, staging_view_id, "staging")?
                .ok_or_else(|| LedgerError::Schema("Transcript staging view is missing".into()))?;
            let staging_next_ordinal = next_ordinal(entry.database(), staging_view_id.as_str())?;
            staging.status = "current".into();
            let promoted = to_view(&staging)?;
            measure_ledger_write(
                "ledger replacement promotion",
                ViewContext { chat_id, view_id: staging_view_id },
                tracker.as_ref(),
                |timings, _| {
                    with_warm_writer_io(entry, || run_timed_transaction(&entry.db, || {
                        let demoted = entry.db.prepare_cached(
                            "UPDATE transcript_views SET status = 'staging' WHERE status = 'current' AND view_id = ?"
                        )?.execute(params![expected_current_view_id.as_str()])?;
                        if demoted != 1 {
                            return Err(LedgerError::Schema("Transcript current view demotion failed".into()).into());
                        }
                        promote_staging_view(&entry.db, staging_view_id).map_err(Box::<dyn std::error::Error>::from)
                    }, timings))
                },
            )?;
            entry.current = Some(promoted.clone());
            entry.next_ordinal = staging_next_ordinal;
            entry.refresh_maintenance();
            let prior = std::mem::replace(
                entry.memory.resend.get_mut(),
                resend.take().map_or_else(ResendCache::default, |cache| *cache),
            );
            tokio::task::spawn_blocking(move || drop(prior));
            Self::record_checkpoint_commit(entry, || 0);
            Ok(promoted)
        }).map_err(Into::into)
    }
}

#[cfg(test)]
mod tests;
