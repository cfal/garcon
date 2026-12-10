use futures::FutureExt;
use garcon_contract::chat_types::ChatMessage;
use garcon_ledger::{
    contracts::{LedgerRow, LedgerRowData, RunOutcome},
    presentation::ledger_rows_to_transcript_messages,
};
use tokio::io::AsyncReadExt;

use super::{browser::Browser, model::Model, *};

const FIRST: &str = "publication-row-n";
const SECOND: &str = "publication-row-contender";
const SENTINEL: &str = "publication-sentinel";
const COMPLETION: &str = "Synthetic completion offered while row N is held";
const STOP: &str = "/api/v1/chats/stop";

#[tokio::test]
async fn uncommitted_row_is_invisible_until_commit() {
    timeout(
        LIMIT,
        tokio::task::LocalSet::new().run_until(check_publication("before-commit", false)),
    )
    .await
    .expect("publication witness at before-commit");
}

#[tokio::test]
async fn committed_row_cannot_be_overtaken_before_publication() {
    timeout(
        LIMIT,
        tokio::task::LocalSet::new().run_until(check_publication("after-commit", true)),
    )
    .await
    .expect("publication witness at after-commit");
}

async fn check_publication(phase: &'static str, committed: bool) {
    let workspace = Workspace::new().await;
    let mut model = Model::start().await;
    model.configure(&workspace, CHAT, "local").await;
    let gate = CrashGate::new(
        &workspace,
        &format!("workspace/transcript-ledgers/{CHAT}/ledger.sqlite"),
        phase,
    );
    let mut controller = workspace.start(Some(&gate)).await;
    let target = controller.get(&format!("{ROWS}?chatId={CHAT}")).await;
    let view_id = &target["transcriptViewId"];
    let ledger = workspace.ledger_store();
    let _pin = ledger.pin_chat_for_test(CHAT).await.unwrap();
    let view = ledger.current_view(CHAT).unwrap().unwrap().view_id;
    assert_eq!(view_id, view.as_str());
    let read = || ledger.rows_after(CHAT, &view, 0, None).unwrap();
    let baseline = read().last().map_or(0, |row| row.ordinal);
    let mut browsers = [
        Browser::connect(&controller).await,
        Browser::connect(&controller).await,
    ];
    for browser in &mut browsers {
        let reply = browser
            .replay("subscribe", view.as_str(), baseline, None)
            .await;
        assert_eq!(reply["throughOrdinal"], baseline);
        assert_eq!(reply["messages"], json!([]));
    }
    let active = run_input(view_id, "publication-run", "Synthetic active input");
    let (accepted, held) = tokio::join!(
        controller.response(202, "POST", RUN, Some(active)),
        model.next()
    );
    assert_eq!(accepted["status"], "accepted");
    assert_eq!(accepted["chatId"], CHAT);
    assert_eq!(accepted["clientRequestId"], "publication-run");
    assert!(held.request.to_string().contains("Synthetic active input"));

    let row = |id: &str| row_input(view_id, id);
    // The gate holds the next commit to the ledger, so it is armed only once the
    // run's session row, which arrives independently of the model request, is in.
    session_committed(&read).await;
    let listener = UnixListener::bind(&gate.socket).unwrap();
    let first = offer_post(&controller, ROWS, &row(FIRST)).await;
    let (blocked, _) = timeout(Duration::from_secs(10), listener.accept())
        .await
        .unwrap_or_else(|_| panic!("row N never entered {phase} gate"))
        .unwrap();
    let ordinal = read().last().map_or(0, |row| row.ordinal) + u64::from(!committed);
    assert_eq!(
        ledger
            .find_submission_row(CHAT, &view, FIRST)
            .unwrap()
            .map(|row| row.ordinal),
        committed.then_some(ordinal)
    );

    // The synchronous gate blocks today's serving thread. These are transport
    // offers, not admissions; contenders can run only after release today.
    let second = offer_post(&controller, ROWS, &row(SECOND)).await;
    held.finish(COMPLETION);
    let stop = offer_post(
        &controller,
        STOP,
        &json!({"chatId": CHAT, "clientRequestId": "publication-stop"}),
    )
    .await;
    let mut streams = [Vec::new(), Vec::new()];
    for (browser, events) in browsers.iter_mut().zip(&mut streams) {
        while let Some(event) = browser.next_event().now_or_never() {
            assert!(
                !is_chat(&event, "chat-messages")
                    || event["lastOrdinal"].as_u64().unwrap() < ordinal,
                "row {ordinal} appeared on a live socket while held at {phase}: {event}"
            );
            assert!(
                !is_chat(&event, "agent-run-finished"),
                "terminal while row N was held: {event}"
            );
            events.push(event);
        }
    }
    // Retire the one-shot listener before releasing N so later commits do not stop at it.
    fs::remove_file(&gate.socket).await.unwrap();
    drop(listener);
    drop(blocked);

    let (first, second, stop) =
        tokio::join!(post_reply(first), post_reply(second), post_reply(stop));
    assert_eq!(first["status"], "appended");
    assert_eq!(first["ordinal"], ordinal);
    assert_eq!(second["status"], "appended");
    assert!(second["ordinal"].as_u64().unwrap() > ordinal);
    assert_eq!(stop["clientRequestId"], "publication-stop");
    assert!(
        matches!(
            stop["outcome"].as_str(),
            Some("already-idle" | "interrupt-requested")
        ),
        "{stop}"
    );
    for (browser, events) in browsers.iter_mut().zip(&mut streams) {
        capture_until(browser, events, |event| {
            is_chat(event, "agent-run-finished") && event["turnId"] == accepted["turnId"]
        })
        .await;
        capture_until(browser, events, |event| {
            is_chat(event, "chat-session-stopped")
                && event["intent"] == "stop"
                && event["outcome"] == stop["outcome"]
        })
        .await;
    }
    let sentinel = controller.json("POST", ROWS, Some(row(SENTINEL))).await;
    let sentinel_ordinal = sentinel["ordinal"].as_u64().unwrap();
    for (browser, events) in browsers.iter_mut().zip(&mut streams) {
        capture_until(browser, events, |event| {
            is_chat(event, "chat-messages")
                && event["messages"].as_array().unwrap().iter().any(|row| {
                    row["ordinal"] == sentinel_ordinal && row["message"]["content"] == SENTINEL
                })
        })
        .await;
    }
    // A row commits before it is published, so this read covers every captured event.
    let rows = read();
    let last = rows.last().map_or(0, |row| row.ordinal);
    let contender = ledger
        .find_submission_row(CHAT, &view, SECOND)
        .unwrap()
        .expect("missing SQLite contender");
    assert_eq!(
        second["ordinal"], contender.ordinal,
        "contender receipt differs from its SQLite row"
    );
    for id in ["publication-run", FIRST, SENTINEL] {
        assert!(
            ledger
                .find_submission_row(CHAT, &view, id)
                .unwrap()
                .is_some(),
            "missing SQLite row {id}"
        );
    }
    let kinds = |rows: &[LedgerRow]| {
        rows.iter()
            .map(|row| (row.ordinal, row.data.kind()))
            .collect::<Vec<_>>()
    };
    assert!(
        last >= sentinel_ordinal && rows.iter().map(|row| row.ordinal).eq(1..=last),
        "sparse SQLite ledger through sentinel {sentinel_ordinal}: {:?}",
        kinds(&rows)
    );
    let terminals = rows
        .iter()
        .filter_map(|row| match row.data {
            LedgerRowData::RunEnded { outcome, .. } => Some((row.ordinal, outcome)),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(terminals.len(), 1);
    let (terminal, outcome) = terminals[0];
    assert!(terminal > ordinal);
    // A Stop ends the run at once, so the completion it raced can still commit,
    // in observed order, after the sentinel. A finished run's output cannot.
    let trailing = &rows[sentinel_ordinal as usize..];
    let late_completion = |row: &LedgerRow| {
        matches!(&row.data, LedgerRowData::ProviderRow {
            message: ChatMessage::Assistant(message),
        } if message.content == COMPLETION)
    };
    assert!(
        match outcome {
            RunOutcome::Interrupted => trailing.len() <= 1 && trailing.iter().all(late_completion),
            _ => trailing.is_empty(),
        },
        "{outcome:?} run left rows after sentinel {sentinel_ordinal}: {:?}",
        kinds(&rows)
    );
    for (index, events) in streams.iter().enumerate() {
        let label = format!("{phase}, browser {}", index + 1);
        let mut frontier = baseline;
        let mut finished = 0;
        let mut stopped = 0;
        let mut idle = false;
        for event in events {
            if event["chatId"] != CHAT {
                continue;
            }
            match event["type"].as_str() {
                Some("chat-messages") => {
                    assert_eq!(
                        event["transcriptViewId"], *view_id,
                        "{label}: wrong published view"
                    );
                    let first = event["firstOrdinal"].as_u64().unwrap();
                    assert_eq!(
                        first,
                        frontier + 1,
                        "{label}: noncontiguous publication after {frontier}"
                    );
                    let last = event["lastOrdinal"].as_u64().unwrap();
                    assert!(
                        last >= first,
                        "{label}: reversed ordinal range {first}..{last}"
                    );
                    let batch = rows
                        .get(frontier as usize..last as usize)
                        .unwrap_or_else(|| {
                            panic!("{label}: invalid ordinal range after {frontier} through {last}")
                        });
                    assert_eq!(
                        batch.len() as u64,
                        last - first + 1,
                        "{label}: ordinal span length"
                    );
                    assert_eq!(
                        event["messages"],
                        json!(ledger_rows_to_transcript_messages(CHAT, batch)),
                        "{label}: row payload at {frontier}..{last}"
                    );
                    if frontier < terminal && terminal <= last {
                        assert_eq!(
                            event["turnId"], accepted["turnId"],
                            "{label}: wrong terminal row attribution"
                        );
                    }
                    frontier = last;
                }
                Some("agent-run-finished") => {
                    assert!(
                        frontier >= terminal,
                        "{label}: terminal preceded durable row {terminal}"
                    );
                    assert_eq!(
                        event["turnId"], accepted["turnId"],
                        "{label}: wrong terminal turn"
                    );
                    assert_eq!(
                        event["clientRequestId"], accepted["clientRequestId"],
                        "{label}: wrong terminal request"
                    );
                    assert_eq!(
                        event["outcome"],
                        json!(outcome),
                        "{label}: wrong terminal outcome"
                    );
                    finished += 1;
                }
                Some("chat-session-stopped") => {
                    assert!(
                        frontier >= terminal,
                        "{label}: Stop notice preceded durable row {terminal}"
                    );
                    assert_eq!(
                        event["outcome"], stop["outcome"],
                        "{label}: wrong Stop notice"
                    );
                    stopped += 1;
                }
                Some("chat-processing-updated")
                    if event.get("phase").is_some_and(Value::is_null) =>
                {
                    assert!(
                        frontier >= terminal,
                        "{label}: idle preceded durable row {terminal}"
                    );
                    idle = true;
                }
                Some("agent-run-failed" | "chat-transcript-replaced") => {
                    panic!("{label}: unexpected {event}")
                }
                _ => {}
            }
        }
        assert!(
            frontier >= sentinel_ordinal,
            "{label}: missing published suffix through {sentinel_ordinal}"
        );
        assert_eq!(finished, 1, "{label}: terminal multiplicity");
        assert_eq!(stopped, 1, "{label}: Stop notice multiplicity");
        assert!(idle, "{label}: missing terminal idle projection");
    }
    controller.kill().await;
}

/// Reproduces the interleaving behind the flaky publication checks: the run's
/// session row commits after the model has its request, so a gate armed at that
/// point holds the session row and row N takes the ordinal after it.
#[tokio::test]
async fn a_session_row_can_commit_after_the_model_request_and_ahead_of_row_n() {
    timeout(
        LIMIT,
        tokio::task::LocalSet::new().run_until(async {
            let workspace = Workspace::new().await;
            let mut model = Model::start().await;
            model.configure(&workspace, CHAT, "local").await;
            let gate = CrashGate::new(
                &workspace,
                &format!("workspace/transcript-ledgers/{CHAT}/ledger.sqlite"),
                "before-commit",
            );
            let mut controller = workspace.start(Some(&gate)).await;
            let target = controller.get(&format!("{ROWS}?chatId={CHAT}")).await;
            let view_id = &target["transcriptViewId"];
            let ledger = workspace.ledger_store();
            let _pin = ledger.pin_chat_for_test(CHAT).await.unwrap();
            let view = ledger.current_view(CHAT).unwrap().unwrap().view_id;
            let read = || ledger.rows_after(CHAT, &view, 0, None).unwrap();
            let kinds = || read().iter().map(|row| row.data.kind()).collect::<Vec<_>>();

            // Holding the input commit blocks the controller, so the gate can be
            // armed again before the session row can reach the ledger.
            let input_gate = UnixListener::bind(&gate.socket).unwrap();
            let run = run_input(view_id, "late-session-run", "Synthetic late session input");
            let accepted = offer_post(&controller, RUN, &run).await;
            let (held_input, _) = timeout(Duration::from_secs(10), input_gate.accept())
                .await
                .expect("the run input never reached the gate")
                .unwrap();
            fs::remove_file(&gate.socket).await.unwrap();
            let session_gate = UnixListener::bind(&gate.socket).unwrap();
            drop(input_gate);
            drop(held_input);
            let (held_session, request) = tokio::join!(
                timeout(Duration::from_secs(10), session_gate.accept()),
                model.next()
            );
            let (held_session, _) = held_session
                .expect("the session row never reached the gate")
                .unwrap();
            assert!(
                request
                    .request
                    .to_string()
                    .contains("Synthetic late session input")
            );
            assert_eq!(kinds(), ["user-input"]);

            // What the publication checks assumed about the held commit.
            let assumed = read().last().map_or(0, |row| row.ordinal) + 1;
            let first = offer_post(&controller, ROWS, &row_input(view_id, FIRST)).await;
            fs::remove_file(&gate.socket).await.unwrap();
            drop(session_gate);
            drop(held_session);
            let first = post_reply(first).await;
            assert_eq!(assumed, 2);
            assert_eq!(first["ordinal"], 3, "row N follows the late session row");
            assert_eq!(post_reply(accepted).await["status"], "accepted");
            session_committed(&read).await;
            assert_eq!(kinds()[..3], ["user-input", "session", "notice"]);
            request.finish("Synthetic completion after the late session row");
            controller.kill().await;
        }),
    )
    .await
    .expect("late session row interleaving");
}

fn row_input(view_id: &Value, id: &str) -> Value {
    json!({"chatId": CHAT, "transcriptViewId": view_id,
        "clientRequestId": id, "clientMessageId": id, "content": id,
        "presentation": {"style": "notice"}, "format": "plain", "disclosure": "expanded"})
}

async fn session_committed(read: &impl Fn() -> Vec<LedgerRow>) {
    timeout(Duration::from_secs(10), async {
        while !read()
            .iter()
            .any(|row| matches!(row.data, LedgerRowData::Session { .. }))
        {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("the run's session row never committed");
}

fn is_chat(event: &Value, kind: &str) -> bool {
    event["chatId"] == CHAT && event["type"] == kind
}

async fn capture_until(
    browser: &mut Browser,
    events: &mut Vec<Value>,
    matches: impl Fn(&Value) -> bool,
) {
    while !events.iter().any(&matches) {
        events.push(browser.next_event().await);
    }
}

async fn offer_post(controller: &Controller, path: &str, body: &Value) -> TcpStream {
    let mut socket = TcpStream::connect(("127.0.0.1", controller.port))
        .await
        .unwrap();
    let body = body.to_string();
    let request = format!(
        "POST {path} HTTP/1.1\r\nHost: localhost\r\nContent-Type: application/json\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    );
    socket.write_all(request.as_bytes()).await.unwrap();
    socket
}

async fn post_reply(mut socket: TcpStream) -> Value {
    let mut response = String::new();
    socket.read_to_string(&mut response).await.unwrap();
    let (header, body) = response.split_once("\r\n\r\n").unwrap();
    assert!(
        header.starts_with("HTTP/1.1 200 ") || header.starts_with("HTTP/1.1 202 "),
        "{response}"
    );
    garcon_js::json::from_str(body).unwrap_or_else(|error| panic!("{error}: {response}"))
}
