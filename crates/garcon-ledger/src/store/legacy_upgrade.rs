use std::{error::Error, fmt, rc::Rc};

use futures::future::LocalBoxFuture;
use garcon_contract::error_codes::ErrorCode;
use garcon_interface::domain_error::{DomainError, transcript_unavailable_message};

use crate::{blocking_store::OpenMode, directories::LedgerFormat, errors::LedgerError};

use super::{LedgerKey, LedgerPin, TranscriptLedgerStore, WritablePinError};

pub trait LegacyLedgerUpgrade {
    fn upgrade<'a>(
        &'a self,
        store: &'a Rc<TranscriptLedgerStore>,
        key: &'a LedgerKey,
    ) -> LocalBoxFuture<'a, Result<(), LegacyUpgradeRefusal>>;

    fn release<'a>(&'a self, _chat_id: &'a str) -> LocalBoxFuture<'a, ()> {
        Box::pin(async {})
    }

    fn prioritize(&self, _chat_id: &str) {}
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LegacyUpgradeRefusal {
    Permanent { chat_id: String },
    Temporary { chat_id: String },
}

impl LegacyUpgradeRefusal {
    fn retryable(&self) -> bool {
        matches!(self, Self::Temporary { .. })
    }
}

impl fmt::Display for LegacyUpgradeRefusal {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(transcript_unavailable_message(self.retryable()))
    }
}

impl From<LegacyUpgradeRefusal> for Box<dyn Error> {
    fn from(refusal: LegacyUpgradeRefusal) -> Self {
        let (chat_id, status, retryable) = match refusal {
            LegacyUpgradeRefusal::Permanent { chat_id } => (chat_id, 422, false),
            LegacyUpgradeRefusal::Temporary { chat_id } => (chat_id, 503, true),
        };
        DomainError::new(
            ErrorCode::TRANSCRIPT_UNAVAILABLE,
            transcript_unavailable_message(retryable),
            status,
            retryable,
        )
        .with_cause(LedgerError::LegacyLedgerReadOnly { chat_id }.into())
        .into()
    }
}

impl TranscriptLedgerStore {
    pub fn install_legacy_upgrade(&self, upgrade: Rc<dyn LegacyLedgerUpgrade>) {
        *self.legacy_upgrade.borrow_mut() = Some(upgrade);
    }

    pub(super) async fn upgrade_legacy_ledger(
        self: &Rc<Self>,
        key: &LedgerKey,
    ) -> Result<(), LegacyUpgradeRefusal> {
        let upgrade = self.legacy_upgrade.borrow().clone();
        match upgrade {
            Some(upgrade) => upgrade.upgrade(self, key).await,
            None => Err(LegacyUpgradeRefusal::Permanent {
                chat_id: key.chat_id().into(),
            }),
        }
    }

    pub(super) async fn release_legacy_upgrade(&self, chat_id: &str) {
        let upgrade = self.legacy_upgrade.borrow().clone();
        if let Some(upgrade) = upgrade {
            upgrade.release(chat_id).await;
        }
    }

    pub fn prioritize_legacy_read(&self, key: &LedgerKey, pin: &LedgerPin) {
        if self
            .ledger_format_for_pin(key, pin)
            .is_ok_and(|format| format == LedgerFormat::Legacy)
            && let Some(upgrade) = self.legacy_upgrade.borrow().clone()
        {
            upgrade.prioritize(key.chat_id());
        }
    }

    pub async fn probe_existing_writable_pinned(
        self: &Rc<Self>,
        key: &LedgerKey,
    ) -> Result<Option<LedgerPin>, WritablePinError> {
        self.acquire_writable_pinned(key, OpenMode::ProbeExisting)
            .await
    }
}
