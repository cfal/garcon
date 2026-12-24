use std::{cell::RefCell, future::Future, rc::Rc};

use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;

use super::{
    CommandLedger, CommandLedgerRecord, LedgerState, ScriptGetTurn, ScriptGetTurnResult,
    turn_index_key,
};

type CompleteWait = Box<dyn FnOnce(Option<&CommandLedgerRecord>)>;

pub(super) struct Waiter {
    signal: CancellationToken,
    done: CompleteWait,
}

struct WaitRegistration {
    state: Rc<RefCell<LedgerState>>,
    key: String,
    id: u64,
}

impl Drop for WaitRegistration {
    fn drop(&mut self) {
        let mut state = self.state.borrow_mut();
        if let Some(waiters) = state.terminal_waiters.get_mut(&self.key) {
            waiters.shift_remove(&self.id);
            if waiters.is_empty() {
                state.terminal_waiters.shift_remove(&self.key);
            }
        }
    }
}

enum TurnWait<T> {
    NotRetained,
    Terminal(Box<T>),
    Registered(WaitRegistration, oneshot::Receiver<Option<T>>),
}

impl CommandLedger {
    pub fn observe_turn_started(&self, chat: &str, turn: &str) {
        let mut state = self.state.borrow_mut();
        if state
            .latest_indexed_turn
            .get(chat)
            .is_some_and(|latest| latest != turn)
        {
            state.latest_indexed_turn.remove(chat);
        }
    }

    pub fn latest_public_terminal_is(&self, chat: &str, turn: &str) -> bool {
        let state = self.state.borrow();
        if state.latest_indexed_turn.get(chat).map(String::as_str) != Some(turn) {
            return false;
        }
        let Some(owner) = state.record_for_turn(chat, turn) else {
            return false;
        };
        let record = owner.borrow();
        record.retained_private_terminal() != Some(&true)
            && record.public_terminal_at().is_some_and(|at| !at.is_empty())
    }

    pub fn wait_for_turn_terminal<E, F: FnOnce() -> E>(
        &self,
        chat_id: &str,
        turn_id: &str,
        signal: &CancellationToken,
        abort_reason: F,
    ) -> impl Future<Output = Result<Option<CommandLedgerRecord>, E>> + use<E, F> {
        self.wait_projected(
            chat_id,
            turn_id,
            signal,
            abort_reason,
            CommandLedgerRecord::clone,
        )
    }

    pub fn wait_for_script_turn(
        &self,
        input: ScriptGetTurn,
        signal: &CancellationToken,
    ) -> impl Future<Output = Option<ScriptGetTurnResult>> + use<> {
        let pending = self.wait_projected(&input.chat_id, &input.turn_id, signal, || (), {
            let request = input.clone();
            move |record| {
                crate::agent_turn_receipt_projector::script_turn_page(&request, Some(record))
            }
        });
        async move { pending.await.ok().flatten().flatten() }
    }

    fn wait_projected<
        T: 'static,
        E,
        F: FnOnce() -> E,
        P: FnOnce(&CommandLedgerRecord) -> T + 'static,
    >(
        &self,
        chat_id: &str,
        turn_id: &str,
        signal: &CancellationToken,
        abort_reason: F,
        project: P,
    ) -> impl Future<Output = Result<Option<T>, E>> + use<T, E, F, P> {
        let wait = (!signal.is_cancelled())
            .then(|| self.register_turn_wait(chat_id, turn_id, signal, project));
        let signal = signal.clone();
        async move {
            let (registration, mut received) = match wait {
                None => return Err(abort_reason()),
                Some(TurnWait::NotRetained) => return Ok(None),
                Some(TurnWait::Terminal(record)) => return Ok(Some(*record)),
                Some(TurnWait::Registered(registration, received)) => (registration, received),
            };
            let result = tokio::select! {
                biased;
                result = &mut received => result.map_err(|_| abort_reason()),
                () = signal.cancelled() => Err(abort_reason()),
            };
            drop(registration);
            result
        }
    }

