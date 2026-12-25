use std::{cell::RefCell, rc::Rc};

use garcon_base::errors::{DiagnosticError, ErrorMetadata};
use garcon_contract::script::{ScriptGetTurn, ScriptGetTurnResult};
use garcon_interface::producer::AgentFinalResponse;
use garcon_js::{
    clock::{Clock, InvalidTimeValue, to_iso_string},
    is_safe_integer,
    json::Opaque,
};
use indexmap::{IndexMap, IndexSet};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

mod chat_deletion;
mod payload;
mod receipt;
mod terminal_wait;

pub use chat_deletion::ChatDeletionReceipts;
use payload::compacted_payload_hash;
pub use payload::{command_payload_hash, compact_command_payload};
pub use receipt::{
    CommandLedgerChange, CommandLedgerDetail, CommandLedgerRecord, CommandLedgerStatus,
    CommandTerminalStatus, CommandTurnResult, DeferredForkSourceAffinity, DeferredNativeFork,
    ForkPreparationPhase, ForkPreparationState, InterruptionReason, NativeForkCleanup,
    StartedAgentSession, UnavailableTurnResultReason,
};
use terminal_wait::Waiter;

pub(crate) const LEDGER_RECORD_LIMIT: usize = 1000;
pub(crate) const STEER_IDENTITY_LIMIT: usize = 10_000;
pub const TURN_RESULT_BYTE_LIMIT: usize = 4 * 1024 * 1024;
pub(crate) const TOTAL_TURN_RESULT_BYTE_LIMIT: usize = 64 * 1024 * 1024;
pub const PRE_SCHEDULE_FAILURE_ERROR_CODE: &str = "PRE_SCHEDULE_FAILED";

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LedgerAcceptInput {
    pub command_type: String,
    pub chat_id: String,
    pub client_request_id: String,
    pub payload: Opaque,
    pub turn_id: Option<String>,
    pub entry_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum LedgerAcceptResult {
    Accepted { record: CommandLedgerRecord },
    Duplicate { record: CommandLedgerRecord },
    Conflict { record: CommandLedgerRecord },
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum CommandTerminalResult {
    Applied { record: CommandLedgerRecord },
    Duplicate { record: CommandLedgerRecord },
    Conflict { record: CommandLedgerRecord },
}

#[derive(Debug, Clone, Copy, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CommandLedgerOptions {
    pub steer_identity_limit: Option<f64>,
    pub record_limit: Option<f64>,
    pub turn_result_byte_limit: Option<f64>,
    pub total_turn_result_byte_limit: Option<f64>,
}

#[derive(Debug, thiserror::Error)]
#[error("The process-lifetime steering identity capacity is exhausted")]
pub struct SteerIdentityCapacityError;

impl DiagnosticError for SteerIdentityCapacityError {
    fn diagnostic_metadata(&self) -> ErrorMetadata<'_> {
        ErrorMetadata {
            name: "SteerIdentityCapacityError",
            code: None,
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum CommandLedgerError {
    #[error("steerIdentityLimit must be a positive safe integer")]
    InvalidSteerIdentityLimit,
    #[error("Command ledger identity index is stale for {0}")]
    StaleIdentityIndex(String),
    #[error("Turn {0} already has an immutable receipt owner")]
    TurnAlreadyOwned(String),
    #[error(transparent)]
    SteerIdentityCapacity(#[from] SteerIdentityCapacityError),
    #[error(transparent)]
    InvalidTime(#[from] InvalidTimeValue),
}

impl DiagnosticError for CommandLedgerError {
    fn diagnostic_metadata(&self) -> ErrorMetadata<'_> {
        match self {
            Self::SteerIdentityCapacity(error) => error.diagnostic_metadata(),
            Self::InvalidTime(_) => ErrorMetadata {
                name: "RangeError",
                code: None,
            },
            _ => ErrorMetadata {
                name: "Error",
                code: None,
            },
        }
    }
}

pub fn command_ledger_key(command_type: &str, chat_id: &str, client_request_id: &str) -> String {
    format!("{command_type}:{chat_id}:{client_request_id}")
}

fn turn_index_key(chat_id: &str, turn_id: &str) -> String {
    format!("{chat_id}:{turn_id}")
}

fn empty_payload() -> Opaque {
    Opaque::from_value(Value::Object(Map::new()))
}

type LiveRecord = Rc<RefCell<CommandLedgerRecord>>;
type RequestIdentity = (String, String);

#[derive(Default)]
struct LedgerState {
    records: IndexMap<String, (u64, LiveRecord)>,
    next_insertion: u64,
    steer_tombstones: IndexMap<String, CommandLedgerRecord>,
    keys_by_identity: IndexMap<RequestIdentity, String>,
    steer_identity_count: usize,
    turn_owner_index: IndexMap<String, String>,
    latest_indexed_turn: std::collections::HashMap<String, String>,
    terminal_waiters: IndexMap<String, IndexMap<u64, Waiter>>,
    next_waiter: u64,
    pending_chat_deletions: IndexSet<String>,
    captured_chat_deletion_receipts: IndexMap<String, Rc<()>>,
    result_bytes: i128,
    next_terminal_retention_ordinal: u64,
}

#[derive(Clone, Copy)]
enum ResultByteLimit {
    Bytes(i128),
    NumericBoundary(f64),
}

impl ResultByteLimit {
    fn new(option: Option<f64>, default: usize) -> Self {
        match option {
            None => Self::Bytes(default as i128),
            Some(limit) if is_safe_integer(limit.floor()) => Self::Bytes(limit.floor() as i128),
            Some(limit) => Self::NumericBoundary(limit),
        }
    }

    fn exceeded_by(self, bytes: i128) -> bool {
        match self {
            Self::Bytes(limit) => bytes > limit,
            Self::NumericBoundary(limit) => bytes as f64 > limit,
        }
    }
}

pub struct CommandLedger {
    state: Rc<RefCell<LedgerState>>,
    clock: Rc<dyn Clock>,
    steer_identity_limit: u64,
    record_limit: usize,
    turn_result_byte_limit: ResultByteLimit,
    total_turn_result_byte_limit: ResultByteLimit,
}

impl CommandLedger {
    pub fn new(
        options: CommandLedgerOptions,
        clock: Rc<dyn Clock>,
    ) -> Result<Self, CommandLedgerError> {
        let steer_identity_limit = options
            .steer_identity_limit
            .unwrap_or(STEER_IDENTITY_LIMIT as f64);
        if !is_safe_integer(steer_identity_limit) || steer_identity_limit < 1.0 {
            return Err(CommandLedgerError::InvalidSteerIdentityLimit);
        }
        Ok(Self {
            state: Rc::default(),
            clock,
            steer_identity_limit: steer_identity_limit as u64,
            record_limit: options.record_limit.map_or(LEDGER_RECORD_LIMIT, |limit| {
                if limit.is_nan() {
                    usize::MAX
                } else {
                    limit as usize
                }
            }),
            turn_result_byte_limit: ResultByteLimit::new(
                options.turn_result_byte_limit,
                TURN_RESULT_BYTE_LIMIT,
            ),
            total_turn_result_byte_limit: ResultByteLimit::new(
                options.total_turn_result_byte_limit,
                TOTAL_TURN_RESULT_BYTE_LIMIT,
            ),
        })
    }

    fn now(&self) -> Result<String, InvalidTimeValue> {
        to_iso_string(self.clock.now_ms())
    }

    pub async fn get_record(&self, key: &str) -> Option<CommandLedgerRecord> {
        self.state.borrow().record_or_tombstone(key)
    }

    pub fn script_turn_page(&self, input: &ScriptGetTurn) -> Option<ScriptGetTurnResult> {
        let live = self
            .state
            .borrow()
            .record_for_turn(&input.chat_id, &input.turn_id);
        let record = live.as_ref().map(|record| record.borrow());
        crate::agent_turn_receipt_projector::script_turn_page(input, record.as_deref())
    }

    pub async fn get_turn_record(
        &self,
        chat_id: &str,
        turn_id: &str,
    ) -> Option<CommandLedgerRecord> {
        self.state
            .borrow()
            .record_for_turn(chat_id, turn_id)
            .map(|record| record.borrow().clone())
    }

    pub async fn set_turn_result(
        &self,
        chat_id: &str,
        turn_id: &str,
        response: Option<&AgentFinalResponse>,
    ) -> Result<Option<CommandLedgerRecord>, CommandLedgerError> {
        use UnavailableTurnResultReason::{NoFinalResponse, RetentionPressure, TooLarge};
        let mut state = self.state.borrow_mut();
        let Some(live) = state.record_for_turn(chat_id, turn_id) else {
            return Ok(None);
        };
        let mut record = live.borrow_mut();
        if record.public_terminal_at().is_some_and(|at| !at.is_empty()) {
            return Ok(Some(record.clone()));
        }
        record.set_detail(CommandLedgerDetail::RunTerminalObserved(Some(true)));
        if record.turn_result().is_some() {
            return Ok(Some(record.clone()));
        }
        let result = match response {
            Some(AgentFinalResponse::Text { text } | AgentFinalResponse::LiteralText { text })
                if record.interruption_reason().is_none() && !record.status.unsuccessful() =>
            {
                let bytes = text.len();
                if self.turn_result_byte_limit.exceeded_by(bytes as i128) {
                    CommandTurnResult::unavailable(TooLarge)
                } else {
                    drop(record);
                    state.expire_terminal_results(bytes, self.total_turn_result_byte_limit);
                    let result =
                        if state.exceeds_result_limit(bytes, self.total_turn_result_byte_limit) {
                            CommandTurnResult::unavailable(RetentionPressure)
                        } else {
                            state.result_bytes += bytes as i128;
                            CommandTurnResult::Available {
                                text: text.clone(),
                                bytes,
                            }
                        };
                    let mut current = live.borrow_mut();
                    current.set_detail(CommandLedgerDetail::TurnResult(Some(result)));
                    current.updated_at = self.now()?;
                    return Ok(Some(current.clone()));
                }
            }
            _ => CommandTurnResult::unavailable(NoFinalResponse),
        };
        record.set_detail(CommandLedgerDetail::TurnResult(Some(result)));
        record.updated_at = self.now()?;
        Ok(Some(record.clone()))
    }

    pub async fn mark_interrupted_without_run_terminal(
        &self,
        chat_id: &str,
        turn_id: &str,
        reason: InterruptionReason,
    ) -> Result<Option<CommandLedgerRecord>, CommandLedgerError> {
        if let Some(record) = self.state.borrow().record_for_turn(chat_id, turn_id)
            && record.borrow().run_terminal_observed() == Some(&true)
        {
            return Ok(Some(record.borrow().clone()));
        }
        self.mark_public_terminal(chat_id, turn_id, Some(reason))
            .await
    }

    pub async fn mark_public_terminal(
        &self,
        chat_id: &str,
        turn_id: &str,
        interruption_reason: Option<InterruptionReason>,
    ) -> Result<Option<CommandLedgerRecord>, CommandLedgerError> {
        let mut state = self.state.borrow_mut();
        let Some(live) = state.record_for_turn(chat_id, turn_id) else {
            return Ok(None);
        };
        let defer_publication = state.pending_chat_deletions.contains(chat_id)
            || state
                .captured_chat_deletion_receipts
                .contains_key(&live.borrow().key);
        self.publish_terminal(&mut state, &live, interruption_reason, defer_publication)
            .map(Some)
    }

    fn publish_terminal(
        &self,
        state: &mut LedgerState,
        live: &LiveRecord,
        interruption_reason: Option<InterruptionReason>,
        defer_publication: bool,
    ) -> Result<CommandLedgerRecord, CommandLedgerError> {
        {
            let mut record = live.borrow_mut();
            if record.public_terminal_at().is_some_and(|at| !at.is_empty())
                || record.retained_private_terminal() == Some(&true)
            {
                return Ok(record.clone());
            }
            if let Some(reason) = interruption_reason {
                record.set_detail(CommandLedgerDetail::InterruptionReason(Some(reason)));
                record.status = CommandLedgerStatus::Finished;
            }
            state.clear_unsuccessful_result(&mut record);
            if record.turn_result().is_none() {
                record.set_detail(CommandLedgerDetail::TurnResult(Some(
                    CommandTurnResult::unavailable(UnavailableTurnResultReason::NoFinalResponse),
                )));
            }
            if defer_publication {
                return Ok(record.clone());
            }
            let now = self.now()?;
            record.set_detail(CommandLedgerDetail::PublicTerminalAt(Some(now.clone())));
            record.updated_at = now;
            record.payload = empty_payload();
            state.assign_terminal_retention_ordinal(&mut record);
            state.notify_terminal_waiters(&record);
        }
        state.expire_terminal_results(0, self.total_turn_result_byte_limit);
        state.trim_records(self.record_limit);
        Ok(live.borrow().clone())
    }

    pub fn unsettled_queue_receipt_keys(&self, chat_id: &str) -> IndexSet<String> {
        self.state
            .borrow()
            .records
            .values()
            .filter_map(|(_, live)| {
                let record = live.borrow();
                if record.chat_id == chat_id
                    && matches!(
                        record.command_type.as_str(),
                        "queue-entry-create"
                            | "queue-entry-replace"
                            | "queue-entry-delete"
                            | "queue-entry-move"
                    )
                    && !record.status.terminal()
                {
                    Some(record.key.clone())
                } else {
                    None
                }
            })
            .collect()
    }

    pub async fn observe(
        &self,
        input: &LedgerAcceptInput,
    ) -> Result<Option<LedgerAcceptResult>, CommandLedgerError> {
        let key = command_ledger_key(
            &input.command_type,
            &input.chat_id,
            &input.client_request_id,
        );
        let state = self.state.borrow();
        if let Some(record) = state.record_or_tombstone(&key) {
            let payload_hash = command_payload_hash(&input.payload);
            return Ok(Some(compare_payload(record, &payload_hash)));
        }
        state.conflicting_identity(input)
    }

    pub async fn accept(
        &self,
        input: &LedgerAcceptInput,
    ) -> Result<LedgerAcceptResult, CommandLedgerError> {
        let key = command_ledger_key(
            &input.command_type,
            &input.chat_id,
            &input.client_request_id,
        );
        let payload = compact_command_payload(&input.payload);
        let payload_hash = compacted_payload_hash(&payload);
        let mut state = self.state.borrow_mut();
        if let Some(existing) = state.live_record(&key) {
            let mut record = existing.borrow().clone();
            if record.payload_hash == payload_hash
                && record.status == CommandLedgerStatus::Failed
                && record
                    .error_code()
                    .is_some_and(|code| code == PRE_SCHEDULE_FAILURE_ERROR_CODE)
            {
                state.remove_turn_index(&record);
                state.discard_result(&mut existing.borrow_mut());
                let now = self.now()?;
                state.captured_chat_deletion_receipts.shift_remove(&key);
                record.payload = payload;
                record.status = CommandLedgerStatus::Accepted;
                record.reached_scheduled = false;
                record.accepted_at = now.clone();
                record.updated_at = now;
                record.turn_id.clone_from(&input.turn_id);
                record.entry_id.clone_from(&input.entry_id);
                use CommandLedgerDetail as D;
                for detail in [
                    D::Error(None),
                    D::ErrorCode(None),
                    D::DeliveryOutcome(None),
                    D::ForkPreparation(None),
                    D::RunTerminalObserved(None),
                    D::TurnResult(None),
                    D::InterruptionReason(None),
                    D::PublicTerminalAt(None),
                    D::RetainedPrivateTerminal(None),
                    D::TerminalRetentionOrdinal(None),
                ] {
                    record.set_detail(detail);
                }
                state.set_record(&key, record.clone());
                state.index_turn(&record)?;
                return Ok(LedgerAcceptResult::Accepted { record });
            }
            return Ok(compare_payload(record, &payload_hash));
        }
        if let Some(record) = state.steer_tombstones.get(&key) {
            return Ok(compare_payload(record.clone(), &payload_hash));
        }
        if let Some(conflict) = state.conflicting_identity(input)? {
            return Ok(conflict);
        }
        if input.command_type == "steer"
            && state.steer_identity_count as u64 >= self.steer_identity_limit
        {
            return Err(SteerIdentityCapacityError.into());
        }
        let now = self.now()?;
        let record = CommandLedgerRecord {
            key: key.clone(),
            command_type: input.command_type.clone(),
            chat_id: input.chat_id.clone(),
            client_request_id: input.client_request_id.clone(),
            payload_hash,
            payload,
            status: CommandLedgerStatus::Accepted,
            accepted_at: now.clone(),
            updated_at: now,
            turn_id: input.turn_id.clone(),
            entry_id: input.entry_id.clone(),
            reached_scheduled: false,
            details: Vec::new(),
            payload_at_end: false,
        };
        state.assert_turn_owner_available(&record)?;
        let live = state.set_record(&key, record);
        {
            let record = live.borrow();
            state
                .keys_by_identity
                .insert(identity(&record.chat_id, &record.client_request_id), key);
            if record.command_type == "steer" {
                state.steer_identity_count += 1;
            }
            state.index_turn(&record)?;
        }
        state.trim_records(self.record_limit);
        Ok(LedgerAcceptResult::Accepted {
            record: live.borrow().clone(),
        })
    }

    pub async fn update(
        &self,
        key: &str,
        patch: impl IntoIterator<Item = CommandLedgerChange>,
    ) -> Result<Option<CommandLedgerRecord>, CommandLedgerError> {
        let mut state = self.state.borrow_mut();
        let Some(existing) = state.live_record(key) else {
            return Ok(None);
        };
        let mut next = existing.borrow().clone();
        for change in patch {
            change.apply(&mut next);
        }
        next.updated_at = self.now()?;
        let live = Self::replace_record(&mut state, key, next, self.record_limit);
        Ok(Some(live.borrow().clone()))
    }

    pub async fn update_unless_status(
        &self,
        key: &str,
        blocked_statuses: &[CommandLedgerStatus],
        patch: impl IntoIterator<Item = CommandLedgerChange>,
    ) -> Result<Option<CommandLedgerRecord>, CommandLedgerError> {
        {
            let Some(existing) = self.state.borrow().live_record(key) else {
                return Ok(None);
            };
            let existing = existing.borrow();
            if blocked_statuses.contains(&existing.status) {
                return Ok(Some(existing.clone()));
            }
        }
        self.update(key, patch).await
    }

    pub async fn settle_terminal(
        &self,
        key: &str,
        status: CommandTerminalStatus,
        patch: impl IntoIterator<Item = CommandLedgerChange>,
    ) -> Result<Option<CommandTerminalResult>, CommandLedgerError> {
        let status = status.into();
        let mut state = self.state.borrow_mut();
        let Some(existing) = state.live_record(key) else {
            return Ok(None);
        };
        let mut next = existing.borrow().clone();
        if next.status.terminal() {
            return Ok(Some(if next.status == status {
                CommandTerminalResult::Duplicate { record: next }
            } else {
                CommandTerminalResult::Conflict { record: next }
            }));
        }
        for change in patch {
            change.apply(&mut next);
        }
        next.status = status;
        next.updated_at = self.now()?;
        next.payload = empty_payload();
        let live = Self::replace_record(&mut state, key, next, self.record_limit);
        Ok(Some(CommandTerminalResult::Applied {
            record: live.borrow().clone(),
        }))
    }

    fn replace_record(
        state: &mut LedgerState,
        key: &str,
        mut record: CommandLedgerRecord,
        record_limit: usize,
    ) -> LiveRecord {
        state.clear_unsuccessful_result(&mut record);
        state.assign_terminal_retention_ordinal(&mut record);
        let live = state.set_record(key, record);
        state.notify_terminal_waiters(&live.borrow());
        state.trim_records(record_limit);
        live
    }
}

fn compare_payload(record: CommandLedgerRecord, payload_hash: &str) -> LedgerAcceptResult {
    if record.payload_hash == payload_hash {
        LedgerAcceptResult::Duplicate { record }
    } else {
        LedgerAcceptResult::Conflict { record }
    }
}

fn identity(chat_id: &str, client_request_id: &str) -> RequestIdentity {
    (chat_id.into(), client_request_id.into())
}

impl LedgerState {
    fn live_record(&self, key: &str) -> Option<LiveRecord> {
        self.records.get(key).map(|(_, record)| Rc::clone(record))
    }

    fn set_record(&mut self, key: &str, record: CommandLedgerRecord) -> LiveRecord {
        let live = Rc::new(RefCell::new(record));
        if let Some((_, slot)) = self.records.get_mut(key) {
            let same_turn = {
                let (previous, next) = (slot.borrow(), live.borrow());
                previous.turn_id == next.turn_id
                    && previous.chat_id == next.chat_id
                    && previous.command_type == next.command_type
            };
            if !same_turn {
                self.captured_chat_deletion_receipts.shift_remove(key);
            }
            *slot = Rc::clone(&live);
        } else {
            self.next_insertion += 1;
            self.records
                .insert(key.into(), (self.next_insertion, Rc::clone(&live)));
        }
        live
    }

    fn next_record(&self, cursor: &mut u64) -> Option<LiveRecord> {
        let i = self
            .records
            .as_slice()
            .partition_point(|_, (ordinal, _)| ordinal <= cursor);
        let (_, (ordinal, record)) = self.records.get_index(i)?;
        *cursor = *ordinal;
        Some(Rc::clone(record))
    }

    fn record_or_tombstone(&self, key: &str) -> Option<CommandLedgerRecord> {
        self.live_record(key)
            .map(|record| record.borrow().clone())
            .or_else(|| self.steer_tombstones.get(key).cloned())
    }

    fn conflicting_identity(
        &self,
        input: &LedgerAcceptInput,
    ) -> Result<Option<LedgerAcceptResult>, CommandLedgerError> {
        let Some(key) = self
            .keys_by_identity
            .get(&identity(&input.chat_id, &input.client_request_id))
        else {
            return Ok(None);
        };
        let record = self
            .record_or_tombstone(key)
            .ok_or_else(|| CommandLedgerError::StaleIdentityIndex(key.clone()))?;
        Ok(Some(LedgerAcceptResult::Conflict { record }))
    }

    fn record_for_turn(&self, chat_id: &str, turn_id: &str) -> Option<LiveRecord> {
        let key = self
            .turn_owner_index
            .get(&turn_index_key(chat_id, turn_id))?;
        self.live_record(key)
    }

    fn assert_turn_owner_available(
        &self,
        record: &CommandLedgerRecord,
    ) -> Result<(), CommandLedgerError> {
        if let Some(turn_id) = record.turn_id.as_deref().filter(|turn| !turn.is_empty())
            && record.command_type != "steer"
            && self
                .turn_owner_index
                .get(&turn_index_key(&record.chat_id, turn_id))
                .is_some_and(|owner| owner != &record.key)
        {
            return Err(CommandLedgerError::TurnAlreadyOwned(turn_id.into()));
        }
        Ok(())
    }

    fn index_turn(&mut self, record: &CommandLedgerRecord) -> Result<(), CommandLedgerError> {
        self.assert_turn_owner_available(record)?;
        if let Some(turn_id) = record.turn_id.as_deref().filter(|turn| !turn.is_empty())
            && record.command_type != "steer"
        {
            self.turn_owner_index
                .insert(turn_index_key(&record.chat_id, turn_id), record.key.clone());
            self.latest_indexed_turn
                .insert(record.chat_id.clone(), turn_id.to_owned());
        }
        Ok(())
    }

    fn remove_turn_index(&mut self, record: &CommandLedgerRecord) {
        let Some(turn_id) = record.turn_id.as_deref().filter(|turn| !turn.is_empty()) else {
            return;
        };
        let key = turn_index_key(&record.chat_id, turn_id);
        if self.turn_owner_index.get(&key) == Some(&record.key) {
            self.turn_owner_index.shift_remove(&key);
            if self
                .latest_indexed_turn
                .get(&record.chat_id)
                .is_some_and(|latest| latest == turn_id)
            {
                self.latest_indexed_turn.remove(&record.chat_id);
            }
            self.complete_waiters(&key, None);
        }
    }

    fn clear_unsuccessful_result(&mut self, record: &mut CommandLedgerRecord) {
        if record.interruption_reason().is_some() || record.status.unsuccessful() {
            self.discard_result(record);
            record.set_detail(CommandLedgerDetail::TurnResult(Some(
                CommandTurnResult::unavailable(UnavailableTurnResultReason::NoFinalResponse),
            )));
        }
    }

    fn discard_result(&mut self, record: &mut CommandLedgerRecord) {
        if let Some(CommandTurnResult::Available { bytes, .. }) = record.turn_result() {
            self.result_bytes -= *bytes as i128;
        }
        record.set_detail(CommandLedgerDetail::TurnResult(None));
    }

    fn assign_terminal_retention_ordinal(&mut self, record: &mut CommandLedgerRecord) {
        if record.terminal_retention_ordinal().is_some() || !record.status.terminal() {
            return;
        }
        if record.command_type != "steer"
            && record.turn_id.as_ref().is_some_and(|id| !id.is_empty())
            && record.public_terminal_at().is_none_or(String::is_empty)
            && record.retained_private_terminal() != Some(&true)
        {
            return;
        }
        self.next_terminal_retention_ordinal += 1;
        record.set_detail(CommandLedgerDetail::TerminalRetentionOrdinal(Some(
            self.next_terminal_retention_ordinal,
        )));
    }

    fn trim_records(&mut self, record_limit: usize) {
        let evictable_count = self
            .records
            .values()
            .filter(|(_, record)| Self::is_evictable(&record.borrow()))
            .count();
        if evictable_count <= record_limit {
            return;
        }
        let mut evictable: Vec<_> = self
            .records
            .iter()
            .filter_map(|(key, (_, record))| {
                let record = record.borrow();
                let ordinal = record.terminal_retention_ordinal()?;
                Self::is_evictable(&record).then(|| (*ordinal, key.clone()))
            })
            .collect();
        evictable.sort_by_key(|(ordinal, _)| *ordinal);
        let mut remaining = evictable.len();
        for (_, key) in evictable {
            if remaining <= record_limit {
                break;
            }
            remaining -= 1;
            if let Some((_, live)) = self.records.shift_remove(&key) {
                self.captured_chat_deletion_receipts.shift_remove(&key);
                let mut record = live.borrow_mut();
                if record.command_type == "steer" {
                    self.steer_tombstones
                        .insert(key, record.as_steer_tombstone());
                } else {
                    self.keys_by_identity
                        .shift_remove(&identity(&record.chat_id, &record.client_request_id));
                }
                self.remove_turn_index(&record);
                self.discard_result(&mut record);
            }
        }
    }

    fn is_evictable(record: &CommandLedgerRecord) -> bool {
        record.terminal_retention_ordinal().is_some()
            && record.status.terminal()
            && record.fork_preparation().is_none()
    }

    fn exceeds_result_limit(&self, required_bytes: usize, byte_limit: ResultByteLimit) -> bool {
        byte_limit.exceeded_by(self.result_bytes + required_bytes as i128)
    }

    fn expire_terminal_results(&mut self, required_bytes: usize, byte_limit: ResultByteLimit) {
        while self.exceeds_result_limit(required_bytes, byte_limit) {
            let oldest = self
                .records
                .values()
                .filter_map(|(_, record)| {
                    let candidate = record.borrow();
                    let ordinal = candidate.terminal_retention_ordinal()?;
                    let CommandTurnResult::Available { bytes, .. } = candidate.turn_result()?
                    else {
                        return None;
                    };
                    (candidate.public_terminal_at().is_some() && *bytes > 0)
                        .then_some((*ordinal, record))
                })
                .min_by_key(|(ordinal, _)| *ordinal)
                .map(|(_, record)| Rc::clone(record));
            let Some(oldest) = oldest else {
                return;
            };
            let mut oldest = oldest.borrow_mut();
            self.discard_result(&mut oldest);
            oldest.set_detail(CommandLedgerDetail::TurnResult(Some(
                CommandTurnResult::unavailable(UnavailableTurnResultReason::Expired),
            )));
        }
    }
}

#[test]
fn result_byte_limits_preserve_fractional_and_out_of_range_comparisons() {
    let default = ResultByteLimit::new(None, 3);
    assert!(!default.exceeded_by(3));
    assert!(default.exceeded_by(4));
    for limit in [
        -0.25,
        0.0,
        2.75,
        9_007_199_254_740_992.0,
        f64::NAN,
        f64::NEG_INFINITY,
        f64::INFINITY,
    ] {
        let bound = ResultByteLimit::new(Some(limit), 3);
        for bytes in [0, 1, 2, 3, 9_007_199_254_740_993_i128, i128::MAX] {
            assert_eq!(bound.exceeded_by(bytes), bytes as f64 > limit);
        }
    }
}

#[test]
fn trim_records_keeps_state_at_limit_and_removes_oldest_above_it() {
    let mut state = LedgerState::default();
    for (index, (key, command_type, ordinal)) in [
        ("first", "agent-run", 20_u64),
        ("oldest", "steer", 10),
        ("running", "agent-run", 0),
        ("last", "agent-run", 30),
    ]
    .into_iter()
    .enumerate()
    {
        let mut record = CommandLedgerRecord {
            key: key.to_owned(),
            command_type: command_type.to_owned(),
            chat_id: "chat".to_owned(),
            client_request_id: format!("request-{index}"),
            payload_hash: "hash".to_owned(),
            payload: empty_payload(),
            status: if key == "running" {
                CommandLedgerStatus::Running
            } else {
                CommandLedgerStatus::Finished
            },
            accepted_at: "2026-12-24T00:00:00.000Z".to_owned(),
            updated_at: "2026-12-24T00:00:00.000Z".to_owned(),
            turn_id: None,
            entry_id: None,
            reached_scheduled: false,
            details: Vec::new(),
            payload_at_end: false,
        };
        if ordinal > 0 {
            record.set_detail(CommandLedgerDetail::TerminalRetentionOrdinal(Some(ordinal)));
        }
        state.set_record(key, record);
    }
    let snapshot = |state: &LedgerState| {
        state
            .records
            .iter()
            .map(|(key, (_, record))| (key.clone(), record.borrow().clone()))
            .collect::<Vec<_>>()
    };

    let at_limit = snapshot(&state);
    state.trim_records(3);
    assert_eq!(snapshot(&state), at_limit);
    assert!(state.steer_tombstones.is_empty());

    state.trim_records(2);
    let remaining: Vec<_> = state.records.keys().cloned().collect();
    assert_eq!(remaining, vec!["first", "running", "last"]);
    let tombstones: Vec<_> = state.steer_tombstones.keys().cloned().collect();
    assert_eq!(tombstones, vec!["oldest"]);
}
