use std::cell::{Cell, RefCell};
use std::pin::Pin;
use std::rc::Rc;
use std::task::{Context, Poll};
use std::time::Duration;

use garcon_agent_pi::rpc_client::{
    PiRpcClient, PiRpcClientOptions, PiRpcCommandError, PiRpcTransportError,
};
use garcon_js::json;
use serde_json::{Map, Value, json};
use tokio::io::{
    AsyncBufReadExt, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader, DuplexStream, duplex,
};
use tokio::sync::{oneshot, watch};
use tokio::task::LocalSet;

struct BlockedFlush {
    stream: DuplexStream,
    release: oneshot::Receiver<()>,
}

impl AsyncWrite for BlockedFlush {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        data: &[u8],
    ) -> Poll<std::io::Result<usize>> {
        Pin::new(&mut self.stream).poll_write(cx, data)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        std::task::ready!(Pin::new(&mut self.release).poll(cx)).unwrap();
        Poll::Ready(Ok(()))
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.stream).poll_shutdown(cx)
    }
}

struct Harness {
    client: PiRpcClient,
    inbound: BufReader<DuplexStream>,
    outbound: DuplexStream,
    exit: watch::Sender<Option<i32>>,
    events: Rc<RefCell<Vec<String>>>,
    malformed: Rc<RefCell<Vec<String>>>,
}

impl Harness {
    fn new(stdin_capacity: usize) -> Self {
        Self::build(stdin_capacity, None)
    }

    fn with_blocked_flush() -> (Self, oneshot::Sender<()>) {
        let (release, hold) = oneshot::channel();
        (Self::build(1024, Some(hold)), release)
    }

    fn build(stdin_capacity: usize, flush: Option<oneshot::Receiver<()>>) -> Self {
        let (stdin, inbound) = duplex(stdin_capacity);
        let stdin: Box<dyn AsyncWrite + Unpin> = match flush {
            Some(release) => Box::new(BlockedFlush {
                stream: stdin,
                release,
            }),
            None => Box::new(stdin),
        };
        let (outbound, stdout) = duplex(1024);
        let (exit, exited) = watch::channel(None);
        let events = Rc::<RefCell<Vec<String>>>::default();
        let malformed = Rc::<RefCell<Vec<String>>>::default();
        let client = PiRpcClient::new(
            Some(stdin),
            Some(Box::new(stdout)),
            exited,
            Rc::new(Cell::new(false)),
            PiRpcClientOptions {
                on_event: Rc::new({
                    let events = events.clone();
                    move |event| events.borrow_mut().push(json::stringify(event.as_value()))
                }),
                on_malformed: Rc::new({
                    let malformed = malformed.clone();
                    move |line| malformed.borrow_mut().push(line.to_owned())
                }),
                on_stdout_overflow: Rc::new(|_| {}),
            },
        );
        Self {
            client,
            inbound: BufReader::new(inbound),
            outbound,
            exit,
            events,
            malformed,
        }
    }

    async fn line(&mut self) -> String {
        let mut line = String::new();
        self.inbound.read_line(&mut line).await.unwrap();
        line
    }

    async fn emit(&mut self, value: &Value) {
        self.outbound
            .write_all(format!("{value}\n").as_bytes())
            .await
            .unwrap();
    }

    async fn request(&mut self) -> Value {
        json::from_str(&self.line().await).unwrap()
    }

    async fn respond(&mut self, request: &Value) {
        self.emit(&json!({
            "type": "response", "id": request["id"], "command": request["type"], "success": true,
        }))
        .await;
    }
}

fn command(kind: &str) -> Map<String, Value> {
    Map::from_iter([("type".to_owned(), json!(kind))])
}

