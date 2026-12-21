use std::{cell::RefCell, future::Future, path::Path, pin::Pin, rc::Rc, time::Duration};

use garcon_base::errors::{DiagnosticError, ErrorInput};
use garcon_cases::{CaseError, replay, unknown};
use garcon_execution::{
    command_ledger::{
        CommandLedger, CommandLedgerChange as Change, CommandLedgerDetail as Detail,
        CommandLedgerError, CommandLedgerOptions, CommandLedgerRecord, CommandLedgerStatus,
        CommandTerminalStatus, CommandTurnResult, InterruptionReason, LedgerAcceptInput,
        LedgerAcceptResult, PRE_SCHEDULE_FAILURE_ERROR_CODE, UnavailableTurnResultReason,
        command_ledger_key, command_payload_hash, compact_command_payload,
    },
    types::execution_error_input,
};
use garcon_interface::producer::AgentFinalResponse;
use garcon_js::{clock::ManualClock, json::Opaque};
use serde::{Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

mod child_replies;
#[path = "../support/command_ledger_records.rs"]
mod command_ledger_records;

fn typed<T: DeserializeOwned>(value: &Value) -> Result<T, CaseError> {
    serde_json::from_value(value.clone())
        .map_err(|error| CaseError::undeliverable(error.to_string()))
}

fn string(value: &Value) -> Result<&str, CaseError> {
    value
        .as_str()
        .ok_or_else(|| CaseError::undeliverable("expected text"))
}

fn patch(value: &Value) -> Result<Vec<Change>, CaseError> {
    if value.is_null() {
        return Ok(Vec::new());
    }
    let object = value
        .as_object()
        .ok_or_else(|| CaseError::undeliverable("expected a patch"))?;
    object
        .iter()
        .map(|(key, value)| {
            Ok(match key.as_str() {
                "commandType" => Change::CommandType(typed(value)?),
                "clientRequestId" => Change::ClientRequestId(typed(value)?),
                "payload" => Change::Payload(typed(value)?),
                "payloadHash" => Change::PayloadHash(typed(value)?),
                "acceptedAt" => Change::AcceptedAt(typed(value)?),
                "status" => Change::Status(typed(value)?),
                "entryId" => Change::EntryId(typed(value)?),
                "turnId" => Change::TurnId(typed(value)?),
                "error" => Change::Detail(Detail::Error(typed(value)?)),
                "errorCode" => Change::Detail(Detail::ErrorCode(typed(value)?)),
                "deliveryOutcome" => Change::Detail(Detail::DeliveryOutcome(typed(value)?)),
                "forkPreparation" => Change::Detail(Detail::ForkPreparation(typed(value)?)),
                "stopOutcome" => Change::Detail(Detail::StopOutcome(typed(value)?)),
                "runTerminalObserved" => Change::Detail(Detail::RunTerminalObserved(typed(value)?)),
                "turnResult" => Change::Detail(Detail::TurnResult(typed(value)?)),
                "interruptionReason" => Change::Detail(Detail::InterruptionReason(typed(value)?)),
                "publicTerminalAt" => Change::Detail(Detail::PublicTerminalAt(typed(value)?)),
                "retainedPrivateTerminal" => {
                    Change::Detail(Detail::RetainedPrivateTerminal(typed(value)?))
                }
                "terminalRetentionOrdinal" => {
                    Change::Detail(Detail::TerminalRetentionOrdinal(typed(value)?))
                }
                "updatedAt" => {
                    return Err(CaseError::undeliverable(
                        "unexpected updatedAt in ledger test",
                    ));
                }
                _ => {
                    return Err(CaseError::undeliverable(format!(
                        "unknown ledger field {key}"
                    )));
                }
            })
        })
        .collect()
}

fn wire(value: impl Serialize) -> String {
    serde_json::to_string(&value).unwrap()
}

fn error_wire(error: &CommandLedgerError) -> String {
    wire(json!({ "error": {
        "name": error.diagnostic_metadata().name,
        "message": error.to_string(),
    }}))
}

fn result_wire(result: Result<impl Serialize, CommandLedgerError>) -> String {
    match result {
        Ok(value) => wire(value),
        Err(error) => error_wire(&error),
    }
}

type PendingResult = Result<Option<CommandLedgerRecord>, String>;

struct PendingWait {
    signal: CancellationToken,
    reason: Rc<RefCell<String>>,
    future: Pin<Box<dyn Future<Output = PendingResult>>>,
}

impl PendingWait {
    fn start(ledger: &CommandLedger, chat: String, turn: String) -> Self {
        let signal = CancellationToken::new();
        let reason = Rc::new(RefCell::new(String::new()));
        let owned_reason = Rc::clone(&reason);
        let future = Box::pin(
            ledger.wait_for_turn_terminal(&chat, &turn, &signal, move || {
                owned_reason.borrow().clone()
            }),
        );
        Self {
            signal,
            reason,
            future,
        }
    }

    fn abort(&self, reason: String) {
        *self.reason.borrow_mut() = reason;
        self.signal.cancel();
    }

    async fn finish(self) -> PendingResult {
        tokio::time::timeout(Duration::from_secs(1), self.future)
            .await
            .expect("the original already resolved this waiter")
    }
}

async fn trace(options: &Value, steps: &Value) -> Result<Value, CaseError> {
    let clock = Rc::new(ManualClock::new(60_123));
    let ledger = match CommandLedger::new(typed(options)?, clock.clone()) {
        Ok(ledger) => ledger,
        Err(error) => return Ok(garcon_js::json::from_str(&error_wire(&error)).unwrap()),
    };
    let mut waits = indexmap::IndexMap::new();
    let mut results = Vec::new();
    for step in steps
        .as_array()
        .ok_or_else(|| CaseError::undeliverable("expected steps"))?
    {
        let a = |i: usize| string(&step[i]);
        let result = match a(0)? {
            "time" => {
                clock.set(typed(&step[1])?);
                wire(Value::Null)
            }
            "key" => wire(command_ledger_key(a(1)?, a(2)?, a(3)?)),
            "hash" => wire(command_payload_hash(&typed(&step[1])?)),
            "compact" => wire(compact_command_payload(&typed(&step[1])?)),
            "accept" => result_wire(ledger.accept(&typed(&step[1])?).await),
            "observe" => result_wire(ledger.observe(&typed(&step[1])?).await),
            "getRecord" => wire(ledger.get_record(a(1)?).await),
            "getTurnRecord" => wire(ledger.get_turn_record(a(1)?, a(2)?).await),
            "update" => result_wire(ledger.update(a(1)?, patch(&step[2])?).await),
            "updateUnlessStatus" => {
                let statuses: Vec<CommandLedgerStatus> = typed(&step[2])?;
                result_wire(
                    ledger
                        .update_unless_status(a(1)?, &statuses, patch(&step[3])?)
                        .await,
                )
            }
            "clearFork" => result_wire(
                ledger
                    .update(a(1)?, [Change::Detail(Detail::ForkPreparation(None))])
                    .await,
            ),
            "settleTerminal" => result_wire(
                ledger
                    .settle_terminal(a(1)?, typed(&step[2])?, patch(&step[3])?)
                    .await,
            ),
            "setTurnResult" => {
                let response: Option<AgentFinalResponse> = typed(&step[3])?;
                result_wire(
                    ledger
                        .set_turn_result(a(1)?, a(2)?, response.as_ref())
                        .await,
                )
            }
            "markInterruptedWithoutRunTerminal" => result_wire(
                ledger
                    .mark_interrupted_without_run_terminal(a(1)?, a(2)?, typed(&step[3])?)
                    .await,
            ),
            "markPublicTerminal" => result_wire(
                ledger
                    .mark_public_terminal(a(1)?, a(2)?, typed(&step[3])?)
                    .await,
            ),
            "beginChatDeletion" => {
                ledger.begin_chat_deletion(a(1)?);
                wire(Value::Null)
            }
            "cancelChatDeletion" => result_wire(ledger.cancel_chat_deletion(a(1)?).await),
            "markChatInterrupted" => {
                result_wire(ledger.settle_chat_deletion(ledger.capture_chat_deletion(a(1)?)))
            }
            "unsettledQueueReceiptKeys" => wire(
                ledger
                    .unsettled_queue_receipt_keys(a(1)?)
                    .into_iter()
                    .collect::<Vec<_>>(),
            ),
            "startWait" => {
                waits.insert(
                    a(1)?,
                    PendingWait::start(&ledger, typed(&step[2])?, typed(&step[3])?),
                );
                wire(Value::Null)
            }
            "cancelWait" => {
                waits
                    .get(a(1)?)
                    .ok_or_else(|| CaseError::undeliverable("unknown waiter"))?
                    .abort(typed(&step[2])?);
                wire(Value::Null)
            }
            "finishWait" => {
                let wait = waits
                    .shift_remove(a(1)?)
                    .ok_or_else(|| CaseError::undeliverable("unknown waiter"))?;
                match wait.finish().await {
                    Ok(record) => wire(record),
                    Err(reason) => wire(json!({"error":{"name":"Error","message":reason}})),
                }
            }
            name => {
                return Err(CaseError::undeliverable(format!(
                    "unknown ledger step {name}"
                )));
            }
        };
        results.push(result);
    }
    let wire = format!("[{}]", results.join(","));
    let results: Value = garcon_js::json::from_str(&wire).unwrap();
    Ok(json!({ "results": results, "wire": wire }))
}

#[test]
fn command_ledger_recordings() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .unwrap();
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/cases/command-ledger");
    replay(dir, |name, args| {
        if name != "commandLedgerTrace" {
            return Err(CaseError::undeliverable(format!(
                "unexpected export {name}"
            )));
        }
        let options = unknown("options", args.first())?;
        let steps = unknown("steps", args.get(1))?;
        runtime.block_on(trace(&options, &steps))
    });
}

