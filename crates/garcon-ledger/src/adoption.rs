use std::{error::Error, rc::Rc};

use futures::future::LocalBoxFuture;
use garcon_base::{errors::NamedError, keyed_lock::KeyedLock};
use garcon_contract::{
    agent_integration::AgentSettingsEnvelope, chat_view::CARRYOVER_NOT_IMPORTED,
    transcript_seed::NativeSeedReceipt,
};
use garcon_interface::{
    domain_error::TranscriptHistoryUnavailableError, host::AgentLogger,
    producer::AgentEstablishedSession, transcript::AgentNativeSessionRef,
};
use garcon_js::{
    clock::{Clock, SystemClock, to_iso_string},
    json::Opaque,
};
use indexmap::IndexMap;
use serde_json::json;

use crate::{
    contracts::{LedgerRowData, LedgerRowDraft, TranscriptView, TranscriptViewId},
    errors::LedgerError,
    garcon_command_request::notice,
    sqlite_operations::LedgerResult,
    store::{
        InitializeViewInput, LedgerKey, LedgerKeyError, LedgerPin, TranscriptLedgerStore,
        TranscriptReadSignal,
    },
    view_reader::TranscriptViewAdoption,
};

pub const LAST_RELEASE_IMPORTING_CARRYOVER: &str = "0.4.2";

pub const HISTORY_NOT_IMPORTED_NOTICE: &str = "Earlier history was not imported. Reload this chat to import it from the agent's native history.";

#[derive(Debug, Clone, Default, PartialEq)]
pub struct TranscriptSessionCache {
    pub agent_session_id: Option<String>,
    pub native_session: Option<AgentNativeSessionRef>,
    pub native_seed_receipt: Option<NativeSeedReceipt>,
}

#[derive(Clone)]
pub struct RegisteredTranscriptChat {
    pub agent_id: String,
    pub executor_id: Option<String>,
    pub ownership_epoch: String,
    pub project_path: String,
    pub model: String,
    pub settings_by_agent: IndexMap<String, AgentSettingsEnvelope>,
    pub session: TranscriptSessionCache,
    pub carry_over_revision: String,
    pub legacy_carryover: bool,
}

pub trait TranscriptAdoptionRegistry {
    fn get_chat(&self, chat_id: &str) -> Option<RegisteredTranscriptChat>;
    fn update_session_cache(
        &self,
        chat_id: &str,
        value: TranscriptSessionCache,
    ) -> LedgerResult<()>;
}

pub type TranscriptAdoptedListener = dyn Fn(&str) -> LedgerResult<()>;

pub struct TranscriptAdoptionOptions {
    pub store: Rc<TranscriptLedgerStore>,
    pub registry: Rc<dyn TranscriptAdoptionRegistry>,
    pub on_adopted: Option<Rc<TranscriptAdoptedListener>>,
    pub logger: Option<Rc<dyn AgentLogger>>,
    pub clock: Option<Rc<dyn Clock>>,
}

pub struct TranscriptAdoptionService {
    options: TranscriptAdoptionOptions,
    locks: KeyedLock,
    clock: Rc<dyn Clock>,
}

impl TranscriptAdoptionService {
    pub fn new(mut options: TranscriptAdoptionOptions) -> Self {
        let clock = options.clock.take().unwrap_or_else(|| Rc::new(SystemClock));
        Self {
            options,
            locks: KeyedLock::default(),
            clock,
        }
    }

    pub fn capture_chat_key(&self, chat_id: &str) -> Result<LedgerKey, LedgerKeyError> {
        self.options.store.capture_chat_key(chat_id)
    }

    pub fn repair_pinned_existing(
        &self,
        key: &LedgerKey,
        pin: &LedgerPin,
        expected_view_id: &TranscriptViewId,
    ) -> LedgerResult<()> {
        let chat_id = key.chat_id();
        self.registered_chat(chat_id)?;
        let current = self
            .options
            .store
            .current_view_for_pin(key, pin)?
            .ok_or_else(|| LedgerError::ViewNotInitialized {
                chat_id: chat_id.into(),
            })?;
        if &current.view_id != expected_view_id {
            return Err(LedgerError::StaleView {
                chat_id: chat_id.into(),
                requested_view_id: expected_view_id.to_string(),
                current_view_id: current.view_id.to_string(),
            }
            .into());
        }
        self.repair_session_cache(chat_id)
    }

    async fn ensure_existing_key(
        &self,
        key: &LedgerKey,
        signal: Option<TranscriptReadSignal<'_>>,
    ) -> LedgerResult<TranscriptView> {
        let chat_id = key.chat_id();
        check_signal(signal)?;
        let ownership = self.registered_chat(chat_id)?.ownership_epoch;
        if let Some(view) = self.repair_existing_key(key, &ownership, signal).await? {
            return Ok(view);
        }
        self.locks
            .run_exclusive(
                chat_id,
                || async {
                    if let Some(view) = self.repair_existing_key(key, &ownership, signal).await? {
                        return Ok(view);
                    }
                    let rows = self.unimported_seed(self.registered_chat(chat_id)?)?;
                    self.options
                        .store
                        .seed_managed_with(
                            key,
                            InitializeViewInput {
                                view_id: None,
                                content_start_ordinal: 1,
                                rows: &rows,
                            },
                            signal,
                            || self.check_ownership(chat_id, &ownership),
                            |pin, view, promoted| {
                                self.check_ownership(chat_id, &ownership)?;
                                if promoted {
                                    self.notify_adopted(chat_id);
                                    self.check_ownership(chat_id, &ownership)?;
                                }
                                self.repair_pinned_existing(key, pin, &view.view_id)
                            },
                        )
                        .await
                        .map_err(Box::<dyn std::error::Error>::from)
                },
                None,
            )
            .await?
    }

