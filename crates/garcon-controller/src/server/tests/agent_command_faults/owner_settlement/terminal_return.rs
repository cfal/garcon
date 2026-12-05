use super::*;
use garcon_chats::agent_child_turn_replies::{ChildTurnReceipt, ChildTurnTerminals};
use garcon_interface::producer::AgentRunFailureDetail;
use garcon_ledger::errors::LedgerError;

#[tokio::test]
async fn committed_terminal_survives_idle_lease_loss() {
    check_terminal_return(Revocation::LeaseLost).await;
}

#[tokio::test]
async fn committed_terminal_survives_a_later_storage_fence() {
    check_terminal_return(Revocation::StorageFenced).await;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Revocation {
    LeaseLost,
    StorageFenced,
}

async fn check_terminal_return(revocation: Revocation) {
    let failed = revocation == Revocation::StorageFenced;
    LocalSet::new()
        .run_until(async {
            let provider = Rc::new(Provider::default());
            provider.literal_execution.set(failed);
            let f = Fixture::open_using(true, provider).await;
            timeout(WAIT, check(&f, revocation)).await.unwrap();
            f.close().await;
        })
        .await;
}

async fn check(f: &Fixture, revocation: Revocation) {
    const FAILURE: &str = "Synthetic provider terminal failure";
    let failed = revocation == Revocation::StorageFenced;
    let chat = ChatId::parse_str(CHAT).unwrap();
    let surface = f.controller.chats();
    let wiring = surface.wiring_for_test();
    let runtime = &surface.execution.runtime;
    let owners = &runtime.chat_owners;
    let commands = &runtime.command_ledger;
    let mut browsers = [
        Browser::connect(&f.controller).await,
        Browser::connect(&f.controller).await,
    ];
    for socket in &mut browsers {
        subscribe(socket, CHAT, &f.view, disk_rows(&f.db).len()).await;
    }

    let (hold, run) = oneshot::channel();
    f.provider.held_terminal.set(Some(hold));
    let (status, _, body) = f.http("POST", "run", json!({
        "chatId": CHAT, "transcriptViewId": f.view.as_str(), "clientRequestId": "terminal-return",
        "clientMessageId": "terminal-return-message", "command": "Synthetic held terminal",
    })).await;
    assert_eq!(status, 202, "{body}");
    let run = run.await.unwrap();
    let turn = body["turnId"].as_str().unwrap();
    let queued = http_queue::enqueue(f, "terminal-return-successor").await;
    let (entered, holding) = oneshot::channel();
    let (release, hold) = oneshot::channel();
    wiring.schedule_chat_task_for_test(CHAT, async move {
        entered.send(()).unwrap();
        hold.await.unwrap();
        Ok(())
    });
    holding.await.unwrap();

    let lease = runtime.registry.runtime_sessions().producer(CHAT).unwrap();
    let outcome = if failed {
        AgentRunOutcome::Failed {
            error: Some(AgentRunFailureDetail {
                code: "OUTCOME_UNKNOWN".into(),
                message: Some(FAILURE.into()),
            }),
        }
    } else {
        AgentRunOutcome::Finished {
            final_response: None,
        }
    };
    lease
        .sink()
        .publish(AgentProducerEvent::RunEnded {
            run_id: run.run_id().to_owned(),
            outcome,
            working_directory: None,
        })
        .unwrap();
    f.ledger.capture_after_commit_dispatch(CHAT, || ()).await;
    let rows = disk_rows(&f.db);
    let terminal = decode_ledger_row(rows.last().unwrap()).unwrap();
    let expected_outcome = if failed {
        RunOutcome::Failed
    } else {
        RunOutcome::Finished
    };
    assert!(
        matches!(&terminal.data, LedgerRowData::RunEnded { outcome, .. } if *outcome == expected_outcome)
    );
    assert_eq!(owners.waiting_returns_for_test(&chat), 1);
    assert!(runtime.coordinator.owns_execution(CHAT));
    assert!(!f.ledger.is_run_active(CHAT, None));

    let signal = CancellationToken::new();
    let mut receipt =
        Box::pin(commands.wait_for_turn_terminal(CHAT, turn, &signal, || "cancelled"));
    let mut child =
        ChildTurnTerminals::wait_for_turn_terminal(&**commands, CHAT, turn, signal.clone());
    assert!(poll!(&mut receipt).is_pending());
    assert!(poll!(&mut child).is_pending());
    let weak_slot = owners.slot_liveness_probe_for_test(&chat).unwrap();

    match revocation {
        Revocation::LeaseLost => runtime.registry.execution_session_lost("local"),
        Revocation::StorageFenced => {
            rusqlite::Connection::open(&f.db)
                .unwrap()
                .execute_batch(
                    "CREATE TRIGGER fence_after_terminal BEFORE INSERT ON transcript_rows
                 BEGIN SELECT RAISE(ABORT, 'synthetic write failure after terminal'); END;",
                )
                .unwrap();
            let error = surface
                .chat_rows_for_test()
                .add_row(input(CHAT, &f.view, "fence-after-terminal"), &signal)
                .await
                .unwrap_err();
            assert!(
                matches!(error.downcast_ref(), Some(LedgerError::Fenced { .. })),
                "{error}"
            );
        }
    }
    assert!(lease.closed());
    assert_eq!(owners.waiting_returns_for_test(&chat), 0);
    while owners.tracked_owner_tasks_for_test() != 0 {
        tokio::task::yield_now().await;
    }
    assert!(
        weak_slot(),
        "Q2 no longer held the original terminal return"
    );
    assert!(runtime.coordinator.owns_execution(CHAT));
    assert_eq!(disk_rows(&f.db).len(), rows.len());
    assert!(poll!(&mut receipt).is_pending());
    assert!(poll!(&mut child).is_pending());

    let (hold, successor) = oneshot::channel();
    f.provider.held_terminal.set(Some(hold));
    release.send(()).unwrap();
    let drained = wiring.wait_for_idle().await;
    assert!(!weak_slot(), "obsolete terminal return retained its slot");
    let expected_status = if failed {
        CommandLedgerStatus::Failed
    } else {
        CommandLedgerStatus::Finished
    };
    assert_eq!(
        commands.get_turn_record(CHAT, turn).await.unwrap().status,
        expected_status,
        "{revocation:?} erased the committed terminal's command receipt: {drained:?}"
    );
    drained.unwrap();
    let record = receipt.await.unwrap().unwrap();
    assert_eq!(record.status, expected_status);
    assert!(record.public_terminal_at().is_some());
    let Some(ChildTurnReceipt::Found(child)) = child.await.unwrap() else {
        panic!("missing child terminal")
    };
    let child = json!(child);
    assert_eq!(child["turnId"], turn);
    assert_eq!(child["state"], if failed { "failed" } else { "completed" });
    if failed {
        assert_eq!(child["error"], FAILURE);
    }

    let control = http_queue::control(f).await;
    if failed {
        assert!(!runtime.coordinator.owns_execution(CHAT));
        assert_eq!(control["queue"]["pause"]["kind"], "turn-failed");
        assert_eq!(control["queue"]["pause"]["turnId"], turn);
        assert_eq!(f.provider.resumed.borrow().len(), 1, "paused item started");
        assert!(
            control["queue"]["entries"]
                .as_array()
                .unwrap()
                .iter()
                .any(|entry| entry["id"] == queued)
        );
    } else {
        assert!(control["queue"]["pause"].is_null(), "{control}");
        let successor = successor.await.unwrap();
        assert_ne!(successor.run_id(), run.run_id());
        assert_eq!(
            f.ledger.active_run_id(CHAT).as_deref(),
            Some(successor.run_id())
        );
        assert!(runtime.coordinator.owns_execution(CHAT));
        assert_eq!(f.provider.resumed.borrow().len(), 2);
        assert_eq!(
            f.provider.resumed.borrow()[1],
            "Synthetic terminal-return-successor"
        );
    }
    assert_eq!(f.provider.abort_count.get(), 0);
    let revision = 893;
    wiring.notify_chat_preambles_invalidated(&chat, revision);
    for (index, socket) in browsers.iter_mut().enumerate() {
        let mut history = Vec::new();
        loop {
            let frame = socket.receive().await;
            let end = frame["type"] == "chat-preambles-invalidated"
                && frame["chatId"] == CHAT
                && frame["revision"] == revision;
            history.push(frame);
            if end {
                break;
            }
        }
        let row = history
            .iter()
            .position(|frame| {
                frame["chatId"] == CHAT
                    && frame["type"] == "chat-messages"
                    && frame["turnId"] == turn
                    && frame["lastOrdinal"] == terminal.ordinal
            })
            .unwrap();
        let completions: Vec<_> = history
            .iter()
            .enumerate()
            .filter(|(_, frame)| {
                frame["chatId"] == CHAT
                    && matches!(
                        frame["type"].as_str(),
                        Some("agent-run-finished" | "agent-run-failed")
                    )
            })
            .collect();
        let [(position, terminal)] = completions.as_slice() else {
            panic!("socket {}: {history:?}", index + 1)
        };
        assert!(*position > row, "socket {}: {history:?}", index + 1);
        assert_eq!(terminal["turnId"], turn);
        assert_eq!(terminal["clientRequestId"], "terminal-return");
        if failed {
            assert_eq!(terminal["type"], "agent-run-failed");
            assert_eq!(terminal["error"], FAILURE);
        } else {
            assert_eq!(terminal["type"], "agent-run-finished");
            assert_eq!(terminal["outcome"], "finished");
        }
        eprintln!(
            "{revocation:?} terminal return socket {}: {}",
            index + 1,
            json!(history)
        );
    }

    if failed {
        use garcon_execution::types::ChatExecutionCommands;

        // Fixture-only reset of a deliberately fenced store, not a recovery API assertion.
        runtime
            .coordinator
            .delete_chat_queue_file(CHAT)
            .await
            .unwrap();
        surface
            .registry()
            .remove_chat(&chat, garcon_chats::store::ChatRemovalReason::UserDeletion)
            .unwrap();
        f.ledger.close_chat(CHAT).unwrap();
        f.store.delete_chat(CHAT).unwrap();
        wiring.wait_for_idle().await.unwrap();
        let (observe, launched) = oneshot::channel();
        f.provider.start.set(Some(observe));
        let (status, _, body) = f.http("POST", "start", json!({
            "chatId": CHAT, "origin": "interactive", "clientRequestId": "fresh-after-fence",
            "clientMessageId": "fresh-after-fence", "command": "Synthetic new incarnation",
            "projectPath": f._root.path(), "agentId": AGENT, "model": MODEL, "agentSettings": settings(),
        })).await;
        assert_eq!(status, 202, "{body}");
        let launched = launched.await.unwrap();
        assert_eq!(body["turnId"], launched.run);
        assert_ne!(launched.run, turn);
        assert_ne!(f.store.high_watermark(CHAT).unwrap().view_id, f.view);
        assert_eq!(
            f.ledger.active_run_id(CHAT).as_deref(),
            Some(launched.run.as_str())
        );
        assert!(runtime.coordinator.owns_execution(CHAT));
        assert!(http_queue::control(f).await["queue"]["pause"].is_null());
    }
}
