use std::pin::pin;

use futures::poll;
use garcon_chats::chat_row_service::ChatRowAdmission;
use garcon_contract::chat_command_contracts::AgentStopCommandRequest;
use garcon_contract::chat_row_contracts::{
    AddChatRowRequest, AddChatRowResponse, AddChatRowStatus, ChatRowCommandType,
    parse_add_chat_row_request,
};
use garcon_interface::producer::{
    AgentRunOutcome, REMOTE_PRODUCER_FRAME_OVERHEAD_BYTES, RemoteProducerDisposition,
    RemoteProducerOfferRefusal,
};
use garcon_ledger::codec::{StoredLedgerRow, decode_ledger_row};
use garcon_ledger::service::{TranscriptCommitEvent, TranscriptCommitWork};
use garcon_ledger::sqlite_operations::read_stored_row;

use super::{transcript_publication::Browser, *};

mod inline_order;
mod shutdown;
mod terminal_return;

const OTHER: &str = "2222222222222222";
const STOP: &str = "stop-queued-behind-owner";
const RUN_REQUEST: &str = "provider-run";

#[tokio::test]
async fn reentrant_local_publication_failure_commits_before_closing_its_lease() {
    use garcon_interface::producer::AgentRunFailureDetail;

    timeout(
        WAIT,
        LocalSet::new().run_until(async {
            let f = Fixture::open(true).await;
            let (hold, started_run) = oneshot::channel();
            f.provider.held_terminal.set(Some(hold));
            let (status, _, started) = f.http("POST", "run", json!({
            "chatId": CHAT, "transcriptViewId": f.view.as_str(), "clientRequestId": RUN_REQUEST,
            "clientMessageId": "reentrant-failure-input", "command": "Synthetic failure input",
        })).await;
            assert_eq!(status, 202, "{started}");
            let run = started_run.await.unwrap();
            let held_run = Cell::new(Some(run));
            let hook = f.ledger.subscribe_session_committed(Rc::new(move |_| {
                held_run
                    .take()
                    .unwrap()
                    .fail_publication(AgentRunFailureDetail {
                        code: "OUTCOME_UNKNOWN".into(),
                        message: Some("Synthetic reentrant publication failure".into()),
                    })
            }));
            let lease = f
                .controller
                .chats()
                .execution
                .runtime
                .registry
                .runtime_sessions()
                .producer(CHAT)
                .unwrap();
            let before = disk_rows(&f.db).len();
            lease
                .sink()
                .publish(AgentProducerEvent::Session { session: session() })
                .unwrap();
            drop(hook);
            let durable = disk_rows(&f.db);
            assert_eq!(
                durable.len(),
                before + 2,
                "the failure must follow the already registered session"
            );
            assert!(matches!(
                decode_ledger_row(&durable[before]).unwrap().data,
                LedgerRowData::Session { .. }
            ));
            assert!(
                matches!(decode_ledger_row(&durable[before + 1]).unwrap().data,
            LedgerRowData::RunEnded { outcome: RunOutcome::Failed, error: Some(error), .. }
            if error.message.as_deref() == Some("Synthetic reentrant publication failure"))
            );
            assert!(lease.closed());
            f.ledger.drain_commit_notifications().await;
            assert_eq!(f.provider.abort_count.get(), 1);
            f.close().await;
        }),
    )
    .await
    .unwrap();
}

