use garcon_contract::{chat_command_contracts::SteerDeliveryOutcome, error_codes::ErrorCode};
use garcon_execution::{
    chat_command_settlement::ChatCommandSettlement,
    command_ledger::{CommandTerminalResult, ForkPreparationPhase, ForkPreparationState},
    types::{AcceptedExecutionCommand, CommandSettlementPort, PreScheduleFailure},
};
use garcon_interface::domain_error::DomainError;

use super::*;
use crate::COMMAND_CHAT;

async fn finish(ledger: &CommandLedger, record: &CommandLedgerRecord) {
    ledger
        .settle_terminal(&record.key, CommandTerminalStatus::Finished, [])
        .await
        .unwrap();
}

async fn publish(ledger: &CommandLedger, turn: &str) -> CommandLedgerRecord {
    ledger
        .mark_public_terminal("chat", turn, None)
        .await
        .unwrap()
        .unwrap()
}

fn scheduled_input(request: &str, turn: &str) -> LedgerAcceptInput {
    LedgerAcceptInput {
        chat_id: COMMAND_CHAT.into(),
        ..input("agent-run", request, Some(turn))
    }
}

async fn accept_for_scheduling(ledger: &CommandLedger, turn: &str) -> CommandLedgerRecord {
    let LedgerAcceptResult::Accepted { record } =
        ledger.accept(&scheduled_input(turn, turn)).await.unwrap()
    else {
        panic!("expected a fresh receipt");
    };
    record
}

