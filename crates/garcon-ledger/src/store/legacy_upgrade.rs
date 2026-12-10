use std::rc::Rc;

use futures::future::LocalBoxFuture;

use crate::{errors::LedgerError, sqlite_operations::LedgerResult};

use super::{LedgerKey, TranscriptLedgerStore};

pub trait LegacyLedgerUpgrade {
    fn upgrade<'a>(
        &'a self,
        store: &'a Rc<TranscriptLedgerStore>,
        key: &'a LedgerKey,
    ) -> LocalBoxFuture<'a, LedgerResult<()>>;
}

impl TranscriptLedgerStore {
    pub fn install_legacy_upgrade(&self, upgrade: Rc<dyn LegacyLedgerUpgrade>) {
        *self.legacy_upgrade.borrow_mut() = Some(upgrade);
    }

    pub(super) async fn upgrade_legacy_ledger(
        self: &Rc<Self>,
        key: &LedgerKey,
    ) -> LedgerResult<()> {
        let upgrade = self.legacy_upgrade.borrow().clone();
        match upgrade {
            Some(upgrade) => upgrade.upgrade(self, key).await,
            None => Err(LedgerError::LegacyLedgerReadOnly {
                chat_id: key.chat_id().into(),
            }
            .into()),
        }
    }
}