    fn register_turn_wait<T: 'static>(
        &self,
        chat_id: &str,
        turn_id: &str,
        signal: &CancellationToken,
        project: impl FnOnce(&CommandLedgerRecord) -> T + 'static,
    ) -> TurnWait<T> {
        let key = turn_index_key(chat_id, turn_id);
        let mut state = self.state.borrow_mut();
        let Some(record) = state.record_for_turn(chat_id, turn_id) else {
            return TurnWait::NotRetained;
        };
        let record = record.borrow();
        if record.retained_private_terminal() == Some(&true) {
            return TurnWait::NotRetained;
        }
        if record.public_terminal_at().is_some_and(|at| !at.is_empty()) {
            return TurnWait::Terminal(Box::new(project(&record)));
        }
        let (done, received) = oneshot::channel();
        state.next_waiter += 1;
        let id = state.next_waiter;
        state
            .terminal_waiters
            .entry(key.clone())
            .or_default()
            .insert(
                id,
                Waiter {
                    signal: signal.clone(),
                    done: Box::new(move |record| {
                        let _ = done.send(record.map(project));
                    }),
                },
            );
        TurnWait::Registered(
            WaitRegistration {
                state: self.state.clone(),
                key,
                id,
            },
            received,
        )
    }
}

impl LedgerState {
    pub(super) fn notify_terminal_waiters(&mut self, record: &CommandLedgerRecord) {
        let private = record.retained_private_terminal() == Some(&true);
        let public = record.public_terminal_at().is_some_and(|at| !at.is_empty());
        let Some(turn_id) = record.turn_id.as_deref().filter(|turn| !turn.is_empty()) else {
            return;
        };
        if !public && !private {
            return;
        }
        let key = turn_index_key(&record.chat_id, turn_id);
        if self.turn_owner_index.get(&key) == Some(&record.key) {
            self.complete_waiters(&key, (!private).then_some(record));
        }
    }