#[tokio::test]
async fn correlates_responses_by_id_and_routes_non_response_lines_as_events() {
    LocalSet::new()
        .run_until(async {
            const RESPONSE_TIMEOUT_MS: u64 = 15_000;
            let mut io = Harness::new(4);
            let first = io
                .client
                .send(command("get_state"), RESPONSE_TIMEOUT_MS, None);
            let second = io
                .client
                .send(command("get_state"), RESPONSE_TIMEOUT_MS, None);
            assert_eq!(
                io.line().await,
                "{\"type\":\"get_state\",\"id\":\"garcon-1\"}\n"
            );
            assert_eq!(
                io.line().await,
                "{\"type\":\"get_state\",\"id\":\"garcon-2\"}\n"
            );

            io.emit(
                &json!({"type":"response","id":"garcon-2","success":true,"data":{"n":"second"}}),
            )
            .await;
            io.emit(&json!({"type":"agent_start"})).await;
            io.emit(
                &json!({"type":"response","id":"garcon-1","success":true,"data":{"n":"first"}}),
            )
            .await;

            let second = second.await.unwrap();
            let first = first.await.unwrap();
            assert_eq!(second.command, "get_state");
            assert_eq!(second.data.unwrap()["n"], "second");
            assert_eq!(first.data.unwrap()["n"], "first");
            assert_eq!(*io.events.borrow(), [r#"{"type":"agent_start"}"#]);
        })
        .await;
}

#[tokio::test]
async fn observes_responses_in_wire_order_before_events_from_the_same_chunk() {
    LocalSet::new()
        .run_until(async {
            let mut io = Harness::new(1024);
            let events = io.events.clone();
            let pending = io.client.send_unbounded(
                command("prompt"),
                Some(Box::new(move |_| {
                    events.borrow_mut().push("accepted".to_owned());
                    Ok(())
                })),
            );
            assert!(io.line().await.ends_with('\n'));
            io.outbound.write_all(concat!(
            "{\"type\":\"agent_settled\"}\n",
            "{\"type\":\"response\",\"id\":\"garcon-1\",\"command\":\"prompt\",\"success\":true}\n",
            "{\"type\":\"agent_start\"}\n",
            "{\"type\":\"agent_settled\"}\n",
        ).as_bytes()).await.unwrap();

            assert!(pending.await.unwrap().success);
            assert_eq!(
                *io.events.borrow(),
                [
                    r#"{"type":"agent_settled"}"#,
                    "accepted",
                    r#"{"type":"agent_start"}"#,
                    r#"{"type":"agent_settled"}"#,
                ]
            );
        })
        .await;
}

#[tokio::test]
async fn rejects_a_failed_response_observer_without_losing_subsequent_events() {
    LocalSet::new()
        .run_until(async {
            let mut io = Harness::new(1024);
            let pending = io.client.send_unbounded(
                command("prompt"),
                Some(Box::new(|_| Err("invalid disposition".into()))),
            );
            assert!(io.line().await.ends_with('\n'));
            io.outbound
                .write_all(b"{\"type\":\"response\",\"id\":\"garcon-1\",\"success\":true}\n{\"type\":\"agent_settled\"}\n")
                .await
                .unwrap();
            assert_eq!(
                pending.await.unwrap_err().to_string(),
                "invalid disposition"
            );
            assert_eq!(*io.events.borrow(), [r#"{"type":"agent_settled"}"#]);
        })
        .await;
}

#[tokio::test]
async fn throws_pirpccommanderror_on_success_false_with_the_provider_message() {
    LocalSet::new().run_until(async {
        let mut io = Harness::new(1024);
        let pending = io.client.send_unbounded(command("prompt"), None);
        assert!(io.line().await.ends_with('\n'));
        io.emit(&json!({"type":"response","id":"garcon-1","success":false,"error":"Pi refused the command"})).await;
        let error = pending.await.unwrap_err();
        let error = error.downcast_ref::<PiRpcCommandError>().unwrap();
        assert_eq!(error.command, "prompt");
        assert_eq!(error.to_string(), "Pi refused the command");
    }).await;
}

#[tokio::test(start_paused = true)]
async fn starts_the_response_timeout_after_a_serialized_write_completes() {
    LocalSet::new()
        .run_until(async {
            let (mut io, release) = Harness::with_blocked_flush();
            let request = io.client.send(command("get_state"), 20, None);
            tokio::pin!(request);
            assert!(io.line().await.ends_with('\n'));
            tokio::time::sleep(Duration::from_millis(30)).await;
            assert!(
                std::future::poll_fn(|cx| std::task::Poll::Ready(
                    request.as_mut().poll(cx).is_pending()
                ))
                .await
            );
            release.send(()).unwrap();
            let error = request.await.unwrap_err();
            let error = error.downcast_ref::<PiRpcTransportError>().unwrap();
            assert!(error.write_attempted);
            assert_eq!(
                error.to_string(),
                "Pi get_state response timed out after 20ms"
            );
        })
        .await;
}

#[tokio::test]
async fn settles_written_and_queued_sends_on_exit_even_when_stdin_flush_is_blocked() {
    LocalSet::new()
        .run_until(async {
            let (mut io, release) = Harness::with_blocked_flush();
            let active = io.client.send_unbounded(command("get_state"), None);
            let queued = io.client.send_unbounded(command("get_state"), None);
            assert!(io.line().await.ends_with('\n'));
            io.exit.send_replace(Some(143));
            for (failure, attempted) in [(active.await, true), (queued.await, false)] {
                let error = failure.unwrap_err();
                let error = error.downcast_ref::<PiRpcTransportError>().unwrap();
                assert_eq!(error.to_string(), "Pi process exited with code 143");
                assert_eq!(error.write_attempted, attempted);
            }
            assert_eq!(io.client.exited().await, Some(143));
            let error = io
                .client
                .send_unbounded(command("get_state"), None)
                .await
                .unwrap_err();
            let error = error.downcast_ref::<PiRpcTransportError>().unwrap();
            assert!(!error.write_attempted);
            release.send(()).unwrap();
        })
        .await;
}

#[tokio::test]
async fn owns_correlation_ids_even_when_a_command_supplies_one() {
    LocalSet::new()
        .run_until(async {
            let mut io = Harness::new(1024);
            let mut request = command("get_state");
            request.insert("id".into(), json!("caller-controlled"));
            let pending = io.client.send_unbounded(request, None);
            let written = io.request().await;
            assert_eq!(written["id"], "garcon-1");
            io.respond(&written).await;
            assert!(pending.await.unwrap().success);
        })
        .await;
}

#[tokio::test]
async fn splits_records_on_lf_only_and_strips_one_trailing_cr() {
    LocalSet::new()
        .run_until(async {
            let mut io = Harness::new(1024);
            let pending = io.client.send_unbounded(command("get_state"), None);
            let request = io.request().await;
            let response = json!({"type":"response","id":request["id"],"success":true});
            let event = json!({"type":"queue_update","steering":["a\u{2028}b\u{2029}c"]});
            io.outbound
                .write_all(format!("invalid\r\r\n{response}\r\n{event}\n").as_bytes())
                .await
                .unwrap();
            assert!(pending.await.unwrap().success);
            assert_eq!(*io.events.borrow(), [json::stringify(&event)]);
            assert_eq!(*io.malformed.borrow(), ["invalid\r"]);
        })
        .await;
}

#[tokio::test]
async fn handles_records_fragmented_across_chunks() {
    LocalSet::new()
        .run_until(async {
            let mut io = Harness::new(1024);
            let pending = io.client.send_unbounded(command("get_state"), None);
            tokio::pin!(pending);
            let request = io.request().await;
            let response = format!(
                "{}\n",
                json!({"type":"response","id":request["id"],"success":true})
            );
            io.outbound
                .write_all(&response.as_bytes()[..10])
                .await
                .unwrap();
            tokio::task::yield_now().await;
            assert!(futures::poll!(&mut pending).is_pending());
            io.outbound
                .write_all(&response.as_bytes()[10..])
                .await
                .unwrap();
            assert!(pending.await.unwrap().success);
            assert!(io.events.borrow().is_empty());
            assert!(io.malformed.borrow().is_empty());
        })
        .await;
}

#[tokio::test]
async fn reports_malformed_frames_and_keeps_processing() {
    LocalSet::new()
        .run_until(async {
            let mut io = Harness::new(1024);
            let pending = io.client.send_unbounded(command("get_state"), None);
            let request = io.request().await;
            io.outbound
                .write_all(b"this is not json\n[1,2,3]\n{\"type\":\"agent_start\"}\n")
                .await
                .unwrap();
            io.respond(&request).await;
            assert!(pending.await.unwrap().success);
            assert_eq!(*io.malformed.borrow(), ["this is not json", "[1,2,3]"]);
            assert_eq!(*io.events.borrow(), [r#"{"type":"agent_start"}"#]);
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn times_out_bounded_sends_and_drops_the_late_response() {
    LocalSet::new()
        .run_until(async {
            let mut io = Harness::new(1024);
            let pending = io.client.send(command("get_state"), 25, None);
            let request = io.request().await;
            let failure = pending.await.unwrap_err();
            let failure = failure.downcast_ref::<PiRpcTransportError>().unwrap();
            assert!(failure.write_attempted);
            assert_eq!(
                failure.to_string(),
                "Pi get_state response timed out after 25ms"
            );

            let next = io.client.send_unbounded(command("get_state"), None);
            let written = io.request().await;
            io.respond(&request).await;
            io.respond(&written).await;
            assert_eq!(next.await.unwrap().id, written["id"].as_str().unwrap());
            assert!(io.events.borrow().is_empty());
        })
        .await;
}

#[tokio::test]
async fn reports_the_original_error_when_the_child_has_closed_stdin() {
    LocalSet::new()
        .run_until(async {
            let io = Harness::new(1024);
            drop(io.inbound);
            let pending = io.client.send_unbounded(command("set_steering_mode"), None);

            let error = pending.await.unwrap_err();
            let error = error.downcast_ref::<PiRpcTransportError>().unwrap();
            assert!(error.write_attempted);
            assert_eq!(error.to_string(), "EPIPE: broken pipe, write");
        })
        .await;
}

#[tokio::test]
async fn rejects_all_pending_requests_when_the_process_exits() {
    LocalSet::new()
        .run_until(async {
            let mut io = Harness::new(1024);
            let first = io.client.send_unbounded(command("get_state"), None);
            let second = io.client.send_unbounded(command("get_state"), None);
            io.request().await;
            io.request().await;
            io.exit.send_replace(Some(143));
            for request in [first, second] {
                let failure = request.await.unwrap_err();
                let failure = failure.downcast_ref::<PiRpcTransportError>().unwrap();
                assert!(failure.write_attempted);
                assert_eq!(failure.to_string(), "Pi process exited with code 143");
            }
            assert_eq!(io.client.exited().await, Some(143));
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn rejects_sends_after_dispose_without_writing() {
    LocalSet::new()
        .run_until(async {
            let mut io = Harness::new(1024);
            io.client.dispose("retired");
            let failure = io
                .client
                .send_unbounded(command("steer"), None)
                .await
                .unwrap_err();
            let failure = failure.downcast_ref::<PiRpcTransportError>().unwrap();
            assert!(!failure.write_attempted);
            assert!(
                tokio::time::timeout(Duration::from_millis(1), io.inbound.read_u8())
                    .await
                    .is_err()
            );
        })
        .await;
}

#[tokio::test]
async fn serializes_concurrent_writes_into_whole_lines() {
    LocalSet::new()
        .run_until(async {
            let mut io = Harness::new(4);
            let messages = ["one", "two", "three"];
            let sends = messages.map(|message| {
                let mut request = command("steer");
                request.insert("message".into(), json!(message));
                io.client.send_unbounded(request, None)
            });
            for message in messages {
                let line = io.line().await;
                assert!(line.ends_with('\n'));
                let request: Value = json::from_str(&line).unwrap();
                assert_eq!(request["message"], message);
                io.respond(&request).await;
            }
            for send in sends {
                assert!(send.await.unwrap().success);
            }
        })
        .await;
}