fn ledger(options: CommandLedgerOptions) -> CommandLedger {
    CommandLedger::new(options, Rc::new(ManualClock::new(1_000))).unwrap()
}

fn input(command_type: &str, request: &str, turn: Option<&str>) -> LedgerAcceptInput {
    LedgerAcceptInput {
        command_type: command_type.into(),
        chat_id: "chat".into(),
        client_request_id: request.into(),
        payload: Opaque::from_value(json!({"text":"Synthetic prompt."})),
        turn_id: turn.map(str::to_owned),
        entry_id: None,
    }
}

async fn accept(ledger: &CommandLedger, request: &str) -> CommandLedgerRecord {
    let result = ledger
        .accept(&input("agent-run", request, Some(request)))
        .await
        .unwrap();
    let LedgerAcceptResult::Accepted { record } = result else {
        panic!("expected a fresh receipt");
    };
    record
}

async fn set_text(ledger: &CommandLedger, turn: &str, text: &str) {
    ledger
        .set_turn_result(
            "chat",
            turn,
            Some(&AgentFinalResponse::Text { text: text.into() }),
        )
        .await
        .unwrap()
        .unwrap();
}

#[tokio::test]
async fn captures_public_output_before_eviction_and_serves_fast_completions() {
    let ledger = ledger(CommandLedgerOptions {
        record_limit: Some(1.0),
        ..Default::default()
    });
    let first = accept(&ledger, "first").await;
    let waiting = PendingWait::start(&ledger, "chat".into(), "first".into());
    let second_waiter = PendingWait::start(&ledger, "chat".into(), "first".into());
    ledger
        .settle_terminal(&first.key, CommandTerminalStatus::Finished, [])
        .await
        .unwrap();
    assert!(
        ledger
            .get_turn_record("chat", "first")
            .await
            .unwrap()
            .public_terminal_at()
            .is_none()
    );
    set_text(&ledger, "first", "Synthetic answer.").await;
    let public = ledger
        .mark_public_terminal("chat", "first", None)
        .await
        .unwrap()
        .unwrap();
    let fast = PendingWait::start(&ledger, "chat".into(), "first".into());
    let next = accept(&ledger, "next").await;
    ledger
        .settle_terminal(&next.key, CommandTerminalStatus::Finished, [])
        .await
        .unwrap();
    ledger
        .mark_public_terminal("chat", "next", None)
        .await
        .unwrap();
    assert!(ledger.get_turn_record("chat", "first").await.is_none());
    assert_eq!(fast.finish().await.unwrap(), Some(public.clone()));
    assert_eq!(waiting.finish().await.unwrap(), Some(public.clone()));
    assert_eq!(second_waiter.finish().await.unwrap(), Some(public));
}