#[tokio::test]
async fn a_fenced_provider_row_abandons_the_serving_run_and_retires_its_permission() {
    use garcon_execution::command_ledger::command_ledger_key;
    use garcon_ledger::errors::LedgerError;

    timeout(
        WAIT,
        LocalSet::new().run_until(async {
            let f = Fixture::open(true).await;
            let mut browser = Browser::connect(&f.controller).await;
            subscribe(&mut browser, CHAT, &f.view, disk_rows(&f.db).len()).await;
            let mut browser = SocketHistory::new(browser);
            f.provider.request_permission.set(true);
            let (hold, started_run) = oneshot::channel();
            f.provider.held_terminal.set(Some(hold));
            let (status, _, started) = f.http("POST", "run", json!({
            "chatId": CHAT, "transcriptViewId": f.view.as_str(), "clientRequestId": RUN_REQUEST,
            "clientMessageId": "fenced-row-input", "command": "Synthetic fenced row input",
        })).await;
            assert_eq!(status, 202, "{started}");
            let run = started_run.await.unwrap();
            let upsert = browser
                .next_matching(&["chat-transient-feed-mutation"])
                .await;
            assert_eq!(upsert["mutation"]["kind"], "upsert");
            assert_eq!(
                upsert["mutation"]["row"]["permissionOccurrenceId"],
                "synthetic-permission"
            );
            let surface = f.controller.chats();
            let runtime = &surface.execution.runtime;
            assert!(runtime.coordinator.owns_execution(CHAT));
            assert_eq!(f.ledger.active_run_id(CHAT).as_deref(), Some(run.run_id()));
            let lease = runtime.registry.runtime_sessions().producer(CHAT).unwrap();
            let before = disk_rows(&f.db).len();
            rusqlite::Connection::open(&f.db)
                .unwrap()
                .execute_batch(
                    "CREATE TRIGGER fail_provider_row BEFORE INSERT ON transcript_rows
             WHEN NEW.kind = 'provider-row'
             BEGIN SELECT RAISE(ABORT, 'synthetic provider row write failure'); END;",
                )
                .unwrap();

            let failure = lease
                .sink()
                .publish(AgentProducerEvent::Rows {
                    rows: vec![AgentProducedRow {
                        message: message("assistant-message", AT, "Synthetic failed write"),
                        provider_meta: None,
                    }],
                })
                .unwrap_err();
            assert!(
                matches!(failure.downcast_ref(), Some(LedgerError::Fenced { .. })),
                "{failure}"
            );
            f.ledger.drain_commit_notifications().await;
            surface.wiring_for_test().wait_for_idle().await.unwrap();
            assert_eq!(
                f.provider.abort_count.get(),
                1,
                "fenced row did not abort its native run"
            );
            assert!(
                !runtime.coordinator.owns_execution(CHAT),
                "fenced run retained execution ownership"
            );
            assert!(!f.ledger.is_run_active(CHAT, None));
            assert!(lease.closed());
            let record = runtime
                .command_ledger
                .get_record(&command_ledger_key("agent-run", CHAT, RUN_REQUEST))
                .await
                .unwrap();
            assert_eq!(record.status, CommandLedgerStatus::Failed);
            assert_eq!(
                serde_json::to_value(record).unwrap()["errorCode"],
                "TRANSCRIPT_UNAVAILABLE"
            );
            assert_eq!(
                disk_rows(&f.db).len(),
                before,
                "fenced write invented durable success or terminal rows"
            );

            const SENTINEL: u64 = 816;
            surface
                .wiring_for_test()
                .notify_chat_preambles_invalidated(&ChatId::parse_str(CHAT).unwrap(), SENTINEL);
            loop {
                let fence = browser.next_matching(&["chat-preambles-invalidated"]).await;
                if fence["chatId"] == CHAT && fence["revision"] == SENTINEL {
                    break;
                }
            }
            let relevant = browser
                .frames
                .iter()
                .filter(|frame| frame["chatId"] == CHAT);
            let removed = relevant
                .clone()
                .filter(|frame| {
                    frame["type"] == "chat-transient-feed-mutation"
                        && frame["mutation"]["kind"] == "remove"
                })
                .collect::<Vec<_>>();
            assert_eq!(removed.len(), 1);
            assert_eq!(
                removed[0]["mutation"]["permissionOccurrenceId"],
                "synthetic-permission"
            );
            let failures = relevant
                .filter(|frame| frame["type"] == "agent-run-failed")
                .collect::<Vec<_>>();
            assert_eq!(failures.len(), 1);
            assert_eq!(failures[0]["turnId"], started["turnId"]);
            assert_eq!(failures[0]["clientRequestId"], RUN_REQUEST);
            assert!(
                failures[0]["error"]
                    .as_str()
                    .unwrap()
                    .contains("Transcript storage failed")
            );
            f.close().await;
        }),
    )
    .await
    .unwrap();
}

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

pub(super) fn disk_rows(path: &std::path::Path) -> Vec<StoredLedgerRow> {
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

pub(super) async fn subscribe(
    browser: &mut Browser,
    chat: &str,
    view: &TranscriptViewId,
    ordinal: usize,
) {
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
    check_frame(&frame, view, row);
}

fn check_frame(frame: &Value, view: &TranscriptViewId, row: &StoredLedgerRow) {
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

struct SocketHistory {
    browser: Browser,
    frames: Vec<Value>,
}

impl SocketHistory {
    fn new(browser: Browser) -> Self {
        Self {
            browser,
            frames: Vec::new(),
        }
    }

    async fn next_matching(&mut self, types: &[&str]) -> Value {
        loop {
            let frame = self.browser.receive().await;
            self.frames.push(frame.clone());
            if types.contains(&frame["type"].as_str().unwrap()) {
                return frame;
            }
        }
    }

    async fn row_before_stop(&mut self) -> Value {
        let frame = self
            .next_matching(&[
                "chat-messages",
                "agent-run-finished",
                "agent-run-failed",
                "chat-session-stopped",
            ])
            .await;
        assert_eq!(
            frame["type"], "chat-messages",
            "terminal before the expected row: {frame}"
        );
        frame
    }
}

fn check_idle_history(frames: &[Value], end: usize) -> Result<(), &'static str> {
    let mut frontier = 0;
    let mut idle = false;
    let mut idle_edges = 0;
    for frame in frames.iter().filter(|frame| frame["chatId"] == CHAT) {
        match frame["type"].as_str().unwrap() {
            "chat-messages" => frontier = frame["lastOrdinal"].as_u64().unwrap() as usize,
            "chat-processing-updated" => {
                let phase = frame.get("phase").ok_or("processing frame missing phase")?;
                if phase.is_null() {
                    if frontier < end {
                        return Err("idle before the committed terminal row");
                    }
                    // A null phase has no cause or turn identity; identical
                    // republications do not constitute another transition.
                    idle_edges += usize::from(!idle);
                    idle = true;
                } else {
                    idle = false;
                }
            }
            _ => {}
        }
    }
    if !idle || idle_edges != 1 {
        return Err("expected one transition from processing to idle before the sentinel");
    }
    Ok(())
}

fn reject_early_idle(frames: &[Value], end: usize) {
    let mut planted = frames.to_vec();
    let idle_index = planted
        .iter()
        .position(|frame| {
            frame["chatId"] == CHAT
                && frame["type"] == "chat-processing-updated"
                && frame["phase"].is_null()
        })
        .expect("original history must contain an idle frame");
    let idle = planted.remove(idle_index);
    let terminal_index = planted
        .iter()
        .position(|frame| {
            frame["chatId"] == CHAT
                && frame["type"] == "chat-messages"
                && frame["firstOrdinal"].as_u64().unwrap() as usize <= end
                && frame["lastOrdinal"].as_u64().unwrap() as usize >= end
        })
        .expect("original history must contain the durable terminal range");
    planted.insert(terminal_index, idle);
    assert_eq!(
        check_idle_history(&planted, end),
        Err("idle before the committed terminal row")
    );
    eprintln!("rejected a planted idle before terminal ordinal {end}");
}

fn check_stop_before_younger(frames: &[Value], younger: u64) -> Result<(), &'static str> {
    let mut stopped = false;
    for frame in frames.iter().filter(|frame| frame["chatId"] == CHAT) {
        if frame["type"] == "chat-session-stopped" {
            stopped = true;
        }
        if frame["type"] == "chat-messages"
            && frame["firstOrdinal"].as_u64().unwrap() <= younger
            && frame["lastOrdinal"].as_u64().unwrap() >= younger
        {
            return stopped
                .then_some(())
                .ok_or("Stop publication followed its first younger row");
        }
    }
    Err("missing first younger row")
}

