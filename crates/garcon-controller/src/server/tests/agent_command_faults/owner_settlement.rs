use std::pin::pin;

use futures::poll;
use garcon_chats::chat_row_service::ChatRowAdmission;
use garcon_contract::chat_command_contracts::AgentStopCommandRequest;
use garcon_contract::chat_row_contracts::{
    AddChatRowRequest, AddChatRowResponse, AddChatRowStatus, ChatRowCommandType,
    parse_add_chat_row_request,
};
use garcon_ledger::codec::{StoredLedgerRow, decode_ledger_row};
use garcon_ledger::service::{TranscriptCommitEvent, TranscriptCommitWork};
use garcon_ledger::sqlite_operations::read_stored_row;

use super::{transcript_publication::Browser, *};

const OTHER: &str = "2222222222222222";
const STOP: &str = "stop-queued-behind-owner";

async fn hold_workflow(f: &Fixture) -> (oneshot::Sender<()>, tokio::task::JoinHandle<()>) {
    let (entered, holding) = oneshot::channel();
    let (release, hold_lock) = oneshot::channel();
    let lock = f
        .controller
        .chats()
        .execution
        .session_commands
        .support
        .chat_mutation_lock
        .clone();
    let holder = tokio::task::spawn_local(async move {
        lock.run_exclusive(
            &format!("chat:{CHAT}"),
            || async {
                entered.send(()).unwrap();
                let _ = hold_lock.await;
            },
            None,
        )
        .await
        .unwrap();
    });
    holding.await.unwrap();
    (release, holder)
}

fn input(chat: &str, view: &TranscriptViewId, id: &str) -> AddChatRowRequest {
    parse_add_chat_row_request(&json!({
        "chatId": chat, "transcriptViewId": view.as_str(),
        "clientRequestId": format!("request-{id}"), "clientMessageId": format!("message-{id}"),
        "presentation": {"style":"notice"}, "format":"plain", "disclosure":"expanded",
        "content": format!("Synthetic {id}"), "title": format!("Title {id}"),
    }))
    .unwrap()
}

fn disk_rows(path: &std::path::Path) -> Vec<StoredLedgerRow> {
    let db =
        rusqlite::Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
            .unwrap();
    db.prepare("SELECT view_id, ordinal, kind, at, client_message_id, payload_json FROM transcript_rows ORDER BY ordinal")
        .unwrap().query_map([], read_stored_row).unwrap().collect::<Result<_, _>>().unwrap()
}

fn check_receipt(
    request: &AddChatRowRequest,
    receipt: &AddChatRowResponse,
    durable: &[StoredLedgerRow],
) {
    let mut matches = durable
        .iter()
        .filter(|row| row.client_message_id.as_deref() == Some(&request.client_message_id));
    let matching = matches.next().expect("request's durable row is missing");
    assert!(matches.next().is_none(), "request committed more than once");
    let row = decode_ledger_row(matching).unwrap();
    assert!(receipt.success);
    assert_eq!(receipt.status, AddChatRowStatus::Appended);
    assert_eq!(receipt.command_type, ChatRowCommandType::ChatRowAdd);
    assert_eq!(
        receipt.client_request_id, request.client_request_id,
        "receipt request identity"
    );
    assert_eq!(
        receipt.client_message_id, request.client_message_id,
        "receipt message identity"
    );
    assert_eq!(receipt.chat_id, request.chat_id.as_str());
    assert_eq!(receipt.transcript_view_id, request.transcript_view_id);
    assert_eq!(row.view_id.as_str(), request.transcript_view_id);
    assert_eq!(receipt.presentation, request.presentation);
    assert_eq!(receipt.format, request.format);
    assert_eq!(receipt.disclosure, request.disclosure);
    assert_eq!(receipt.ordinal, row.ordinal);
    assert_eq!(receipt.timestamp, row.at);
    let LedgerRowData::Notice {
        message,
        detail: garcon_ledger::contracts::LedgerNoticeDetail::CliRow(detail),
    } = row.data
    else {
        panic!("request was not stored as a CLI row");
    };
    assert_eq!(message, request.content);
    assert_eq!(detail.client_message_id, request.client_message_id);
    assert_eq!(detail.title, request.title);
    assert_eq!(detail.format, request.format);
    assert_eq!(detail.disclosure, request.disclosure);
    assert_eq!(
        detail.presentation.as_value(),
        &serde_json::to_value(&request.presentation).unwrap()
    );
}