#[tokio::test]
async fn aborts_independently_and_keeps_the_first_settlement() {
    let ledger = ledger(CommandLedgerOptions::default());
    let first = accept(&ledger, "first").await;
    let aborted = PendingWait::start(&ledger, "chat".into(), "first".into());
    let completed = PendingWait::start(&ledger, "chat".into(), "first".into());
    aborted.abort("first abort".into());
    ledger
        .settle_terminal(&first.key, CommandTerminalStatus::Finished, [])
        .await
        .unwrap();
    let terminal = ledger
        .mark_public_terminal("chat", "first", None)
        .await
        .unwrap();
    completed.abort("late abort".into());
    assert_eq!(aborted.finish().await, Err("first abort".into()));
    assert_eq!(completed.finish().await, Ok(terminal));

    let signal = CancellationToken::new();
    signal.cancel();
    assert_eq!(
        ledger
            .wait_for_turn_terminal("chat", "absent", &signal, || "already aborted")
            .await,
        Err("already aborted"),
    );
}

#[tokio::test]
async fn does_not_attach_a_pre_schedule_retry_waiter_to_the_replacement_turn() {
    let ledger = ledger(CommandLedgerOptions::default());
    let first = accept(&ledger, "first").await;
    let waiter = PendingWait::start(&ledger, "chat".into(), "first".into());
    ledger
        .update(
            &first.key,
            [
                Change::Status(CommandLedgerStatus::Failed),
                Change::Detail(Detail::ErrorCode(Some(
                    PRE_SCHEDULE_FAILURE_ERROR_CODE.into(),
                ))),
            ],
        )
        .await
        .unwrap();
    assert!(matches!(
        ledger
            .accept(&input("agent-run", "first", Some("replacement")))
            .await
            .unwrap(),
        LedgerAcceptResult::Accepted { .. }
    ));
    assert!(waiter.finish().await.unwrap().is_none());
    assert!(ledger.get_turn_record("chat", "first").await.is_none());
    assert!(
        ledger
            .get_turn_record("chat", "replacement")
            .await
            .is_some()
    );
}