#[tokio::test]
async fn disconnected_http_stop_at_full_ingress_drains_before_contender_and_survives_stale_finish()
{
    for abort_succeeds in [true, false] {
        timeout(WAIT, LocalSet::new().run_until(async move {
        let ingress = Rc::new(provider::RawIngress::default());
        let provider = Rc::new(Provider::default());
        provider.raw_ingress.replace(Some(ingress.clone()));
        let f = Fixture::open_using(true, provider).await;
        let surface = f.controller.chats();
        let owners = &surface.execution.runtime.chat_owners;
        let owner_tasks = LocalSet::new();
        let lease = {
            let _entered = owner_tasks.enter();
            surface.execution.runtime.registry.runtime_sessions().producer(CHAT).unwrap()
        };
        let (hold, held) = oneshot::channel();
        f.provider.held_terminal.set(Some(hold));
        let (status, _, started) = owner_tasks.run_until(f.http("POST", "run", json!({
            "chatId": CHAT, "transcriptViewId": f.view.as_str(), "clientRequestId": RUN_REQUEST,
            "clientMessageId": "full-prefix-original", "command": "Synthetic original run",
        }))).await;
        assert_eq!(status, 202, "{started}");
        let original = held.await.unwrap();
        assert_eq!(started["turnId"], original.run_id());
        owner_tasks.run_until(async {
            while owners.remote_credit_bytes_for_test() != 0 {
                tokio::task::yield_now().await;
            }
            f.ledger.drain_commit_notifications().await;
        }).await;
        let baseline = disk_rows(&f.db).len();
        let mut a = Browser::connect(&f.controller).await;
        let mut b = Browser::connect(&f.controller).await;
        subscribe(&mut a, CHAT, &f.view, baseline).await;
        subscribe(&mut b, CHAT, &f.view, baseline).await;
        let (mut a, mut b) = (SocketHistory::new(a), SocketHistory::new(b));

        const MIB: usize = 1024 * 1024;
        let offered_row = |id: &str| original.notification(AgentProducerEvent::Rows {
            rows: vec![AgentProducedRow { message: message("assistant-message", AT, id), provider_meta: None }],
        });
        let prefix = ["second admitted output", "third admitted output"];
        let mut receipts = vec![ingress.offer(
            original.notification(AgentProducerEvent::Session { session: session() }), Some(12 * MIB),
        ).unwrap()];
        receipts.extend(prefix.into_iter().zip([12 * MIB, 8 * MIB - 3 * REMOTE_PRODUCER_FRAME_OVERHEAD_BYTES])
            .map(|(id, bytes)| ingress.offer(offered_row(id), Some(bytes)).unwrap()));
        assert_eq!(owners.remote_credit_bytes_for_test(), 32 * MIB);
        assert!(matches!(ingress.offer(offered_row("not admitted"), None), Err(RemoteProducerOfferRefusal::Overloaded)));
        assert_eq!(disk_rows(&f.db).len(), baseline, "full prefix must be admitted, not committed");

        let (release, holder) = hold_workflow(&f).await;
        let lock = &surface.execution.session_commands.support.chat_mutation_lock;
        let key = format!("chat:{CHAT}");
        let mut stop = Box::pin(f.http("POST", "stop", json!({
            "chatId": CHAT, "clientRequestId": STOP, "agentId": AGENT,
        })));
        while lock.contenders_for_test(&key) != 2 {
            assert!(poll!(&mut stop).is_pending());
            tokio::task::yield_now().await;
        }
        let workflow = surface.chat_rows_for_test();
        let contender = input(CHAT, &f.view, "younger-full-ingress");
        let cancel = CancellationToken::new();
        let mut append = workflow.add_row(contender.clone(), &cancel);
        assert!(poll!(&mut append).is_pending());
        while lock.contenders_for_test(&key) != 3 {
            tokio::task::yield_now().await;
        }
        assert_eq!(workflow.pending_for_test(&contender.chat_id), (1, 0));
        drop(stop);
        assert_eq!(owners.remote_credit_bytes_for_test(), 32 * MIB);
        let (entered, abort_began) = oneshot::channel();
        let (release_abort, abort_held) = oneshot::channel();
        let (returned, abort_returned) = oneshot::channel();
        f.provider.abort_barrier.set(Some((entered, abort_held, returned)));
        let marker = Rc::new(Cell::new(false));
        let abort_observer = f.provider.clone();
        let observer = f.ledger.subscribe_session_committed(Rc::new({
            let (owners, chat, marker, run) = (owners.clone(), contender.chat_id.clone(), marker.clone(), original.run_id().to_owned());
            move |_| {
                let observed = owners.queued_stop_for_test(&chat).expect("Stop lost its reserved marker while the ordinary lane was full");
                assert_eq!(observed.run_id, run);
                assert_eq!(observed.through, observed.disposed + 2, "two older paid frames still precede Stop");
                assert_eq!(observed.marker, observed.through + 1);
                assert!(observed.admission_closed);
                assert_eq!(abort_observer.abort_count.get(), 0);
                assert!(!marker.replace(true));
                Ok(())
            }
        }));
        let stale_from_abort = Rc::new(RefCell::new(None));
        f.provider.before_abort.set(Some(Box::new({
            let (ingress, marker, stale_from_abort) = (ingress.clone(), marker.clone(), stale_from_abort.clone());
            let stale = original.notification(AgentProducerEvent::RunEnded {
                run_id: original.run_id().into(),
                outcome: AgentRunOutcome::Finished { final_response: None },
                working_directory: None,
            });
            move || {
                assert!(marker.get(), "native abort ran before its Stop marker");
                stale_from_abort.replace(Some(ingress.offer(stale, None).unwrap()));
            }
        })));

        release.send(()).unwrap();
        holder.await.unwrap();
        while workflow.pending_for_test(&contender.chat_id).1 == 0 {
            assert!(poll!(&mut append).is_pending());
            tokio::task::yield_now().await;
        }
        drop(observer);
        assert!(marker.get(), "Stop marker was unobserved");
        assert_eq!(abort_began.await.unwrap(), original.run_id());
        let committed = disk_rows(&f.db);
        assert_eq!(committed.len(), baseline + prefix.len() + 2,
            "Stop lost its reserved marker or the admitted prefix");
        assert!(matches!(decode_ledger_row(&committed[baseline]).unwrap().data, LedgerRowData::Session { .. }));
        for (row, expected) in committed[baseline + 1..].iter().zip(prefix) {
            assert!(row.payload_json.contains(expected), "wrong prefix order: {expected}");
        }
        assert!(matches!(decode_ledger_row(committed.last().unwrap()).unwrap().data,
            LedgerRowData::RunEnded { outcome: RunOutcome::Interrupted, .. }));
        assert_eq!(f.provider.abort_count.get(), 1);
        for receipt in receipts {
            assert_eq!(receipt.await.unwrap().disposition, RemoteProducerDisposition::Registered);
        }
        let receipt = owner_tasks.run_until(append).await.unwrap();
        let stale_receipt = stale_from_abort.take().unwrap();
        assert_eq!(owner_tasks.run_until(stale_receipt).await.unwrap().disposition, RemoteProducerDisposition::NoOp);
        assert_eq!(receipt.ordinal as usize, committed.len() + 1);
        let younger = receipt.ordinal;
        let sentinel = input(CHAT, &f.view, "full-ingress-stop-sentinel");
        let sentinel_reply = owner_tasks.run_until(workflow.add_row(sentinel.clone(), &cancel)).await.unwrap();
        let durable = disk_rows(&f.db);
        check_receipt(&contender, &receipt, &durable);
        check_receipt(&sentinel, &sentinel_reply, &durable);
        for browser in [&mut a, &mut b] {
            check_socket(browser, &f.view, baseline, &durable, started["turnId"].as_str().unwrap()).await;
            check_stop_before_younger(&browser.frames, younger).unwrap();
        }

        let (hold, held) = oneshot::channel();
        f.provider.held_terminal.set(Some(hold));
        let (status, _, started_next) = owner_tasks.run_until(f.http("POST", "run", json!({
            "chatId": CHAT, "transcriptViewId": f.view.as_str(), "clientRequestId": "full-ingress-successor",
            "clientMessageId": "full-prefix-successor", "command": "Synthetic successor run",
        }))).await;
        assert_eq!(status, 202, "{started_next}");
        let successor = held.await.unwrap();
        assert_ne!(original.run_id(), successor.run_id());
        assert_eq!(started_next["turnId"], successor.run_id());
        let successor_run = successor.run_id().to_owned();
        assert!(!lease.closed(), "the test must retain the stopped run's binding");
        release_abort.send(abort_succeeds).unwrap();
        abort_returned.await.unwrap();
        let before = disk_rows(&f.db).len();
        let stale = ingress.offer(original.notification(AgentProducerEvent::RunEnded {
            run_id: original.run_id().into(),
            outcome: AgentRunOutcome::Finished { final_response: None },
            working_directory: None,
        }), None).unwrap();
        assert_eq!(owner_tasks.run_until(stale).await.unwrap().disposition, RemoteProducerDisposition::NoOp);
        assert_eq!(disk_rows(&f.db).len(), before, "old successful completion changed the transcript");
        assert_eq!(f.ledger.active_run_id(CHAT).as_deref(), Some(successor.run_id()));
        assert_eq!(f.provider.abort_count.get(), 1);
        successor.finish().unwrap();
        owner_tasks.run_until(async {
            while owners.remote_credit_bytes_for_test() != 0 {
                tokio::task::yield_now().await;
            }
            f.ledger.drain_commit_notifications().await;
        }).await;
        let rows = disk_rows(&f.db);
        let terminals = rows.iter().skip(baseline).filter_map(|row| {
            match decode_ledger_row(row).unwrap().data {
                LedgerRowData::RunEnded { outcome, .. } => Some(outcome),
                _ => None,
            }
        }).collect::<Vec<_>>();
        assert_eq!(terminals, [RunOutcome::Interrupted, RunOutcome::Finished]);
        let end = input(CHAT, &f.view, "full-ingress-successor-sentinel");
        let end_reply = owner_tasks.run_until(workflow.add_row(end.clone(), &cancel)).await.unwrap();
        let all_rows = disk_rows(&f.db);
        check_receipt(&end, &end_reply, &all_rows);
        for (index, browser) in [&mut a, &mut b].into_iter().enumerate() {
            loop {
                let frame = browser.next_matching(&["chat-messages"]).await;
                if frame["chatId"] == CHAT && frame["lastOrdinal"] == end_reply.ordinal {
                    break;
                }
            }
            let visible = browser.frames.iter().filter(|frame| frame["chatId"] == CHAT);
            let finishes = visible.clone().filter(|frame| frame["type"] == "agent-run-finished")
                .collect::<Vec<_>>();
            assert_eq!(finishes.len(), 2);
            assert_eq!(finishes[0]["turnId"], started["turnId"]);
            assert_eq!(finishes[1]["turnId"], successor_run);
            assert_eq!(finishes[1]["clientRequestId"], "full-ingress-successor");
            assert_eq!(finishes[1]["outcome"], "finished");
            assert_eq!(visible.clone().filter(|frame| frame["type"] == "chat-session-stopped").count(), 1);
            assert!(!visible.clone().any(|frame| frame["type"] == "agent-run-failed"));
            eprintln!("full ingress Stop abort_succeeds={abort_succeeds} socket={}: {}", index + 1, json!(browser.frames));
        }
        owner_tasks.run_until(f.close()).await;
        })).await.expect("combined full-ingress Stop schedule timed out");
    }
}

