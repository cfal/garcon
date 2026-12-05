use super::*;
use garcon_ledger::contracts::LedgerNoticeDetail;
use garcon_stores::settings::SettingsFeaturePatch;

#[tokio::test]
async fn inline_batch_and_unpolled_cli_row_share_fifo_through_both_browsers() {
    for row_first in [true, false] {
        LocalSet::new()
            .run_until(async {
                let f = Fixture::open(false).await;
                timeout(WAIT, check_inline_collision(&f, row_first))
                    .await
                    .unwrap();
                f.close().await;
            })
            .await;
    }
}

async fn check_inline_collision(f: &Fixture, row_first: bool) {
    let surface = f.controller.chats();
    let chat = ChatId::parse_str(CHAT).unwrap();
    let lease = surface
        .execution
        .runtime
        .registry
        .runtime_sessions()
        .producer(CHAT)
        .unwrap();
    let mut browsers = [
        Browser::connect(&f.controller).await,
        Browser::connect(&f.controller).await,
    ];
    for socket in &mut browsers {
        subscribe(socket, CHAT, &f.view, 0).await;
    }
    let publish = || {
        lease
            .sink()
            .publish(AgentProducerEvent::Rows {
                rows: ["Synthetic inline first", "Synthetic inline second"]
                    .into_iter()
                    .map(|body| AgentProducedRow {
                        message: message("assistant-message", AT, body),
                        provider_meta: None,
                    })
                    .collect(),
            })
            .unwrap();
    };
    let commits = Rc::new(RefCell::new(Vec::new()));
    let _subscription = f.ledger.subscribe(Rc::new({
        let commits = commits.clone();
        move |event| {
            if let TranscriptCommitEvent::Rows { chat_id, rows, .. } = event.as_ref()
                && chat_id == CHAT
            {
                commits
                    .borrow_mut()
                    .push(rows.iter().map(|row| row.ordinal).collect::<Vec<_>>());
            }
            TranscriptCommitWork::Complete(Ok(()))
        }
    }));
    if !row_first {
        publish();
    }
    let request = input(CHAT, &f.view, "inline-fifo-cli");
    let signal = CancellationToken::new();
    let workflow = surface.chat_rows_for_test();
    let mut row = workflow.add_row(request.clone(), &signal);
    assert!(poll!(&mut row).is_pending());
    assert_eq!(workflow.pending_for_test(&chat), (1, 1));
    assert_eq!(disk_rows(&f.db).len(), if row_first { 0 } else { 2 });
    if row_first {
        publish();
        assert_eq!(
            disk_rows(&f.db).len(),
            3,
            "inline settlement left its admitted predecessor behind"
        );
    }
    let receipt = row.await.unwrap();
    assert_eq!(
        receipt.ordinal,
        if row_first { 1 } else { 3 },
        "inline batch overtook its admitted predecessor"
    );
    let durable = disk_rows(&f.db);
    assert_eq!(durable.len(), 3);
    check_receipt(&request, &receipt, &durable);
    let rows: Vec<_> = durable
        .iter()
        .map(|stored| decode_ledger_row(stored).unwrap())
        .collect();
    let expected: [&[LedgerRow]; 2] = if row_first {
        [&rows[..1], &rows[1..]]
    } else {
        [&rows[..2], &rows[2..]]
    };
    f.ledger.capture_after_commit_dispatch(CHAT, || ()).await;
    assert_eq!(
        *commits.borrow(),
        expected.map(|group| group.iter().map(|row| row.ordinal).collect::<Vec<_>>())
    );
    const SENTINEL: u64 = 925;
    surface
        .wiring_for_test()
        .notify_chat_preambles_invalidated(&chat, SENTINEL);
    for (index, socket) in browsers.iter_mut().enumerate() {
        let mut history = Vec::new();
        loop {
            let frame = socket.receive().await;
            let end = frame["type"] == "chat-preambles-invalidated"
                && frame["chatId"] == CHAT
                && frame["revision"] == SENTINEL;
            history.push(frame);
            if end {
                break;
            }
        }
        let frames: Vec<_> = history
            .iter()
            .filter(|frame| frame["type"] == "chat-messages" && frame["chatId"] == CHAT)
            .collect();
        assert_eq!(
            frames.len(),
            expected.len(),
            "socket {}: {history:?}",
            index + 1
        );
        for (frame, rows) in frames.into_iter().zip(expected) {
            assert_eq!(frame["transcriptViewId"], f.view.as_str());
            assert_eq!(frame["firstOrdinal"], rows.first().unwrap().ordinal);
            assert_eq!(frame["lastOrdinal"], rows.last().unwrap().ordinal);
            assert_eq!(
                frame["messages"],
                json!(ledger_rows_to_transcript_messages(CHAT, rows))
            );
        }
        eprintln!(
            "inline FIFO row_first={row_first} socket={} {}",
            index + 1,
            json!(history)
        );
    }
}

