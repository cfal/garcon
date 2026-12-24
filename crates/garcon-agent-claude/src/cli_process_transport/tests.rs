use std::task::{Context, Poll};

use garcon_test_doubles::{LogLevel, RecordingLogger};
use tokio::{sync::mpsc::UnboundedReceiver, task::LocalSet};

use super::*;

#[cfg(unix)]
impl ClaudeProcessTransport {
    pub(crate) fn stderr_summary(&self) -> StderrSummary {
        self.0.stderr.borrow().summary()
    }
}

struct Events {
    messages: UnboundedReceiver<Opaque>,
    failures: UnboundedReceiver<ClaudeTransportFailure>,
    eof: UnboundedReceiver<()>,
    exits: UnboundedReceiver<ClaudeProcessExit>,
}

fn transport(
    process: ClaudeSubprocess,
    logger: Rc<RecordingLogger>,
    max_frame: Option<usize>,
) -> (ClaudeProcessTransport, Events) {
    let (message, messages) = mpsc::unbounded_channel();
    let (failure, failures) = mpsc::unbounded_channel();
    let (on_eof, eof) = mpsc::unbounded_channel();
    let (exit, exits) = mpsc::unbounded_channel();
    let transport = ClaudeProcessTransport::new(ClaudeProcessTransportOptions {
        process,
        logger,
        session_id: "synthetic-session".to_owned(),
        on_message: Rc::new(move |value| {
            let _ = message.send(value);
        }),
        on_failure: Rc::new(move |value| {
            let _ = failure.send(value);
        }),
        on_eof: Rc::new(move || {
            let _ = on_eof.send(());
        }),
        on_exit: Rc::new(move |value| {
            let _ = exit.send(value);
        }),
        max_stdout_frame_bytes: max_frame,
    });
    (
        transport,
        Events {
            messages,
            failures,
            eof,
            exits,
        },
    )
}