async fn subscribe(browser: &mut Browser, chat: &str, view: &TranscriptViewId, ordinal: usize) {
    browser
        .send(
            json!({ "type":"chat-subscribe", "clientRequestId":format!("subscribe-{chat}"),
        "chatId":chat, "transcriptViewId":view.as_str(), "afterOrdinal":ordinal }),
        )
        .await;
    let reply = browser
        .next_matching(&["chat-subscribed", "client-request-error"])
        .await;
    assert_eq!(reply["type"], "chat-subscribed", "{reply}");
    assert_eq!(reply["chatId"], chat);
}

async fn first_frame(browser: &mut Browser, view: &TranscriptViewId, row: &StoredLedgerRow) {
    let frame = browser.next_matching(&["chat-messages"]).await;
    let row = decode_ledger_row(row).unwrap();
    assert_eq!(frame["chatId"], CHAT);
    assert_eq!(frame["transcriptViewId"], view.as_str());
    assert_eq!(frame["firstOrdinal"], row.ordinal);
    assert_eq!(frame["lastOrdinal"], row.ordinal);
    assert_eq!(
        frame["messages"],
        serde_json::to_value(ledger_rows_to_transcript_messages(CHAT, &[row])).unwrap()
    );
}

async fn check_socket(
    browser: &mut Browser,
    view: &TranscriptViewId,
    start: usize,
    durable: &[StoredLedgerRow],
    turn: &str,
) {
    let mut frontier = start;
    let mut terminal = None;
    let mut stopped = 0;
    let decoded = durable
        .iter()
        .map(|row| decode_ledger_row(row).unwrap())
        .collect::<Vec<_>>();
    for (index, row) in decoded.iter().enumerate() {
        assert_eq!(row.ordinal as usize, index + 1, "sparse SQLite history");
    }
    let end = decoded
        .iter()
        .find(|row| {
            row.ordinal as usize > start && matches!(&row.data, LedgerRowData::RunEnded { .. })
        })
        .unwrap()
        .ordinal as usize;
    while frontier < durable.len() {
        let frame = browser
            .next_matching(&[
                "chat-messages",
                "agent-run-finished",
                "chat-session-stopped",
            ])
            .await;
        if frame["chatId"] != CHAT {
            assert!(
                frame["messages"].as_array().is_none_or(|messages| messages
                    .iter()
                    .all(|message| message["message"]["content"] != "Synthetic first-row")),
                "row reached the wrong chat"
            );
            continue;
        }
        match frame["type"].as_str().unwrap() {
            "chat-messages" => {
                assert_eq!(frame["transcriptViewId"], view.as_str());
                assert_eq!(
                    frame["firstOrdinal"],
                    frontier + 1,
                    "noncontiguous publication after {frontier}"
                );
                let next = frame["lastOrdinal"].as_u64().unwrap() as usize;
                assert!(next > frontier && next <= durable.len());
                assert_eq!(
                    frame["messages"],
                    serde_json::to_value(ledger_rows_to_transcript_messages(
                        CHAT,
                        &decoded[frontier..next]
                    ))
                    .unwrap()
                );
                frontier = next;
            }
            "agent-run-finished" => {
                assert!(frontier >= end, "terminal before its committed row");
                assert!(terminal.replace(frontier).is_none(), "duplicate terminal");
                assert_eq!(frame["turnId"], turn);
                assert_eq!(frame["outcome"], "interrupted");
            }
            "chat-session-stopped" => {
                assert!(frontier >= end, "Stop publication before its committed row");
                stopped += 1;
            }
            _ => unreachable!(),
        }
    }
    assert!(
        terminal.is_some(),
        "terminal was missing before the ordered sentinel"
    );
    assert_eq!(stopped, 1);
}

#[tokio::test]
async fn cli_row_owner_shares_publication_and_the_real_workflow_lock_with_producer_and_stop() {
    LocalSet::new()
        .run_until(async {
            for producer_first in [true, false] {
                let f = Fixture::open(true).await;
                timeout(WAIT, run_order(&f, producer_first))
                    .await
                    .expect("owner/producer socket witness did not settle");
                f.close().await;
            }
        })
        .await;
}

