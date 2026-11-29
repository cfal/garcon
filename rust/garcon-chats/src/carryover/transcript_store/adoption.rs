use futures::future::LocalBoxFuture;
use garcon_contract::chat_types::ChatMessage;
use garcon_ledger::{
    adoption::{CarryoverQuarantine, TranscriptFrozenHistory},
    sqlite_operations::LedgerResult,
};
use tokio_util::sync::CancellationToken;

use super::CarryOverTranscriptStore;
use crate::registry_contracts::{CarryOverMigrationQuarantine, CarryOverSegmentRef};

impl TranscriptFrozenHistory<Vec<CarryOverSegmentRef>> for CarryOverTranscriptStore {
    fn revision(
        &self,
        carryover: &Vec<CarryOverSegmentRef>,
        quarantine: Option<&CarryoverQuarantine>,
    ) -> String {
        let quarantine = quarantine.map(|quarantine| CarryOverMigrationQuarantine {
            artifact_id: quarantine.artifact_id.clone(),
            error_code: quarantine.error_code.clone(),
        });
        self.revision(carryover, quarantine.as_ref())
    }

    fn load_all<'a>(
        &'a self,
        carryover: &'a Vec<CarryOverSegmentRef>,
        signal: CancellationToken,
    ) -> LocalBoxFuture<'a, LedgerResult<Vec<ChatMessage>>> {
        Box::pin(async move { self.load_all(carryover, Some(&signal)).await })
    }
}