#[tokio::test]
async fn keeps_terminal_turns_private_until_chat_deletion_is_committed() {
    for confirmed in [false, true] {
        let ledger = ledger(CommandLedgerOptions::default());
        let first = accept(&ledger, "first").await;
        let waiter = PendingWait::start(&ledger, "chat".into(), "first".into());
        ledger.begin_chat_deletion("chat");
        ledger
            .settle_terminal(&first.key, CommandTerminalStatus::Finished, [])
            .await
            .unwrap();
        ledger
            .mark_public_terminal("chat", "first", None)
            .await
            .unwrap();
        ledger
            .mark_public_terminal("chat", "first", Some(InterruptionReason::ChatDeleted))
            .await
            .unwrap();
        let private = ledger.get_turn_record("chat", "first").await.unwrap();
        assert!(private.public_terminal_at().is_none());
        assert_eq!(
            private.interruption_reason(),
            Some(&InterruptionReason::ChatDeleted)
        );
        assert_eq!(private.status, CommandLedgerStatus::Finished);
        let expected = if confirmed {
            ledger
                .settle_chat_deletion(ledger.capture_chat_deletion("chat"))
                .unwrap();
            InterruptionReason::ChatDeleted
        } else {
            ledger.cancel_chat_deletion("chat").await.unwrap();
            InterruptionReason::UserStop
        };
        let published = waiter.finish().await.unwrap().unwrap();
        assert_eq!(published.interruption_reason(), Some(&expected));
        assert_eq!(published.status, CommandLedgerStatus::Finished);
        assert!(published.public_terminal_at().is_some());
    }
}

#[tokio::test]
async fn deletion_publication_does_not_disarm_a_later_deletions_fence() {
    let ledger = ledger(CommandLedgerOptions::default());
    accept(&ledger, "first").await;
    ledger.begin_chat_deletion("chat");
    let removed = ledger.capture_chat_deletion("chat");
    accept(&ledger, "second").await;
    ledger.begin_chat_deletion("chat");
    ledger.settle_chat_deletion(removed).unwrap();
    assert_eq!(
        ledger
            .get_turn_record("chat", "first")
            .await
            .unwrap()
            .interruption_reason(),
        Some(&InterruptionReason::ChatDeleted)
    );
    let next = ledger
        .mark_public_terminal("chat", "second", Some(InterruptionReason::ChatDeleted))
        .await
        .unwrap()
        .unwrap();
    assert!(next.public_terminal_at().is_none());
    ledger.cancel_chat_deletion("chat").await.unwrap();
    let next = ledger.get_turn_record("chat", "second").await.unwrap();
    assert!(next.public_terminal_at().is_some());
    assert_eq!(
        next.interruption_reason(),
        Some(&InterruptionReason::UserStop)
    );
}