async fn run_order(f: &Fixture, producer_first: bool) {
    let surface = f.controller.chats();
    let owner = surface.chat_owners_for_test();
    let token = CancellationToken::new();
    let other = ChatId::parse_str(OTHER).unwrap();
    let chat = ChatId::parse_str(CHAT).unwrap();
    surface
        .registry()
        .add_chat(NewChatRegistryEntry::new(
            other,
            AGENT.into(),
            MODEL.into(),
            f._root.path().to_string_lossy().into_owned(),
            ChatPreambleSelection {
                revision: 0,
                ordered_preamble_ids: vec![],
            },
        ))
        .unwrap();
    let other_view = f
        .store
        .initialize_current_view(
            OTHER,
            InitializeViewInput {
                view_id: None,
                content_start_ordinal: 1,
                rows: &[],
            },
        )
        .unwrap()
        .view_id;

    let (hold, held) = oneshot::channel();
    f.provider.held_terminal.set(Some(hold));
    let (status, _, started) = f.http("POST", "run", json!({ "chatId":CHAT, "transcriptViewId":f.view.as_str(),
        "clientRequestId":"provider-run", "clientMessageId":"provider-input", "command":"Synthetic provider input" })).await;
    assert_eq!(status, 202, "{started}");
    let run = held.await.unwrap();
    let baseline = disk_rows(&f.db).len();
    let mut a = Browser::connect(&f.controller).await;
    let mut b = Browser::connect(&f.controller).await;
    subscribe(&mut a, CHAT, &f.view, baseline).await;
    subscribe(&mut b, CHAT, &f.view, baseline).await;
    subscribe(&mut b, OTHER, &other_view, 0).await;

    let (release, holder) = hold_workflow(f).await;
    let first = input(CHAT, &f.view, "first-row");
    let mut first_pending = pin!(owner.add_row(first.clone(), &token));
    assert!(poll!(first_pending.as_mut()).is_pending());
    while owner.pending_for_test(&chat) != Some((0, 1)) {
        tokio::task::yield_now().await;
    }

    let mut waiting = (0..7)
        .map(|i| input(CHAT, &f.view, &format!("mailbox-{i}")))
        .map(|input| {
            let pending = owner.add_row(input.clone(), &token);
            (input, pending)
        })
        .collect::<Vec<_>>();
    for (_, pending) in &mut waiting {
        assert!(poll!(pending).is_pending());
    }
    assert_eq!(owner.pending_for_test(&chat), Some((7, 1)));
    let mut stop = pin!(surface.execution.session_commands.submit_stop(
        AgentStopCommandRequest {
            chat_id: chat,
            client_request_id: STOP.into(),
            agent_id: Some(AGENT.into()),
        },
        &|_| {}
    ));
    let publish = || {
        run.publish_rows(vec![AgentProducedRow {
            message: message("assistant-message", AT, "Synthetic producer row"),
            provider_meta: None,
        }])
        .unwrap()
    };
    if producer_first {
        publish();
        let db = f.db.clone();
        let first_id = first.client_message_id.clone();
        let second_id = waiting[0].0.client_message_id.clone();
        f.provider.before_abort.set(Some(Box::new(move || {
            let rows = disk_rows(&db);
            assert!(
                rows.iter()
                    .any(|row| row.client_message_id.as_deref() == Some(&first_id)),
                "Stop overtook the first row"
            );
            assert!(
                !rows
                    .iter()
                    .any(|row| row.client_message_id.as_deref() == Some(&second_id)),
                "second mailbox row overtook Stop"
            );
        })));
        assert!(poll!(stop.as_mut()).is_pending());
    }
    if producer_first {
        let rows = disk_rows(&f.db);
        assert_eq!(rows.len(), baseline + 1);
        assert!(
            rows[baseline]
                .payload_json
                .contains("Synthetic producer row")
        );
        for browser in [&mut a, &mut b] {
            first_frame(browser, &f.view, &rows[baseline]).await;
        }
    }
    let unrelated = input(OTHER, &other_view, "other-progress");
    let other_receipt = owner.add_row(unrelated.clone(), &token).await.unwrap();
    let delivered = b.next_matching(&["chat-messages"]).await;
    assert_eq!(delivered["chatId"], OTHER);
    assert_eq!(delivered["firstOrdinal"], other_receipt.ordinal);
    let other_db =
        f.db.parent()
            .unwrap()
            .parent()
            .unwrap()
            .join(OTHER)
            .join("ledger.sqlite");
    check_receipt(&unrelated, &other_receipt, &disk_rows(&other_db));
    let before_release = disk_rows(&f.db);
    assert!(
        !before_release
            .iter()
            .any(|row| row.client_message_id.as_deref() == Some(&first.client_message_id))
    );
    let first_seen = baseline + 1;
    release.send(()).unwrap();
    holder.await.unwrap();
    let first_reply = first_pending.await.unwrap();
    if !producer_first {
        let rows = disk_rows(&f.db);
        assert_eq!(first_reply.ordinal as usize, first_seen);
        for browser in [&mut a, &mut b] {
            first_frame(browser, &f.view, &rows[baseline]).await;
        }
        publish();
    }
    let stopped = stop.await.unwrap();
    let stopped = serde_json::to_value(stopped).unwrap();
    assert_eq!(stopped["clientRequestId"], STOP);
    assert_eq!(stopped["outcome"], "interrupt-requested");
    assert_eq!(f.provider.abort_count.get(), 1);
    assert!(f.provider.before_abort.take().is_none());
    run.finish().unwrap();
    let mut replies = vec![(first, first_reply)];
    for (request, pending) in waiting {
        replies.push((request, pending.await.unwrap()));
    }
    let sentinel = input(CHAT, &f.view, "ordered-sentinel");
    let receipt = owner.add_row(sentinel.clone(), &token).await.unwrap();
    let durable = disk_rows(&f.db);
    assert_eq!(durable.len(), receipt.ordinal as usize);
    let provider_ordinal = durable
        .iter()
        .find(|row| row.payload_json.contains("Synthetic producer row"))
        .unwrap()
        .ordinal
        .0 as u64;
    assert_eq!(provider_ordinal < replies[0].1.ordinal, producer_first);
    for (input, receipt) in replies.into_iter().chain([(sentinel, receipt)]) {
        check_receipt(&input, &receipt, &durable);
    }
    for browser in [&mut a, &mut b] {
        check_socket(
            browser,
            &f.view,
            first_seen,
            &durable,
            started["turnId"].as_str().unwrap(),
        )
        .await;
    }
    let other_sentinel = input(OTHER, &other_view, "other-sentinel");
    let receipt = owner.add_row(other_sentinel, &token).await.unwrap();
    let frame = b.next_matching(&["chat-messages"]).await;
    assert_eq!(frame["chatId"], OTHER);
    assert_eq!(frame["firstOrdinal"], receipt.ordinal);
    assert_eq!(
        frame["messages"][0]["message"]["content"],
        "Synthetic other-sentinel"
    );
}

