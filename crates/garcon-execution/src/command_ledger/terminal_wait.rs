use std::{cell::RefCell, future::Future, rc::Rc};

use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;

use super::{CommandLedger, CommandLedgerRecord, LedgerState, turn_index_key};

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

enum TurnWait {
    NotRetained,
    Terminal(Box<CommandLedgerRecord>),
    Registered(
        WaitRegistration,
        oneshot::Receiver<Option<CommandLedgerRecord>>,
    ),
}

impl CommandLedger {
    pub fn wait_for_turn_terminal<E, F: FnOnce() -> E>(
        &self,
        chat_id: &str,
        turn_id: &str,
        signal: &CancellationToken,
        abort_reason: F,
    ) -> impl Future<Output = Result<Option<CommandLedgerRecord>, E>> + use<E, F> {
        let wait =
            (!signal.is_cancelled()).then(|| self.register_turn_wait(chat_id, turn_id, signal));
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

    fn register_turn_wait(
        &self,
        chat_id: &str,
        turn_id: &str,
        signal: &CancellationToken,
    ) -> TurnWait {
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
            return TurnWait::Terminal(Box::new(record.clone()));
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
                        let _ = done.send(record.cloned());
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
    async fn waits_keep_exact_turns() {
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
    }
}