fn reject_stop_after_younger(frames: &[Value], younger: u64) {
    let mut planted = frames.to_vec();
    let stop = planted
        .iter()
        .position(|frame| frame["chatId"] == CHAT && frame["type"] == "chat-session-stopped")
        .unwrap();
    let stop = planted.remove(stop);
    let younger_frame = planted
        .iter()
        .position(|frame| {
            frame["chatId"] == CHAT
                && frame["type"] == "chat-messages"
                && frame["firstOrdinal"].as_u64().unwrap() <= younger
                && frame["lastOrdinal"].as_u64().unwrap() >= younger
        })
        .unwrap();
    planted.insert(younger_frame + 1, stop);
    assert_eq!(
        check_stop_before_younger(&planted, younger),
        Err("Stop publication followed its first younger row")
    );
    eprintln!("rejected a planted Stop after younger ordinal {younger} on socket 2");
}

async fn check_socket(
    browser: &mut SocketHistory,
    view: &TranscriptViewId,
    start: usize,
    durable: &[StoredLedgerRow],
    turn: &str,
) -> usize {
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
                "agent-run-failed",
                "chat-session-stopped",
            ])
            .await;
        assert_eq!(
            frame["chatId"], CHAT,
            "unexpected frame for another chat: {frame}"
        );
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
                if frontier < end && end <= next {
                    assert_eq!(
                        frame["turnId"], turn,
                        "terminal row range belongs to another turn"
                    );
                }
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
                assert_eq!(
                    stopped, 1,
                    "the identified Stop must precede its run finish"
                );
                assert!(terminal.replace(frontier).is_none(), "duplicate terminal");
                assert_eq!(frame["turnId"], turn);
                assert_eq!(frame["clientRequestId"], RUN_REQUEST);
                assert_eq!(frame["outcome"], "interrupted");
            }
            "chat-session-stopped" => {
                assert!(frontier >= end, "Stop publication before its committed row");
                assert_eq!(frame["intent"], "stop");
                assert_eq!(frame["outcome"], "interrupt-requested");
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
    check_idle_history(&browser.frames, end).unwrap();
    end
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
    let workflow = surface.chat_rows_for_test();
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
        "clientRequestId":RUN_REQUEST, "clientMessageId":"provider-input", "command":"Synthetic provider input" })).await;
    assert_eq!(status, 202, "{started}");
    let run = held.await.unwrap();
    let baseline = disk_rows(&f.db).len();
    let mut a = Browser::connect(&f.controller).await;
    let mut b = Browser::connect(&f.controller).await;
    subscribe(&mut a, CHAT, &f.view, baseline).await;
    subscribe(&mut b, CHAT, &f.view, baseline).await;
    subscribe(&mut a, OTHER, &other_view, 0).await;
    subscribe(&mut b, OTHER, &other_view, 0).await;
    let mut a = SocketHistory::new(a);
    let mut b = SocketHistory::new(b);

    let (release, holder) = hold_workflow(f).await;
    let lock = &surface
        .execution
        .session_commands
        .support
        .chat_mutation_lock;
    let key = format!("chat:{CHAT}");
    assert_eq!(lock.contenders_for_test(&key), 1);
    let first = input(CHAT, &f.view, "first-row");
    let mut first_pending = pin!(workflow.add_row(first.clone(), &token));
    assert!(poll!(first_pending.as_mut()).is_pending());
    while lock.contenders_for_test(&key) != 2 {
        tokio::task::yield_now().await;
    }
    assert_eq!(workflow.pending_for_test(&chat), (1, 0));
    let mut stop = pin!(surface.execution.session_commands.submit_stop(
        AgentStopCommandRequest {
            chat_id: chat.clone(),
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
    let waiting_inputs = (0..7)
        .map(|i| input(CHAT, &f.view, &format!("mailbox-{i}")))
        .collect::<Vec<_>>();
    if producer_first {
        publish();
        let db = f.db.clone();
        let first_id = first.client_message_id.clone();
        let waiting_ids = waiting_inputs
            .iter()
            .map(|input| input.client_message_id.clone())
            .collect::<Vec<_>>();
        f.provider.before_abort.set(Some(Box::new(move || {
            let rows = disk_rows(&db);
            assert!(
                rows.iter()
                    .any(|row| row.client_message_id.as_deref() == Some(&first_id)),
                "Stop overtook the first row"
            );
            for id in &waiting_ids {
                assert!(
                    !rows
                        .iter()
                        .any(|row| row.client_message_id.as_deref() == Some(id)),
                    "waiting row {id} overtook Stop"
                );
            }
        })));
        assert!(poll!(stop.as_mut()).is_pending());
        assert_eq!(
            lock.contenders_for_test(&key),
            3,
            "Stop did not queue at the held key"
        );
    }
    let mut waiting = waiting_inputs
        .into_iter()
        .map(|input| {
            let pending = workflow.add_row(input.clone(), &token);
            (input, pending)
        })
        .collect::<Vec<_>>();
    for (_, pending) in &mut waiting {
        assert!(poll!(pending).is_pending());
    }
    assert_eq!(workflow.pending_for_test(&chat), (8, 0));
    if producer_first {
        let rows = disk_rows(&f.db);
        assert_eq!(rows.len(), baseline + 1);
        assert!(
            rows[baseline]
                .payload_json
                .contains("Synthetic producer row")
        );
        for browser in [&mut a, &mut b] {
            check_frame(&browser.row_before_stop().await, &f.view, &rows[baseline]);
        }
    }
    let unrelated = input(OTHER, &other_view, "other-progress");
    let other_receipt = workflow.add_row(unrelated.clone(), &token).await.unwrap();
    for browser in [&mut a, &mut b] {
        let delivered = browser.row_before_stop().await;
        assert_eq!(delivered["chatId"], OTHER);
        assert_eq!(delivered["firstOrdinal"], other_receipt.ordinal);
        assert_eq!(
            delivered["messages"][0]["message"]["content"],
            unrelated.content
        );
    }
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
    assert_eq!(
        lock.contenders_for_test(&key),
        if producer_first { 10 } else { 9 }
    );
    let first_seen = baseline + 1;
    release.send(()).unwrap();
    holder.await.unwrap();
    let first_reply = first_pending.await.unwrap();
    if !producer_first {
        let rows = disk_rows(&f.db);
        assert_eq!(first_reply.ordinal as usize, first_seen);
        for browser in [&mut a, &mut b] {
            check_frame(&browser.row_before_stop().await, &f.view, &rows[baseline]);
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
    let receipt = workflow.add_row(sentinel.clone(), &token).await.unwrap();
    let durable = disk_rows(&f.db);
    assert_eq!(durable.len(), receipt.ordinal as usize);
    let provider_ordinal = durable
        .iter()
        .find(|row| row.payload_json.contains("Synthetic producer row"))
        .unwrap()
        .ordinal
        .0 as u64;
    assert_eq!(provider_ordinal < replies[0].1.ordinal, producer_first);
    let first_younger = replies[1].1.ordinal;
    for (input, receipt) in replies.into_iter().chain([(sentinel, receipt)]) {
        check_receipt(&input, &receipt, &durable);
    }
    for (index, browser) in [&mut a, &mut b].into_iter().enumerate() {
        let end = check_socket(
            browser,
            &f.view,
            first_seen,
            &durable,
            started["turnId"].as_str().unwrap(),
        )
        .await;
        if producer_first {
            check_stop_before_younger(&browser.frames, first_younger).unwrap();
            if index == 1 {
                reject_early_idle(&browser.frames, end);
                reject_stop_after_younger(&browser.frames, first_younger);
            }
        }
    }
    let other_sentinel = input(OTHER, &other_view, "other-sentinel");
    let receipt = workflow
        .add_row(other_sentinel.clone(), &token)
        .await
        .unwrap();
    for browser in [&mut a, &mut b] {
        let frame = browser.next_matching(&["chat-messages"]).await;
        assert_eq!(frame["chatId"], OTHER);
        assert_eq!(frame["firstOrdinal"], receipt.ordinal);
        assert_eq!(
            frame["messages"][0]["message"]["content"],
            other_sentinel.content
        );
    }
    for (index, browser) in [&a, &b].into_iter().enumerate() {
        println!(
            "owner socket history producer_first={producer_first} socket={}: {}",
            index + 1,
            json!(browser.frames)
        );
    }
}

#[tokio::test]
async fn detached_row_owner_publishes_to_both_sockets_despite_an_observer_error() {
    LocalSet::new()
        .run_until(async {
            for drop_before_commit in [true, false] {
                let f = Fixture::open(false).await;
                timeout(WAIT, check_detached_row(&f, drop_before_commit))
                    .await
                    .expect("detached row or sentinel did not reach both sockets");
                f.close().await;
            }
        })
        .await;
}

async fn check_detached_row(f: &Fixture, drop_before_commit: bool) {
    let chat = ChatId::parse_str(CHAT).unwrap();
    let workflow = f.controller.chats().chat_rows_for_test();
    let mut a = Browser::connect(&f.controller).await;
    let mut b = Browser::connect(&f.controller).await;
    subscribe(&mut a, CHAT, &f.view, 0).await;
    subscribe(&mut b, CHAT, &f.view, 0).await;
    let request = input(CHAT, &f.view, "detached");
    let signal = CancellationToken::new();
    let mut pending = workflow.add_row(request.clone(), &signal);
    assert!(poll!(&mut pending).is_pending());
    assert_eq!(workflow.pending_for_test(&chat), (1, 1));
    let mut pending = Some(pending);
    if drop_before_commit {
        drop(pending.take());
        signal.cancel();
        assert_eq!(workflow.pending_for_test(&chat), (1, 1));
    }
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
    let committed = a.next_matching(&["chat-messages"]).await;
    let before_retry = disk_rows(&f.db);
    assert_eq!(before_retry.len(), 1);
    check_frame(&committed, &f.view, &before_retry[0]);
    assert_eq!(
        before_retry[0].client_message_id.as_deref(),
        Some(request.client_message_id.as_str())
    );
    let row = decode_ledger_row(&before_retry[0]).unwrap();
    drop(pending.take());
    signal.cancel();
    let mut retry = request;
    retry.client_request_id = "explicit-detached-retry".into();
    let duplicate = workflow
        .add_row(retry, &CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(duplicate.status, AddChatRowStatus::Duplicate);
    assert_eq!(duplicate.ordinal, row.ordinal);
    assert_eq!(duplicate.timestamp, row.at);
    let sentinel = input(CHAT, &f.view, "detached-sentinel");
    let receipt = workflow
        .add_row(sentinel.clone(), &CancellationToken::new())
        .await
        .unwrap();
    let durable = disk_rows(&f.db);
    assert_eq!(durable.len(), 2);
    check_receipt(&sentinel, &receipt, &durable);
    first_frame(&mut a, &f.view, &durable[1]).await;
    first_frame(&mut b, &f.view, &durable[0]).await;
    first_frame(&mut b, &f.view, &durable[1]).await;
    assert_eq!(seen.get(), 1);
}

#[tokio::test]
async fn sealed_surface_drains_registered_row_publication_before_closing_the_ledger() {
    LocalSet::new()
        .run_until(async {
            let Fixture {
                mut controller,
                ledger,
                store,
                view,
                db,
                _root,
                ..
            } = Fixture::open(false).await;
            timeout(WAIT, async {
                let chat = ChatId::parse_str(CHAT).unwrap();
                let surface = controller.resources.chats.take().unwrap();
                let wiring = surface.wiring_for_test().clone();
                let mut a = Browser::connect(&controller).await;
                let mut b = Browser::connect(&controller).await;
                subscribe(&mut a, CHAT, &view, 0).await;
                subscribe(&mut b, CHAT, &view, 0).await;
                let (entered, holding) = oneshot::channel();
                let (release, held) = oneshot::channel();
                wiring.schedule_chat_task_for_test(CHAT, async move {
                    entered.send(()).unwrap();
                    held.await.unwrap();
                    Ok(())
                });
                holding.await.unwrap();

                let request = input(CHAT, &view, "committed-before-seal");
                let signal = CancellationToken::new();
                let workflow = surface.chat_rows_for_test();
                let mut pending = workflow.add_row(request.clone(), &signal);
                assert!(poll!(&mut pending).is_pending());
                assert_eq!(workflow.pending_for_test(&chat), (1, 1));
                assert!(disk_rows(&db).is_empty());
                let quiesced = surface.quiesce_execution();
                let receipt = pending.await.unwrap();
                let durable = disk_rows(&db);
                check_receipt(&request, &receipt, &durable);
                ledger.capture_after_commit_dispatch(CHAT, || ()).await;
                let mut fanout = wiring.capture_commit_fanout(CHAT);
                assert!(
                    poll!(&mut fanout).is_pending(),
                    "registered row had already published"
                );
                const SENTINEL: u64 = 741;
                wiring.notify_chat_preambles_invalidated(&chat, SENTINEL);
                let (checked, published_while_open) = oneshot::channel();
                wiring.schedule_chat_task_for_test(CHAT, {
                    let store = store.clone();
                    async move {
                        assert_eq!(store.high_watermark(CHAT).unwrap().ordinal, receipt.ordinal);
                        checked.send(()).unwrap();
                        Ok(())
                    }
                });

                let mut dispose = Box::pin(surface.dispose(quiesced));
                assert!(
                    poll!(&mut dispose).is_pending(),
                    "surface closed with a pending fanout"
                );
                assert!(
                    poll!(&mut fanout).is_pending(),
                    "seal lost the pending fanout"
                );
                release.send(()).unwrap();
                let (result, ()) = tokio::join!(dispose, async {
                    for browser in [&mut a, &mut b] {
                        let types = ["chat-messages", "chat-preambles-invalidated"];
                        let row = browser.next_matching(&types).await;
                        assert_eq!(
                            row["type"], "chat-messages",
                            "missing committed row before seal sentinel"
                        );
                        check_frame(&row, &view, &durable[0]);
                        let frame = browser.next_matching(&types).await;
                        assert_eq!(
                            frame["type"], "chat-preambles-invalidated",
                            "duplicate row before seal sentinel"
                        );
                        assert_eq!(frame["chatId"], CHAT);
                        assert_eq!(frame["revision"], SENTINEL);
                    }
                    fanout.await;
                    published_while_open.await.unwrap();
                });
                result.unwrap();
                assert!(
                    store.high_watermark(CHAT).is_err(),
                    "the ledger did not seal"
                );
                assert_eq!(disk_rows(&db).len(), 1);
            })
            .await
            .expect(
                "surface shutdown did not drain the held known commit through the ordered sentinel",
            );
            controller.shutdown().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn timed_out_background_drain_retires_terminal_and_flushes_the_registered_prefix() {
    LocalSet::new()
        .run_until(async {
            let mut f = Fixture::open(true).await;
            let (hold_run, run_ready) = oneshot::channel();
            f.provider.held_terminal.set(Some(hold_run));
            let (status, _, started) = f
                .http(
                    "POST",
                    "run",
                    json!({
                        "chatId": CHAT, "transcriptViewId": f.view.as_str(),
                        "clientRequestId": RUN_REQUEST, "clientMessageId": "provider-input",
                        "command": "Synthetic provider input",
                    }),
                )
                .await;
            assert_eq!(status, 202, "{started}");
            let run = timeout(WAIT, run_ready).await.unwrap().unwrap();

            let after = disk_rows(&f.db).len();
            let mut a = Browser::connect(&f.controller).await;
            let mut b = Browser::connect(&f.controller).await;
            subscribe(&mut a, CHAT, &f.view, after).await;
            subscribe(&mut b, CHAT, &f.view, after).await;
            let surface = f.controller.resources.chats.take().unwrap();
            let wiring = surface.wiring_for_test().clone();
            let coordinator = surface.execution.runtime.coordinator.clone();
            let owners = surface.execution.runtime.chat_owners.clone();
            let (entered, holding) = oneshot::channel();
            let (release, held) = oneshot::channel();
            wiring.schedule_chat_task_for_test(CHAT, async move {
                entered.send(()).unwrap();
                held.await.unwrap();
                Ok(())
            });
            timeout(WAIT, holding).await.unwrap().unwrap();

            run.finish().unwrap();
            let row = input(CHAT, &f.view, "row-after-terminal-before-seal");
            let receipt = surface
                .chat_rows_for_test()
                .add_row(row.clone(), &CancellationToken::new())
                .await
                .unwrap();
            let durable = disk_rows(&f.db);
            check_receipt(&row, &receipt, &durable);
            assert_eq!(durable.len(), after + 2);
            let terminal_row = decode_ledger_row(&durable[after]).unwrap();
            let terminal_ordinal = terminal_row.ordinal;
            assert!(matches!(terminal_row.data, LedgerRowData::RunEnded { .. }));
            f.ledger.capture_after_commit_dispatch(CHAT, || ()).await;
            let mut fanout = wiring.capture_commit_fanout(CHAT);
            assert!(poll!(&mut fanout).is_pending());
            assert!(coordinator.owns_execution(CHAT));
            assert_eq!(owners.active_slots_for_test(), 1);
            let chat = ChatId::parse_str(CHAT).unwrap();
            const SENTINEL: u64 = 742;
            wiring.notify_chat_preambles_invalidated(&chat, SENTINEL);

            let quiesced = surface.quiesce_execution();
            let mut flushes = Vec::new();
            let mut dispose = Box::pin(surface.dispose_with_flushes(quiesced, &mut flushes, WAIT));
            tokio::time::pause();
            assert!(poll!(&mut dispose).is_pending());
            tokio::time::advance(WAIT + std::time::Duration::from_millis(1)).await;
            assert!(poll!(&mut dispose).is_pending());
            tokio::time::resume();
            timeout(WAIT, async {
                while owners.active_slots_for_test() != 0 {
                    assert!(poll!(&mut dispose).is_pending());
                    tokio::task::yield_now().await;
                }
            })
            .await
            .expect("owner drain waited for the held terminal continuation");
            assert!(!coordinator.owns_execution(CHAT));
            assert!(f.store.high_watermark(CHAT).is_ok());
            assert!(poll!(&mut fanout).is_pending());
            release.send(()).unwrap();

            let (result, ()) = timeout(WAIT, async {
                tokio::join!(dispose, async {
                    for (index, browser) in [a, b].into_iter().enumerate() {
                        let mut history = SocketHistory::new(browser);
                        loop {
                            let frame =
                                history.next_matching(&["chat-preambles-invalidated"]).await;
                            if frame["chatId"] == CHAT && frame["revision"] == SENTINEL {
                                break;
                            }
                        }
                        let rows = history
                            .frames
                            .iter()
                            .filter(|frame| {
                                frame["type"] == "chat-messages" && frame["chatId"] == CHAT
                            })
                            .collect::<Vec<_>>();
                        assert_eq!(rows.len(), 2, "{:?}", history.frames);
                        check_frame(rows[0], &f.view, &durable[after]);
                        check_frame(rows[1], &f.view, &durable[after + 1]);
                        let mut prior = None;
                        let mut finishes = 0;
                        for frame in history
                            .frames
                            .iter()
                            .filter(|frame| frame["chatId"] == CHAT)
                        {
                            match frame["type"].as_str().unwrap() {
                                "chat-messages" if frame["lastOrdinal"] == terminal_ordinal => {
                                    prior = frame["turnId"].as_str();
                                }
                                "agent-run-finished" => {
                                    assert!(prior.is_some(), "finish preceded the terminal row");
                                    assert_eq!(frame["turnId"].as_str(), prior);
                                    assert_eq!(frame["clientRequestId"], RUN_REQUEST);
                                    finishes += 1;
                                }
                                "agent-run-failed" => panic!("unexpected failure frame: {frame}"),
                                _ => {}
                            }
                        }
                        assert_eq!(finishes, 1, "timed drain lost or repeated the terminal");
                        check_idle_history(&history.frames, terminal_ordinal as usize).unwrap();
                        eprintln!(
                            "timed shutdown socket {}: {}",
                            index + 1,
                            json!(history.frames)
                        );
                    }
                    fanout.await;
                })
            })
            .await
            .expect("owner drain or registered publication did not finish");
            assert_eq!(
                result.unwrap_err().to_string(),
                "server: shutdown background phases timed out"
            );
            assert!(f.store.high_watermark(CHAT).is_err());
            assert_eq!(disk_rows(&f.db).len(), durable.len());
            for flush in flushes {
                flush.await.unwrap().unwrap();
            }
            f.controller.shutdown().await.unwrap();
        })
        .await;
}