#[tokio::test]
async fn captured_deletion_does_not_retarget_a_pre_schedule_retry() {
    let ledger = ledger(CommandLedgerOptions::default());
    let first = accept(&ledger, "first").await;
    ledger
        .update(
            &first.key,
            [
                Change::Status(CommandLedgerStatus::Failed),
                Change::Detail(Detail::ErrorCode(Some(
                    PRE_SCHEDULE_FAILURE_ERROR_CODE.into(),
                ))),
            ],
        )
        .await
        .unwrap();
    ledger.begin_chat_deletion("chat");
    let removed = ledger.capture_chat_deletion("chat");
    assert!(matches!(
        ledger
            .accept(&input("agent-run", "first", Some("first")))
            .await
            .unwrap(),
        LedgerAcceptResult::Accepted { .. }
    ));
    ledger.settle_chat_deletion(removed).unwrap();
    let retry = ledger.get_record(&first.key).await.unwrap();
    assert_eq!(retry.status, CommandLedgerStatus::Accepted);
    assert_eq!(retry.interruption_reason(), None);
    assert!(retry.public_terminal_at().is_none());
}

#[tokio::test]
async fn terminal_record_limits_preserve_fractional_and_nonfinite_thresholds() {
    for (limit, retained) in [(1.75, 1), (-0.5, 0), (f64::NAN, 2), (f64::INFINITY, 2)] {
        let ledger = ledger(CommandLedgerOptions {
            record_limit: Some(limit),
            ..Default::default()
        });
        for turn in ["first", "second"] {
            let record = accept(&ledger, turn).await;
            ledger
                .settle_terminal(&record.key, CommandTerminalStatus::Finished, [])
                .await
                .unwrap();
            ledger
                .mark_public_terminal("chat", turn, None)
                .await
                .unwrap();
        }
        assert_eq!(
            ledger.get_turn_record("chat", "first").await.is_some(),
            retained == 2
        );
        assert_eq!(
            ledger.get_turn_record("chat", "second").await.is_some(),
            retained >= 1
        );
    }
}

#[tokio::test]
async fn captured_deletion_does_not_retarget_an_evicted_private_terminal() {
    let ledger = ledger(CommandLedgerOptions {
        record_limit: Some(0.0),
        ..Default::default()
    });
    let old = accept(&ledger, "first").await;
    ledger.begin_chat_deletion("chat");
    let removed = ledger.capture_chat_deletion("chat");
    ledger
        .update(
            &old.key,
            [
                Change::Status(CommandLedgerStatus::Failed),
                Change::Detail(Detail::RetainedPrivateTerminal(Some(true))),
            ],
        )
        .await
        .unwrap()
        .unwrap();
    assert!(ledger.get_record(&old.key).await.is_none());

    let successor = accept(&ledger, "first").await;
    assert_eq!(successor.key, old.key);
    ledger.settle_chat_deletion(removed).unwrap();
    assert_eq!(ledger.get_record(&old.key).await, Some(successor));
}

#[tokio::test]
async fn captured_deletion_does_not_retarget_an_updated_turn_identity() {
    let ledger = ledger(CommandLedgerOptions::default());
    let old = accept(&ledger, "first").await;
    ledger.begin_chat_deletion("chat");
    let removed = ledger.capture_chat_deletion("chat");
    let replacement = ledger
        .update(&old.key, [Change::TurnId(Some("replacement".into()))])
        .await
        .unwrap()
        .unwrap();

    ledger.settle_chat_deletion(removed).unwrap();
    assert_eq!(ledger.get_record(&old.key).await, Some(replacement));
}