    async fn repair_existing_key(
        &self,
        key: &LedgerKey,
        ownership: &str,
        signal: Option<TranscriptReadSignal<'_>>,
    ) -> LedgerResult<Option<TranscriptView>> {
        check_signal(signal)?;
        self.check_ownership(key.chat_id(), ownership)?;
        let pin = self.options.store.probe_existing_pinned(key).await?;
        check_signal(signal)?;
        self.check_ownership(key.chat_id(), ownership)?;
        let Some(pin) = pin else { return Ok(None) };
        let view = self.options.store.current_view_for_pin(key, &pin)?;
        if view.is_some() {
            self.repair_session_cache(key.chat_id())?;
        }
        Ok(view)
    }

    fn check_ownership(&self, chat_id: &str, expected: &str) -> LedgerResult<()> {
        if !self
            .options
            .registry
            .get_chat(chat_id)
            .is_some_and(|entry| entry.ownership_epoch == expected)
        {
            return Err(type_error(format!(
                "Chat ownership changed while adopting {chat_id}"
            )));
        }
        Ok(())
    }

    fn unimported_seed(
        &self,
        entry: RegisteredTranscriptChat,
    ) -> LedgerResult<Vec<LedgerRowDraft>> {
        if entry.legacy_carryover {
            return Err(TranscriptHistoryUnavailableError::new(
                CARRYOVER_NOT_IMPORTED,
                false,
                None,
            )
            .with_message(format!(
                "This chat has earlier history that this release cannot import. Open it once with Garcon {LAST_RELEASE_IMPORTING_CARRYOVER} to import it."
            ))
            .into());
        }
        let Some(agent_session_id) = entry.session.agent_session_id.filter(|id| !id.is_empty())
        else {
            return Ok(Vec::new());
        };
        let at = to_iso_string(self.clock.now_ms())?;
        Ok(vec![
            LedgerRowDraft {
                at: at.clone(),
                provider_meta: None,
                data: LedgerRowData::Session {
                    detail: AgentEstablishedSession {
                        agent_session_id,
                        native_session: entry.session.native_session,
                        native_seed_receipt: entry.session.native_seed_receipt,
                    },
                },
            },
            notice(
                &at,
                HISTORY_NOT_IMPORTED_NOTICE,
                json!({"type": "history-not-imported"}),
            ),
        ])
    }

    fn registered_chat(&self, chat_id: &str) -> LedgerResult<RegisteredTranscriptChat> {
        self.options.registry.get_chat(chat_id).ok_or_else(|| {
            type_error(format!(
                "Cannot adopt transcript for unknown chat {chat_id}"
            ))
        })
    }

    fn repair_session_cache(&self, chat_id: &str) -> LedgerResult<()> {
        let Some(entry) = self.options.registry.get_chat(chat_id) else {
            return Ok(());
        };
        let cache = match self
            .options
            .store
            .current_session(chat_id)?
            .map(|row| row.data)
        {
            Some(LedgerRowData::Session { detail }) => TranscriptSessionCache {
                agent_session_id: Some(detail.agent_session_id),
                native_session: detail.native_session,
                native_seed_receipt: detail.native_seed_receipt,
            },
            _ => TranscriptSessionCache::default(),
        };
        if entry.session != cache {
            self.options.registry.update_session_cache(chat_id, cache)?;
        }
        Ok(())
    }

    fn notify_adopted(&self, chat_id: &str) {
        if self
            .options
            .on_adopted
            .as_ref()
            .is_some_and(|listener| listener(chat_id).is_err())
            && let Some(logger) = &self.options.logger
        {
            logger.warn(
                "Transcript adoption notification failed.",
                Some(&IndexMap::from([(
                    "code".into(),
                    Opaque::from(json!("TRANSCRIPT_ADOPTION_NOTIFICATION_FAILED")),
                )])),
            );
        }
    }
}

impl TranscriptViewAdoption for TranscriptAdoptionService {
    fn ensure<'a>(
        &'a self,
        key: &'a LedgerKey,
        signal: Option<TranscriptReadSignal<'a>>,
    ) -> LocalBoxFuture<'a, LedgerResult<TranscriptView>> {
        Box::pin(self.ensure_existing_key(key, signal))
    }

    fn repair_pinned_existing(
        &self,
        key: &LedgerKey,
        pin: &LedgerPin,
        expected_view_id: &TranscriptViewId,
    ) -> LedgerResult<()> {
        TranscriptAdoptionService::repair_pinned_existing(self, key, pin, expected_view_id)
    }
}

fn check_signal(signal: Option<TranscriptReadSignal<'_>>) -> LedgerResult<()> {
    signal.map_or(Ok(()), TranscriptReadSignal::check)
}

fn type_error(message: impl Into<String>) -> Box<dyn Error> {
    NamedError {
        name: "TypeError".into(),
        message: message.into(),
        code: None,
    }
    .into()
}