    pub(super) fn complete_waiters(&mut self, key: &str, record: Option<&CommandLedgerRecord>) {
        if let Some(waiters) = self.terminal_waiters.shift_remove(key) {
            for waiter in waiters.into_values() {
                if !waiter.signal.is_cancelled() {
                    (waiter.done)(record);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::command_ledger::{InterruptionReason, LedgerAcceptInput, empty_payload};

    #[tokio::test]
    async fn waits_keep_exact_turns_but_retirement_requires_the_latest_public_turn() {
        let ledger =
            CommandLedger::new(Default::default(), Rc::new(garcon_js::ManualClock::new(1)))
                .unwrap();
        let signal = CancellationToken::new();
        let mut waits = Vec::new();
        for turn in ["first", "second"] {
            ledger
                .accept(&LedgerAcceptInput {
                    command_type: "agent-run".into(),
                    chat_id: "child".into(),
                    client_request_id: turn.into(),
                    payload: empty_payload(),
                    turn_id: Some(turn.into()),
                    entry_id: None,
                })
                .await
                .unwrap();
            waits.push(ledger.wait_for_turn_terminal("child", turn, &signal, || ()));
        }
        assert_eq!(ledger.state.borrow().terminal_waiters.len(), 2);
        assert!(!ledger.latest_public_terminal_is("child", "second"));
        for turn in ["second", "first"] {
            ledger
                .mark_public_terminal("child", turn, Some(InterruptionReason::UserStop))
                .await
                .unwrap()
                .unwrap();
        }
        for (wait, turn) in waits.into_iter().zip(["first", "second"]) {
            let receipt = wait.await.unwrap().unwrap();
            assert_eq!(receipt.turn_id.as_deref(), Some(turn));
            assert_eq!(
                receipt.interruption_reason(),
                Some(&InterruptionReason::UserStop)
            );
        }
        assert!(!ledger.latest_public_terminal_is("child", "first"));
        assert!(ledger.latest_public_terminal_is("child", "second"));
        assert!(!ledger.latest_public_terminal_is("other", "second"));
    }

    #[tokio::test]
    async fn unindexed_successor_while_sibling_is_running_prevents_retirement() {
        use crate::command_ledger::{CommandTerminalStatus, LedgerAcceptResult};
        let ledger =
            CommandLedger::new(Default::default(), Rc::new(garcon_js::ManualClock::new(1)))
                .unwrap();
        let signal = CancellationToken::new();
        let mut waits = Vec::new();
        for chat in ["fast", "slow"] {
            let LedgerAcceptResult::Accepted { record } = ledger
                .accept(&LedgerAcceptInput {
                    command_type: "agent-run".into(),
                    chat_id: chat.into(),
                    client_request_id: "original".into(),
                    payload: empty_payload(),
                    turn_id: Some("watched".into()),
                    entry_id: None,
                })
                .await
                .unwrap()
            else {
                panic!()
            };
            ledger.observe_turn_started(chat, "watched");
            waits.push(ledger.wait_for_turn_terminal(chat, "watched", &signal, || ()));
            if chat == "fast" {
                ledger
                    .settle_terminal(&record.key, CommandTerminalStatus::Finished, [])
                    .await
                    .unwrap();
                ledger
                    .mark_public_terminal(chat, "watched", None)
                    .await
                    .unwrap()
                    .unwrap();
            }
        }
        assert!(ledger.latest_public_terminal_is("fast", "watched"));
        ledger.observe_turn_started("fast", "queued-control");
        assert!(!ledger.latest_public_terminal_is("fast", "watched"));
        assert!(
            ledger
                .mark_public_terminal("fast", "queued-control", None)
                .await
                .unwrap()
                .is_none()
        );
        ledger
            .mark_public_terminal("slow", "watched", Some(InterruptionReason::UserStop))
            .await
            .unwrap()
            .unwrap();
        for (wait, chat) in waits.into_iter().zip(["fast", "slow"]) {
            let receipt = wait.await.unwrap().unwrap();
            assert_eq!(receipt.chat_id, chat);
            assert_eq!(receipt.turn_id.as_deref(), Some("watched"));
        }
        assert!(!ledger.latest_public_terminal_is("fast", "watched"));
        assert!(ledger.latest_public_terminal_is("slow", "watched"));
        ledger.observe_turn_started("slow", "queued-user");
        assert!(!ledger.latest_public_terminal_is("slow", "watched"));
        assert!(ledger.state.borrow().latest_indexed_turn.is_empty());
    }

    #[tokio::test]
    async fn bounded_previews_and_retryable_pages_preserve_utf8_boundaries() {
        use crate::command_ledger::{
            CommandTerminalStatus, LedgerAcceptResult, TURN_RESULT_BYTE_LIMIT,
        };
        use garcon_interface::producer::AgentFinalResponse;
        let ledger =
            CommandLedger::new(Default::default(), Rc::new(garcon_js::ManualClock::new(1)))
                .unwrap();
        let signal = CancellationToken::new();
        let chat = "1783725900000123";
        let LedgerAcceptResult::Accepted { record } = ledger
            .accept(&LedgerAcceptInput {
                command_type: "agent-run".into(),
                chat_id: chat.into(),
                client_request_id: "first".into(),
                payload: empty_payload(),
                turn_id: Some("first".into()),
                entry_id: None,
            })
            .await
            .unwrap()
        else {
            panic!()
        };
        let request = |offset, limit| ScriptGetTurn {
            chat_id: garcon_contract::chat_id::ChatId::parse_str(chat).unwrap(),
            turn_id: "first".into(),
            offset: Some(offset),
            limit_bytes: Some(limit),
        };
        let preview = ledger.wait_for_script_turn(request(0, 480), &signal);
        let read = |offset, limit| ledger.script_turn_page(&request(offset, limit));
        assert_eq!(read(0, 480).unwrap().status, "running");
        let text = format!(
            "{}界{}",
            "a".repeat(9999),
            "z".repeat(TURN_RESULT_BYTE_LIMIT - 10002)
        );
        ledger
            .set_turn_result(chat, "first", Some(&AgentFinalResponse::Text { text }))
            .await
            .unwrap();
        ledger
            .settle_terminal(&record.key, CommandTerminalStatus::Finished, [])
            .await
            .unwrap();
        ledger
            .mark_public_terminal(chat, "first", None)
            .await
            .unwrap();
        let preview = preview.await.unwrap();
        assert_eq!(preview.next_offset, Some(480));
        assert_eq!(preview.text.as_deref().unwrap().len(), 480);
        assert_eq!(
            ledger.wait_for_script_turn(request(0, 480), &signal).await,
            Some(preview)
        );
        let first = read(0, 10_000).unwrap();
        assert_eq!(first, read(0, 10_000).unwrap());
        assert_eq!(first.next_offset, Some(9999));
        assert!(read(9999, 2).is_none());
        assert!(read(10000, 4).is_none());
        assert!(read(u32::MAX, 4).is_none());
        let middle = read(9999, 3).unwrap();
        assert_eq!(middle.text.as_deref(), Some("界"));
        assert_eq!(middle.next_offset, Some(10002));
        let end = read(u32::try_from(TURN_RESULT_BYTE_LIMIT - 1).unwrap(), 4).unwrap();
        assert_eq!(end.text.as_deref(), Some("z"));
        assert_eq!(end.next_offset, None);
    }
}