#[tokio::test(flavor = "current_thread")]
async fn chat_deletion_publishes_all_receipts_before_later_io_reads_them() {
    use std::io::Write;

    use tokio::{io::AsyncReadExt, net::TcpListener, sync::oneshot, task::LocalSet};

    let mut observed = Vec::new();
    for confirmed in [true, false] {
        let receipts = LocalSet::new()
            .run_until(async move {
                let ledger = Rc::new(ledger(CommandLedgerOptions::default()));
                ledger.begin_chat_deletion("chat");
                for turn in ["first", "second"] {
                    accept(&ledger, turn).await;
                    assert!(
                        ledger
                            .mark_public_terminal(
                                "chat",
                                turn,
                                Some(InterruptionReason::ChatDeleted)
                            )
                            .await
                            .unwrap()
                            .unwrap()
                            .public_terminal_at()
                            .is_none()
                    );
                }

                let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
                let mut peer =
                    std::net::TcpStream::connect(listener.local_addr().unwrap()).unwrap();
                let (mut socket, _) = listener.accept().await.unwrap();
                let (armed, waiting) = oneshot::channel();
                let reader = tokio::task::spawn_local({
                    let ledger = ledger.clone();
                    async move {
                        let mut byte = [0];
                        let mut read = std::pin::pin!(socket.read_exact(&mut byte));
                        assert!(futures::poll!(&mut read).is_pending());
                        armed.send(()).unwrap();
                        read.await.unwrap();
                        let mut receipts = Vec::new();
                        for turn in ["first", "second"] {
                            let receipt = ledger.get_turn_record("chat", turn).await.unwrap();
                            receipts.push((
                                receipt.public_terminal_at().is_some(),
                                receipt.interruption_reason().copied(),
                            ));
                        }
                        receipts
                    }
                });
                waiting.await.unwrap();
                tokio::task::spawn_local(async move {
                    peer.write_all(b"x").unwrap();
                    if confirmed {
                        ledger
                            .settle_chat_deletion(ledger.capture_chat_deletion("chat"))
                            .unwrap();
                    } else {
                        ledger.cancel_chat_deletion("chat").await.unwrap();
                    }
                })
                .await
                .unwrap();

                reader.await.unwrap()
            })
            .await;
        observed.push(receipts);
    }
    assert_eq!(
        observed,
        [
            [(true, Some(InterruptionReason::ChatDeleted)); 2],
            [(true, Some(InterruptionReason::UserStop)); 2],
        ],
    );
}

#[tokio::test]
async fn cancelled_chat_deletion_suspends_between_ready_receipt_publications() {
    let ledger = ledger(CommandLedgerOptions::default());
    ledger.begin_chat_deletion("chat");
    for turn in ["first", "second"] {
        accept(&ledger, turn).await;
        ledger
            .mark_public_terminal("chat", turn, Some(InterruptionReason::ChatDeleted))
            .await
            .unwrap();
    }

    let mut cancel = std::pin::pin!(ledger.cancel_chat_deletion("chat"));
    assert!(
        futures::poll!(cancel.as_mut()).is_pending(),
        "rollback must suspend between settled terminal publications"
    );
    for (turn, published) in [("first", true), ("second", false)] {
        let receipt = ledger.get_turn_record("chat", turn).await.unwrap();
        assert_eq!(receipt.public_terminal_at().is_some(), published);
    }
    cancel.await.unwrap();
    assert!(
        ledger
            .get_turn_record("chat", "second")
            .await
            .unwrap()
            .public_terminal_at()
            .is_some()
    );
}

#[tokio::test]
async fn fractional_limits_count_utf8_bytes_across_turns() {
    let ledger = ledger(CommandLedgerOptions {
        turn_result_byte_limit: Some(2.75),
        total_turn_result_byte_limit: Some(3.75),
        ..Default::default()
    });
    for (turn, text, reason) in [
        ("large", "éx", Some(UnavailableTurnResultReason::TooLarge)),
        ("first", "é", None),
        ("second", "x", None),
        (
            "full",
            "y",
            Some(UnavailableTurnResultReason::RetentionPressure),
        ),
    ] {
        accept(&ledger, turn).await;
        set_text(&ledger, turn, text).await;
        let expected = match reason {
            Some(reason) => CommandTurnResult::Unavailable { reason },
            None => CommandTurnResult::Available {
                text: text.into(),
                bytes: text.len(),
            },
        };
        let record = ledger.get_turn_record("chat", turn).await.unwrap();
        assert_eq!(record.turn_result(), Some(&expected));
    }
}

#[tokio::test]
async fn captures_output_before_later_result_retention_pressure_expires_it() {
    let ledger = ledger(CommandLedgerOptions {
        total_turn_result_byte_limit: Some(4.0),
        ..Default::default()
    });
    let first = accept(&ledger, "first").await;
    let waiting = PendingWait::start(&ledger, "chat".into(), "first".into());
    set_text(&ledger, "first", "🙂").await;
    ledger
        .settle_terminal(&first.key, CommandTerminalStatus::Finished, [])
        .await
        .unwrap();
    ledger
        .mark_public_terminal("chat", "first", None)
        .await
        .unwrap();
    accept(&ledger, "second").await;
    set_text(&ledger, "second", "5678").await;
    let received = waiting.finish().await.unwrap().unwrap();
    assert_eq!(
        received.turn_result(),
        Some(&CommandTurnResult::Available {
            text: "🙂".into(),
            bytes: 4
        })
    );
    let retained = ledger.get_turn_record("chat", "first").await.unwrap();
    assert_eq!(
        retained.turn_result(),
        Some(&CommandTurnResult::Unavailable {
            reason: UnavailableTurnResultReason::Expired,
        })
    );
}