#[tokio::test]
async fn drains_real_cli_pipes_and_preserves_ordered_json_lines_and_redacted_stderr() {
    LocalSet::new().run_until(async {
        let directory = tempfile::tempdir().unwrap();
        let child = spawn_claude_subprocess(ClaudeProcessOptions {
            proxy: Default::default(),
            executable: "bun".into(), arguments: vec!["-e".into(), r#"
                const { createInterface } = require('node:readline');
                process.stdout.write('startup noise\n');
                let completed = 0;
                createInterface({ input: process.stdin }).on('line', (line) => {
                    const result = JSON.stringify(JSON.parse(line));
                    process.stdout.write(result.slice(0, 3));
                    process.stdout.write(result.slice(3) + '\n');
                    if (++completed === 3) {
                        process.stderr.write('synthetic-private\n' + 'x'.repeat(17000), () => process.exit(7));
                    }
                });
            "#.into()],
            cwd: directory.path().to_owned(), environment: std::env::vars_os().collect(),
        }).await.unwrap();
        let log = Rc::new(RecordingLogger::default());
        let (transport, mut events) = transport(child, log.clone(), None);
        let writes = (1..=3).map(|seq| transport.write_line(format!("{{\"order\":{seq}}}"), Default::default())).collect::<Vec<_>>();
        futures::future::try_join_all(writes).await.unwrap();
        for seq in 1..=3 {
            let arrived = tokio::time::timeout(Duration::from_secs(5), events.messages.recv()).await.unwrap().unwrap();
                assert_eq!(serde_json::to_string(&arrived).unwrap(), format!("{{\"order\":{seq}}}"));
        }
        let exited = tokio::time::timeout(Duration::from_secs(5), events.exits.recv()).await.unwrap().unwrap();
        assert_eq!(exited.exit_code, 7);
        assert_eq!(exited.stderr_bytes, "synthetic-private\n".len() + 17000);
        assert_eq!(exited.stderr_lines, 1);
        assert_eq!(exited.stderr_retained_bytes, MAX_STDERR_TAIL_BYTES);
        assert_eq!(exited.stderr_tail_digest.as_ref().map(String::len), Some(16));
        assert!(exited.stderr_truncated);
        assert!(events.failures.try_recv().is_err());
        assert_eq!(log.messages(LogLevel::Warn), ["Claude CLI emitted non-JSON stdout"]);
        assert!(!serde_json::to_string(&exited).unwrap().contains("synthetic-private"));
        transport.retire().await.unwrap();
    }).await;
}

#[tokio::test]
async fn signalling_a_live_child_keeps_its_exit_observable() {
    use tokio::io::{AsyncBufReadExt, BufReader};

    let directory = tempfile::tempdir().unwrap();
    let mut child = spawn_claude_subprocess(ClaudeProcessOptions {
        proxy: Default::default(),
        executable: "bun".into(),
        arguments: vec![
            "-e".into(),
            "console.log('ready'); setInterval(() => {}, 1000);".into(),
        ],
        cwd: directory.path().to_owned(),
        environment: std::env::vars_os().collect(),
    })
    .await
    .unwrap();
    let mut stdout = BufReader::new(child.stdout.take().unwrap());
    let mut ready = String::new();
    let limit = Duration::from_secs(5);
    tokio::time::timeout(limit, stdout.read_line(&mut ready))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(ready.trim_end(), "ready");
    assert!(futures::poll!(&mut child.exited).is_pending());

    (child.kill)(ClaudeProcessSignal::Sigkill).unwrap();
    let code = tokio::time::timeout(limit, child.exited)
        .await
        .unwrap()
        .unwrap();
    #[cfg(unix)]
    assert_eq!(code, 128 + libc::SIGKILL);
    #[cfg(windows)]
    assert_ne!(code, 0);
}

#[tokio::test]
async fn stdout_driver_panic_retires_and_reaps_the_child() {
    use garcon_base::panic_containment::test_fault;

    LocalSet::new()
        .run_until(async {
            const FAULT: &str = "claude.test.stdout_callback";
            let _fault = test_fault::arm_once(FAULT);
            let directory = tempfile::tempdir().unwrap();
            let limit = Duration::from_secs(5);
            for panics in [true, false] {
                let process = spawn_claude_subprocess(ClaudeProcessOptions {
                    proxy: Default::default(),
                    executable: "bun".into(),
                    arguments: vec![
                        "-e".into(),
                        "console.log(JSON.stringify({ ready: true })); setInterval(() => {}, 1000);"
                            .into(),
                    ],
                    cwd: directory.path().to_owned(),
                    environment: std::env::vars_os().collect(),
                })
                .await
                .unwrap();
                let (send_message, mut messages) = mpsc::unbounded_channel();
                let (send_failure, mut failures) = mpsc::unbounded_channel();
                let (send_exit, mut exits) = mpsc::unbounded_channel();
                let transport = ClaudeProcessTransport::new(ClaudeProcessTransportOptions {
                    process,
                    logger: Rc::new(RecordingLogger::default()),
                    session_id: "synthetic-session".into(),
                    on_message: Rc::new(move |frame| {
                        test_fault::maybe_panic(FAULT);
                        let _ = send_message.send(frame);
                    }),
                    on_failure: Rc::new(move |failure| {
                        let _ = send_failure.send(failure);
                    }),
                    on_eof: Rc::new(|| {}),
                    on_exit: Rc::new(move |exit| {
                        let _ = send_exit.send(exit);
                    }),
                    max_stdout_frame_bytes: None,
                });
                if panics {
                    let failure = tokio::time::timeout(limit, failures.recv())
                        .await
                        .unwrap()
                        .unwrap();
                    assert_eq!(failure.kind, ClaudeTransportFailureKind::Stdout);
                    assert!(failure.message.contains("panicked"));
                    assert!(messages.try_recv().is_err());
                } else {
                    let frame = tokio::time::timeout(limit, messages.recv())
                        .await
                        .unwrap()
                        .unwrap();
                    assert_eq!(frame["ready"], true);
                    transport.kill(ClaudeProcessSignal::Sigkill).unwrap();
                }
                let code = tokio::time::timeout(limit, transport.exited())
                    .await
                    .unwrap()
                    .unwrap();
                #[cfg(unix)]
                assert_eq!(code, 128 + libc::SIGKILL);
                let observed = tokio::time::timeout(limit, exits.recv())
                    .await
                    .unwrap()
                    .unwrap();
                assert_eq!(observed.exit_code, code);
                assert!(failures.try_recv().is_err());
                transport.retire().await.unwrap();
            }
        })
        .await;
}

#[tokio::test]
async fn failed_exit_observation_does_not_poison_shared_waiters() {
    use garcon_base::panic_containment::test_fault;

    let _fault = test_fault::arm_once("claude.test.wait");
    let exit = shared_exit(
        Box::pin(async {
            test_fault::maybe_panic("claude.test.wait");
            Ok(0)
        }),
        Rc::new(RecordingLogger::default()),
    );
    let (first, second) = tokio::join!(exit.clone(), exit);
    assert_eq!(first, Err("Claude child exit observation panicked".into()));
    assert_eq!(second, first);
}

#[tokio::test]
async fn recognizes_malformed_and_oversized_frames_and_delivers_a_split_eof_frame() {
    LocalSet::new()
        .run_until(async {
            for (bytes, maximum, expected) in [
                (
                    b"{broken\n".as_slice(),
                    200,
                    "Claude CLI emitted malformed JSON",
                ),
                (
                    b"xxxxxxxxxxxxxxxx\n".as_slice(),
                    8,
                    "Claude CLI emitted an oversized JSON frame",
                ),
            ] {
                let (mut stdout, read) = tokio::io::duplex(64);
                let child = ClaudeSubprocess {
                    stdin: None,
                    stdout: Some(Box::pin(read)),
                    stderr: None,
                    exited: Box::pin(std::future::pending()),
                    pid: None,
                    kill: Rc::new(|_| Ok(())),
                };
                let (_transport, mut events) = transport(child, Rc::default(), Some(maximum));
                stdout.write_all(bytes).await.unwrap();
                stdout.shutdown().await.unwrap();
                assert_eq!(
                    events.failures.recv().await.unwrap(),
                    ClaudeTransportFailure {
                        kind: ClaudeTransportFailureKind::Stdout,
                        message: expected.to_owned()
                    }
                );
                assert!(events.eof.try_recv().is_err());
            }
            let (mut stdout, read) = tokio::io::duplex(1);
            let (exit, exited) = oneshot::channel();
            let child = ClaudeSubprocess {
                stdin: None,
                stdout: Some(Box::pin(read)),
                stderr: None,
                exited: Box::pin(async move { exited.await.unwrap() }),
                pid: None,
                kill: Rc::new(|_| Ok(())),
            };
            let (_transport, mut events) = transport(child, Rc::default(), None);
            stdout
                .write_all(b"\xef\xbb\xbf{\"text\":\"\xc3\xa9\"}")
                .await
                .unwrap();
            stdout.shutdown().await.unwrap();
            assert_eq!(
                events.messages.recv().await.unwrap().into_value(),
                json!({"text": "\u{e9}"})
            );
            assert_eq!(events.eof.recv().await, Some(()));
            exit.send(Ok(0)).unwrap();
            assert_eq!(events.exits.recv().await.unwrap().exit_code, 0);
        })
        .await;
}

struct BlockedInput {
    at_write: Option<oneshot::Sender<()>>,
    at_close: Option<oneshot::Sender<()>>,
}

impl AsyncWrite for BlockedInput {
    fn poll_write(
        mut self: Pin<&mut Self>,
        _cx: &mut Context<'_>,
        _bytes: &[u8],
    ) -> Poll<io::Result<usize>> {
        if let Some(at_write) = self.at_write.take() {
            let _ = at_write.send(());
        }
        Poll::Pending
    }
    fn poll_flush(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }
    fn poll_shutdown(mut self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        if let Some(at_close) = self.at_close.take() {
            let _ = at_close.send(());
        }
        Poll::Pending
    }
}

#[tokio::test(start_paused = true)]
async fn a_blocked_stdin_write_or_close_cannot_prevent_retirement_escalation() {
    LocalSet::new()
        .run_until(async {
            for block_write in [true, false] {
                let (write, writing) = oneshot::channel();
                let (close, mut closing) = oneshot::channel();
                let (exit, exited) = oneshot::channel();
                let exit = RefCell::new(Some(exit));
                let (signal, mut signals) = mpsc::unbounded_channel();
                let child = ClaudeSubprocess {
                    stdin: Some(Box::pin(BlockedInput {
                        at_write: Some(write),
                        at_close: Some(close),
                    })),
                    stdout: None,
                    stderr: None,
                    pid: None,
                    exited: Box::pin(async { exited.await.unwrap() }),
                    kill: Rc::new(move |sent| {
                        signal.send(sent).unwrap();
                        if sent == ClaudeProcessSignal::Sigkill {
                            exit.take().unwrap().send(Ok(137)).unwrap();
                        }
                        Ok(())
                    }),
                };
                let (transport, mut events) = transport(child, Rc::default(), None);
                let _writing = if block_write {
                    let pending = transport.write_line("synthetic".to_owned(), Default::default());
                    writing.await.unwrap();
                    Some(pending)
                } else {
                    None
                };
                let start = tokio::time::Instant::now();
                let retire = transport.retire();
                if !block_write {
                    (&mut closing).await.unwrap();
                }
                assert_eq!(signals.recv().await, Some(ClaudeProcessSignal::Sigterm));
                assert_eq!(tokio::time::Instant::now() - start, PROCESS_EXIT_GRACE);
                assert!(events.exits.try_recv().is_err());
                assert_eq!(signals.recv().await, Some(ClaudeProcessSignal::Sigkill));
                assert_eq!(
                    tokio::time::Instant::now() - start,
                    PROCESS_EXIT_GRACE + PROCESS_EXIT_TERM
                );
                retire.await.unwrap();
                assert_eq!(events.exits.recv().await.unwrap().exit_code, 137);
                assert!(signals.try_recv().is_err());
                if block_write {
                    assert!(closing.try_recv().is_err());
                }
            }
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn only_a_started_write_failure_kills_and_reports_before_returning() {
    LocalSet::new()
        .run_until(async {
            let child = ClaudeSubprocess {
                stdin: None,
                stdout: None,
                stderr: None,
                pid: None,
                exited: Box::pin(std::future::pending()),
                kill: Rc::new(|_| panic!("no write attempt began")),
            };
            let (no_stdin, _) = transport(child, Rc::default(), None);
            assert_eq!(
                no_stdin
                    .write_line(
                        "frame".to_owned(),
                        ClaudeWriteLineOptions {
                            kill_process_after_attempt_failure: true,
                            ..Default::default()
                        }
                    )
                    .await
                    .unwrap_err()
                    .to_string(),
                "Claude CLI process has no writable stdin"
            );
            let (write, writing) = oneshot::channel();
            let (signal, mut signals) = mpsc::unbounded_channel();
            let child = ClaudeSubprocess {
                stdin: Some(Box::pin(BlockedInput {
                    at_write: Some(write),
                    at_close: None,
                })),
                stdout: None,
                stderr: None,
                pid: None,
                exited: Box::pin(std::future::pending()),
                kill: Rc::new(move |value| {
                    signal.send(value).unwrap();
                    Ok(())
                }),
            };
            let (transport, mut events) = transport(child, Rc::default(), None);
            let pending = transport.write_line(
                "frame".to_owned(),
                ClaudeWriteLineOptions {
                    attempt_timeout: Some(Duration::from_secs(1)),
                    kill_process_after_attempt_failure: true,
                    ..Default::default()
                },
            );
            writing.await.unwrap();
            assert_eq!(
                pending.await.unwrap_err().to_string(),
                "Claude CLI stdin write timed out"
            );
            assert_eq!(signals.try_recv().unwrap(), ClaudeProcessSignal::Sigterm);
            assert!(transport.killed());
            assert_eq!(
                events.failures.try_recv().unwrap().kind,
                ClaudeTransportFailureKind::Write
            );
            assert_eq!(
                transport
                    .write_line("another-frame".to_owned(), Default::default())
                    .await
                    .unwrap_err()
                    .to_string(),
                "Claude CLI process is not writable"
            );
            assert!(events.failures.try_recv().is_err());
        })
        .await;
}

fn blank_process() -> ClaudeSubprocess {
    ClaudeSubprocess {
        stdin: None,
        stdout: None,
        stderr: None,
        pid: None,
        exited: Box::pin(std::future::pending()),
        kill: Rc::new(|_| panic!("the process must not be signalled")),
    }
}

#[tokio::test]
async fn fails_truncated_json_frames() {
    LocalSet::new()
        .run_until(async {
            let (mut output, read) = tokio::io::duplex(64);
            let (_transport, mut events) = transport(
                ClaudeSubprocess {
                    stdout: Some(Box::pin(read)),
                    ..blank_process()
                },
                Rc::default(),
                None,
            );
            output.write_all(b"{\"type\":\"partial\"").await.unwrap();
            output.shutdown().await.unwrap();
            assert_eq!(
                events.failures.recv().await.unwrap(),
                ClaudeTransportFailure {
                    kind: ClaudeTransportFailureKind::Stdout,
                    message: "Claude CLI emitted malformed JSON".into(),
                }
            );
            assert!(events.messages.try_recv().is_err());
            assert!(events.eof.try_recv().is_err());
        })
        .await;
}

#[tokio::test]
async fn accepts_replay_frames_above_the_sdk_default_within_garcon_attachment_limits() {
    LocalSet::new()
        .run_until(async {
            let (mut output, read) = tokio::io::duplex(4096);
            let (_transport, mut events) = transport(
                ClaudeSubprocess {
                    stdout: Some(Box::pin(read)),
                    ..blank_process()
                },
                Rc::default(),
                None,
            );
            let frame = json!({"type": "user", "content": "x".repeat(1024 * 1024 + 1)});
            output
                .write_all(format!("{frame}\n").as_bytes())
                .await
                .unwrap();
            output.shutdown().await.unwrap();
            assert_eq!(events.messages.recv().await.unwrap().into_value(), frame);
            assert_eq!(events.eof.recv().await, Some(()));
            assert!(events.failures.try_recv().is_err());
        })
        .await;
}

struct BrokenOutput(&'static str);

impl AsyncRead for BrokenOutput {
    fn poll_read(
        self: Pin<&mut Self>,
        _cx: &mut Context<'_>,
        _buf: &mut tokio::io::ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        Poll::Ready(Err(io::Error::other(self.0)))
    }
}

#[tokio::test]
async fn propagates_stdout_and_stderr_reader_failures_once() {
    LocalSet::new()
        .run_until(async {
            for (kind, message) in [
                (ClaudeTransportFailureKind::Stdout, "stdout exploded"),
                (ClaudeTransportFailureKind::Stderr, "stderr exploded"),
            ] {
                let mut process = ClaudeSubprocess {
                    exited: Box::pin(async { Ok(0) }),
                    ..blank_process()
                };
                let output = Some(Box::pin(BrokenOutput(message)) as ProcessOutput);
                if kind == ClaudeTransportFailureKind::Stdout {
                    process.stdout = output;
                } else {
                    process.stderr = output;
                }
                let (_transport, mut events) = transport(process, Rc::default(), None);
                assert_eq!(
                    events.failures.recv().await.unwrap(),
                    ClaudeTransportFailure {
                        kind,
                        message: message.into(),
                    }
                );
                events.exits.recv().await.unwrap();
                assert!(events.failures.try_recv().is_err());
            }
        })
        .await;
}

#[tokio::test]
async fn serializes_writes_through_backpressure_and_reports_write_failures() {
    LocalSet::new()
        .run_until(async {
            let (stdin, mut reader) = tokio::io::duplex(1);
            let (transport, mut events) = transport(
                ClaudeSubprocess {
                    stdin: Some(Box::pin(stdin)),
                    ..blank_process()
                },
                Rc::default(),
                None,
            );
            let (started, starting) = oneshot::channel();
            let first = transport.write_line(
                "1".into(),
                ClaudeWriteLineOptions {
                    before_write: Some(Box::new(move || {
                        started.send(()).unwrap();
                        Ok(())
                    })),
                    ..Default::default()
                },
            );
            let attempted = Rc::new(Cell::new(false));
            let second = transport.write_line(
                "2".into(),
                ClaudeWriteLineOptions {
                    before_write: Some(Box::new({
                        let attempted = attempted.clone();
                        move || {
                            attempted.set(true);
                            Ok(())
                        }
                    })),
                    ..Default::default()
                },
            );
            let third = transport.write_line("3".into(), Default::default());
            starting.await.unwrap();
            assert!(!attempted.get());
            let mut frames = [0; 6];
            reader.read_exact(&mut frames).await.unwrap();
            assert_eq!(&frames, b"1\n2\n3\n");
            first.await.unwrap();
            second.await.unwrap();
            third.await.unwrap();

            drop(reader);
            let error = transport
                .write_line("4".into(), Default::default())
                .await
                .unwrap_err();
            assert_eq!(
                events.failures.recv().await.unwrap(),
                ClaudeTransportFailure {
                    kind: ClaudeTransportFailureKind::Write,
                    message: error.to_string(),
                }
            );
        })
        .await;
}

#[derive(Default)]
struct WriteTrace {
    operations: Rc<RefCell<Vec<String>>>,
    flush_failure: bool,
}

impl AsyncWrite for WriteTrace {
    fn poll_write(
        self: Pin<&mut Self>,
        _: &mut Context<'_>,
        bytes: &[u8],
    ) -> Poll<io::Result<usize>> {
        let line = std::str::from_utf8(bytes).unwrap();
        self.operations
            .borrow_mut()
            .push(format!("write:{}", line.trim_end()));
        Poll::Ready(Ok(bytes.len()))
    }

    fn poll_flush(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.operations.borrow_mut().push("flush".into());
        Poll::Ready(if self.flush_failure {
            Err(io::Error::other("flush exploded"))
        } else {
            Ok(())
        })
    }

    fn poll_shutdown(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }
}

#[tokio::test]
async fn awaits_flush_failures_and_reports_them_through_the_transport() {
    LocalSet::new()
        .run_until(async {
            let stdin = WriteTrace {
                flush_failure: true,
                ..Default::default()
            };
            let operations = stdin.operations.clone();
            let (transport, mut events) = transport(
                ClaudeSubprocess {
                    stdin: Some(Box::pin(stdin)),
                    ..blank_process()
                },
                Rc::default(),
                None,
            );
            let error = transport
                .write_line("1".into(), Default::default())
                .await
                .unwrap_err();
            assert_eq!(error.to_string(), "flush exploded");
            assert_eq!(*operations.borrow(), ["write:1", "flush"]);
            assert_eq!(
                events.failures.recv().await.unwrap(),
                ClaudeTransportFailure {
                    kind: ClaudeTransportFailureKind::Write,
                    message: "flush exploded".into(),
                }
            );
        })
        .await;
}

#[tokio::test]
async fn marks_the_native_attempt_immediately_before_write_and_preserves_fifo_hooks() {
    LocalSet::new()
        .run_until(async {
            let stdin = WriteTrace::default();
            let operations = stdin.operations.clone();
            let (transport, _) = transport(
                ClaudeSubprocess {
                    stdin: Some(Box::pin(stdin)),
                    ..blank_process()
                },
                Rc::default(),
                None,
            );
            let writes = (1..=2)
                .map(|index| {
                    transport.write_line(
                        index.to_string(),
                        ClaudeWriteLineOptions {
                            before_write: Some(Box::new({
                                let operations = operations.clone();
                                move || {
                                    operations.borrow_mut().push(format!("attempt:{index}"));
                                    Ok(())
                                }
                            })),
                            ..Default::default()
                        },
                    )
                })
                .collect::<Vec<_>>();
            futures::future::try_join_all(writes).await.unwrap();
            assert_eq!(
                *operations.borrow(),
                [
                    "attempt:1",
                    "write:1",
                    "flush",
                    "attempt:2",
                    "write:2",
                    "flush"
                ]
            );
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn failure_callback_can_retire_reentrantly_and_share_the_same_attempt() {
    LocalSet::new()
        .run_until(async {
            let owner = Rc::new(RefCell::new(None::<ClaudeProcessTransport>));
            let observed = Rc::new(RefCell::new(None));
            let calls = Rc::new(Cell::new(0));
            let transport = ClaudeProcessTransport::new(ClaudeProcessTransportOptions {
                process: ClaudeSubprocess {
                    exited: Box::pin(async { Ok(0) }),
                    ..blank_process()
                },
                logger: Rc::new(RecordingLogger::default()),
                session_id: "synthetic-session".into(),
                on_message: Rc::new(|_| {}),
                on_failure: Rc::new({
                    let owner = owner.clone();
                    let observed = observed.clone();
                    let calls = calls.clone();
                    move |_| {
                        calls.set(calls.get() + 1);
                        let Some(transport) = owner.take() else {
                            return;
                        };
                        observed.replace(Some(transport.retire()));
                        transport
                            .0
                            .report_failure(ClaudeTransportFailureKind::Stderr, "nested".into());
                    }
                }),
                on_eof: Rc::new(|| {}),
                on_exit: Rc::new(|_| {}),
                max_stdout_frame_bytes: None,
            });
            owner.replace(Some(transport.clone()));
            transport
                .0
                .report_failure(ClaudeTransportFailureKind::Write, "first".into());
            assert_eq!(calls.get(), 1);
            let first = observed
                .take()
                .expect("failure callback initiated retirement");
            let second = transport.retire();
            assert!(first.ptr_eq(&second), "retirement must be shared");
            first.await.unwrap();
            second.await.unwrap();
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn closes_stdin_and_awaits_natural_exit_during_retirement() {
    LocalSet::new()
        .run_until(async {
            let (stdin, mut reader) = tokio::io::duplex(64);
            let (exit, exited) = oneshot::channel();
            let (transport, mut events) = transport(
                ClaudeSubprocess {
                    stdin: Some(Box::pin(stdin)),
                    exited: Box::pin(async move { exited.await.unwrap() }),
                    ..blank_process()
                },
                Rc::default(),
                None,
            );
            let retiring = tokio::task::spawn_local(transport.retire());
            assert_eq!(reader.read(&mut [0; 1]).await.unwrap(), 0);
            assert!(!retiring.is_finished());
            exit.send(Ok(0)).unwrap();
            retiring.await.unwrap().unwrap();
            assert_eq!(events.exits.recv().await.unwrap().exit_code, 0);
            assert!(!transport.killed());
        })
        .await;
}

#[tokio::test]
async fn kills_before_reporting_a_strict_attempted_write_failure() {
    LocalSet::new()
        .run_until(async {
            let (stdin, reader) = tokio::io::duplex(1);
            drop(reader);
            let signals = Rc::new(RefCell::new(Vec::new()));
            let observed = Rc::new(RefCell::new(Vec::new()));
            let transport = ClaudeProcessTransport::new(ClaudeProcessTransportOptions {
                process: ClaudeSubprocess {
                    stdin: Some(Box::pin(stdin)),
                    kill: Rc::new({
                        let signals = signals.clone();
                        move |signal| {
                            signals.borrow_mut().push(signal);
                            Ok(())
                        }
                    }),
                    ..blank_process()
                },
                logger: Rc::new(RecordingLogger::default()),
                session_id: "synthetic-session".into(),
                on_message: Rc::new(|_| {}),
                on_failure: Rc::new({
                    let signals = signals.clone();
                    let observed = observed.clone();
                    move |failure| {
                        observed
                            .borrow_mut()
                            .push((failure.kind, signals.borrow().clone()))
                    }
                }),
                on_eof: Rc::new(|| {}),
                on_exit: Rc::new(|_| {}),
                max_stdout_frame_bytes: None,
            });
            transport
                .write_line(
                    "1".into(),
                    ClaudeWriteLineOptions {
                        kill_process_after_attempt_failure: true,
                        ..Default::default()
                    },
                )
                .await
                .unwrap_err();
            assert_eq!(
                *observed.borrow(),
                [(
                    ClaudeTransportFailureKind::Write,
                    vec![ClaudeProcessSignal::Sigterm]
                )]
            );
            assert_eq!(*signals.borrow(), [ClaudeProcessSignal::Sigterm]);
        })
        .await;
}

#[cfg(unix)]
mod owned_grandchild {
    use garcon_agents_common::test_support::{GrandchildTerm, OwnedGrandchild};
    use tokio::io::{AsyncBufReadExt, BufReader};

    use super::*;

    const LIMIT: Duration = Duration::from_secs(10);

    async fn spawn_leader(
        grandchild: &OwnedGrandchild,
        term: GrandchildTerm,
        then: &str,
    ) -> ClaudeSubprocess {
        let process = spawn_claude_subprocess(ClaudeProcessOptions {
            proxy: Default::default(),
            executable: "sh".into(),
            arguments: vec!["-c".into(), grandchild.script(term, then).into()],
            cwd: grandchild.directory().to_owned(),
            environment: std::env::vars_os().collect(),
        })
        .await
        .unwrap();
        grandchild.assert_running().await;
        process
    }

    #[tokio::test]
    async fn retirement_sweeps_a_term_ignoring_grandchild() {
        LocalSet::new()
            .run_until(async {
                let grandchild = OwnedGrandchild::default();
                let process =
                    spawn_leader(&grandchild, GrandchildTerm::Ignore, "cat > /dev/null").await;
                let (transport, _events) =
                    transport(process, Rc::new(RecordingLogger::default()), None);
                tokio::time::timeout(LIMIT, transport.retire())
                    .await
                    .expect("a grandchild held the retirement open")
                    .unwrap();
                grandchild.assert_gone().await;
            })
            .await;
    }

    #[tokio::test]
    async fn sigterm_reaches_the_leader_and_sigkill_its_group() {
        let grandchild = OwnedGrandchild::default();
        let mut process = spawn_leader(
            &grandchild,
            GrandchildTerm::Default,
            r#"trap 'echo received' TERM; echo ready; wait "$!" || wait "$!""#,
        )
        .await;
        let mut stdout = BufReader::new(process.stdout.take().unwrap());
        let mut ready = String::new();
        tokio::time::timeout(LIMIT, stdout.read_line(&mut ready))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(ready, "ready\n");
        (process.kill)(ClaudeProcessSignal::Sigterm).unwrap();
        let mut received = String::new();
        tokio::time::timeout(LIMIT, stdout.read_line(&mut received))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(received, "received\n");
        grandchild.assert_running().await;
        assert!(futures::poll!(&mut process.exited).is_pending());
        (process.kill)(ClaudeProcessSignal::Sigkill).unwrap();
        let code = tokio::time::timeout(LIMIT, process.exited)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(code, 128 + libc::SIGKILL);
        grandchild.assert_gone().await;
    }

    #[tokio::test]
    async fn dropping_an_unobserved_process_kills_its_group() {
        let grandchild = OwnedGrandchild::default();
        let process = spawn_leader(&grandchild, GrandchildTerm::Ignore, "exec sleep 30").await;
        drop(process);
        grandchild.assert_gone().await;
    }
}
