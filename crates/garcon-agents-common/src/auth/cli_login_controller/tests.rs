use std::cell::Cell;

use super::*;
use garcon_test_doubles::RecordingLogger;

use garcon_cases::{CaseError, replay, text};
use tokio::io::{AsyncBufReadExt, BufReader, DuplexStream};
use tokio::{sync::Notify, task::LocalSet};

#[test]
fn only_a_pending_login_accepts_a_retry_response() {
    let session = LoginSession::new("synthetic-login".into());
    let check = |pending, retry: Option<&str>| {
        assert_eq!(session.is_completion_pending(), pending);
        let AgentAuthLoginStatus::Running {
            completion_pending,
            retryable_error,
            ..
        } = session.running_status()
        else {
            panic!("expected an active login");
        };
        assert_eq!(
            (completion_pending, retryable_error.as_deref()),
            (pending, retry)
        );
    };
    session.reopen_completion("unsolicited".into());
    check(false, None);
    session.reject_code("invalid".into());
    check(false, Some("invalid"));
    session.begin_completion();
    check(true, None);
    session.reopen_completion("retry".into());
    session.reopen_completion("duplicate".into());
    check(false, Some("retry"));
    session.begin_completion();
    check(true, None);
}

#[test]
fn reads_device_codes_on_any_ecmascript_line() {
    assert_eq!(
        parse_device_auth(
            "visit https://a.b/c\u{85}d\u{FEFF}\u{2028}\u{3000}WXYZ-0000\u{FEFF}\nmore"
        ),
        Some(AgentDeviceAuthInfo {
            url: "https://a.b/c\u{85}d".into(),
            code: Some("WXYZ-0000".into()),
            needs_code: None,
        })
    );
    assert_eq!(parse_device_auth("https://a.b\nWXYZ-0000\n"), None);
}

fn sync_command(
    command: impl Fn() -> ExecutorResult<CliLoginCommand> + 'static,
) -> Rc<ResolveLoginCommand> {
    Rc::new(move || Box::pin(std::future::ready(command())))
}

fn options(logger: Rc<RecordingLogger>) -> CliLoginControllerOptions {
    let mut opts = CliLoginControllerOptions::new(
        || {
            Ok(CliLoginCommand {
                executable: "synthetic-cli".into(),
                args: vec!["login".into()],
            })
        },
        CliLoginMode::BrowserCode,
        logger,
    );
    let sequence = Cell::new(0);
    opts.new_session_id = Rc::new(move || {
        sequence.set(sequence.get() + 1);
        format!("synthetic-attempt-{}", sequence.get())
    });
    opts
}

struct Fixture {
    input: BufReader<DuplexStream>,
    stdout: DuplexStream,
    stderr: DuplexStream,
    exit: Rc<RefCell<Option<oneshot::Sender<i32>>>>,
    kills: Rc<Cell<usize>>,
}

fn fixture() -> (Fixture, CliLoginProcess) {
    let (input, stdin) = tokio::io::duplex(4096);
    let (stdout, stdout_reader) = tokio::io::duplex(4096);
    let (stderr, stderr_reader) = tokio::io::duplex(4096);
    let (exit, exited) = oneshot::channel();
    let exit = Rc::new(RefCell::new(Some(exit)));
    let kills = Rc::new(Cell::new(0));
    let kill_count = kills.clone();
    let kill = Rc::new(move || {
        kill_count.set(kill_count.get() + 1);
        Ok(())
    });
    (
        Fixture {
            input: BufReader::new(input),
            stdout,
            stderr,
            exit,
            kills,
        },
        CliLoginProcess {
            stdin: Some(Box::pin(stdin)),
            stdout: Some(Box::pin(stdout_reader)),
            stderr: Some(Box::pin(stderr_reader)),
            exited: Box::pin(async move { exited.await.map_err(io::Error::other) }),
            kill,
        },
    )
}

fn fake_controller(
    process: CliLoginProcess,
    mut opts: CliLoginControllerOptions,
) -> CliLoginController {
    let process = RefCell::new(Some(process));
    opts.spawn_process = Some(Rc::new(move |_, _| {
        process
            .take()
            .ok_or_else(|| io::Error::other("process already used"))
    }));
    CliLoginController::new(opts)
}

const URL_LINE: &[u8] = b"Open https://auth.example/login\n";

