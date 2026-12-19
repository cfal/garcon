use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::io;
use std::pin::Pin;
use std::rc::Rc;
use std::task::{Context, Poll, ready};
use std::time::Duration;

use garcon_base::errors::ErrorInput;
use garcon_interface::diagnostics::has_node_error_code;
use garcon_js::json::{as_number, stringify};
use serde_json::{Value, json};
use tokio::io::ReadBuf;
use tokio::time::{sleep, timeout};

use super::read::AcpLineTooLarge;
use super::write::{FrameFlush, flush, write_frame};
use super::*;
use crate::testing::{Deferred, FakeAcpControl, FakeAcpProcess, Report};

#[test]
fn request_and_frame_timeouts_preserve_distinct_disabled_values() {
    let default = Duration::from_secs(120);
    for (ms, request, write) in [
        (None, Some(default), default),
        (Some(0.0), None, default),
        (Some(f64::NAN), None, default),
        (Some(-1.0), None, Duration::ZERO),
        (Some(f64::INFINITY), Some(Duration::ZERO), Duration::ZERO),
        (Some(0.5), Some(Duration::ZERO), Duration::ZERO),
        (
            Some(5.75),
            Some(Duration::from_millis(5)),
            Duration::from_millis(5),
        ),
    ] {
        let transport = AcpTransport::new(AcpTransportOptions {
            request_timeout_ms: ms,
            ..Default::default()
        });
        assert_eq!(
            transport
                .0
                .request_timeout
                .as_ref()
                .map(|timeout| timeout.duration),
            request
        );
        assert_eq!(transport.0.write_timeout, write);
    }
}

macro_rules! local_tests {
    (paused: $($name:ident),* $(,)?) => {
        $(#[tokio::test(start_paused = true)]
        async fn $name() {
            tokio::task::LocalSet::new()
                .run_until(timeout(Duration::from_secs(15), cases::$name()))
                .await
                .expect(concat!(stringify!($name), " did not finish"));
        })*
    };
    (real: $($name:ident),* $(,)?) => {
        $(#[tokio::test]
        async fn $name() {
            tokio::task::LocalSet::new()
                .run_until(timeout(Duration::from_secs(15), cases::$name()))
                .await
                .expect(concat!(stringify!($name), " did not finish"));
        })*
    };
}

const WAIT: Duration = Duration::from_secs(2);
const LIMIT: Duration = Duration::from_secs(5);

fn spec(command: &str, args: &[&str], env: BTreeMap<String, Option<String>>) -> AcpSpawnSpec {
    AcpSpawnSpec {
        proxy: Default::default(),
        command: command.to_owned(),
        args: args.iter().map(|arg| (*arg).to_owned()).collect(),
        cwd: env!("CARGO_MANIFEST_DIR").to_owned(),
        env,
    }
}

fn transport_for(process: Box<dyn AcpProcess>, request_timeout_ms: f64) -> AcpTransport {
    let process = RefCell::new(Some(process));
    AcpTransport::new(AcpTransportOptions {
        spawn: Some(Rc::new(move |_| {
            process
                .borrow_mut()
                .take()
                .ok_or_else(|| plain_error("the process was spawned twice"))
        })),
        request_timeout_ms: Some(request_timeout_ms),
    })
}

fn shell_transport(script: &str, request_timeout_ms: f64) -> (AcpTransport, AcpSpawnSpec) {
    child_transport("sh", &["-c", script], request_timeout_ms)
}

fn child_transport(
    command: &str,
    args: &[&str],
    request_timeout_ms: f64,
) -> (AcpTransport, AcpSpawnSpec) {
    (
        AcpTransport::new(AcpTransportOptions {
            spawn: None,
            request_timeout_ms: Some(request_timeout_ms),
        }),
        child_spec(command, args),
    )
}

fn child_spec(command: &str, args: &[&str]) -> AcpSpawnSpec {
    let env = std::env::vars()
        .map(|(name, value)| (name, Some(value)))
        .collect();
    spec(command, args, env)
}

fn text(value: &Value) -> String {
    stringify(value)
}

async fn settle() {
    sleep(Duration::from_millis(1)).await;
}

async fn within<T>(future: impl Future<Output = T>) -> T {
    timeout(LIMIT, future)
        .await
        .expect("the operation settled in time")
}

async fn wait_for(mut predicate: impl FnMut() -> bool) {
    let started = tokio::time::Instant::now();
    while !predicate() {
        assert!(started.elapsed() < WAIT, "timed out waiting for condition");
        sleep(Duration::from_millis(5)).await;
    }
}

fn recorder(order: Rc<RefCell<Vec<&'static str>>>, mark: &'static str) -> SentCallback {
    Rc::new(move || {
        order.borrow_mut().push(mark);
        Ok(())
    })
}

async fn held_transport() -> (AcpTransport, FakeAcpControl, Rc<Deferred<Report>>) {
    let (process, control) = FakeAcpProcess::create();
    let flush = Rc::new(Deferred::<Report>::new());
    control.on_flush({
        let flush = Rc::clone(&flush);
        move || flush.report()
    });
    let transport = transport_for(process, 1000.0);
    transport
        .connect(&spec("agent", &[], BTreeMap::new()))
        .await
        .unwrap();
    (transport, control, flush)
}

mod cases {
    use super::*;