#[tokio::test]
async fn inline_command_handlers_observe_the_registered_batch_before_dispatch() {
    for command in [
        Command::DisabledSend,
        Command::DisabledDiscovery,
        Command::Discovery,
        Command::SelfSend,
    ] {
        LocalSet::new()
            .run_until(async {
                let f = Fixture::open(true).await;
                timeout(WAIT, check_command_registration(&f, command))
                    .await
                    .unwrap();
                f.close().await;
            })
            .await;
    }
}

#[derive(Clone, Copy, Debug)]
enum Command {
    DisabledSend,
    DisabledDiscovery,
    Discovery,
    SelfSend,
}

async fn check_command_registration(f: &Fixture, command: Command) {
    let surface = f.controller.chats();
    let wiring = surface.wiring_for_test();
    let settings = &surface.execution.start_commands.settings;
    let mut commands = settings.feature_settings().agent_commands;
    commands.send_message = !matches!(command, Command::DisabledSend);
    commands.chat_id_discovery = !matches!(command, Command::DisabledDiscovery);
    settings
        .set_feature_settings(SettingsFeaturePatch {
            agent_commands: Some(commands),
            ..Default::default()
        })
        .await
        .unwrap();
    let lease = surface
        .execution
        .runtime
        .registry
        .runtime_sessions()
        .producer(CHAT)
        .unwrap();
    let chat = ChatId::parse_str(CHAT).unwrap();
    let baseline = disk_rows(&f.db).len();
    let mut browsers = [
        Browser::connect(&f.controller).await,
        Browser::connect(&f.controller).await,
    ];
    for socket in &mut browsers {
        subscribe(socket, CHAT, &f.view, baseline).await;
    }
    let (entered, holding) = oneshot::channel();
    let (release, hold) = oneshot::channel();
    wiring.schedule_chat_task_for_test(CHAT, async move {
        entered.send(()).unwrap();
        hold.await.unwrap();
        Ok(())
    });
    holding.await.unwrap();

    let prefix = Rc::new(Cell::new(baseline as u64));
    let outcome = Rc::new(tokio::sync::Notify::new());
    let _subscription = f.ledger.subscribe(Rc::new({
        let prefix = prefix.clone();
        let outcome = outcome.clone();
        move |event| {
            if let TranscriptCommitEvent::Rows { chat_id, rows, .. } = event.as_ref() && chat_id == CHAT {
                prefix.set(rows.last().unwrap().ordinal);
                if rows.iter().any(|row| matches!(&row.data, LedgerRowData::Notice {
                    detail: LedgerNoticeDetail::Other(detail), ..
                } if matches!(detail.as_value()["type"].as_str(), Some("chat-id-disclosure" | "chat-id-discovery-failure" | "inter-agent-message-outcome")))) {
                    outcome.notify_one();
                }
            }
            TranscriptCommitWork::Complete(Ok(()))
        }
    }));
    let captures = Rc::new(RefCell::new(Vec::new()));
    surface.observe_agent_command_dispatch_for_test(Rc::new({
        let ledger = Rc::downgrade(&f.ledger);
        let captures = captures.clone();
        let db = f.db.clone();
        move || {
            let prefix = prefix.clone();
            let durable = disk_rows(&db).len() as u64;
            let registered = ledger
                .upgrade()
                .unwrap()
                .capture_after_commit_dispatch(CHAT, move || prefix.get());
            captures.borrow_mut().push((durable, registered));
        }
    }));
    let text = match command {
        Command::Discovery | Command::DisabledDiscovery => "<garcon-get-chat-id />".into(),
        _ => format!(
            "<garcon-send-message to=\"{CHAT}\" hide-sender=\"false\">Synthetic command body</garcon-send-message>"
        ),
    };
    lease
        .sink()
        .publish(AgentProducerEvent::Rows {
            rows: ["Synthetic prefix before command", &text]
                .into_iter()
                .map(|text| AgentProducedRow {
                    message: message("assistant-message", AT, text),
                    provider_meta: None,
                })
                .collect(),
        })
        .unwrap();
    let committed = disk_rows(&f.db);
    let observed = std::mem::take(&mut *captures.borrow_mut());
    assert_eq!(
        observed.len(),
        1,
        "{command:?} did not dispatch exactly once"
    );
    let (durable, registered) = observed.into_iter().next().unwrap();
    let captured = registered.await;
    assert!(
        durable > baseline as u64,
        "{command:?} ran before SQL committed"
    );
    assert_eq!(
        durable, captured,
        "{command:?} dispatched before Q1 registered its producer prefix"
    );
    assert!(
        committed[baseline]
            .payload_json
            .contains("Synthetic prefix before command")
    );
    if matches!(command, Command::DisabledDiscovery) {
        assert_eq!(committed.len() as u64, captured + 1);
        assert!(matches!(
            decode_ledger_row(committed.last().unwrap()).unwrap().data,
            LedgerRowData::Notice { message, .. } if message == "Chat ID auto-discovery is disabled."
        ));
    }

    release.send(()).unwrap();
    outcome.notified().await;
    f.ledger.capture_after_commit_dispatch(CHAT, || ()).await;
    let rows = f.store.current_rows(CHAT).unwrap();
    let details: Vec<_> = rows
        .iter()
        .filter_map(|row| match &row.data {
            LedgerRowData::Notice {
                detail: LedgerNoticeDetail::Other(detail),
                ..
            } => {
                let value = detail.as_value();
                matches!(
                    value["type"].as_str(),
                    Some(
                        "chat-id-disclosure"
                            | "chat-id-discovery-failure"
                            | "inter-agent-message-outcome"
                    )
                )
                .then_some((row.ordinal, value))
            }
            _ => None,
        })
        .collect();
    let [(ordinal, detail)] = details.as_slice() else {
        panic!("{command:?} outcomes: {details:?}")
    };
    assert!(*ordinal > captured);
    let expected = match command {
        Command::Discovery => {
            assert_eq!(f.provider.resumed.borrow().len(), 1);
            assert!(f.provider.resumed.borrow()[0].contains(CHAT));
            json!({"type":"chat-id-disclosure", "title":garcon_contract::chat_id_discovery::CHAT_ID_DISCOVERY_NOTICE_TITLE})
        }
        Command::DisabledDiscovery => {
            assert!(f.provider.resumed.borrow().is_empty());
            assert_eq!(*ordinal, captured + 1);
            json!({"type":"chat-id-discovery-failure", "reason":"disabled", "title":garcon_contract::chat_id_discovery::CHAT_ID_DISCOVERY_NOTICE_TITLE})
        }
        Command::DisabledSend | Command::SelfSend => {
            assert!(f.provider.resumed.borrow().is_empty());
            let reason = if matches!(command, Command::DisabledSend) {
                "disabled"
            } else {
                "self-send"
            };
            json!({"type":"inter-agent-message-outcome","title":garcon_contract::garcon_commands::INTER_AGENT_MESSAGE_NOTICE_TITLE,"results":[{"chatId":CHAT,"status":"failed","reason":reason}]})
        }
    };
    assert_eq!(*detail, &expected, "{command:?}");

    wiring.notify_chat_preambles_invalidated(&chat, 926);
    for socket in &mut browsers {
        let mut through = baseline as u64;
        let mut outcome = 0;
        loop {
            let frame = socket.receive().await;
            if frame["chatId"] != CHAT {
                continue;
            }
            if frame["type"] == "chat-preambles-invalidated" && frame["revision"] == 926 {
                break;
            }
            if frame["type"] == "chat-messages" {
                assert_eq!(frame["firstOrdinal"], through + 1, "{frame}");
                through = frame["lastOrdinal"].as_u64().unwrap();
                if through == *ordinal {
                    assert_eq!(
                        frame["messages"],
                        json!(ledger_rows_to_transcript_messages(
                            CHAT,
                            &rows[*ordinal as usize - 1..*ordinal as usize]
                        ))
                    );
                    outcome += 1;
                }
            }
        }
        assert_eq!(
            outcome, 1,
            "{command:?} outcome missing or duplicated on browser"
        );
    }
}