#[tokio::test]
async fn detached_row_owner_publishes_to_both_sockets_despite_an_observer_error() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::open(false).await;
            timeout(WAIT, async {
                let chat = ChatId::parse_str(CHAT).unwrap();
                let owner = f.controller.chats().chat_owners_for_test();
                let mut a = Browser::connect(&f.controller).await;
                let mut b = Browser::connect(&f.controller).await;
                subscribe(&mut a, CHAT, &f.view, 0).await;
                subscribe(&mut b, CHAT, &f.view, 0).await;
                let (release, holder) = hold_workflow(&f).await;
                let request = input(CHAT, &f.view, "detached");
                let signal = CancellationToken::new();
                let mut pending = owner.add_row(request.clone(), &signal);
                assert!(poll!(&mut pending).is_pending());
                while owner.pending_for_test(&chat) != Some((0, 1)) {
                    tokio::task::yield_now().await;
                }
                drop(pending);
                signal.cancel();
                let seen = Rc::new(Cell::new(0));
                let _listener = f.ledger.subscribe(Rc::new({
                    let seen = seen.clone();
                    let id = request.client_message_id.clone();
                    move |event| {
                        if let TranscriptCommitEvent::Rows { rows, .. } = event.as_ref()
                            && rows.iter().any(|row| {
                                matches!(&row.data, LedgerRowData::Notice {
                            detail: garcon_ledger::contracts::LedgerNoticeDetail::CliRow(detail), ..
                        } if detail.client_message_id == id)
                            })
                        {
                            seen.set(seen.get() + 1);
                            return TranscriptCommitWork::Complete(Err(std::io::Error::other(
                                "fixture observer error",
                            )
                            .into()));
                        }
                        TranscriptCommitWork::Complete(Ok(()))
                    }
                }));
                assert_eq!(disk_rows(&f.db).len(), 0);
                release.send(()).unwrap();
                holder.await.unwrap();
                let sentinel = input(CHAT, &f.view, "detached-sentinel");
                let receipt = owner
                    .add_row(sentinel.clone(), &CancellationToken::new())
                    .await
                    .unwrap();
                let durable = disk_rows(&f.db);
                assert_eq!(durable.len(), 2);
                assert_eq!(
                    durable[0].client_message_id.as_deref(),
                    Some(request.client_message_id.as_str())
                );
                check_receipt(&sentinel, &receipt, &durable);
                for browser in [&mut a, &mut b] {
                    for row in &durable {
                        first_frame(browser, &f.view, row).await;
                    }
                }
                assert_eq!(seen.get(), 1);
            })
            .await
            .expect("detached row or sentinel did not reach both sockets");
            f.close().await;
        })
        .await;
}