#[tokio::test]
async fn published_receipt_keeps_its_result_and_terminal_when_late_notifications_arrive() {
    let ledger = ledger(CommandLedgerOptions::default());
    let accepted = accept(&ledger, "first").await;
    ledger
        .settle_terminal(&accepted.key, CommandTerminalStatus::Failed, [])
        .await
        .unwrap();
    let public = ledger
        .mark_public_terminal("chat", "first", None)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(public.status, CommandLedgerStatus::Failed);
    assert!(public.run_terminal_observed().is_none());
    set_text(&ledger, "first", "Synthetic late result").await;
    let late_terminal = ledger
        .mark_public_terminal("chat", "first", Some(InterruptionReason::UserStop))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(late_terminal, public);
    assert_eq!(ledger.get_turn_record("chat", "first").await, Some(public));
}

#[tokio::test]
async fn bounds_aggregate_result_memory_while_every_retained_turn_is_still_pending() {
    let ledger = ledger(CommandLedgerOptions {
        total_turn_result_byte_limit: Some(4.0),
        ..Default::default()
    });
    let empty = accept(&ledger, "empty").await;
    set_text(&ledger, "empty", "").await;
    ledger
        .settle_terminal(&empty.key, CommandTerminalStatus::Finished, [])
        .await
        .unwrap();
    let empty = ledger
        .mark_public_terminal("chat", "empty", None)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        empty.turn_result(),
        Some(&CommandTurnResult::Available {
            text: String::new(),
            bytes: 0,
        })
    );
    let held = accept(&ledger, "held").await;
    set_text(&ledger, "held", "1234").await;
    ledger
        .settle_terminal(&held.key, CommandTerminalStatus::Finished, [])
        .await
        .unwrap();
    accept(&ledger, "next").await;
    set_text(&ledger, "next", "5678").await;

    assert_eq!(ledger.get_turn_record("chat", "empty").await, Some(empty));
    let held = ledger.get_turn_record("chat", "held").await.unwrap();
    assert!(held.public_terminal_at().is_none());
    assert_eq!(
        held.turn_result(),
        Some(&CommandTurnResult::Available {
            text: "1234".into(),
            bytes: 4,
        })
    );
    assert_eq!(
        ledger
            .get_turn_record("chat", "next")
            .await
            .unwrap()
            .turn_result(),
        Some(&CommandTurnResult::Unavailable {
            reason: UnavailableTurnResultReason::RetentionPressure,
        })
    );
}

#[tokio::test]
async fn publishes_an_acknowledged_stop_as_user_stop_when_deletion_is_rolled_back() {
    let ledger = ledger(CommandLedgerOptions::default());
    accept(&ledger, "published").await;
    let published = ledger
        .mark_public_terminal("chat", "published", Some(InterruptionReason::ChatDeleted))
        .await
        .unwrap()
        .unwrap();
    let mut other_input = input("agent-run", "other", Some("other"));
    other_input.chat_id = "other-chat".into();
    ledger.accept(&other_input).await.unwrap();
    accept(&ledger, "pending").await;
    ledger.begin_chat_deletion("chat");
    ledger.begin_chat_deletion("other-chat");
    let other = ledger
        .mark_public_terminal("other-chat", "other", Some(InterruptionReason::ChatDeleted))
        .await
        .unwrap()
        .unwrap();
    let pending = ledger
        .mark_public_terminal("chat", "pending", Some(InterruptionReason::ChatDeleted))
        .await
        .unwrap()
        .unwrap();
    assert!(pending.public_terminal_at().is_none());

    ledger.cancel_chat_deletion("chat").await.unwrap();

    let resumed = ledger.get_turn_record("chat", "pending").await.unwrap();
    assert_eq!(resumed.status, CommandLedgerStatus::Finished);
    assert_eq!(
        resumed.interruption_reason(),
        Some(&InterruptionReason::UserStop)
    );
    assert!(resumed.public_terminal_at().is_some());
    assert_eq!(
        ledger.get_turn_record("chat", "published").await,
        Some(published)
    );
    assert_eq!(
        ledger.get_turn_record("other-chat", "other").await,
        Some(other)
    );
}