async fn pre_schedule_failure(
    ledger: &Rc<CommandLedger>,
    record: &CommandLedgerRecord,
    error: &(dyn std::error::Error + 'static),
    retryable: bool,
) -> CommandLedgerRecord {
    ChatCommandSettlement::new(ledger.clone())
        .mark_pre_schedule_failure(
            &AcceptedExecutionCommand {
                key: record.key.clone(),
                chat_id: garcon_contract::chat_id::ChatId::parse_str(&record.chat_id).unwrap(),
                client_request_id: record.client_request_id.clone(),
                turn_id: record.turn_id.clone(),
                entry_id: None,
            },
            PreScheduleFailure {
                error,
                retryable,
                preserve_fork_preparation: false,
            },
        )
        .await
        .unwrap();
    ledger.get_record(&record.key).await.unwrap()
}

#[tokio::test]
async fn accepts_deduplicates_and_rejects_conflicting_request_identities() {
    let ledger = ledger(Default::default());
    let original = input("agent-run", "request", None);
    assert!(matches!(
        ledger.accept(&original).await.unwrap(),
        LedgerAcceptResult::Accepted { .. }
    ));
    assert!(matches!(
        ledger.accept(&original).await.unwrap(),
        LedgerAcceptResult::Duplicate { .. }
    ));
    let mut changed = original.clone();
    changed.payload = json!({"text":"different"}).into();
    assert!(matches!(
        ledger.accept(&changed).await.unwrap(),
        LedgerAcceptResult::Conflict { .. }
    ));
    let changed = input("agent-stop", "request", None);
    assert!(matches!(
        ledger.accept(&changed).await.unwrap(),
        LedgerAcceptResult::Conflict { .. }
    ));
}

#[tokio::test]
async fn reopens_failures_that_happened_before_scheduling() {
    let ledger = Rc::new(ledger(Default::default()));
    let record = accept_for_scheduling(&ledger, "turn").await;
    pre_schedule_failure(
        &ledger,
        &record,
        &std::io::Error::other("append failed"),
        true,
    )
    .await;
    let retry = accept_for_scheduling(&ledger, "turn").await;
    assert_eq!(retry.status, CommandLedgerStatus::Accepted);
    assert!(retry.error().is_none());
    assert!(retry.error_code().is_none());
}

#[tokio::test]
async fn settles_terminal_status_idempotently_and_rejects_a_conflicting_settlement() {
    let ledger = ledger(Default::default());
    let record = accept(&ledger, "turn").await;
    let settle = async |status| {
        ledger
            .settle_terminal(&record.key, status, [])
            .await
            .unwrap()
    };
    let CommandTerminalResult::Applied { record } =
        settle(CommandTerminalStatus::Finished).await.unwrap()
    else {
        panic!("first settlement must apply");
    };
    assert_eq!(record.status, CommandLedgerStatus::Finished);
    assert!(matches!(
        settle(CommandTerminalStatus::Finished).await,
        Some(CommandTerminalResult::Duplicate { .. })
    ));
    assert!(matches!(
        settle(CommandTerminalStatus::Failed).await,
        Some(CommandTerminalResult::Conflict { .. })
    ));
}

#[tokio::test]
async fn updates_only_records_outside_blocked_statuses() {
    let ledger = ledger(Default::default());
    let record = accept(&ledger, "turn").await;
    ledger
        .update(&record.key, [Change::Status(CommandLedgerStatus::Running)])
        .await
        .unwrap();
    for (blocked, status) in [
        (CommandLedgerStatus::Running, CommandLedgerStatus::Running),
        (CommandLedgerStatus::Accepted, CommandLedgerStatus::Finished),
    ] {
        let updated = ledger
            .update_unless_status(
                &record.key,
                &[blocked],
                [Change::Status(CommandLedgerStatus::Finished)],
            )
            .await
            .unwrap()
            .unwrap();
        assert_eq!(updated.status, status);
    }
}

#[tokio::test]
async fn compacts_attachment_data_before_storing_or_hashing_payloads() {
    let ledger = ledger(Default::default());
    let mut request = input("agent-run", "attachment", None);
    request.payload = json!({"chatId":"chat", "images":[
        {"name":"image.png","mimeType":"image/png","data":"base64-data"}
    ]})
    .into();
    let LedgerAcceptResult::Accepted { record } = ledger.accept(&request).await.unwrap() else {
        panic!("expected a new receipt");
    };
    let image = &record.payload["images"][0];
    let hash = image["dataSha256"].as_str().unwrap();
    assert_eq!(hash.len(), 64);
    assert!(
        hash.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    );
    assert_eq!(
        record.payload.as_value(),
        &json!({"chatId":"chat", "images":[
            {"name":"image.png","mimeType":"image/png","dataSha256":hash,"dataLength":11.0}
        ]})
    );
    assert_eq!(record.payload_hash, command_payload_hash(&request.payload));
}

#[tokio::test]
async fn reports_unsettled_queue_receipt_keys_synchronously() {
    let ledger = ledger(Default::default());
    for (kind, key) in [
        ("queue-entry-create", "first"),
        ("queue-entry-delete", "second"),
        ("steer", "steer"),
    ] {
        ledger.accept(&input(kind, key, None)).await.unwrap();
    }
    ledger
        .settle_terminal(
            "queue-entry-create:chat:first",
            CommandTerminalStatus::Finished,
            [],
        )
        .await
        .unwrap();
    assert_eq!(
        ledger
            .unsettled_queue_receipt_keys("chat")
            .into_iter()
            .collect::<Vec<_>>(),
        ["queue-entry-delete:chat:second"]
    );
}

#[tokio::test]
async fn indexes_turn_results_and_exposes_them_only_after_the_public_terminal_barrier() {
    let ledger = ledger(Default::default());
    let record = accept(&ledger, "turn").await;
    set_text(&ledger, "turn", "first\n\nsecond").await;
    finish(&ledger, &record).await;
    let terminal = ledger.get_turn_record("chat", "turn").await.unwrap();
    assert_eq!(terminal.status, CommandLedgerStatus::Finished);
    assert_eq!(terminal.payload.as_value(), &json!({}));
    assert_eq!(
        terminal.turn_result(),
        Some(&CommandTurnResult::Available {
            text: "first\n\nsecond".into(),
            bytes: 13
        })
    );
    assert!(terminal.public_terminal_at().is_none());
    assert!(
        publish(&ledger, "turn")
            .await
            .public_terminal_at()
            .is_some()
    );
}

#[tokio::test]
async fn bounds_private_pre_schedule_failures_and_releases_their_request_payloads() {
    let ledger = Rc::new(ledger(CommandLedgerOptions {
        record_limit: Some(1.0),
        ..Default::default()
    }));
    let error = std::io::Error::other("busy");
    for turn in ["first", "second", "third"] {
        let record = accept_for_scheduling(&ledger, turn).await;
        let failed = pre_schedule_failure(&ledger, &record, &error, true).await;
        assert_eq!(failed.status, CommandLedgerStatus::Failed);
        assert_eq!(
            failed.error_code().map(String::as_str),
            Some(PRE_SCHEDULE_FAILURE_ERROR_CODE)
        );
        assert_eq!(failed.payload.as_value(), &json!({}));
    }
    assert!(
        ledger
            .get_turn_record(COMMAND_CHAT, "first")
            .await
            .is_none()
    );
    assert!(
        ledger
            .get_turn_record(COMMAND_CHAT, "second")
            .await
            .is_none()
    );
    assert!(
        ledger
            .get_turn_record(COMMAND_CHAT, "third")
            .await
            .is_some()
    );
    let retry = scheduled_input("third", "retry");
    let mut changed = retry.clone();
    changed.payload = Opaque::from_value(json!({"text":"Changed prompt."}));
    assert!(matches!(
        ledger.accept(&changed).await.unwrap(),
        LedgerAcceptResult::Conflict { .. }
    ));
    let LedgerAcceptResult::Accepted { record } = ledger.accept(&retry).await.unwrap() else {
        panic!("original payload must reopen the receipt");
    };
    assert_eq!(record.turn_id.as_deref(), Some("retry"));
}

#[tokio::test]
async fn retains_a_non_retryable_domain_code_for_deterministic_replay() {
    let ledger = Rc::new(ledger(Default::default()));
    let error = DomainError::new(
        ErrorCode::PREAMBLE_SLASH_COMMAND_BLOCKED,
        "Start with a regular message.",
        422,
        false,
    );
    let record = accept_for_scheduling(&ledger, "turn").await;
    let failed = pre_schedule_failure(&ledger, &record, &error, false).await;
    assert_eq!(failed.status, CommandLedgerStatus::Failed);
    assert_eq!(
        failed.error().map(String::as_str),
        Some("Start with a regular message.")
    );
    assert_eq!(
        failed.error_code().map(String::as_str),
        Some("PREAMBLE_SLASH_COMMAND_BLOCKED")
    );
}

#[tokio::test]
async fn counts_only_public_terminal_records_toward_the_retention_limit() {
    let ledger = ledger(CommandLedgerOptions {
        record_limit: Some(1.0),
        ..Default::default()
    });
    let first = accept(&ledger, "first").await;
    finish(&ledger, &first).await;
    accept(&ledger, "second").await;
    let held = ledger.get_turn_record("chat", "first").await.unwrap();
    assert_eq!(held.status, CommandLedgerStatus::Finished);
    assert!(held.public_terminal_at().is_none());
    publish(&ledger, "first").await;
    assert!(ledger.get_turn_record("chat", "first").await.is_some());
    let third = accept(&ledger, "third").await;
    finish(&ledger, &third).await;
    publish(&ledger, "third").await;
    assert!(ledger.get_turn_record("chat", "first").await.is_none());
    assert!(ledger.get_turn_record("chat", "third").await.is_some());
}

#[tokio::test]
async fn evicts_public_terminal_records_by_publication_order() {
    let ledger = ledger(CommandLedgerOptions {
        record_limit: Some(1.0),
        ..Default::default()
    });
    let first = accept(&ledger, "first").await;
    finish(&ledger, &first).await;
    let second = accept(&ledger, "second").await;
    finish(&ledger, &second).await;
    publish(&ledger, "second").await;
    publish(&ledger, "first").await;
    assert!(ledger.get_turn_record("chat", "second").await.is_none());
    assert!(ledger.get_turn_record("chat", "first").await.is_some());
}

#[tokio::test]
async fn expires_aggregate_results_by_publication_order() {
    let ledger = ledger(CommandLedgerOptions {
        total_turn_result_byte_limit: Some(8.0),
        ..Default::default()
    });
    for (turn, text) in [("first", "1234"), ("second", "5678")] {
        let record = accept(&ledger, turn).await;
        set_text(&ledger, turn, text).await;
        finish(&ledger, &record).await;
    }
    publish(&ledger, "second").await;
    publish(&ledger, "first").await;
    let third = accept(&ledger, "third").await;
    set_text(&ledger, "third", "abcd").await;
    finish(&ledger, &third).await;
    publish(&ledger, "third").await;
    assert_eq!(
        ledger
            .get_turn_record("chat", "second")
            .await
            .unwrap()
            .turn_result(),
        Some(&CommandTurnResult::Unavailable {
            reason: UnavailableTurnResultReason::Expired
        })
    );
    assert_eq!(
        ledger
            .get_turn_record("chat", "first")
            .await
            .unwrap()
            .turn_result(),
        Some(&CommandTurnResult::Available {
            text: "1234".into(),
            bytes: 4
        })
    );
}

#[tokio::test]
async fn settles_an_interrupted_reservation_without_touching_another_turn() {
    let ledger = ledger(Default::default());
    accept(&ledger, "reserved").await;
    let other = accept(&ledger, "other").await;
    let pending = PendingWait::start(&ledger, "chat".into(), "reserved".into());
    let stopped = ledger
        .mark_interrupted_without_run_terminal("chat", "reserved", InterruptionReason::UserStop)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(stopped.status, CommandLedgerStatus::Finished);
    assert_eq!(
        stopped.interruption_reason(),
        Some(&InterruptionReason::UserStop)
    );
    assert!(stopped.public_terminal_at().is_some());
    assert_eq!(
        stopped.turn_result(),
        Some(&CommandTurnResult::Unavailable {
            reason: UnavailableTurnResultReason::NoFinalResponse
        })
    );
    assert_eq!(pending.finish().await.unwrap(), Some(stopped));
    assert_eq!(ledger.get_turn_record("chat", "other").await, Some(other));
}

#[tokio::test]
async fn leaves_a_captured_run_result_to_its_terminal_pipeline_j() {
    for response in [
        None,
        Some(AgentFinalResponse::Text {
            text: "Synthetic final output".into(),
        }),
    ] {
        let ledger = ledger(Default::default());
        let record = accept(&ledger, "turn").await;
        let (captured, stopped) = tokio::join!(
            ledger.set_turn_result("chat", "turn", response.as_ref()),
            ledger.mark_interrupted_without_run_terminal(
                "chat",
                "turn",
                InterruptionReason::UserStop
            )
        );
        let captured = captured.unwrap().unwrap();
        assert_eq!(stopped.unwrap().as_ref(), Some(&captured));
        assert!(captured.public_terminal_at().is_none());
        assert!(captured.interruption_reason().is_none());
        finish(&ledger, &record).await;
        let terminal = publish(&ledger, "turn").await;
        assert_eq!(terminal.turn_result(), captured.turn_result());
        assert!(terminal.interruption_reason().is_none());
        assert!(terminal.public_terminal_at().is_some());
    }
}

#[tokio::test]
async fn distinguishes_failure_settlement_from_an_observed_run_terminal() {
    let ledger = ledger(Default::default());
    let record = accept(&ledger, "turn").await;
    ledger
        .settle_terminal(&record.key, CommandTerminalStatus::Failed, [])
        .await
        .unwrap();
    let failed = ledger.get_turn_record("chat", "turn").await.unwrap();
    assert_eq!(
        failed.turn_result(),
        Some(&CommandTurnResult::Unavailable {
            reason: UnavailableTurnResultReason::NoFinalResponse
        })
    );
    assert!(failed.run_terminal_observed().is_none());
    let stopped = ledger
        .mark_interrupted_without_run_terminal("chat", "turn", InterruptionReason::UserStop)
        .await
        .unwrap()
        .unwrap();
    assert!(stopped.public_terminal_at().is_some());
    assert_eq!(
        stopped.interruption_reason(),
        Some(&InterruptionReason::UserStop)
    );
}

#[tokio::test]
async fn captures_a_run_terminal_after_failure_settlement_without_publishing_it_early() {
    let ledger = ledger(Default::default());
    let record = accept(&ledger, "turn").await;
    ledger
        .settle_terminal(&record.key, CommandTerminalStatus::Failed, [])
        .await
        .unwrap();
    ledger.set_turn_result("chat", "turn", None).await.unwrap();
    let stopped = ledger
        .mark_interrupted_without_run_terminal("chat", "turn", InterruptionReason::UserStop)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(stopped.run_terminal_observed(), Some(&true));
    assert!(stopped.public_terminal_at().is_none());
    assert!(stopped.interruption_reason().is_none());
    let terminal = publish(&ledger, "turn").await;
    assert_eq!(terminal.status, CommandLedgerStatus::Failed);
    assert!(terminal.public_terminal_at().is_some());
}

#[tokio::test]
async fn discards_an_oversized_result_instead_of_retaining_a_truncated_prefix() {
    let ledger = ledger(CommandLedgerOptions {
        turn_result_byte_limit: Some(5.0),
        ..Default::default()
    });
    accept(&ledger, "large").await;
    set_text(&ledger, "large", "123456").await;
    let terminal = ledger.get_turn_record("chat", "large").await.unwrap();
    assert_eq!(
        terminal.turn_result(),
        Some(&CommandTurnResult::Unavailable {
            reason: UnavailableTurnResultReason::TooLarge
        })
    );
}

#[tokio::test]
async fn captures_exactly_once_distinguishing_absent_and_empty_finals_j() {
    for text in [None, Some(""), Some("Final answer.")] {
        let ledger = ledger(Default::default());
        accept(&ledger, "turn").await;
        let response = text.map(|text| AgentFinalResponse::Text { text: text.into() });
        ledger
            .set_turn_result("chat", "turn", response.as_ref())
            .await
            .unwrap();
        set_text(&ledger, "turn", "Late replacement.").await;
        let expected = match text {
            Some(text) => CommandTurnResult::Available {
                text: text.into(),
                bytes: text.len(),
            },
            None => CommandTurnResult::Unavailable {
                reason: UnavailableTurnResultReason::NoFinalResponse,
            },
        };
        let retained = ledger.get_turn_record("chat", "turn").await.unwrap();
        assert_eq!(retained.turn_result(), Some(&expected));
    }
}

#[tokio::test]
async fn discards_retained_final_text_after_s_and_releases_its_budget() {
    for status in [
        Some(CommandLedgerStatus::Failed),
        Some(CommandLedgerStatus::Rejected),
        None,
    ] {
        let ledger = ledger(CommandLedgerOptions {
            total_turn_result_byte_limit: Some(4.0),
            ..Default::default()
        });
        let first = accept(&ledger, "first").await;
        set_text(&ledger, "first", "1234").await;
        if let Some(status) = status {
            ledger
                .update(&first.key, [Change::Status(status)])
                .await
                .unwrap();
        } else {
            ledger
                .mark_public_terminal("chat", "first", Some(InterruptionReason::UserStop))
                .await
                .unwrap();
        }
        assert_eq!(
            ledger
                .get_turn_record("chat", "first")
                .await
                .unwrap()
                .turn_result(),
            Some(&CommandTurnResult::Unavailable {
                reason: UnavailableTurnResultReason::NoFinalResponse
            })
        );
        accept(&ledger, "second").await;
        set_text(&ledger, "second", "5678").await;
        assert_eq!(
            ledger
                .get_turn_record("chat", "second")
                .await
                .unwrap()
                .turn_result(),
            Some(&CommandTurnResult::Available {
                text: "5678".into(),
                bytes: 4
            })
        );
    }
}

#[tokio::test]
async fn expires_the_oldest_public_result_under_aggregate_pressure() {
    let ledger = ledger(CommandLedgerOptions {
        turn_result_byte_limit: Some(10.0),
        total_turn_result_byte_limit: Some(5.0),
        ..Default::default()
    });
    for (turn, text) in [("first", "1234"), ("second", "5678")] {
        let record = accept(&ledger, turn).await;
        set_text(&ledger, turn, text).await;
        finish(&ledger, &record).await;
        publish(&ledger, turn).await;
    }
    assert_eq!(
        ledger
            .get_turn_record("chat", "first")
            .await
            .unwrap()
            .turn_result(),
        Some(&CommandTurnResult::Unavailable {
            reason: UnavailableTurnResultReason::Expired
        })
    );
    assert_eq!(
        ledger
            .get_turn_record("chat", "second")
            .await
            .unwrap()
            .turn_result(),
        Some(&CommandTurnResult::Available {
            text: "5678".into(),
            bytes: 4
        })
    );
}

#[tokio::test]
async fn moves_the_turn_index_when_a_pre_schedule_retry_receives_a_new_turn() {
    let ledger = Rc::new(ledger(Default::default()));
    let old = accept_for_scheduling(&ledger, "old").await;
    pre_schedule_failure(&ledger, &old, &std::io::Error::other("busy"), true).await;
    assert!(matches!(
        ledger.accept(&scheduled_input("old", "new")).await.unwrap(),
        LedgerAcceptResult::Accepted { .. }
    ));
    assert!(ledger.get_turn_record(COMMAND_CHAT, "old").await.is_none());
    assert!(ledger.get_turn_record(COMMAND_CHAT, "new").await.is_some());
}

#[tokio::test]
async fn keeps_unsettled_and_fork_preparation_records_while_trimming_old_terminal_records() {
    let ledger = ledger(CommandLedgerOptions {
        record_limit: Some(1.0),
        ..Default::default()
    });
    let unsettled = accept(&ledger, "unsettled").await;
    let LedgerAcceptResult::Accepted { record: fork } = ledger
        .accept(&input("fork-run", "fork", None))
        .await
        .unwrap()
    else {
        panic!("fresh fork receipt expected");
    };
    let preparation = ForkPreparationState {
        child_ownership_epoch: None,
        phase: ForkPreparationPhase::Created,
        source_chat_id: "source".into(),
        native_cleanup: garcon_js::OptionalNullable::ABSENT,
        deferred_native_fork: None,
    };
    ledger
        .update(
            &fork.key,
            [
                Change::Status(CommandLedgerStatus::Failed),
                Change::Detail(Detail::ForkPreparation(Some(Box::new(preparation.clone())))),
            ],
        )
        .await
        .unwrap();
    for turn in ["old", "new"] {
        let record = accept(&ledger, turn).await;
        finish(&ledger, &record).await;
        publish(&ledger, turn).await;
    }
    assert!(ledger.get_turn_record("chat", "old").await.is_none());
    assert!(ledger.get_turn_record("chat", "new").await.is_some());
    assert_eq!(ledger.get_record(&unsettled.key).await, Some(unsettled));
    assert_eq!(
        ledger
            .get_record(&fork.key)
            .await
            .unwrap()
            .fork_preparation()
            .map(Box::as_ref),
        Some(&preparation)
    );
}

#[tokio::test]
async fn keeps_the_original_receipt_owner_when_several_steers_join_one_turn() {
    let ledger = ledger(Default::default());
    let owner = accept(&ledger, "owner").await;
    for request in ["steer-one", "steer-two"] {
        assert!(matches!(
            ledger
                .accept(&input("steer", request, Some("owner")))
                .await
                .unwrap(),
            LedgerAcceptResult::Accepted { .. }
        ));
    }
    set_text(&ledger, "owner", "first\n\nsecond").await;
    let found = ledger.get_turn_record("chat", "owner").await.unwrap();
    assert_eq!(found.key, owner.key);
    assert_eq!(
        found.turn_result(),
        Some(&CommandTurnResult::Available {
            text: "first\n\nsecond".into(),
            bytes: 13
        })
    );
    for request in ["steer-one", "steer-two"] {
        assert!(
            ledger
                .get_record(&command_ledger_key("steer", "chat", request))
                .await
                .unwrap()
                .turn_result()
                .is_none()
        );
    }
}

#[tokio::test]
async fn retains_compact_steering_identities_for_process_lifetime_at_most_once_delivery() {
    let ledger = ledger(CommandLedgerOptions {
        record_limit: Some(1.0),
        ..Default::default()
    });
    let steer = input("steer", "request", None);
    let LedgerAcceptResult::Accepted { record } = ledger.accept(&steer).await.unwrap() else {
        panic!("fresh steer expected");
    };
    ledger
        .settle_terminal(
            &record.key,
            CommandTerminalStatus::Finished,
            [Change::TurnId(Some("steered".into()))],
        )
        .await
        .unwrap();
    for next in ["first", "second"] {
        let next = accept(&ledger, next).await;
        finish(&ledger, &next).await;
        publish(&ledger, next.turn_id.as_deref().unwrap()).await;
    }
    for result in [
        ledger.accept(&steer).await.unwrap(),
        ledger.observe(&steer).await.unwrap().unwrap(),
    ] {
        let LedgerAcceptResult::Duplicate { record } = result else {
            panic!("expected the original identity");
        };
        assert_eq!(record.payload.as_value(), &json!({}));
        assert_eq!(record.status, CommandLedgerStatus::Finished);
        assert_eq!(record.turn_id.as_deref(), Some("steered"));
    }
    let mut changed = steer;
    changed.payload = json!({"text":"changed"}).into();
    assert!(matches!(
        ledger.accept(&changed).await.unwrap(),
        LedgerAcceptResult::Conflict { .. }
    ));
    assert!(matches!(
        ledger.observe(&changed).await.unwrap(),
        Some(LedgerAcceptResult::Conflict { .. })
    ));
    assert!(matches!(
        ledger
            .accept(&input("agent-run", "request", None))
            .await
            .unwrap(),
        LedgerAcceptResult::Conflict { .. }
    ));
}

#[tokio::test]
async fn retains_queued_source_identity_and_delivery_outcome_in_compact_steering_records() {
    let ledger = ledger(CommandLedgerOptions {
        record_limit: Some(1.0),
        ..Default::default()
    });
    let mut steer = input("steer", "request", None);
    steer.entry_id = Some("entry-head".into());
    steer.payload = json!({"source":{"kind":"queue-entry","entryId":"entry-head","expectedRevision":2,"expectedReorderRevision":4}}).into();
    let LedgerAcceptResult::Accepted { record } = ledger.accept(&steer).await.unwrap() else {
        panic!("fresh steer expected");
    };
    ledger
        .settle_terminal(
            &record.key,
            CommandTerminalStatus::Failed,
            [
                Change::Detail(Detail::Error(Some("Delivery uncertain".into()))),
                Change::Detail(Detail::ErrorCode(Some("STEER_OUTCOME_UNKNOWN".into()))),
                Change::Detail(Detail::DeliveryOutcome(Some(SteerDeliveryOutcome::Unknown))),
            ],
        )
        .await
        .unwrap();
    for next in ["first", "second"] {
        let next = accept(&ledger, next).await;
        finish(&ledger, &next).await;
        publish(&ledger, next.turn_id.as_deref().unwrap()).await;
    }
    let LedgerAcceptResult::Duplicate { record } = ledger.accept(&steer).await.unwrap() else {
        panic!("expected the original identity");
    };
    assert_eq!(record.payload.as_value(), &json!({}));
    assert_eq!(record.status, CommandLedgerStatus::Failed);
    assert_eq!(record.entry_id.as_deref(), Some("entry-head"));
    assert_eq!(
        record.error_code().map(String::as_str),
        Some("STEER_OUTCOME_UNKNOWN")
    );
    assert_eq!(
        record.delivery_outcome(),
        Some(&SteerDeliveryOutcome::Unknown)
    );
}
