//! Tests that converting a long session's history yields the event loop.

use std::{
    cell::Cell,
    future::{Future, poll_fn},
    time::Duration,
};

use tokio::{
    task::{LocalSet, spawn_local},
    time::{Instant, MissedTickBehavior, interval, sleep},
};

use super::*;
use crate::agents::opencode::sdk_client::{OpenCodeSdkClient, tests::serve_once};

const TURNS: usize = 20_000;
const MAX_GAP: Duration = Duration::from_millis(50);

async fn measure<T>(work: impl Future<Output = T>, longest: &Cell<Duration>) -> T {
    tokio::pin!(work);
    poll_fn(|context| {
        let start = Instant::now();
        let result = work.as_mut().poll(context);
        longest.set(longest.get().max(start.elapsed()));
        result
    })
    .await
}

struct HistoryClient {
    sdk: OpenCodeSdkClient,
    longest_read: Cell<Duration>,
}

#[async_trait(?Send)]
impl OpenCodeClient for HistoryClient {
    async fn request(
        &self,
        operation: OpenCodeRequest,
        parameters: Map<String, Value>,
        signal: &AbortSignal,
    ) -> ExecutorResult<OpenCodeSdkResult> {
        match operation {
            OpenCodeRequest::SessionGet => Ok(OpenCodeSdkResult::success(
                json!({"id": "synthetic-session", "directory": "/repo/a"}),
                200,
            )),
            OpenCodeRequest::SessionMessages => {
                measure(
                    self.sdk.request(operation, parameters, signal),
                    &self.longest_read,
                )
                .await
            }
            _ => panic!("unexpected history request: {operation:?}"),
        }
    }

    async fn global_events(&self, _: &AbortSignal) -> ExecutorResult<OpenCodeEnvelopes> {
        unreachable!("history loading does not subscribe to SSE");
    }

    fn supports_config_providers(&self) -> bool {
        false
    }

    fn supports_move_session(&self) -> bool {
        false
    }
}

#[tokio::test]
async fn convert_every_stored_message_without_holding_the_event_loop_for_the_whole_session() {
    LocalSet::new().run_until(async {
        let mut data = Vec::with_capacity(TURNS * 2);
        let words = "generic words ".repeat(10);
        for turn in 0..TURNS {
            data.push(stored(
                &format!("user-{turn}"),
                "user",
                1_783_123_200_000,
                json!([{
                    "id": format!("user-part-{turn}"), "type": "text",
                    "text": format!("Synthetic request {turn} {words}"),
                }]),
            ));
            data.push(stored(
                &format!("assistant-{turn}"),
                "assistant",
                1_783_123_201_000,
                json!([
                    {"id": format!("text-part-{turn}"), "type": "text", "text": format!("Synthetic answer {turn}")},
                    {"id": format!("tool-part-{turn}"), "type": "tool", "tool": "bash", "callID": format!("tool-{turn}"),
                        "state": {"status": "completed", "input": {"command": "pwd"}, "output": "ok"}},
                ]),
            ));
        }
        let wire = serde_json::to_string(&data).unwrap();
        drop(data);
        let (sdk, served) = serve_once("200 OK", Some("application/json"), &wire).await;
        drop(wire);
        let client = HistoryClient { sdk, longest_read: Cell::new(Duration::ZERO) };
        let last = Rc::new(Cell::new(Instant::now()));
        let longest_gap = Rc::new(Cell::new(Duration::ZERO));
        let probe = spawn_local({
            let last = last.clone();
            let longest_gap = longest_gap.clone();
            async move {
                let mut clock = interval(Duration::from_millis(1));
                clock.set_missed_tick_behavior(MissedTickBehavior::Skip);
                loop {
                    clock.tick().await;
                    let now = Instant::now();
                    longest_gap.set(longest_gap.get().max(now - last.replace(now)));
                }
            }
        });
        sleep(Duration::from_millis(5)).await;
        let longest_poll = Cell::new(Duration::ZERO);
        let signal = AbortSignal::new();
        let rows = measure(
            load_required_open_code_chat_messages(
                Some("synthetic-session"),
                &client,
                &options(&signal),
                ManualClock::new(0),
            ),
            &longest_poll,
        ).await.unwrap();
        sleep(Duration::from_millis(5)).await;
        let gap = longest_gap.get().max(Instant::now() - last.get());
        probe.abort();
        assert!(probe.await.unwrap_err().is_cancelled());
        assert!(served.await.unwrap().starts_with("GET /session/synthetic-session/message"));

        assert_eq!(rows.len(), TURNS * 4);
        assert!(matches!(rows[0].value, ChatMessage::User(_)));
        let last_answer = rows.iter().rev().find_map(|row| match &row.value {
            ChatMessage::Assistant(assistant) => Some(assistant.content.as_str()),
            _ => None,
        });
        assert_eq!(last_answer, Some(format!("Synthetic answer {}", TURNS - 1).as_str()));
        let longest_poll = longest_poll.get();
        eprintln!(
            "history read poll {:?}; full import poll {longest_poll:?}; timer gap {gap:?}",
            client.longest_read.get(),
        );
        assert!(
            longest_poll < MAX_GAP,
            "import held the core for {longest_poll:?} in one poll (limit {MAX_GAP:?})",
        );
    }).await;
}