    pub(super) async fn resolves_requests_and_clears_their_timeout() {
        let (process, control) = FakeAcpProcess::create();
        let transport = transport_for(process, 50.0);
        transport
            .connect(&spec("agent", &[], BTreeMap::new()))
            .await
            .unwrap();

        let request = transport.request("echo", None, AcpRequestOptions::default());
        control.write_stdout_line(&json!({"jsonrpc": "2.0", "id": 1, "result": {"ok": true}}));

        assert_eq!(text(&request.await.unwrap()), r#"{"ok":true}"#);
        sleep(Duration::from_millis(60)).await;
        assert_eq!(
            control.written(),
            [r#"{"jsonrpc":"2.0","id":1,"method":"echo"}
"#]
        );
        assert!(transport.is_connected());
    }

    pub(super) async fn reports_a_request_as_sent_only_after_the_transport_writes_it() {
        let (process, control) = FakeAcpProcess::create();
        let transport = transport_for(process, 50.0);
        transport
            .connect(&spec("agent", &[], BTreeMap::new()))
            .await
            .unwrap();
        let sent = Rc::new(Cell::new(0));
        let counted: SentCallback = Rc::new({
            let sent = Rc::clone(&sent);
            let control = control.clone();
            move || {
                assert_eq!(
                    control.written(),
                    ["{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"echo\"}\n"]
                );
                sent.set(sent.get() + 1);
                Ok(())
            }
        });

        let request = transport.request(
            "echo",
            None,
            AcpRequestOptions {
                on_sent: Some(counted),
                ..Default::default()
            },
        );
        assert_eq!(sent.get(), 1);
        control.write_stdout_line(&json!({"jsonrpc": "2.0", "id": 1, "result": {"ok": true}}));
        assert_eq!(text(&request.await.unwrap()), r#"{"ok":true}"#);
    }

    pub(super) async fn activates_a_flushed_prompt_before_delivering_its_first_update_or_reply() {
        let (process, control) = FakeAcpProcess::create();
        let flush = Rc::new(Deferred::<Report>::new());
        control.on_flush({
            let flush = Rc::clone(&flush);
            move || flush.report()
        });
        let transport = transport_for(process, 1000.0);
        transport
            .connect(&spec("agent", &[], BTreeMap::new()))
            .await
            .unwrap();
        let order = Rc::new(RefCell::new(Vec::new()));
        let _rpc_message = transport.on_rpc_message({
            let order = Rc::clone(&order);
            move |_| {
                order.borrow_mut().push("update");
                Ok(())
            }
        });
        let prompt = transport.request(
            "session/prompt",
            Some(json!({})),
            AcpRequestOptions {
                on_sent: Some(recorder(Rc::clone(&order), "sent")),
                on_reply: Some(Rc::new({
                    let order = Rc::clone(&order);
                    move |_| {
                        order.borrow_mut().push("reply");
                        Ok(())
                    }
                })),
                ..Default::default()
            },
        );
        control.write_stdout_line(&json!({"jsonrpc": "2.0", "method": "session/update"}));
        control.write_stdout_line(&json!({"jsonrpc": "2.0", "id": 1, "result": {}}));
        control.write_stdout_line(&json!({"jsonrpc": "2.0", "method": "session/update"}));
        control.close_stdout();
        settle().await;
        assert_eq!(*order.borrow(), Vec::<&str>::new());

        flush.resolve(Ok(Some(0)));
        assert_eq!(text(&within(prompt).await.unwrap()), "{}");
        assert_eq!(*order.borrow(), ["sent", "update", "reply", "update"]);
        assert!(!transport.is_connected());
    }

    pub(super) async fn orders_buffered_output_and_exit_after_a_confirmed_prompt_write() {
        orders_buffered_output_and_exit(true).await;
    }

    pub(super) async fn orders_buffered_output_and_exit_after_a_rejected_prompt_write() {
        orders_buffered_output_and_exit(false).await;
    }

    pub(super) async fn orders_buffered_output_and_exit(confirmed: bool) {
        let (transport, control, flush) = held_transport().await;
        let order = Rc::new(RefCell::new(Vec::new()));
        let _rpc_message = transport.on_rpc_message({
            let order = Rc::clone(&order);
            move |_| {
                order.borrow_mut().push("update");
                Ok(())
            }
        });
        let exit = Rc::new(Deferred::<i32>::new());
        let _exit = transport.on_exit({
            let exit = Rc::clone(&exit);
            move |code| exit.resolve(code)
        });
        let prompt = transport.request(
            "session/prompt",
            Some(json!({})),
            AcpRequestOptions {
                on_sent: Some(recorder(Rc::clone(&order), "sent")),
                timeout_ms: Some(0.0),
                ..Default::default()
            },
        );
        let unanswered = transport.request("unanswered", None, AcpRequestOptions::default());
        control.write_stdout_line(&json!({"method": "session/update"}));
        control.write_stdout(br#"{"id":1,"result":"final reply"}"#);
        control.close_stdout();
        control.exit(7);
        settle().await;
        assert_eq!(*order.borrow(), Vec::<&str>::new());

        if confirmed {
            flush.resolve(Ok(Some(0)));
        } else {
            flush.resolve(Err(Rc::new(io::Error::other("Prompt write failed"))));
        }
        let (reply, rejected) = tokio::join!(within(prompt), within(unanswered));
        if confirmed {
            assert_eq!(text(&reply.unwrap()), r#""final reply""#);
        } else {
            assert_eq!(reply.unwrap_err().to_string(), "Prompt write failed");
        }
        let expected: Vec<&str> = if confirmed {
            vec!["sent", "update"]
        } else {
            Vec::new()
        };
        assert_eq!(*order.borrow(), expected);
        assert!(rejected.is_err());
        assert_eq!(within(exit.shared()).await.unwrap(), 7);
        assert!(!transport.is_connected());
    }

    const REPLYING_CHILD: &str = r#"while IFS= read -r line; do id=${line#*'"id":'}; id=${id%%,*}; case "$line" in *'"ping"'*) printf '{"id":%s,"result":"alive"}\n' "$id";; *'"finish"'*) printf '{"id":%s,"result":"final reply"}' "$id"; TERMINATE;; esac; done"#;

    pub(super) async fn accepts_a_final_unterminated_stdout_reply_when_the_child_closes_stdout() {
        let (transport, spec) = shell_transport(
            &REPLYING_CHILD.replacen("TERMINATE", "exec 1>&-", 1),
            1500.0,
        );
        transport.connect(&spec).await.unwrap();
        let ping = transport.request("ping", None, AcpRequestOptions::default());
        assert_eq!(text(&within(ping).await.unwrap()), r#""alive""#);
        let unanswered = transport.request("unanswered", None, AcpRequestOptions::default());
        let finish = transport.request("finish", None, AcpRequestOptions::default());
        let (unanswered, finish) = tokio::join!(within(unanswered), within(finish));
        assert_eq!(text(&finish.unwrap()), r#""final reply""#);
        assert_eq!(
            unanswered.unwrap_err().to_string(),
            "ACP transport stdout closed"
        );
        assert!(!transport.is_connected());
        transport.close();
    }

    pub(super) async fn accepts_a_final_unterminated_stdout_reply_when_the_child_exits() {
        let (release_stdout, gate) = oneshot::channel();
        let gate = RefCell::new(Some(gate));
        let reading = Rc::new(Deferred::new());
        let observed = Rc::new(Deferred::new());
        let script = REPLYING_CHILD.replacen("TERMINATE", "exit 7", 1);
        let spec = child_spec("sh", &["-c", &script]);
        let child = RefCell::new(Some(
            pipe::prepare(&spec)
                .await
                .unwrap()
                .activate()
                .await
                .unwrap(),
        ));
        let transport = AcpTransport::new(AcpTransportOptions {
            spawn: Some(Rc::new({
                let reading = Rc::clone(&reading);
                let observed = Rc::clone(&observed);
                move |_| {
                    Ok(Box::new(ChildWithHeldStdout {
                        process: pipe::from_child(child.borrow_mut().take().unwrap()),
                        gate: gate.borrow_mut().take(),
                        reading: Rc::clone(&reading),
                        observed: Rc::clone(&observed),
                    }))
                }
            })),
            request_timeout_ms: Some(1500.0),
        });
        transport.connect(&spec).await.unwrap();
        within(reading.shared()).await.unwrap();
        let unanswered = transport.request("unanswered", None, AcpRequestOptions::default());
        let finish = transport.request("finish", None, AcpRequestOptions::default());
        assert_eq!(within(observed.shared()).await.unwrap(), 7);
        release_stdout.send(()).unwrap();

        let (unanswered, finish) = tokio::join!(within(unanswered), within(finish));
        assert_eq!(text(&finish.unwrap()), r#""final reply""#);
        assert_eq!(
            unanswered.unwrap_err().to_string(),
            "ACP transport stdout closed"
        );
        assert!(!transport.is_connected());
        let exit = Rc::new(Deferred::<i32>::new());
        let _exit = transport.on_exit({
            let exit = Rc::clone(&exit);
            move |code| exit.resolve(code)
        });
        assert_eq!(within(exit.shared()).await.unwrap(), 7);
    }

    struct ChildWithHeldStdout {
        process: Box<dyn AcpProcess>,
        gate: Option<oneshot::Receiver<()>>,
        reading: Rc<Deferred<()>>,
        observed: Rc<Deferred<i32>>,
    }

    impl AcpProcess for ChildWithHeldStdout {
        fn stdin(&self) -> Option<AcpStdinHandle> {
            self.process.stdin()
        }

        fn take_stdout(&mut self) -> Option<Box<dyn AsyncRead + Unpin>> {
            let pipe = self.process.take_stdout()?;
            Some(Box::new(HeldStdout {
                pipe,
                gate: self.gate.take(),
                reading: Rc::clone(&self.reading),
            }))
        }

        fn take_stderr(&mut self) -> Option<Box<dyn AsyncRead + Unpin>> {
            self.process.take_stderr()
        }

        fn exited(&self) -> ExitedFuture {
            let exited = self.process.exited();
            let observed = Rc::clone(&self.observed);
            Box::pin(async move {
                let code = exited.await?;
                observed.resolve(code);
                Ok(code)
            })
        }

        fn kill(&mut self, signal: AcpSignal) {
            self.process.kill(signal);
        }
    }

    struct HeldStdout {
        pipe: Box<dyn AsyncRead + Unpin>,
        gate: Option<oneshot::Receiver<()>>,
        reading: Rc<Deferred<()>>,
    }

    impl AsyncRead for HeldStdout {
        fn poll_read(
            self: Pin<&mut Self>,
            cx: &mut Context<'_>,
            buffer: &mut ReadBuf<'_>,
        ) -> Poll<io::Result<()>> {
            let Self {
                pipe,
                gate,
                reading,
            } = self.get_mut();
            if let Some(wait) = gate.as_mut() {
                reading.resolve(());
                ready!(Pin::new(wait).poll(cx)).map_err(io::Error::other)?;
                *gate = None;
            }
            Pin::new(pipe).poll_read(cx, buffer)
        }
    }

    const DRAINING_CHILD: &str = r#"
const { readSync, writeSync } = require('node:fs');
const fd = FD;
const io = async operation => {
  for (;;) {
    try { return operation(); }
    catch (error) { if (error.code !== 'EAGAIN') throw error; await Bun.sleep(1); }
  }
};
const update = JSON.stringify({ method: 'session/update', params: 'x'.repeat(4096) }) + '\n';
const chunk = Buffer.alloc(65536);
let bytes = await io(() => readSync(0, chunk, 0, 128, null));
const output = Buffer.from(update.repeat(512));
for (let i = 0; i < output.length;) i += await io(() => writeSync(fd, output, i, output.length - i));
for (;;) {
  const n = await io(() => readSync(0, chunk, 0, chunk.length, null));
  if (!n) process.exit(1);
  bytes += n;
  if (chunk[n - 1] === 10) break;
}
process.stdout.write(JSON.stringify({ id: 1, result: bytes }) + '\n');
setInterval(() => {}, 10000);
"#;

    pub(super) async fn drains_a_real_childs_stdout_while_its_prompt_is_still_being_written() {
        drains_while_writing(1).await;
    }

    pub(super) async fn drains_a_real_childs_stderr_while_its_prompt_is_still_being_written() {
        drains_while_writing(2).await;
    }

    pub(super) async fn drains_while_writing(fd: u8) {
        let (transport, spec) = child_transport(
            "bun",
            &["-e", &DRAINING_CHILD.replace("FD", &fd.to_string())],
            2500.0,
        );
        let seen = Rc::new(RefCell::new(Vec::new()));
        let _rpc_message = transport.on_rpc_message({
            let seen = Rc::clone(&seen);
            move |_| {
                seen.borrow_mut().push("stdout");
                Ok(())
            }
        });
        let _stderr = transport.on_stderr({
            let seen = Rc::clone(&seen);
            move |_| seen.borrow_mut().push("stderr")
        });
        transport.connect(&spec).await.unwrap();
        let size = 4 * 1024 * 1024;
        let prompt = transport.request(
            "session/prompt",
            Some(json!("p".repeat(size))),
            AcpRequestOptions {
                on_sent: Some(recorder(Rc::clone(&seen), "sent")),
                ..Default::default()
            },
        );
        let answer = within(prompt).await.unwrap();
        assert!(as_number(&answer) > Some(size as f64), "{answer}");
        let mut expected = vec!["sent"];
        expected.extend(std::iter::repeat_n(
            if fd == 1 { "stdout" } else { "stderr" },
            512,
        ));
        assert_eq!(*seen.borrow(), expected);
        transport.close();
    }

    fn counter() -> (Rc<Cell<usize>>, SentCallback) {
        let count = Rc::new(Cell::new(0usize));
        let callback: SentCallback = Rc::new({
            let count = Rc::clone(&count);
            move || {
                count.set(count.get() + 1);
                Ok(())
            }
        });
        (count, callback)
    }

    fn noop() -> SentCallback {
        Rc::new(|| Ok(()))
    }

    pub(super) async fn bounds_a_stalled_send_even_when_the_turn_itself_has_no_deadline() {
        let (process, control) = FakeAcpProcess::create();
        let flush = Rc::new(Deferred::<Report>::new());
        control.on_flush({
            let flush = Rc::clone(&flush);
            move || flush.report()
        });
        let transport = transport_for(process, 10.0);
        transport
            .connect(&spec("agent", &[], BTreeMap::new()))
            .await
            .unwrap();
        let (sent, callback) = counter();
        let prompt = transport.request(
            "session/prompt",
            Some(json!({})),
            AcpRequestOptions {
                on_sent: Some(callback),
                timeout_ms: Some(0.0),
                ..Default::default()
            },
        );
        let error = within(prompt).await.unwrap_err();
        assert_eq!(error.to_string(), "ACP frame write timed out");
        assert_eq!(control.kills(), [AcpSignal::Sigkill]);
        assert_eq!(sent.get(), 0);
        transport.close();
        flush.resolve(Ok(Some(0)));
    }

    pub(super) async fn retires_a_stalled_send_before_an_unterminated_output_line_can_exhaust_the_buffer()
     {
        let (transport, control, flush) = held_transport().await;
        let (sent, callback) = counter();
        let received = Rc::new(Cell::new(0usize));
        let _rpc_message = transport.on_rpc_message({
            let received = Rc::clone(&received);
            move |_| {
                received.set(received.get() + 1);
                Ok(())
            }
        });
        let prompt = transport.request(
            "session/prompt",
            Some(json!({})),
            AcpRequestOptions {
                on_sent: Some(callback),
                ..Default::default()
            },
        );
        control.write_stdout_line(&json!({"method": "session/update"}));
        control.write_stdout(&vec![0u8; 5 * 1024 * 1024]);
        let error = within(prompt).await.unwrap_err();
        assert_eq!(
            error.to_string(),
            "ACP output exceeded the pending send buffer"
        );
        assert_eq!(control.kills().len(), 1);
        assert_eq!(sent.get(), 0);
        assert_eq!(received.get(), 0);
        transport.close();
        flush.resolve(Ok(Some(0)));
    }

    pub(super) async fn retires_a_pipe_after_a_short_write_without_acknowledging_the_prompt() {
        let (process, control) = FakeAcpProcess::create();
        let transport = transport_for(process, 1000.0);
        transport
            .connect(&spec("agent", &[], BTreeMap::new()))
            .await
            .unwrap();
        let (sent, callback) = counter();
        control.report_next_write(StdinReport::Accepted(Some(2)));
        let prompt = transport.request(
            "session/prompt",
            Some(json!({})),
            AcpRequestOptions {
                on_sent: Some(callback),
                ..Default::default()
            },
        );
        let error = within(prompt).await.unwrap_err();
        assert_eq!(error.to_string(), "Incomplete ACP frame write");
        assert_eq!(sent.get(), 0);
        assert_eq!(control.kills(), [AcpSignal::Sigkill]);
    }

    pub(super) async fn does_not_acknowledge_a_flush_completed_after_close() {
        let (transport, _control, flush) = held_transport().await;
        let (sent, callback) = counter();
        let prompt = transport.request(
            "session/prompt",
            Some(json!({})),
            AcpRequestOptions {
                on_sent: Some(callback),
                ..Default::default()
            },
        );
        transport.close();
        flush.resolve(Ok(Some(0)));
        let error = within(prompt).await.unwrap_err();
        assert_eq!(error.to_string(), "ACP transport closed");
        assert_eq!(sent.get(), 0);
    }

    pub(super) async fn rejects_requests_on_timeout() {
        let (process, _) = FakeAcpProcess::create();
        let transport = transport_for(process, 5.75);
        transport
            .connect(&spec("agent", &[], BTreeMap::new()))
            .await
            .unwrap();
        let error = within(transport.request("slow", None, AcpRequestOptions::default()))
            .await
            .unwrap_err();
        assert_eq!(
            error.to_string(),
            "ACP request timed out after 5.75ms: slow"
        );
        transport.close();
    }

    pub(super) async fn lets_a_request_opt_out_of_the_transport_timeout() {
        let (process, control) = FakeAcpProcess::create();
        control.on_flush(|| StdinReport::Pending(Box::pin(async { Ok(Some(0)) })));
        let transport = transport_for(process, 5.0);
        transport
            .connect(&spec("agent", &[], BTreeMap::new()))
            .await
            .unwrap();
        let request = transport.request(
            "session/prompt",
            None,
            AcpRequestOptions {
                on_sent: Some(noop()),
                timeout_ms: Some(0.0),
                ..Default::default()
            },
        );
        sleep(Duration::from_millis(20)).await;
        control.write_stdout_line(
            &json!({"jsonrpc": "2.0", "id": 1, "result": {"stopReason": "end_turn"}}),
        );
        assert_eq!(
            text(&request.await.unwrap()),
            r#"{"stopReason":"end_turn"}"#
        );
        transport.close();
    }

    pub(super) async fn rejects_pending_requests_when_closed() {
        let (process, control) = FakeAcpProcess::create();
        let transport = transport_for(process, 1000.0);
        transport
            .connect(&spec("agent", &[], BTreeMap::new()))
            .await
            .unwrap();
        let pending = transport.request("slow", None, AcpRequestOptions::default());
        transport.close();
        let error = within(pending).await.unwrap_err();
        assert_eq!(error.to_string(), "ACP transport closed");
        assert_eq!(control.kills(), [AcpSignal::Sigterm]);
    }

    pub(super) async fn rejects_pending_requests_when_the_process_exits() {
        let (process, control) = FakeAcpProcess::create();
        let transport = transport_for(process, 1000.0);
        transport
            .connect(&spec("agent", &[], BTreeMap::new()))
            .await
            .unwrap();
        let exit = Rc::new(Deferred::new());
        let _exit = transport.on_exit({
            let exit = Rc::clone(&exit);
            move |code| exit.resolve(code)
        });
        let update = Rc::new(Deferred::new());
        let _rpc = transport.on_rpc_message({
            let update = Rc::clone(&update);
            move |message| {
                update.resolve(text(message));
                Ok(())
            }
        });
        let reader_dropped = control.when_stdout_reader_drops();
        let pending = transport.request("slow", None, AcpRequestOptions::default());
        let before_exit = tokio::time::Instant::now();
        control.exit(7);
        sleep(STDOUT_EXIT_DRAIN_LIMIT / 2).await;
        assert!(transport.is_connected());
        control.write_stdout_line(&json!({ "method": "session/update" }));
        assert_eq!(
            within(update.shared()).await.unwrap(),
            r#"{"method":"session/update"}"#
        );

        let (reply, code, dropped) = tokio::join!(
            within(pending),
            within(exit.shared()),
            timeout(LIMIT, reader_dropped),
        );
        assert_eq!(
            reply.unwrap_err().to_string(),
            "ACP transport process exited with code 7"
        );
        assert_eq!(code.unwrap(), 7);
        dropped
            .expect("stdout reader was not cancelled at the drain limit")
            .unwrap();
        assert_eq!(before_exit.elapsed(), STDOUT_EXIT_DRAIN_LIMIT);
        assert!(!transport.is_connected());
        assert!(control.kills().is_empty());
    }

    pub(super) async fn ends_the_exit_drain_as_soon_as_the_transport_closes() {
        let (process, control) = FakeAcpProcess::create();
        let transport = transport_for(process, 1000.0);
        transport
            .connect(&spec("agent", &[], BTreeMap::new()))
            .await
            .unwrap();
        let exit = Rc::new(Deferred::new());
        let _exit = transport.on_exit({
            let exit = Rc::clone(&exit);
            move |code| exit.resolve(code)
        });
        let diagnostics = Rc::new(RefCell::new(Vec::new()));
        let _stderr = transport.on_stderr({
            let diagnostics = Rc::clone(&diagnostics);
            move |line| diagnostics.borrow_mut().push(line.to_owned())
        });
        let reader_dropped = control.when_stdout_reader_drops();
        let pending = transport.request("slow", None, AcpRequestOptions::default());
        let before_exit = tokio::time::Instant::now();
        control.exit(7);
        sleep(STDOUT_EXIT_DRAIN_LIMIT / 2).await;
        assert!(transport.is_connected());
        transport.close();

        let (reply, code, dropped) = tokio::join!(
            within(pending),
            within(exit.shared()),
            timeout(LIMIT, reader_dropped),
        );
        assert_eq!(reply.unwrap_err().to_string(), "ACP transport closed");
        assert_eq!(code.unwrap(), 7);
        dropped
            .expect("stdout reader was not cancelled at the close")
            .unwrap();
        assert_eq!(before_exit.elapsed(), STDOUT_EXIT_DRAIN_LIMIT / 2);
        control.write_stdout(b"not a protocol line\n");
        settle().await;
        assert!(diagnostics.borrow().is_empty());
        assert_eq!(control.kills(), [AcpSignal::Sigterm]);
        assert!(!transport.is_connected());
    }

    pub(super) async fn reconnect_discards_the_previous_processs_partial_line() {
        let (first, previous) = FakeAcpProcess::create();
        let (second, current) = FakeAcpProcess::create();
        let processes = RefCell::new([first, second].into_iter());
        let transport = AcpTransport::new(AcpTransportOptions {
            spawn: Some(Rc::new(move |_| {
                processes
                    .borrow_mut()
                    .next()
                    .ok_or_else(|| plain_error("no process"))
            })),
            request_timeout_ms: Some(1000.0),
        });
        let spec = spec("agent", &[], BTreeMap::new());
        transport.connect(&spec).await.unwrap();
        previous.write_stdout(b"{");
        settle().await;
        transport.close();
        transport.connect(&spec).await.unwrap();
        let pending = transport.request("ping", None, AcpRequestOptions::default());
        current.write_stdout_line(&json!({"id": 1, "result": "pong"}));
        assert_eq!(within(pending).await.unwrap(), json!("pong"));
        transport.close();
    }

    pub(super) async fn tells_a_listener_attached_after_the_process_exited_about_the_exit() {
        let (process, control) = FakeAcpProcess::create();
        let transport = transport_for(process, 1000.0);
        transport
            .connect(&spec("agent", &[], BTreeMap::new()))
            .await
            .unwrap();
        let detached = Rc::new(Cell::new(false));
        drop(transport.on_exit({
            let detached = Rc::clone(&detached);
            move |_| detached.set(true)
        }));
        let initial_exit = Rc::new(Deferred::new());
        let _initial_exit = transport.on_exit({
            let initial_exit = Rc::clone(&initial_exit);
            move |code| initial_exit.resolve(code)
        });
        control.close_stdout();
        control.exit(9);
        assert_eq!(within(initial_exit.shared()).await.unwrap(), 9);
        let late = Rc::new(Cell::new(false));
        drop(transport.on_exit({
            let late = Rc::clone(&late);
            move |_| late.set(true)
        }));
        let exit = Rc::new(Deferred::<i32>::new());
        let _exit = transport.on_exit({
            let exit = Rc::clone(&exit);
            move |code| exit.resolve(code)
        });
        let mut received = exit.shared();
        assert!(futures::poll!(&mut received).is_pending());
        within(spawn_local(async move {
            assert!(
                matches!(futures::poll!(&mut received), Poll::Ready(Ok(9))),
                "an exit listener must run before later queued work",
            );
        }))
        .await
        .unwrap();
        assert!(!detached.get(), "dropped exit listener fired");
        assert!(!late.get(), "dropped late exit listener fired");
    }

    pub(super) async fn writes_notifications_without_an_id() {
        let (process, control) = FakeAcpProcess::create();
        let transport = transport_for(process, 1000.0);
        transport
            .connect(&spec("agent", &[], BTreeMap::new()))
            .await
            .unwrap();
        transport
            .notify("session/cancel", Some(json!({"sessionId": "session-1"})))
            .unwrap();
        assert_eq!(
            control.written(),
            [
                r#"{"jsonrpc":"2.0","method":"session/cancel","params":{"sessionId":"session-1"}}
"#
            ]
        );
        transport.close();
    }

    pub(super) async fn matches_the_originals_json_rpc_wire_bytes() {
        let expected: Value =
            garcon_js::json::parse(include_str!("../../tests/fixtures/acp-transport-wire.json"))
                .unwrap();
        let (process, control) = FakeAcpProcess::create();
        let transport = transport_for(process, 1000.0);
        let stderr = Rc::new(RefCell::new(Vec::new()));
        let _stderr = transport.on_stderr({
            let stderr = Rc::clone(&stderr);
            move |line| stderr.borrow_mut().push(line.to_owned())
        });
        transport
            .connect(&spec("agent", &[], BTreeMap::new()))
            .await
            .unwrap();
        let request = transport.request(
            "echo",
            Some(json!({"z": 1, "2": "second", "a": null, "1": "first"})),
            AcpRequestOptions::default(),
        );
        transport
            .notify("session/cancel", Some(json!({"sessionId": "session-1"})))
            .unwrap();
        transport
            .respond(
                AcpJsonRpcId::String("permission-1".to_owned()),
                json!({
                    "outcome": "selected", "optionId": "deny"
                }),
            )
            .unwrap();
        transport
            .respond_error(
                AcpJsonRpcId::Number(42.0),
                -32601.0,
                "Method not found",
                None,
            )
            .unwrap();
        control.write_stdout(b"not json\n{\"id\":1,\"result\":{\"ok\":true}}\n");
        assert_eq!(within(request).await.unwrap(), expected["reply"]);
        assert_eq!(json!(control.written()), expected["frames"]);
        let lines = stderr.borrow();
        let prefix = "ACP transport received invalid JSON: ";
        assert_eq!(lines.len(), 1, "{lines:?}");
        assert!(lines[0].starts_with(prefix), "{lines:?}");
        assert!(expected["stderr"][0].as_str().unwrap().starts_with(prefix));
        transport.close();
    }

    const CLOSED_INPUT_CHILD: &str = "exec 0<&-; printf 'closed\\n' >&2; exec sleep 30";

    async fn wait_for_closed_input(transport: &AcpTransport, lines: &RefCell<Vec<String>>) {
        wait_for(|| lines.borrow().last().map(String::as_str) == Some("closed")).await;
        let stdin = transport
            .0
            .state
            .borrow()
            .process
            .as_ref()
            .and_then(|process| process.stdin())
            .unwrap();
        wait_for(|| {
            matches!(
                write_frame(&stdin, b"\n", true),
                Err(error) if has_node_error_code(ErrorInput::Error(error.as_ref()), "EPIPE")
            )
        })
        .await;
    }

    pub(super) async fn replaces_the_childs_environment_and_leaves_out_an_undefined_value() {
        let transport = AcpTransport::new(AcpTransportOptions {
            spawn: None,
            request_timeout_ms: Some(1500.0),
        });
        let script = r#"printf '{"a":"%s","b":"%s","c":"%s","path":"%s"}\n' "$A" "${B+set}" "$C" "$(env | grep '^PATH=')""#;
        let env = BTreeMap::from([
            ("A".to_owned(), Some("1".to_owned())),
            ("B".to_owned(), None),
            ("C".to_owned(), Some("3".to_owned())),
        ]);
        let answer = Rc::new(RefCell::new(None));
        let _rpc_message = transport.on_rpc_message({
            let answer = Rc::clone(&answer);
            move |message| {
                *answer.borrow_mut() = Some(text(message));
                Ok(())
            }
        });
        let exit = Rc::new(Deferred::<i32>::new());
        let _exit = transport.on_exit({
            let exit = Rc::clone(&exit);
            move |code| exit.resolve(code)
        });
        transport
            .connect(&spec("sh", &["-c", script], env))
            .await
            .unwrap();
        assert_eq!(within(exit.shared()).await.unwrap(), 0);
        let answer = answer.borrow();
        assert_eq!(
            answer.as_deref(),
            Some(r#"{"a":"1","b":"","c":"3","path":""}"#)
        );
    }

    pub(super) async fn confirms_a_small_write_at_once() {
        let (transport, spec) = shell_transport("exec cat", 1000.0);
        let messages = Rc::new(RefCell::new(Vec::new()));
        let _rpc_message = transport.on_rpc_message({
            let messages = Rc::clone(&messages);
            move |message| {
                messages.borrow_mut().push(text(message));
                Ok(())
            }
        });
        transport.connect(&spec).await.unwrap();
        let (sent, callback) = counter();
        drop(transport.request(
            "ping",
            Some(json!({"x": 1})),
            AcpRequestOptions {
                on_sent: Some(callback),
                ..Default::default()
            },
        ));
        assert_eq!(sent.get(), 1);
        wait_for(|| messages.borrow().len() == 1).await;
        assert_eq!(
            messages.borrow()[0],
            r#"{"jsonrpc":"2.0","id":1,"method":"ping","params":{"x":1}}"#
        );
        transport.close();
    }

    pub(super) async fn reports_a_broken_pipe_once_the_child_closed_its_input() {
        let (transport, spec) = shell_transport(CLOSED_INPUT_CHILD, 1000.0);
        let lines = Rc::new(RefCell::new(Vec::<String>::new()));
        let _stderr = transport.on_stderr({
            let lines = Rc::clone(&lines);
            move |line| lines.borrow_mut().push(line.to_owned())
        });
        let exit = Rc::new(Deferred::<i32>::new());
        let _exit = transport.on_exit({
            let exit = Rc::clone(&exit);
            move |code| exit.resolve(code)
        });
        transport.connect(&spec).await.unwrap();
        wait_for_closed_input(&transport, &lines).await;
        let (sent, callback) = counter();
        let request = transport.request(
            "ping",
            None,
            AcpRequestOptions {
                on_sent: Some(callback),
                ..Default::default()
            },
        );
        let error = within(request).await.unwrap_err();
        assert!(
            has_node_error_code(ErrorInput::Error(error.as_ref()), "EPIPE"),
            "{error}"
        );
        assert_eq!(error.to_string(), "EPIPE: broken pipe, write");
        assert_eq!(sent.get(), 0);
        assert_eq!(within(exit.shared()).await.unwrap(), 137);
    }

    pub(super) async fn reports_a_broken_pipe_when_a_pending_flush_loses_its_reader() {
        let temp = tempfile::tempdir().unwrap();
        let marker = temp.path().join("close-stdin");
        let (_, spec) = child_transport(
            "sh",
            &[
                "-c",
                r#"while [ ! -f "$1" ]; do sleep 0.01; done; exec 0<&-; exec sleep 30"#,
                "agent",
                marker.to_str().unwrap(),
            ],
            1000.0,
        );
        let mut process = pipe::activate(&spec, pipe::prepare(&spec).await.unwrap())
            .await
            .unwrap();
        let stdin = process.stdin().unwrap();
        let written = stdin
            .borrow_mut()
            .write(&vec![b'x'; MAX_OUTPUT_DURING_SEND])
            .unwrap();
        let flushed = flush(&stdin, None, false, 0).unwrap();
        std::fs::write(&marker, b"").unwrap();
        let result = match flushed {
            FrameFlush::Pending(flushed) => Some(timeout(LIMIT, flushed).await),
            FrameFlush::Settled => None,
        };
        process.kill(AcpSignal::Sigterm);
        within(process.exited()).await.unwrap();
        assert!(matches!(written, StdinReport::Pending(_)));
        let error = result
            .expect("flush must wait for the pipe to drain")
            .expect("flush must fail when its reader closes")
            .unwrap_err();
        assert_eq!(error.to_string(), "EPIPE: broken pipe, write");
        assert!(has_node_error_code(
            ErrorInput::Error(error.as_ref()),
            "EPIPE"
        ));
    }

    pub(super) async fn reports_nothing_for_an_unconfirmed_write_the_child_will_not_read() {
        let (transport, spec) = shell_transport(CLOSED_INPUT_CHILD, 1000.0);
        let lines = Rc::new(RefCell::new(Vec::<String>::new()));
        let _stderr = transport.on_stderr({
            let lines = Rc::clone(&lines);
            move |line| lines.borrow_mut().push(line.to_owned())
        });
        let exited = Rc::new(Cell::new(false));
        let _exit = transport.on_exit({
            let exited = Rc::clone(&exited);
            move |_| exited.set(true)
        });
        transport.connect(&spec).await.unwrap();
        wait_for_closed_input(&transport, &lines).await;
        transport.notify("session/cancel", None).unwrap();
        sleep(Duration::from_millis(50)).await;
        assert!(transport.is_connected());
        assert!(!exited.get());
        transport.close();
    }

    pub(super) async fn closes_on_rejection_of_an_unconfirmed_write() {
        let (process, control) = FakeAcpProcess::create();
        let transport = transport_for(process, 1000.0);
        transport
            .connect(&spec("agent", &[], BTreeMap::new()))
            .await
            .unwrap();
        let write = Deferred::<Report>::new();
        control.report_next_write(write.report());
        transport.notify("session/cancel", None).unwrap();
        let pending = transport.request("pending", None, AcpRequestOptions::default());
        assert!(transport.is_connected());

        write.resolve(Err(Rc::new(io::Error::other("write rejected"))));
        assert_eq!(
            within(pending).await.unwrap_err().to_string(),
            "write rejected"
        );
        assert_eq!(control.kills(), [AcpSignal::Sigkill]);
        assert!(!transport.is_connected());
    }

    pub(super) async fn treats_a_write_after_the_process_exited_as_incomplete_only_when_confirmed()
    {
        let (process, control) = FakeAcpProcess::create();
        let transport = transport_for(process, 1000.0);
        transport
            .connect(&spec("agent", &[], BTreeMap::new()))
            .await
            .unwrap();
        control.report_next_write(StdinReport::Closed);
        transport.notify("session/cancel", None).unwrap();
        assert!(control.kills().is_empty());
        assert!(transport.is_connected());
        let (sent, callback) = counter();
        control.report_next_write(StdinReport::Closed);
        let prompt = transport.request(
            "session/prompt",
            None,
            AcpRequestOptions {
                on_sent: Some(callback),
                ..Default::default()
            },
        );
        let error = within(prompt).await.unwrap_err();
        assert_eq!(error.to_string(), "Incomplete ACP frame write");
        assert_eq!(sent.get(), 0);
        assert_eq!(control.kills(), [AcpSignal::Sigkill]);
    }

    pub(super) async fn emits_each_stderr_line_and_its_own_diagnostics_about_invalid_json() {
        let (process, control) = FakeAcpProcess::create();
        let transport = transport_for(process, 1000.0);
        let lines = Rc::new(RefCell::new(Vec::new()));
        let _stderr = transport.on_stderr({
            let lines = Rc::clone(&lines);
            move |line| lines.borrow_mut().push(line.to_owned())
        });
        transport
            .connect(&spec("agent", &[], BTreeMap::new()))
            .await
            .unwrap();
        control.write_stderr_line("first");
        control.write_stderr(b"  second  \n\n");
        control.write_stdout(b"not json\n");
        settle().await;
        let lines = lines.borrow();
        assert_eq!(lines.len(), 3, "{lines:?}");
        assert!(lines.iter().any(|line| line == "first"), "{lines:?}");
        assert!(lines.iter().any(|line| line == "second"), "{lines:?}");
        assert!(
            lines
                .iter()
                .any(|line| line.starts_with("ACP transport received invalid JSON: ")),
            "{lines:?}"
        );
        transport.close();
    }

    pub(super) async fn closes_with_the_failure_of_a_read() {
        let (process, control) = FakeAcpProcess::create();
        let transport = transport_for(process, 1000.0);
        transport
            .connect(&spec("agent", &[], BTreeMap::new()))
            .await
            .unwrap();
        let pending = transport.request("slow", None, AcpRequestOptions::default());
        control.fail_stdout("Synthetic stdout failure");
        let error = within(pending).await.unwrap_err();
        assert_eq!(error.to_string(), "Synthetic stdout failure");
        assert_eq!(control.kills(), [AcpSignal::Sigkill]);
        assert!(!transport.is_connected());
    }

    pub(super) async fn confirmed_close_waits_for_exit_even_after_stdout_eof() {
        let (process, control) = FakeAcpProcess::create();
        let gate = Deferred::new();
        control.exit_after_kill(&gate);
        let transport = transport_for(process, 1000.0);
        transport
            .connect(&spec("agent", &[], BTreeMap::new()))
            .await
            .unwrap();
        control.close_stdout();
        settle().await;
        assert_eq!(control.kills(), [AcpSignal::Sigkill]);
        let release = transport.close_confirmed();
        tokio::pin!(release);
        assert!(futures::poll!(release.as_mut()).is_pending());
        gate.resolve(());
        release.await.unwrap();
    }

    pub(super) async fn kills_without_waiting_for_an_exit_the_process_defers() {
        let (process, control) = FakeAcpProcess::create();
        let gate = Rc::new(Deferred::<()>::new());
        control.exit_after_kill(&gate);
        let transport = transport_for(process, 1000.0);
        let exit = Rc::new(Cell::new(0));
        let _exit = transport.on_exit({
            let exit = Rc::clone(&exit);
            move |code| exit.set(code)
        });
        transport
            .connect(&spec("agent", &[], BTreeMap::new()))
            .await
            .unwrap();
        transport.close();
        assert_eq!(control.kills(), [AcpSignal::Sigterm]);
        settle().await;
        assert_eq!(exit.get(), 0);
        gate.resolve(());
        settle().await;
        assert_eq!(exit.get(), 143);
    }

    pub(super) async fn confirms_a_send_at_once_when_the_sink_takes_the_whole_frame() {
        let (process, control) = FakeAcpProcess::create();
        control.on_write(|frame| frame.len());
        let transport = transport_for(process, 1000.0);
        transport
            .connect(&spec("agent", &[], BTreeMap::new()))
            .await
            .unwrap();
        let (sent, callback) = counter();
        let request = transport.request(
            "ping",
            None,
            AcpRequestOptions {
                on_sent: Some(callback),
                ..Default::default()
            },
        );
        assert_eq!(sent.get(), 1);
        control.write_stdout_line(&json!({"jsonrpc": "2.0", "id": 1, "result": "pong"}));
        assert_eq!(text(&request.await.unwrap()), r#""pong""#);
        transport.close();
    }

    pub(super) async fn closes_its_generation_when_a_reader_unwinds_after_its_read() {
        let (process, control) = FakeAcpProcess::create();
        let transport = transport_for(process, 0.0);
        transport
            .connect(&spec("agent", &[], BTreeMap::new()))
            .await
            .unwrap();
        let pending = transport.request("slow", None, AcpRequestOptions::default());
        let _fault =
            garcon_base::panic_containment::test_fault::arm_once("acp.transport.read_settled");
        control.fail_stdout("Synthetic stdout failure");
        let error = within(pending).await.unwrap_err();
        assert_eq!(error.to_string(), "ACP transport failed");
        assert_eq!(control.kills(), [AcpSignal::Sigkill]);
        assert!(!transport.is_connected());
    }

    pub(super) async fn delivers_held_output_and_the_exit_code_after_the_drain_limit() {
        let (transport, control, flush) = held_transport().await;
        let exit = Rc::new(Deferred::<i32>::new());
        let _exit = transport.on_exit({
            let exit = Rc::clone(&exit);
            move |code| exit.resolve(code)
        });
        let prompt = transport.request(
            "session/prompt",
            Some(json!({})),
            AcpRequestOptions {
                on_sent: Some(Rc::new(|| Ok(()))),
                timeout_ms: Some(0.0),
                ..Default::default()
            },
        );
        let unanswered = transport.request("unanswered", None, AcpRequestOptions::default());
        control.write_stdout_line(&json!({"id": 1, "result": "final reply"}));
        control.exit(7);
        sleep(STDOUT_EXIT_DRAIN_LIMIT + Duration::from_millis(10)).await;
        settle().await;

        flush.resolve(Ok(Some(0)));
        let (reply, rejected) = tokio::join!(within(prompt), within(unanswered));
        assert_eq!(text(&reply.unwrap()), r#""final reply""#);
        assert!(
            rejected
                .unwrap_err()
                .to_string()
                .contains("exited with code 7")
        );
        assert_eq!(within(exit.shared()).await.unwrap(), 7);
        assert!(control.kills().is_empty());
        assert!(!transport.is_connected());
    }

    pub(super) async fn a_panicking_exit_observation_closes_the_transport_and_spares_the_next_process()
     {
        let (failing, control) = FakeAcpProcess::create();
        let (next, next_control) = FakeAcpProcess::create();
        let processes = RefCell::new(vec![next, failing]);
        let transport = AcpTransport::new(AcpTransportOptions {
            spawn: Some(Rc::new(move |_| {
                processes
                    .borrow_mut()
                    .pop()
                    .ok_or_else(|| plain_error("no process is left to spawn"))
            })),
            request_timeout_ms: Some(0.0),
        });
        transport
            .connect(&spec("agent", &[], BTreeMap::new()))
            .await
            .unwrap();
        let pending = transport.request("slow", None, AcpRequestOptions::default());
        let fault = garcon_base::panic_containment::test_fault::arm_once("acp.transport.exit");
        control.exit(7);
        let error = within(pending).await.unwrap_err();
        drop(fault);
        assert_eq!(
            error.to_string(),
            "acp.transport.exit panicked: test fault at acp.transport.exit"
        );
        assert_eq!(control.kills(), [AcpSignal::Sigkill]);
        assert!(!transport.is_connected());

        transport
            .connect(&spec("agent", &[], BTreeMap::new()))
            .await
            .unwrap();
        let request = transport.request("echo", None, AcpRequestOptions::default());
        let written = next_control.written();
        let frame: Value = garcon_js::json::from_str(written.last().unwrap()).unwrap();
        next_control
            .write_stdout_line(&json!({"jsonrpc": "2.0", "id": frame["id"], "result": "pong"}));
        assert_eq!(text(&within(request).await.unwrap()), r#""pong""#);
        transport.close();
    }

    pub(super) async fn tells_every_exit_listener_when_one_panics() {
        let (process, control) = FakeAcpProcess::create();
        let transport = transport_for(process, 0.0);
        let _failing = transport.on_exit(|_| panic!("synthetic exit listener failure"));
        let exit = Rc::new(Deferred::<i32>::new());
        let _exit = transport.on_exit({
            let exit = Rc::clone(&exit);
            move |code| exit.resolve(code)
        });
        transport
            .connect(&spec("agent", &[], BTreeMap::new()))
            .await
            .unwrap();
        control.close_stdout();
        control.exit(3);
        assert_eq!(within(exit.shared()).await.unwrap(), 3);
        let late = Rc::new(Deferred::<i32>::new());
        let _panicking_late = transport.on_exit(|_| panic!("synthetic late exit listener failure"));
        let _late = transport.on_exit({
            let late = Rc::clone(&late);
            move |code| late.resolve(code)
        });
        assert_eq!(within(late.shared()).await.unwrap(), 3);
    }

    pub(super) async fn a_panicking_exit_observation_fails_every_waiter_and_spares_the_next_command()
     {
        let spawn = async |script: &str| {
            let mut command = Command::new("sh");
            command
                .args(["-c", script])
                .stdin(std::process::Stdio::piped())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null());
            AcpCommand::spawn(command, None, Into::into).await.unwrap()
        };
        let failing = spawn("read -r release && exit 3").await;
        let fault = garcon_base::panic_containment::test_fault::arm_once("acp.transport.exit");
        let mut first = failing.wait();
        assert!(futures::poll!(&mut first).is_pending());
        let mut second = failing.wait();
        assert!(futures::poll!(&mut second).is_pending());
        let stdin = failing.process.stdin().unwrap();
        if let FrameFlush::Pending(flushed) = write_frame(&stdin, b"release\n", true).unwrap() {
            within(flushed).await.unwrap();
        }
        let (first, second) = within(async { tokio::join!(first, second) }).await;
        drop(fault);
        for result in [first, second] {
            assert_eq!(
                result.unwrap_err().to_string(),
                "acp.transport.exit panicked: test fault at acp.transport.exit"
            );
        }
        assert_eq!(within(spawn("exit 3").await.wait()).await.unwrap(), 3);
    }

    pub(super) async fn dropping_a_command_whose_exit_observation_failed_still_terminates_it() {
        let directory = tempfile::tempdir().unwrap();
        let pid_file = directory.path().join("pid");
        let shutdown = AcpShutdown::default();
        let mut command = Command::new("sh");
        command
            .args(["-c", r#"echo $$ > "$1"; exec sleep 60"#, "sh"])
            .arg(&pid_file)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null());
        let fault =
            garcon_base::panic_containment::test_fault::arm_once("acp.transport.exit.observe");
        let running = AcpCommand::spawn(command, Some(&shutdown), Into::into)
            .await
            .unwrap();
        assert_eq!(
            within(running.wait()).await.unwrap_err().to_string(),
            "acp.transport.exit panicked: test fault at acp.transport.exit.observe"
        );
        drop(fault);
        within(wait_for(|| {
            std::fs::read_to_string(&pid_file).is_ok_and(|pid| pid.ends_with('\n'))
        }))
        .await;
        let pid = std::fs::read_to_string(&pid_file)
            .unwrap()
            .trim()
            .to_owned();
        let state = || {
            let ps = std::process::Command::new("ps")
                .args(["-o", "stat=", "-p", &pid])
                .output()
                .unwrap();
            String::from_utf8_lossy(&ps.stdout).trim().to_owned()
        };
        assert!(
            !state().is_empty() && !state().starts_with('Z'),
            "{}",
            state()
        );
        drop(running);
        within(wait_for(|| {
            let state = state();
            state.is_empty() || state.starts_with('Z')
        }))
        .await;
    }

    pub(super) async fn closes_only_its_generation_when_a_reader_callback_panics() {
        let (transport, failing) = shell_transport(
            r#"read -r line; printf '%s\n' '{"jsonrpc":"2.0","method":"boom"}'; exec sleep 60"#,
            0.0,
        );
        let _rpc_message = transport.on_rpc_message(|message| {
            if message.method() == Some("boom") {
                panic!("synthetic reader callback failure");
            }
            Ok(())
        });
        let (exited, exit) = tokio::sync::oneshot::channel();
        let exited = Cell::new(Some(exited));
        let _exit = transport.on_exit(move |code| {
            if let Some(exited) = exited.take() {
                let _ = exited.send(code);
            }
        });
        transport.connect(&failing).await.unwrap();
        let pending = transport.request("slow", None, AcpRequestOptions::default());

        let error = within(pending).await.unwrap_err();
        assert_eq!(error.to_string(), "ACP transport failed");
        assert!(!transport.is_connected());
        assert_eq!(within(exit).await.unwrap(), 128 + 9);

        transport
            .connect(&child_spec(
                "sh",
                &[
                    "-c",
                    r#"read -r line; printf '%s\n' '{"jsonrpc":"2.0","id":2,"result":"pong"}'; exec sleep 60"#,
                ],
            ))
            .await
            .unwrap();
        let reply = within(transport.request("ping", None, AcpRequestOptions::default())).await;
        assert_eq!(text(&reply.unwrap()), r#""pong""#);
        assert!(transport.is_connected());
        transport.close();
    }

    pub(super) async fn strict_frames_accept_valid_notifications_results_and_errors() {
        let (process, control) = FakeAcpProcess::create();
        let transport = transport_for(process, 1_000.0).with_strict_frames();
        let notifications = Rc::new(RefCell::new(Vec::new()));
        let _subscription = transport.on_rpc_message({
            let notifications = Rc::clone(&notifications);
            move |message| {
                notifications.borrow_mut().push(text(message));
                Ok(())
            }
        });
        transport
            .connect(&spec("agent", &[], BTreeMap::new()))
            .await
            .unwrap();
        control.write_stdout_line(
            &json!({"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"synthetic"}}),
        );
        let first = transport.request("test", None, AcpRequestOptions::default());
        control.write_stdout_line(&json!({"jsonrpc":"2.0","id":1,"result":{"ok":true}}));
        assert_eq!(within(first).await.unwrap(), json!({"ok":true}));
        let second = transport.request("test", None, AcpRequestOptions::default());
        control.write_stdout_line(
            &json!({"jsonrpc":"2.0","id":2,"error":{"code":-32603,"message":"Synthetic failure"}}),
        );
        assert_eq!(
            within(second).await.unwrap_err().to_string(),
            "Synthetic failure"
        );
        assert_eq!(
            notifications.take(),
            [text(
                &json!({"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"synthetic"}})
            )]
        );
        transport.close();
    }

    pub(super) async fn strict_frames_fail_closed_on_invalid_json() {
        let error = strict_frame_error(b"not json\n", MAX_OUTPUT_LINE_BYTES).await;
        assert!(
            error.starts_with("ACP transport received invalid JSON: "),
            "{error}"
        );
    }

    pub(super) async fn strict_frames_reject_invalid_utf8_inside_a_string() {
        let frame = b"{\"jsonrpc\":\"2.0\",\"id\":1,\"result\":\"bad\xfftext\"}\n";
        assert_eq!(
            strict_frame_error(frame, MAX_OUTPUT_LINE_BYTES).await,
            "ACP transport received invalid UTF-8"
        );
    }

    pub(super) async fn strict_frames_fail_closed_on_non_rpc_envelopes() {
        for frame in [
            &b"[]\n"[..],
            &b"{\"id\":1,\"result\":null}\n"[..],
            &b"{\"jsonrpc\":\"2.0\"}\n"[..],
            &b"{\"jsonrpc\":\"2.0\",\"method\":\"\"}\n"[..],
            &b"{\"jsonrpc\":\"2.0\",\"id\":1,\"result\":null,\"params\":{}}\n"[..],
            &b"{\"jsonrpc\":\"2.0\",\"id\":1,\"error\":{\"code\":9007199254740992,\"message\":\"failure\"}}\n"[..],
            &b"{\"jsonrpc\":\"2.0\",\"id\":1,\"error\":{\"code\":\"bad\",\"message\":\"failure\"}}\n"[..],
        ] {
            assert_eq!(
                strict_frame_error(frame, MAX_OUTPUT_LINE_BYTES).await,
                "ACP transport received an invalid JSON-RPC message",
                "{}",
                String::from_utf8_lossy(frame)
            );
        }
    }

    pub(super) async fn strict_frames_keep_the_oversize_line_failure_closed() {
        let frame = format!(
            "{{\"jsonrpc\":\"2.0\",\"id\":1,\"result\":\"{}\"}}\n",
            "x".repeat(64)
        );
        let error = strict_frame_error(frame.as_bytes(), 16).await;
        assert_eq!(error, "ACP stdout line exceeds 16 bytes");
    }
}

#[test]
fn a_reader_dropped_with_its_local_set_closes_its_generation() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let _runtime = runtime.enter();
    let (process, control) = FakeAcpProcess::create();
    let transport = transport_for(process, 0.0);
    let pending = {
        let local = tokio::task::LocalSet::new();
        let _local = local.enter();
        runtime
            .block_on(transport.connect(&spec("agent", &[], BTreeMap::new())))
            .unwrap();
        transport.request("slow", None, AcpRequestOptions::default())
    };
    assert_eq!(control.kills(), [AcpSignal::Sigkill]);
    assert!(!transport.is_connected());
    let error = runtime.block_on(pending).unwrap_err();
    assert_eq!(error.to_string(), "ACP transport failed");
}

#[test]
fn an_unwind_that_drops_an_unpolled_reader_closes_its_generation() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let _runtime = runtime.enter();
    let (process, control) = FakeAcpProcess::create();
    let transport = transport_for(process, 0.0);
    let unwound = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let local = tokio::task::LocalSet::new();
        let _local = local.enter();
        runtime
            .block_on(transport.connect(&spec("agent", &[], BTreeMap::new())))
            .unwrap();
        panic!("an unwind drops the transport's unpolled tasks");
    }));
    assert!(unwound.is_err());
    assert_eq!(control.kills(), [AcpSignal::Sigkill]);
    assert!(!transport.is_connected());
}

#[tokio::test(start_paused = true)]
async fn an_oversized_acp_line_rejects_the_request_and_kills_the_process() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let at_limit = br#"{"jsonrpc":"2.0","id":1,"result":"at limit"}"#;
            let (process, control) = FakeAcpProcess::create();
            let process = RefCell::new(Some(process));
            let transport = AcpTransport::with_line_limit(
                AcpTransportOptions {
                    spawn: Some(Rc::new(move |_| Ok(process.borrow_mut().take().unwrap()))),
                    request_timeout_ms: None,
                },
                at_limit.len(),
            );
            transport
                .connect(&spec("agent", &[], BTreeMap::new()))
                .await
                .unwrap();
            let first = transport.request("test", None, AcpRequestOptions::default());
            control.write_stdout(at_limit);
            control.write_stdout(b"\n");
            assert_eq!(within(first).await.unwrap(), json!("at limit"));

            let second = transport.request("test", None, AcpRequestOptions::default());
            control.write_stdout(at_limit);
            control.write_stdout(b" ");
            let error = within(second).await.unwrap_err();
            let error = error
                .source()
                .unwrap()
                .downcast_ref::<AcpLineTooLarge>()
                .unwrap();
            assert_eq!(error.pipe, "stdout");
            assert_eq!(error.limit, at_limit.len());
            assert!(!transport.is_connected());
            assert_eq!(control.kills(), [AcpSignal::Sigkill]);
            assert!(transport.0.stdout_lines.borrow().pending.is_empty());
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn an_oversized_stderr_line_is_rejected_even_while_a_send_holds_output() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (process, control) = FakeAcpProcess::create();
            let process = RefCell::new(Some(process));
            let flush = Rc::new(Deferred::<Report>::new());
            control.on_flush({
                let flush = flush.clone();
                move || flush.report()
            });
            let transport = AcpTransport::with_line_limit(
                AcpTransportOptions {
                    spawn: Some(Rc::new(move |_| Ok(process.borrow_mut().take().unwrap()))),
                    request_timeout_ms: None,
                },
                4,
            );
            transport
                .connect(&spec("agent", &[], BTreeMap::new()))
                .await
                .unwrap();
            let request = transport.request(
                "test",
                None,
                AcpRequestOptions {
                    on_sent: Some(Rc::new(|| panic!("overflow must not confirm the send"))),
                    ..Default::default()
                },
            );
            control.write_stderr(b"1234");
            control.write_stderr(b"5\n");
            let error = within(request).await.unwrap_err();
            let error = error
                .source()
                .unwrap()
                .downcast_ref::<AcpLineTooLarge>()
                .unwrap();
            assert_eq!(error.pipe, "stderr");
            assert!(!transport.is_connected());
            assert_eq!(control.kills(), [AcpSignal::Sigkill]);
        })
        .await;
}

async fn strict_frame_error(frame: &[u8], max_line_bytes: usize) -> String {
    let (process, control) = FakeAcpProcess::create();
    let process = RefCell::new(Some(process));
    let transport = AcpTransport::with_line_limit(
        AcpTransportOptions {
            spawn: Some(Rc::new(move |_| {
                process
                    .borrow_mut()
                    .take()
                    .ok_or_else(|| plain_error("the process was spawned twice"))
            })),
            request_timeout_ms: None,
        },
        max_line_bytes,
    )
    .with_strict_frames();
    transport
        .connect(&spec("agent", &[], BTreeMap::new()))
        .await
        .unwrap();
    let request = transport.request("test", None, AcpRequestOptions::default());
    control.write_stdout(frame);
    let error = within(request).await.unwrap_err();
    assert!(!transport.is_connected());
    assert_eq!(control.kills(), [AcpSignal::Sigkill]);
    error.to_string()
}

local_tests! {
    paused:
        strict_frames_accept_valid_notifications_results_and_errors,
        strict_frames_fail_closed_on_invalid_json,
        strict_frames_reject_invalid_utf8_inside_a_string,
        strict_frames_fail_closed_on_non_rpc_envelopes,
        strict_frames_keep_the_oversize_line_failure_closed,
        resolves_requests_and_clears_their_timeout,
        reports_a_request_as_sent_only_after_the_transport_writes_it,
        activates_a_flushed_prompt_before_delivering_its_first_update_or_reply,
        orders_buffered_output_and_exit_after_a_confirmed_prompt_write,
        orders_buffered_output_and_exit_after_a_rejected_prompt_write,
        bounds_a_stalled_send_even_when_the_turn_itself_has_no_deadline,
        retires_a_stalled_send_before_an_unterminated_output_line_can_exhaust_the_buffer,
        retires_a_pipe_after_a_short_write_without_acknowledging_the_prompt,
        does_not_acknowledge_a_flush_completed_after_close,
        rejects_requests_on_timeout,
        lets_a_request_opt_out_of_the_transport_timeout,
        rejects_pending_requests_when_closed,
        rejects_pending_requests_when_the_process_exits,
        ends_the_exit_drain_as_soon_as_the_transport_closes,
        reconnect_discards_the_previous_processs_partial_line,
        tells_a_listener_attached_after_the_process_exited_about_the_exit,
        writes_notifications_without_an_id,
        closes_on_rejection_of_an_unconfirmed_write,
        treats_a_write_after_the_process_exited_as_incomplete_only_when_confirmed,
        emits_each_stderr_line_and_its_own_diagnostics_about_invalid_json,
        closes_with_the_failure_of_a_read,
        confirmed_close_waits_for_exit_even_after_stdout_eof,
        kills_without_waiting_for_an_exit_the_process_defers,
        confirms_a_send_at_once_when_the_sink_takes_the_whole_frame,
        closes_its_generation_when_a_reader_unwinds_after_its_read,
        delivers_held_output_and_the_exit_code_after_the_drain_limit,
        tells_every_exit_listener_when_one_panics,
        a_panicking_exit_observation_closes_the_transport_and_spares_the_next_process,
}

local_tests! {
    real:
        matches_the_originals_json_rpc_wire_bytes,
        accepts_a_final_unterminated_stdout_reply_when_the_child_closes_stdout,
        accepts_a_final_unterminated_stdout_reply_when_the_child_exits,
        drains_a_real_childs_stdout_while_its_prompt_is_still_being_written,
        drains_a_real_childs_stderr_while_its_prompt_is_still_being_written,
        replaces_the_childs_environment_and_leaves_out_an_undefined_value,
        confirms_a_small_write_at_once,
        reports_a_broken_pipe_once_the_child_closed_its_input,
        reports_a_broken_pipe_when_a_pending_flush_loses_its_reader,
        reports_nothing_for_an_unconfirmed_write_the_child_will_not_read,
        closes_only_its_generation_when_a_reader_callback_panics,
        a_panicking_exit_observation_fails_every_waiter_and_spares_the_next_command,
        dropping_a_command_whose_exit_observation_failed_still_terminates_it,
}

#[cfg(unix)]
#[tokio::test]
async fn sealed_scope_rejects_prepared_connect_and_command() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let shutdown = AcpShutdown::default();
            let admission = shutdown.admit().unwrap();
            let (transport, mut spec) = shell_transport("echo started > marker", 1000.0);
            spec.cwd = root.path().to_str().unwrap().to_owned();
            let transport = transport.with_shutdown(shutdown.clone());
            let generation = transport.0.generation();
            let connection = pipe::prepare(&spec).await.unwrap();
            let command = pipe::prepare(&spec).await.unwrap();
            shutdown.seal();
            let error = transport
                .connect_prepared(&spec, generation, connection)
                .await
                .unwrap_err();
            assert_eq!(error.to_string(), "ACP integration is shutting down.");
            let error = AcpCommand::activate(command, Some(&shutdown), Into::into)
                .await
                .err()
                .unwrap();
            assert_eq!(error.to_string(), "ACP integration is shutting down.");
            assert!(!transport.is_connected());
            drop(admission);
            within(shutdown.drain()).await.unwrap();
            assert!(!root.path().join("marker").exists());
        })
        .await;
}

#[cfg(unix)]
#[tokio::test]
async fn overlapping_connect_publishes_only_one_child() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let shutdown = AcpShutdown::default();
            let (transport, spec) = shell_transport("read -r pending", 1000.0);
            let transport = transport.with_shutdown(shutdown.clone());
            let generation = transport.0.generation();
            let first = pipe::prepare(&spec).await.unwrap();
            let second = pipe::prepare(&spec).await.unwrap();
            transport
                .connect_prepared(&spec, generation, first)
                .await
                .unwrap();
            transport
                .connect_prepared(&spec, generation, second)
                .await
                .unwrap();
            assert_eq!(transport.0.generation(), generation + 1);
            transport.close();
            let generation = transport.0.generation();
            let late = pipe::prepare(&spec).await.unwrap();
            transport.close();
            assert!(
                transport
                    .connect_prepared(&spec, generation, late)
                    .await
                    .is_err()
            );
            shutdown.seal();
            within(shutdown.drain()).await.unwrap();
        })
        .await;
}
