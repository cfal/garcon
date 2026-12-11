use std::{error::Error, rc::Rc};

use futures::future::LocalBoxFuture;
use garcon_base::domain_error::{DomainError, transcript_unavailable_message};
use garcon_contract::error_codes::ErrorCode;

use crate::{directories::LedgerFormat, errors::LedgerError, sqlite_operations::LedgerResult};

use super::{LedgerKey, LedgerPin, TranscriptLedgerStore};

pub trait LegacyLedgerUpgrade {
    fn upgrade<'a>(
        &'a self,
        store: &'a Rc<TranscriptLedgerStore>,
        key: &'a LedgerKey,
    ) -> LocalBoxFuture<'a, LedgerResult<()>>;

    fn release<'a>(&'a self, _chat_id: &'a str) -> LocalBoxFuture<'a, ()> {
        Box::pin(async {})
    }

    fn prioritize(&self, _chat_id: &str) {}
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
            Some(upgrade) => upgrade.upgrade(self, key).await.map_err(|error| {
                if matches!(
                    error.downcast_ref(),
                    Some(LedgerError::LegacyLedgerReadOnly { .. })
                ) {
                    legacy_ledger_unavailable(key)
                } else {
                    error
                }
            }),
            None => Err(legacy_ledger_unavailable(key)),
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
    ) -> LedgerResult<Option<LedgerPin>> {
        let Some(pin) = self.probe_existing_pinned(key).await? else {
            return Ok(None);
        };
        if self.ledger_format_for_pin(key, &pin)? == LedgerFormat::V4 {
            return Ok(Some(pin));
        }
        drop(pin);
        self.upgrade_legacy_ledger(key).await?;
        let Some(pin) = self.probe_existing_pinned(key).await? else {
            return Ok(None);
        };
        if self.ledger_format_for_pin(key, &pin)? == LedgerFormat::V4 {
            return Ok(Some(pin));
        }
        Err(legacy_ledger_unavailable(key))
    }
}

pub(super) fn legacy_ledger_unavailable(key: &LedgerKey) -> Box<dyn Error> {
    legacy_ledger_unavailable_for_chat(key.chat_id(), false)
}

pub(crate) fn legacy_ledger_unavailable_for_chat(chat_id: &str, retryable: bool) -> Box<dyn Error> {
    DomainError::new(
        ErrorCode::TRANSCRIPT_UNAVAILABLE,
        transcript_unavailable_message(retryable),
        if retryable { 503 } else { 422 },
        retryable,
    )
    .with_cause(
        LedgerError::LegacyLedgerReadOnly {
            chat_id: chat_id.into(),
        }
        .into(),
    )
    .into()
}