#[tokio::test]
async fn dropping_launch_during_command_resolution_releases_the_login_slot() {
    LocalSet::new()
        .run_until(async {
            let (mut fixture, process) = fixture();
            let first = Cell::new(true);
            let mut opts = options(Rc::new(RecordingLogger::default()));
            opts.command = Rc::new(move || {
                let held = first.replace(false);
                Box::pin(async move {
                    if held {
                        std::future::pending::<()>().await;
                    }
                    Ok(CliLoginCommand {
                        executable: "synthetic-cli".into(),
                        args: vec!["login".into()],
                    })
                })
            });
            let controller = fake_controller(process, opts);
            let mut launching = Box::pin(controller.launch());
            assert!(futures::poll!(&mut launching).is_pending());
            assert!(matches!(
                controller.status(None),
                AgentAuthLoginStatus::Running { .. }
            ));

            drop(launching);
            assert!(matches!(
                controller.status(None),
                AgentAuthLoginStatus::Idle { .. }
            ));
            assert!(matches!(
                controller.status(Some("synthetic-attempt-1")),
                AgentAuthLoginStatus::Failed { error, .. } if error == SESSION_FAILED_ERROR
            ));

            fixture.stdout.write_all(URL_LINE).await.unwrap();
            let retry = controller.launch().await.unwrap();
            assert!(retry.launched && !retry.already_running);
            assert_eq!(retry.session_id, "synthetic-attempt-2");
            fixture.exit.borrow_mut().take().unwrap().send(0).unwrap();
            controller.stop().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn dropping_launch_after_spawn_terminates_the_login_process() {
    LocalSet::new()
        .run_until(async {
            let (fixture, process) = fixture();
            let controller = fake_controller(process, options(Rc::new(RecordingLogger::default())));
            let mut launching = Box::pin(controller.launch());
            assert!(futures::poll!(&mut launching).is_pending());
            assert_eq!(fixture.kills.get(), 0);

            drop(launching);
            assert_eq!(fixture.kills.get(), 1);
            assert!(matches!(
                controller.status(None),
                AgentAuthLoginStatus::Idle { .. }
            ));
            fixture.exit.borrow_mut().take().unwrap().send(0).unwrap();
            controller.stop().await.unwrap();
        })
        .await;
}

#[test]
fn recorded_login_parsers_match() {
    replay(
        concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/cases/cli-login-controller"
        ),
        |function, args| {
            let raw = text(function, args.first())?.expect("recorded string");
            let parsed = match function {
                "parseBrowserAuth" => browser_auth_from_stripped(&strip_ansi(raw)),
                "parseDeviceAuth" => parse_device_auth(raw),
                "new CliLoginSessionError" => {
                    let error = CliLoginSessionError::new(raw);
                    return Ok(serde_json::json!({
                        "$": "error", "name": "CliLoginSessionError", "message": error.0.message,
                        "properties": {
                            "code": error.0.code.as_str(), "retryable": error.0.retryable,
                        },
                    }));
                }
                _ => return Err(CaseError::unhandled(function)),
            };
            Ok(garcon_js::json::from_slice(&serde_json::to_vec(&parsed).unwrap()).unwrap())
        },
    );
}

#[tokio::test]
async fn propagates_lazy_command_and_environment_read_failures_in_both_login_modes() {
    use crate::environment::read_environment::read_environment;
    use garcon_interface::host::AgentEnvironmentReader;

    #[derive(Debug, thiserror::Error)]
    #[error("Synthetic read failure: {0}")]
    struct ReadFailure(&'static str);

    struct Reader {
        calls: RefCell<Vec<String>>,
        fail: &'static str,
    }

    impl AgentEnvironmentReader for Reader {
        fn get(&self, name: &str) -> ExecutorResult<Option<String>> {
            self.calls.borrow_mut().push(name.to_owned());
            if name == self.fail {
                return Err(ReadFailure(self.fail).into());
            }
            Ok(Some("synthetic".into()))
        }
    }

    LocalSet::new()
        .run_until(async {
            for (mode, mode_name) in [
                (CliLoginMode::BrowserCode, "browser-code"),
                (CliLoginMode::DeviceCode, "device-code"),
            ] {
                for fail in ["CLI_BINARY", "CLI_HOME"] {
                    let reader = Rc::new(Reader {
                        calls: RefCell::default(),
                        fail,
                    });
                    let mut opts = options(Rc::new(RecordingLogger::default()));
                    opts.mode = mode;
                    opts.command = sync_command({
                        let reader = reader.clone();
                        move || {
                            Ok(CliLoginCommand {
                                executable: read_environment(reader.as_ref(), "CLI_BINARY")?
                                    .unwrap()
                                    .into(),
                                args: vec!["login".into()],
                            })
                        }
                    });
                    opts.environment = Some(Rc::new({
                        let reader = reader.clone();
                        move || {
                            Ok(IndexMap::from([(
                                "CLI_HOME".into(),
                                read_environment(reader.as_ref(), "CLI_HOME")?
                                    .unwrap()
                                    .into(),
                            )]))
                        }
                    }));
                    opts.spawn_process =
                        Some(Rc::new(|_, _| panic!("unexpected browser login spawn")));
                    opts.spawn_pty = Some(Rc::new(|_, _| panic!("unexpected device login spawn")));
                    let controller = CliLoginController::new(opts);
                    assert!(reader.calls.borrow().is_empty());
                    let error = controller.launch().await.unwrap_err();
                    assert_eq!(error.downcast_ref::<ReadFailure>().unwrap().0, fail);
                    let idle = controller.status(None);
                    let terminal = controller.status(Some("synthetic-attempt-1"));
                    let AgentAuthLoginStatus::Failed {
                        running,
                        error: terminal_error,
                        ..
                    } = terminal
                    else {
                        panic!("expected failed terminal state");
                    };
                    let actual = serde_json::to_vec(&serde_json::json!({
                        "error": error.to_string(),
                        "calls": reader.calls.borrow().as_slice(),
                        "idle": idle,
                        "terminal": {"state":"failed", "running":running, "error":terminal_error},
                    }))
                    .unwrap();
                    controller.stop().await.unwrap();
                    let calls = if fail == "CLI_BINARY" {
                        &["CLI_BINARY"][..]
                    } else {
                        &["CLI_BINARY", "CLI_HOME"][..]
                    };
                    let expected = serde_json::json!({
                        "error": format!("Synthetic read failure: {fail}"),
                        "calls": calls,
                        "idle": {"state": "idle", "running": false},
                        "terminal": {"state": "failed", "running": false, "error": "Sign-in failed. Start a new sign-in attempt."},
                    });
                    assert_eq!(actual, serde_json::to_vec(&expected).unwrap(), "{mode_name}");
                }
            }
        })
        .await;
}

#[tokio::test]
async fn owns_one_session_per_controller_and_keeps_stdin_open_while_rejecting_duplicate_completion()
{
    LocalSet::new()
        .run_until(async {
            let (mut fixture, process) = fixture();
            let (succeeded, settled) = oneshot::channel();
            let succeeded = RefCell::new(Some(succeeded));
            let mut opts = options(Rc::new(RecordingLogger::default()));
            opts.on_succeeded = Some(Rc::new(move || {
                let _ = succeeded.take().unwrap().send(());
            }));
            let controller = fake_controller(process, opts);
            fixture.stdout.write_all(URL_LINE).await.unwrap();
            let launch = controller.launch().await.unwrap();
            let newer = controller.launch().await.unwrap();
            assert_eq!(newer.session_id, launch.session_id);
            assert!(newer.already_running && !newer.launched);
            let id = &launch.session_id;
            assert!(
                controller
                    .complete(id, " callback-code ")
                    .await
                    .unwrap()
                    .submitted
            );
            let mut line = String::new();
            fixture.input.read_line(&mut line).await.unwrap();
            assert_eq!(line, "callback-code\n");
            let err = controller.complete(id, "second-code").await.unwrap_err();
            assert_eq!(err.to_string(), "Auth login completion is already pending");
            assert!(matches!(
                controller.status(Some(id)),
                AgentAuthLoginStatus::Running {
                    completion_pending: true,
                    ..
                }
            ));
            fixture.stdout.shutdown().await.unwrap();
            fixture.stderr.shutdown().await.unwrap();
            fixture.exit.take().unwrap().send(0).unwrap();
            settled.await.unwrap();
            assert!(matches!(
                controller.status(Some(id)),
                AgentAuthLoginStatus::Succeeded { .. }
            ));
            controller.stop().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn validates_codes_before_writing_and_retains_a_safe_retry_error() {
    LocalSet::new().run_until(async {
        let (mut fixture, process) = fixture();
        let log = Rc::new(RecordingLogger::default());
        let mut opts = options(log.clone());
        opts.validate_code = Some(Rc::new(|code| (!code.contains('#')).then(|| "Full code required.".to_owned())));
        let controller = fake_controller(process, opts);
        fixture.stdout.write_all(URL_LINE).await.unwrap();
        let id = controller.launch().await.unwrap().session_id;
        let err = controller.complete(&id, "synthetic-secret").await.unwrap_err();
        let err = err.downcast_ref::<AgentIntegrationError>().unwrap();
        assert_eq!(err.code, AgentIntegrationErrorCode::AUTH_LOGIN_CODE_INVALID);
        assert_eq!(err.message, "Full code required.");
        assert!(err.retryable);
        assert!(futures::poll!(Box::pin(fixture.input.fill_buf())).is_pending());
        assert!(matches!(controller.status(Some(&id)), AgentAuthLoginStatus::Running { completion_pending: false, retryable_error: Some(error), .. } if error == "Full code required."));
        controller.complete(&id, "full#code").await.unwrap();
        let mut written = String::new();
        fixture.input.read_line(&mut written).await.unwrap();
        assert_eq!(written, "full#code\n");
        let mut stop = std::pin::pin!(controller.stop().into_future());
        assert!(futures::poll!(&mut stop).is_pending());
        fixture.exit.take().unwrap().send(0).unwrap();
        stop.await.unwrap();
    }).await;
}

#[tokio::test]
async fn retires_uncertain_writes_instead_of_reusing_possibly_submitted_input() {
    use std::{
        pin::Pin,
        task::{Context, Poll},
    };
    use tokio::io::AsyncWrite;
    struct UncertainWrite;
    impl AsyncWrite for UncertainWrite {
        fn poll_write(
            self: Pin<&mut Self>,
            _: &mut Context<'_>,
            _: &[u8],
        ) -> Poll<io::Result<usize>> {
            Poll::Ready(Err(io::Error::other("synthetic-secret-in-write-error")))
        }
        fn poll_flush(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
            Poll::Ready(Ok(()))
        }
        fn poll_shutdown(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
            Poll::Ready(Ok(()))
        }
    }

    LocalSet::new().run_until(async {
        for broken_pipe in [true, false] {
            let (fixture, mut process) = fixture();
            let log = Rc::new(RecordingLogger::default());
            if !broken_pipe {
                process.stdin = Some(Box::pin(UncertainWrite));
            }
            let controller = fake_controller(process, options(log.clone()));
            let Fixture { input, mut stdout, kills, .. } = fixture;
            stdout.write_all(URL_LINE).await.unwrap();
            let id = controller.launch().await.unwrap().session_id;
            drop(input);
            assert_eq!(controller.complete(&id, "full#code").await.unwrap_err().to_string(), SESSION_FAILED_ERROR);
            assert!(matches!(controller.status(Some(&id)), AgentAuthLoginStatus::Failed { error, .. } if error == SESSION_FAILED_ERROR));
            assert_eq!(kills.get(), 1);
            assert!(!log.diagnostics().contains("synthetic-secret"));
        }
    }).await;
}

#[tokio::test]
async fn continues_draining_separate_stdout_stderr_and_accepts_a_retry_after_a_chunked_rejection() {
    LocalSet::new().run_until(tokio::time::timeout(Duration::from_secs(10), async {
        let (mut fixture, process) = fixture();
        let mut opts = options(Rc::new(RecordingLogger::default()));
        let rejected = Rc::new(Notify::new());
        let succeeded = Rc::new(Notify::new());
        opts.parse_output_error = Some(Rc::new({
            let rejected = rejected.clone();
            move |line| (line == "Invalid synthetic code.").then(|| {
                rejected.notify_one();
                CliLoginOutputError {
                    retryable: true,
                    message: "Copy the full code and try again.".to_owned(),
                }
            })
        }));
        opts.on_succeeded = Some(Rc::new({
            let succeeded = succeeded.clone();
            move || succeeded.notify_one()
        }));
        let controller = fake_controller(process, opts);
        fixture.stdout.write_all(b"Open https://auth.example/").await.unwrap();
        fixture.stderr.write_all(b"separate output\n").await.unwrap();
        fixture.stdout.write_all(b"login?complete=url\n").await.unwrap();
        let launched = controller.launch().await.unwrap();
        assert_eq!(launched.device_auth.unwrap().url, "https://auth.example/login?complete=url");
        let id = launched.session_id;
        controller.complete(&id, "partial").await.unwrap();
        fixture.stderr.write_all(&vec![b'x'; 100_000]).await.unwrap();
        fixture.stderr.write_all(b"\nInvalid synthetic ").await.unwrap();
        fixture.stdout.write_all(b"unrelated stdout\n").await.unwrap();
        fixture.stderr.write_all(b"code.\n").await.unwrap();
        rejected.notified().await;
        assert!(matches!(controller.status(Some(&id)), AgentAuthLoginStatus::Running { completion_pending: false, retryable_error: Some(error), .. } if error == "Copy the full code and try again."));
        controller.complete(&id, "complete#suffix").await.unwrap();
        let mut writes = String::new();
        fixture.input.read_line(&mut writes).await.unwrap();
        fixture.input.read_line(&mut writes).await.unwrap();
        assert_eq!(writes, "partial\ncomplete#suffix\n");
        assert!(futures::poll!(Box::pin(fixture.input.fill_buf())).is_pending());
        assert!(matches!(controller.status(Some(&id)), AgentAuthLoginStatus::Running { retryable_error: None, .. }));
        fixture.exit.take().unwrap().send(0).unwrap();
        fixture.stdout.shutdown().await.unwrap();
        fixture.stderr.shutdown().await.unwrap();
        succeeded.notified().await;
        assert!(matches!(controller.status(Some(&id)), AgentAuthLoginStatus::Succeeded { .. }));
    })).await.unwrap();
}

#[tokio::test]
async fn drains_real_process_pipes_after_the_url_and_retries_without_closing_stdin() {
    LocalSet::new().run_until(async {
        let (rejected, wait_rejected) = oneshot::channel();
        let rejected = RefCell::new(Some(rejected));
        let (succeeded, wait_succeeded) = oneshot::channel();
        let succeeded = RefCell::new(Some(succeeded));
        let mut opts = options(Rc::new(RecordingLogger::default()));
        opts.command = sync_command(|| Ok(CliLoginCommand { executable: "bun".into(), args: vec!["-e".into(), r#"
            const { createInterface } = require('node:readline');
            process.stdout.write('Open https://auth.example/');
            process.stderr.write('other stream\n');
            process.stdout.write('login?complete=url\n');
            createInterface({ input: process.stdin }).on('line', (code) => {
              if (!code.includes('#')) {
                process.stderr.write('x'.repeat(100_000) + '\nSynthetic code ');
                process.stdout.write('other line\n');
                process.stderr.write('rejected.\n');
              } else process.stderr.write('x'.repeat(2 * 1024 * 1024) + '\n', () => process.exit(0));
            });
        "#.into()] }));
        opts.parse_output_error = Some(Rc::new(move |line| (line == "Synthetic code rejected.").then(|| {
            let _ = rejected.take().unwrap().send(());
            CliLoginOutputError { retryable: true, message: "Copy the full code.".into() }
        })));
        opts.on_succeeded = Some(Rc::new(move || { let _ = succeeded.take().unwrap().send(()); }));
        let controller = CliLoginController::new(opts);
        let launch = controller.launch().await.unwrap();
        assert_eq!(launch.device_auth.unwrap().url, "https://auth.example/login?complete=url");
        controller.complete(&launch.session_id, "partial").await.unwrap();
        tokio::time::timeout(Duration::from_secs(5), wait_rejected).await.unwrap().unwrap();
        assert!(matches!(controller.status(Some(&launch.session_id)), AgentAuthLoginStatus::Running { completion_pending: false, retryable_error: Some(error), .. } if error == "Copy the full code."));
        controller.complete(&launch.session_id, "complete#suffix").await.unwrap();
        tokio::time::timeout(Duration::from_secs(5), wait_succeeded).await.unwrap().unwrap();
        assert!(matches!(controller.status(Some(&launch.session_id)), AgentAuthLoginStatus::Succeeded { .. }));
        controller.stop().await.unwrap();
    }).await;
}

#[tokio::test(start_paused = true)]
async fn expires_and_kills_a_pending_process_preserving_timeout_despite_its_later_exit() {
    LocalSet::new().run_until(async {
        let (mut fixture, process) = fixture();
        let mut opts = options(Rc::new(RecordingLogger::default()));
        opts.session_timeout = Duration::from_secs(1);
        opts.terminal_status_ttl = Duration::from_secs(1);
        let controller = fake_controller(process, opts);
        fixture.stdout.write_all(URL_LINE).await.unwrap();
        let id = controller.launch().await.unwrap().session_id;
        tokio::time::advance(Duration::from_secs(1)).await;
        tokio::task::yield_now().await;
        assert_eq!(fixture.kills.get(), 1);
        fixture.exit.take().unwrap().send(0).unwrap();
        fixture.stdout.shutdown().await.unwrap();
        fixture.stderr.shutdown().await.unwrap();
        tokio::task::yield_now().await;
        assert!(matches!(controller.status(Some(&id)), AgentAuthLoginStatus::Failed { error, .. } if error == SESSION_EXPIRED_ERROR));
        assert_eq!(controller.complete(&id, "synthetic-code").await.unwrap_err().to_string(), "No matching pending auth login");
        tokio::time::advance(Duration::from_secs(1)).await;
        tokio::task::yield_now().await;
        assert!(matches!(controller.status(Some(&id)), AgentAuthLoginStatus::Failed { error, .. } if error == SESSION_UNAVAILABLE_ERROR));
    }).await;
}

#[tokio::test]
async fn parses_device_codes_and_kills_active_processes_during_stop() {
    LocalSet::new()
        .run_until(async {
            let mut opts = options(Rc::new(RecordingLogger::default()));
            opts.mode = CliLoginMode::DeviceCode;
            let (events, receive) = mpsc::unbounded_channel();
            events
                .send(CliLoginPtyEvent::Data(
                    "Visit https://auth.example/device\n  WXYZ-1234\n".into(),
                ))
                .unwrap();
            let kills = Rc::new(Cell::new(0));
            let kill_count = kills.clone();
            let (exit, exited) = oneshot::channel();
            let pty = RefCell::new(Some(CliLoginPty {
                events: receive,
                exited: Box::pin(async move { exited.await.map_err(io::Error::other) }),
                kill: Rc::new(move || {
                    kill_count.set(kill_count.get() + 1);
                    Ok(())
                }),
            }));
            opts.spawn_pty = Some(Rc::new(move |_, _| {
                let pty = pty.take().unwrap();
                Box::pin(async { Ok(pty) })
            }));
            let controller = CliLoginController::new(opts);
            let launched = controller.launch().await.unwrap();
            assert_eq!(
                launched.device_auth.unwrap().code.as_deref(),
                Some("WXYZ-1234")
            );
            assert!(matches!(
                controller.status(None),
                AgentAuthLoginStatus::Running {
                    completion_pending: false,
                    ..
                }
            ));
            let mut stopping = std::pin::pin!(controller.stop().into_future());
            assert_eq!(kills.get(), 1);
            assert!(futures::poll!(&mut stopping).is_pending());
            exit.send(0).unwrap();
            stopping.await.unwrap();
            drop(events);
        })
        .await;
}

#[tokio::test]
async fn stop_drains_a_pty_spawn_already_in_progress() {
    LocalSet::new()
        .run_until(async {
            let mut opts = options(Rc::new(RecordingLogger::default()));
            opts.mode = CliLoginMode::DeviceCode;
            let (spawn, pending) = oneshot::channel();
            let (exit, exited) = oneshot::channel();
            let (_output, events) = mpsc::unbounded_channel();
            let kills = Rc::new(Cell::new(0));
            let pty = CliLoginPty {
                events,
                exited: Box::pin(async move { exited.await.map_err(io::Error::other) }),
                kill: Rc::new({
                    let kills = kills.clone();
                    move || {
                        kills.set(kills.get() + 1);
                        Ok(())
                    }
                }),
            };
            opts.spawn_pty = Some(Rc::new({
                let setup = RefCell::new(Some((pending, pty)));
                move |_, _| {
                    let (pending, pty) = setup.take().unwrap();
                    Box::pin(async move {
                        pending.await.unwrap();
                        Ok(pty)
                    })
                }
            }));
            let controller = CliLoginController::new(opts);
            let mut launch = std::pin::pin!(controller.launch());
            assert!(futures::poll!(&mut launch).is_pending());
            let mut stop = std::pin::pin!(controller.stop().into_future());
            assert!(futures::poll!(&mut stop).is_pending());
            assert_eq!(kills.get(), 0);

            spawn.send(()).unwrap();
            assert_eq!(launch.await.unwrap_err().to_string(), SESSION_EXPIRED_ERROR);
            assert_eq!(kills.get(), 1);
            assert!(futures::poll!(&mut stop).is_pending());
            exit.send(0).unwrap();
            stop.await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn stop_reports_lost_browser_login_exit_after_draining_the_other_process() {
    LocalSet::new()
        .run_until(async {
            let (mut fixture, process) = fixture();
            let controller = fake_controller(process, options(Rc::new(RecordingLogger::default())));
            fixture.stdout.write_all(URL_LINE).await.unwrap();
            let launched = controller.launch().await.unwrap();
            let (reap_peer, peer) = oneshot::channel();
            drop(controller.0.observe_process_exit(
                "previous login".into(),
                Box::pin(async { peer.await.map_err(io::Error::other) }),
            ));

            let stop = controller.stop().into_future();
            tokio::pin!(stop);
            assert_eq!(fixture.kills.get(), 1);
            drop(fixture.exit.take());
            tokio::time::timeout(Duration::from_secs(2), async {
                while controller.0.unconfirmed_exits.borrow().is_empty() {
                    tokio::task::yield_now().await;
                }
            })
            .await
            .expect("the lost observer did not report its failure");
            assert!(futures::poll!(stop.as_mut()).is_pending());
            reap_peer.send(0).unwrap();

            let error = tokio::time::timeout(Duration::from_secs(2), stop)
                .await
                .expect("the lost observer blocked shutdown after the other exit")
                .unwrap_err();
            assert_eq!(
                error.keys(),
                [format!("browser login {}", launched.session_id)]
            );
            assert_eq!(
                controller.launch().await.unwrap_err().to_string(),
                SESSION_UNAVAILABLE_ERROR
            );
        })
        .await;
}

#[cfg(unix)]
#[tokio::test]
async fn stop_kills_and_reaps_a_browser_login_that_ignores_term() {
    use crate::lifecycle::process_exit_fence::DEFAULT_TIMINGS;
    use nix::{errno::Errno, sys::signal::kill, unistd::Pid};
    use tokio::time::timeout;

    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let mut opts = options(Rc::new(RecordingLogger::default()));
            opts.cwd = Some(root.path().to_path_buf());
            opts.command = sync_command(|| {
                Ok(CliLoginCommand {
                    executable: "/bin/sh".into(),
                    args: [
                        "-c",
                        "trap '' TERM; printf '%s' \"$$\" > login-pid; \
                         printf 'Open https://auth.example/login\\n'; exec /bin/sleep 30",
                    ]
                    .map(OsString::from)
                    .into(),
                })
            });
            let controller = CliLoginController::new(opts);
            assert!(controller.launch().await.unwrap().launched);
            let pid = std::fs::read_to_string(root.path().join("login-pid"))
                .unwrap()
                .parse::<i32>()
                .unwrap();
            assert!(kill(Pid::from_raw(pid), None).is_ok());

            let began = tokio::time::Instant::now();
            let stop = controller.stop().into_future();
            tokio::pin!(stop);
            assert!(futures::poll!(stop.as_mut()).is_pending());
            let term_grace = Duration::from_millis(DEFAULT_TIMINGS.term_ms);
            let finished = timeout(term_grace + Duration::from_secs(4), stop).await;
            if finished.is_err() {
                let _ = signal_process(pid, TerminationSignal::Sigkill);
                let _ = timeout(Duration::from_secs(2), controller.stop().into_future()).await;
            }
            finished
                .expect("shutdown did not escalate the browser login to SIGKILL")
                .unwrap();
            assert!(began.elapsed() >= term_grace);
            assert_eq!(kill(Pid::from_raw(pid), None), Err(Errno::ESRCH));
        })
        .await;
}

#[test]
fn utf8_buffer_only_retains_a_trailing_incomplete_sequence() {
    assert_eq!(complete_utf8_prefix(b"\xe2x\xf0\x9f"), 2);
    assert_eq!(complete_utf8_prefix(b"x\xc3\xa9"), 3);
    assert_eq!(complete_utf8_prefix(b"\xef\xbb"), 0);
}

#[tokio::test]
async fn classifies_terminal_failures_after_draining_diagnostics_without_exposing_raw_output() {
    LocalSet::new().run_until(async {
        let (mut fixture, process) = fixture();
        let log = Rc::new(RecordingLogger::default());
        let mut opts = options(log.clone());
        opts.parse_output_error = Some(Rc::new(|line| line.starts_with("Failure:").then(|| CliLoginOutputError {
            retryable: false,
            message: "Provider sign-in failed. Start again.".to_owned(),
        })));
        let controller = fake_controller(process, opts);
        fixture.stdout.write_all(URL_LINE).await.unwrap();
        let id = controller.launch().await.unwrap().session_id;
        fixture.exit.take().unwrap().send(1).unwrap();
        assert!(matches!(controller.status(Some(&id)), AgentAuthLoginStatus::Running { .. }));
        fixture.stderr.write_all(b"Failure: synthetic-secret-token\n").await.unwrap();
        fixture.stdout.shutdown().await.unwrap();
        fixture.stderr.shutdown().await.unwrap();
        let terminal = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let status = controller.status(Some(&id));
                if !matches!(status, AgentAuthLoginStatus::Running { .. }) { break status; }
                tokio::task::yield_now().await;
            }
        }).await.unwrap();
        assert!(matches!(terminal, AgentAuthLoginStatus::Failed { error, .. } if error == "Provider sign-in failed. Start again."));
        assert!(!log.diagnostics().contains("synthetic-secret-token"));
    }).await;
}

#[tokio::test]
async fn ignores_stale_output_and_exit_callbacks_after_a_stopped_session_is_replaced() {
    LocalSet::new()
        .run_until(async {
            let (mut old, old_process) = fixture();
            let (mut next, new_process) = fixture();
            let mut opts = options(Rc::new(RecordingLogger::default()));
            let children = RefCell::new(vec![new_process, old_process]);
            opts.spawn_process = Some(Rc::new(move |_, _| {
                children
                    .borrow_mut()
                    .pop()
                    .ok_or_else(|| io::Error::other("process already used"))
            }));
            let output_count = Rc::new(Cell::new(0));
            let counter = output_count.clone();
            opts.parse_output_error = Some(Rc::new(move |line| {
                (line == "Stale output").then(|| {
                    counter.set(counter.get() + 1);
                    CliLoginOutputError {
                        retryable: true,
                        message: "stale rejection".to_owned(),
                    }
                })
            }));
            let controller = CliLoginController::new(opts);
            old.stdout.write_all(URL_LINE).await.unwrap();
            let prior = controller.launch().await.unwrap();
            let stop = controller.stop();
            old.exit.take().unwrap().send(1).unwrap();
            stop.await.unwrap();
            next.stdout.write_all(URL_LINE).await.unwrap();
            let later = controller.launch().await.unwrap();
            assert_ne!(prior.session_id, later.session_id);
            controller
                .complete(&later.session_id, "synthetic-code")
                .await
                .unwrap();
            old.stderr.write_all(b"Stale output\n").await.unwrap();
            old.stderr.write_all(&[b'x'; 8192]).await.unwrap();
            old.stdout.shutdown().await.unwrap();
            old.stderr.shutdown().await.unwrap();
            assert_eq!(output_count.get(), 0);
            assert!(matches!(
                controller.status(Some(&later.session_id)),
                AgentAuthLoginStatus::Running {
                    completion_pending: true,
                    retryable_error: None,
                    ..
                }
            ));
            let stop = controller.stop();
            next.exit.take().unwrap().send(0).unwrap();
            stop.await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn does_not_publish_a_url_after_stop_interrupts_its_discovery() {
    LocalSet::new()
        .run_until(async {
            let (mut fixture, process) = fixture();
            let controller = fake_controller(process, options(Rc::new(RecordingLogger::default())));
            let launching = controller.clone();
            let launch = tokio::task::spawn_local(async move { launching.launch().await });
            while matches!(controller.status(None), AgentAuthLoginStatus::Idle { .. }) {
                tokio::task::yield_now().await;
            }
            let stop = controller.stop();
            fixture.stdout.write_all(URL_LINE).await.unwrap();
            assert_eq!(
                launch.await.unwrap().unwrap_err().to_string(),
                SESSION_UNAVAILABLE_ERROR
            );
            assert!(matches!(
                controller.status(None),
                AgentAuthLoginStatus::Idle { .. }
            ));
            fixture.exit.take().unwrap().send(0).unwrap();
            stop.await.unwrap();
        })
        .await;
}

struct ReadsSessionOnDrop {
    session: std::rc::Weak<LoginSession>,
    reads: Rc<Cell<usize>>,
}

impl Drop for ReadsSessionOnDrop {
    fn drop(&mut self) {
        if let Some(session) = self.session.upgrade() {
            session.is_browser();
            session.is_completion_pending();
            self.reads.set(self.reads.get() + 1);
        }
    }
}

struct GuardedInput {
    _guard: ReadsSessionOnDrop,
}

impl AsyncWrite for GuardedInput {
    fn poll_write(
        self: Pin<&mut Self>,
        _: &mut std::task::Context<'_>,
        buf: &[u8],
    ) -> std::task::Poll<io::Result<usize>> {
        std::task::Poll::Ready(Ok(buf.len()))
    }

    fn poll_flush(
        self: Pin<&mut Self>,
        _: &mut std::task::Context<'_>,
    ) -> std::task::Poll<io::Result<()>> {
        std::task::Poll::Ready(Ok(()))
    }

    fn poll_shutdown(
        self: Pin<&mut Self>,
        _: &mut std::task::Context<'_>,
    ) -> std::task::Poll<io::Result<()>> {
        std::task::Poll::Ready(Ok(()))
    }
}

#[test]
fn a_replaced_login_process_drops_after_the_session_borrow_is_released() {
    let session = Rc::new(LoginSession::new("synthetic-login".into()));
    let reads = Rc::new(Cell::new(0));
    let guard = || ReadsSessionOnDrop {
        session: Rc::downgrade(&session),
        reads: reads.clone(),
    };
    let kill = |guard: ReadsSessionOnDrop| -> TerminateLogin {
        Rc::new(move || {
            assert!(guard.session.upgrade().is_some());
            Ok(())
        })
    };
    let input: LoginInput = Box::pin(GuardedInput { _guard: guard() });
    session.attach(LoginProcess::Browser {
        kill: kill(guard()),
        stdin: Some(Rc::new(Mutex::new(input))),
    });
    session.attach(LoginProcess::Pty {
        kill: kill(guard()),
    });
    assert_eq!(reads.get(), 2);
    session.attach(LoginProcess::Pty {
        kill: kill(guard()),
    });
    assert_eq!(reads.get(), 3);
}