#[test]
fn only_image_arrays_compact_attachment_data_in_command_identity() {
    let image = json!({"mimeType": "image/png", "data": "synthetic"});
    let metadata = json!({"data": "opaque", "kind": "synthetic"});
    let payload = Opaque::from_value(json!({
        "images": [image],
        "settings": {"entries": [metadata]},
    }));
    let compacted = compact_command_payload(&payload);
    assert_eq!(
        compacted.as_value()["settings"],
        payload.as_value()["settings"]
    );
    assert_eq!(
        compacted.as_value()["images"][0]["dataLength"].as_f64(),
        Some(9.0)
    );
    assert!(compacted.as_value()["images"][0].get("data").is_none());
}

#[tokio::test]
async fn a_clock_outside_the_date_range_reports_a_range_error() {
    let ledger = CommandLedger::new(
        CommandLedgerOptions::default(),
        Rc::new(ManualClock::new(i64::MAX)),
    )
    .unwrap();
    let error: Box<dyn std::error::Error> = Box::new(
        ledger
            .accept(&input("agent-run", "first", None))
            .await
            .unwrap_err(),
    );
    let ErrorInput::Diagnostic(diagnostic) = execution_error_input(error.as_ref()) else {
        panic!("ledger error metadata was erased");
    };
    assert_eq!(diagnostic.diagnostic_metadata().name, "RangeError");
    assert_eq!(error.to_string(), "Invalid Date");
}

#[tokio::test]
async fn bounds_retained_steering_identities_without_evicting_known_outcomes() {
    let ledger = ledger(CommandLedgerOptions {
        record_limit: Some(0.0),
        steer_identity_limit: Some(2.0),
        ..Default::default()
    });
    let first = input("steer", "first", None);
    let LedgerAcceptResult::Accepted { record } = ledger.accept(&first).await.unwrap() else {
        panic!("expected the first steer");
    };
    ledger
        .settle_terminal(
            &record.key,
            CommandTerminalStatus::Finished,
            [Change::TurnId(Some("turn".into()))],
        )
        .await
        .unwrap();
    let second = input("steer", "second", None);
    let LedgerAcceptResult::Accepted { record } = ledger.accept(&second).await.unwrap() else {
        panic!("second steer expected");
    };
    ledger
        .settle_terminal(
            &record.key,
            CommandTerminalStatus::Failed,
            [Change::Detail(Detail::ErrorCode(Some(
                "STEER_TURN_UNAVAILABLE".into(),
            )))],
        )
        .await
        .unwrap();
    let error: Box<dyn std::error::Error> = Box::new(
        ledger
            .accept(&input("steer", "third", None))
            .await
            .unwrap_err(),
    );
    let ErrorInput::Diagnostic(diagnostic) = execution_error_input(error.as_ref()) else {
        panic!("ledger error metadata was erased");
    };
    assert_eq!(
        diagnostic.diagnostic_metadata().name,
        "SteerIdentityCapacityError"
    );
    let LedgerAcceptResult::Duplicate { record } = ledger.accept(&first).await.unwrap() else {
        panic!("first steer must survive capacity");
    };
    assert_eq!(record.status, CommandLedgerStatus::Finished);
    assert_eq!(record.turn_id.as_deref(), Some("turn"));
    assert!(matches!(
        ledger
            .accept(&input("agent-run", "first", None))
            .await
            .unwrap(),
        LedgerAcceptResult::Conflict { .. }
    ));
    assert!(matches!(
        ledger
            .accept(&input("agent-run", "fourth", None))
            .await
            .unwrap(),
        LedgerAcceptResult::Accepted { .. }
    ));
    assert!(
        ledger
            .observe(&input("steer", "unseen", None))
            .await
            .unwrap()
            .is_none()
    );
}

#[tokio::test]
async fn does_not_share_records_between_process_lifetime_ledger_instances() {
    let options = CommandLedgerOptions {
        record_limit: Some(0.0),
        steer_identity_limit: Some(1.0),
        ..Default::default()
    };
    let original = ledger(options);
    let first = input("steer", "first", None);
    let LedgerAcceptResult::Accepted { record } = original.accept(&first).await.unwrap() else {
        panic!("expected a fresh steer");
    };
    original
        .settle_terminal(&record.key, CommandTerminalStatus::Finished, [])
        .await
        .unwrap();
    assert!(original.get_record(&record.key).await.is_some());
    let restarted = ledger(options);
    assert!(restarted.get_record(&record.key).await.is_none());
    assert!(matches!(
        restarted.accept(&first).await.unwrap(),
        LedgerAcceptResult::Accepted { .. }
    ));
}
