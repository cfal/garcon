use std::{cell::RefCell, future::poll_fn, pin::pin, process::Command};

use super::*;

const CHILD: &str = "GARCON_TEST_PANIC_HOOK_CHILD";

#[derive(Clone, Default)]
struct Written(Rc<RefCell<Vec<(LogMethod, String)>>>);

impl Sink for Written {
    fn write(&self, method: LogMethod, line: &str) {
        self.0.borrow_mut().push((method, line.to_owned()));
    }
}

struct PanicsOnDrop(&'static str);

impl Drop for PanicsOnDrop {
    fn drop(&mut self) {
        panic!("{}", self.0);
    }
}

fn in_child() -> bool {
    std::env::var_os(CHILD).is_some()
}

fn logged_error(stderr: &str, prefix: &str) -> String {
    let lines: Vec<_> = stderr
        .lines()
        .filter_map(|line| line.strip_prefix(prefix))
        .collect();
    assert_eq!(lines.len(), 1, "{stderr}");
    let fields: IndexMap<String, Value> = garcon_js::json::from_str(lines[0]).unwrap();
    assert_eq!(
        fields.keys().collect::<Vec<_>>(),
        ["error", "location", "backtrace"],
        "{stderr}"
    );
    assert!(fields["location"].is_string(), "{stderr}");
    assert!(
        fields["backtrace"]
            .as_str()
            .is_some_and(|trace| !trace.is_empty()),
        "{stderr}"
    );
    fields["error"].as_str().unwrap().to_owned()
}

fn run_child(test: &str, envs: &[(&str, &str)]) -> (bool, String) {
    let output = Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            &format!("panic_containment::tests::{test}"),
            "--nocapture",
        ])
        .env(CHILD, "1")
        .envs(envs.iter().copied())
        .output()
        .unwrap();
    (
        output.status.success(),
        String::from_utf8_lossy(&output.stderr).into_owned(),
    )
}

#[test]
fn first_poll_contains_a_panic_and_drops_captured_ownership() {
    struct Prefix<F: FnOnce()> {
        _held: ScopeGuard<F>,
    }

    impl<F: FnOnce()> Future for Prefix<F> {
        type Output = ();

        fn poll(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<()> {
            panic!("synthetic prefix");
        }
    }

    let dropped = Cell::new(false);
    let held = defer(|| dropped.set(true));
    let mut future = pin!(contain_future("test.prefix", Prefix { _held: held }));
    let cx = &mut Context::from_waker(std::task::Waker::noop());
    let Poll::Ready(Err(report)) = future.as_mut().poll(cx) else {
        panic!("prefix panic was not returned in the first poll");
    };
    assert_eq!(report.site, "test.prefix");
    assert_eq!(report.message, "synthetic prefix");
    assert!(dropped.get());
    assert!(future.as_mut().poll(cx).is_pending());
}

#[test]
fn contains_a_panic_after_suspension_and_drops_the_guard_first() {
    let held = Cell::new(false);
    let polls = Cell::new(0);
    let mut future = pin!(contain_future("test.resumed", async {
        held.set(true);
        let _ownership = defer(|| held.set(false));
        poll_fn(|_| {
            let polled = polls.replace(polls.get() + 1);
            if polled == 0 {
                Poll::Pending
            } else {
                Poll::Ready(())
            }
        })
        .await;
        panic!("synthetic continuation");
    }));
    let cx = &mut Context::from_waker(std::task::Waker::noop());
    assert!(future.as_mut().poll(cx).is_pending());
    assert!(held.get());
    let Poll::Ready(Err(report)) = future.as_mut().poll(cx) else {
        panic!("resumed panic was not returned");
    };
    assert_eq!(polls.get(), 2);
    assert_eq!(report.message, "synthetic continuation");
    assert!(!held.get());
}

#[test]
fn healthy_future_takes_exactly_its_inner_polls() {
    let polls = Cell::new(0);
    let mut future = pin!(contain_future(
        "test.polls",
        poll_fn(|_| match polls.replace(polls.get() + 1) {
            0 | 1 => Poll::Pending,
            _ => Poll::Ready(42),
        }),
    ));
    let cx = &mut Context::from_waker(std::task::Waker::noop());
    for n in 1..=2 {
        assert!(future.as_mut().poll(cx).is_pending());
        assert_eq!(polls.get(), n);
    }
    assert!(matches!(future.as_mut().poll(cx), Poll::Ready(Ok(42))));
    assert_eq!(polls.get(), 3);
}

#[test]
fn nested_sync_boundaries_release_guards_and_keep_the_outer_panic() {
    let cleaned = Cell::new(false);
    let result = contain_sync("test.outer", || {
        let _cleanup = defer(|| {
            let nested = contain_sync("test.cleanup", || true);
            cleaned.set(matches!(nested, Ok(true)));
        });
        let inner = contain_sync("test.inner", || panic!("synthetic inner")).unwrap_err();
        assert_eq!(inner.message, "synthetic inner");
        panic!("synthetic outer");
    });
    assert!(cleaned.get());
    assert_eq!(result.unwrap_err().message, "synthetic outer");
}

#[test]
fn a_report_logs_error_location_and_backtrace_before_its_context_fields() {
    let logs = Written::default();
    let logger = ScopedLogger::with_sink("test", LogLevel::Error, logs.clone());
    let report = PanicReport {
        site: "test.fields",
        message: "first line\nsecond line".to_owned(),
        location: None,
        backtrace: "frames".to_owned(),
    };
    report.log_with(
        &logger,
        "Synthetic unit panicked",
        &[
            ("chatId", Value::from("chat-1")),
            ("error", Value::from("replaced")),
        ],
    );
    report.log(&logger, "Synthetic unit panicked");
    assert_eq!(
        *logs.0.borrow(),
        [
            (
                LogMethod::Error,
                r#"[test] Synthetic unit panicked {"error":"test.fields panicked: first line","location":null,"backtrace":"frames","chatId":"chat-1"}"#
                    .to_owned()
            ),
            (
                LogMethod::Error,
                r#"[test] Synthetic unit panicked {"error":"test.fields panicked: first line","location":null,"backtrace":"frames"}"#
                    .to_owned()
            ),
        ]
    );
}

#[derive(Default)]
struct AgentLines(RefCell<Vec<(&'static str, String, String)>>);

impl AgentLines {
    fn push(&self, level: &'static str, message: &str, fields: Option<&IndexMap<String, Opaque>>) {
        self.0.borrow_mut().push((
            level,
            message.to_owned(),
            serde_json::to_string(&fields).unwrap(),
        ));
    }
}

impl AgentLogger for AgentLines {
    fn debug(&self, message: &str, fields: Option<&IndexMap<String, Opaque>>) {
        self.push("debug", message, fields);
    }
    fn info(&self, message: &str, fields: Option<&IndexMap<String, Opaque>>) {
        self.push("info", message, fields);
    }
    fn warn(&self, message: &str, fields: Option<&IndexMap<String, Opaque>>) {
        self.push("warn", message, fields);
    }
    fn error(&self, message: &str, fields: Option<&IndexMap<String, Opaque>>) {
        self.push("error", message, fields);
    }
}

fn agent_report() -> PanicReport {
    PanicReport {
        site: "test.agent",
        message: "first line\nsecond line".to_owned(),
        location: Some("src/agent.rs:1:2".to_owned()),
        backtrace: "frames".to_owned(),
    }
}

#[test]
fn a_provider_logger_gets_the_same_fields_and_a_warning_the_bare_message() {
    let lines = AgentLines::default();
    let report = agent_report();
    let context = [
        ("chatId", Value::from("chat-1")),
        ("error", Value::from("replaced")),
    ];
    report.log_agent(&lines, "Synthetic unit panicked", &context);
    report.warn_agent(&lines, "Synthetic event dropped", &context);
    assert_eq!(
        *lines.0.borrow(),
        [
            (
                "error",
                "Synthetic unit panicked".to_owned(),
                r#"{"error":"test.agent panicked: first line","location":"src/agent.rs:1:2","backtrace":"frames","chatId":"chat-1"}"#
                    .to_owned()
            ),
            (
                "warn",
                "Synthetic event dropped".to_owned(),
                r#"{"error":"first line\nsecond line","location":"src/agent.rs:1:2","backtrace":"frames","chatId":"chat-1"}"#
                    .to_owned()
            ),
        ]
    );
}

#[test]
fn a_panicking_provider_logger_does_not_unwind_into_the_caller() {
    struct PanicsOnLog;

    impl AgentLogger for PanicsOnLog {
        fn debug(&self, _message: &str, _fields: Option<&IndexMap<String, Opaque>>) {}
        fn info(&self, _message: &str, _fields: Option<&IndexMap<String, Opaque>>) {}
        fn warn(&self, _message: &str, _fields: Option<&IndexMap<String, Opaque>>) {
            panic!("synthetic warn failure");
        }
        fn error(&self, _message: &str, _fields: Option<&IndexMap<String, Opaque>>) {
            panic!("synthetic error failure");
        }
    }

    let report = agent_report();
    report.log_agent(&PanicsOnLog, "Synthetic unit panicked", &[]);
    report.warn_agent(&PanicsOnLog, "Synthetic event dropped", &[]);
}

#[test]
fn a_guard_disarms_through_a_shared_reference() {
    let ran = Rc::new(Cell::new(0));
    let count = || {
        let ran = ran.clone();
        move || ran.set(ran.get() + 1)
    };
    let guard = Rc::new(defer(count()));
    let finish = {
        let guard = guard.clone();
        move || guard.disarm()
    };
    finish();
    drop(finish);
    drop(guard);
    assert_eq!(ran.get(), 0);

    let armed = Rc::new(defer(count()));
    drop(armed.clone());
    drop(armed);
    assert_eq!(ran.get(), 1);
}

#[test]
fn installed_hook_emits_one_log_per_panic() {
    if !in_child() {
        let (success, stderr) = run_child(
            "installed_hook_emits_one_log_per_panic",
            &[
                (LOG_LEVEL_VARIABLE, "error"),
                ("GARCON_RS_TEST_PANIC_SITE", "test.external:1"),
            ],
        );
        assert!(success, "{stderr}");
        assert_eq!(stderr.matches("caught-hook-test").count(), 1, "{stderr}");
        assert_eq!(stderr.matches("unhandled-hook-test").count(), 1, "{stderr}");
        assert_eq!(
            logged_error(&stderr, "[test] handler "),
            "test.hook panicked: caught-hook-test"
        );
        assert_eq!(
            logged_error(&stderr, "[panic] Uncontained panic "),
            "uncontained panicked: unhandled-hook-test"
        );
        assert_eq!(stderr.matches(r#""backtrace":"#).count(), 2, "{stderr}");
        return;
    }

    install_panic_hook();
    install_panic_hook();
    let line = Cell::new(0);
    let report = contain_sync("test.hook", || {
        let _cleanup = defer(|| {
            let _ = contain_sync("test.cleanup", || ());
        });
        line.set(line!() + 1);
        panic!("caught-hook-test");
    })
    .unwrap_err();
    assert!(
        report
            .location
            .as_deref()
            .is_some_and(|s| s.contains(&format!(":{}:", line.get()))),
        "{report:?}"
    );
    assert!(!report.backtrace.is_empty());
    report.log(
        &ScopedLogger::with_sink("test", LogLevel::Error, PanicStderr),
        "handler",
    );
    let _ = catch_unwind(|| panic!("unhandled-hook-test"));
    let injected = contain_sync("test.external", || test_fault::maybe_panic("test.external"));
    assert_eq!(injected.unwrap_err().message, "test fault at test.external");
    test_fault::maybe_panic("test.external");
}

#[test]
fn uncontained_panic_prints_when_logging_is_silent() {
    if !in_child() {
        let (success, stderr) = run_child(
            "uncontained_panic_prints_when_logging_is_silent",
            &[(LOG_LEVEL_VARIABLE, "silent")],
        );
        assert!(success, "{stderr}");
        assert_eq!(
            logged_error(&stderr, "[panic] Uncontained panic "),
            "uncontained panicked: silent-crash-test"
        );
        return;
    }

    install_panic_hook();
    let _ = catch_unwind(|| panic!("silent-crash-test"));
}

#[test]
fn panic_escaping_a_destructor_during_contained_unwind_prints_both_panics() {
    if !in_child() {
        let (success, stderr) = run_child(
            "panic_escaping_a_destructor_during_contained_unwind_prints_both_panics",
            &[(LOG_LEVEL_VARIABLE, "silent")],
        );
        assert!(!success, "{stderr}");
        let unwinding = stderr.find("[panic] Unwinding panic ").expect(&stderr);
        let escaping = stderr.find("[panic] Uncontained panic ").expect(&stderr);
        assert!(unwinding < escaping, "{stderr}");
        assert_eq!(
            logged_error(&stderr, "[panic] Unwinding panic "),
            "unwinding panicked: first-unwind-test"
        );
        assert_eq!(
            logged_error(&stderr, "[panic] Uncontained panic "),
            "uncontained panicked: drop-during-unwind-test"
        );
        assert_eq!(stderr.matches(r#""backtrace":"#).count(), 2, "{stderr}");
        return;
    }

    install_panic_hook();
    let _ = contain_sync("test.double", || {
        let _escapes = PanicsOnDrop("drop-during-unwind-test");
        panic!("first-unwind-test");
    });
}

#[test]
fn a_panic_from_a_destroyed_thread_local_prints_before_the_abort() {
    thread_local! {
        static ESCAPES: PanicsOnDrop = const { PanicsOnDrop("thread-local-drop-test") };
    }

    if !in_child() {
        let (success, stderr) = run_child(
            "a_panic_from_a_destroyed_thread_local_prints_before_the_abort",
            &[(LOG_LEVEL_VARIABLE, "silent")],
        );
        assert!(!success, "{stderr}");
        assert_eq!(
            logged_error(&stderr, "[panic] Uncontained panic "),
            "uncontained panicked: thread-local-drop-test"
        );
        return;
    }

    install_panic_hook();
    let _ = std::thread::spawn(|| {
        ESCAPES.with(|_| ());
        let _ = contain_sync("test.thread_local", || ());
    })
    .join();
}

#[test]
fn panic_dropping_a_panicked_future_is_logged() {
    struct PanicsOnPoll {
        _owned: PanicsOnDrop,
    }

    impl Future for PanicsOnPoll {
        type Output = ();

        fn poll(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<()> {
            panic!("poll-panic-test");
        }
    }

    if !in_child() {
        let (success, stderr) = run_child(
            "panic_dropping_a_panicked_future_is_logged",
            &[(LOG_LEVEL_VARIABLE, "error")],
        );
        assert!(success, "{stderr}");
        assert_eq!(
            stderr.matches("drop-after-poll-test").count(),
            1,
            "{stderr}"
        );
        assert_eq!(
            logged_error(&stderr, "[panic] Panic while dropping a panicked future "),
            "test.drop panicked: drop-after-poll-test"
        );
        assert!(!stderr.contains("poll-panic-test"), "{stderr}");
        return;
    }

    install_panic_hook();
    let mut future = pin!(contain_future(
        "test.drop",
        PanicsOnPoll {
            _owned: PanicsOnDrop("drop-after-poll-test"),
        },
    ));
    let cx = &mut Context::from_waker(std::task::Waker::noop());
    let Poll::Ready(Err(report)) = future.as_mut().poll(cx) else {
        panic!("poll panic was not returned");
    };
    assert_eq!(report.message, "poll-panic-test");
}

#[tokio::test(start_paused = true)]
async fn supervisor_restarts_after_a_tick_before_exhaustion() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let logs = Written::default();
            let logger = Rc::new(ScopedLogger::with_sink(
                "test",
                LogLevel::Error,
                logs.clone(),
            ));
            let ticks = Rc::new(Cell::new(0));
            let elapsed = tokio::time::Instant::now();
            let handle = spawn_supervised_loop(
                "test.tick",
                logger,
                CancellationToken::new(),
                LoopPolicy::ContinueNextTick {
                    max_consecutive: 2,
                    cooldown: Duration::from_secs(1),
                },
                {
                    let ticks = ticks.clone();
                    move || {
                        if ticks.replace(ticks.get() + 1) == 0 {
                            panic!("synthetic tick");
                        }
                        std::future::ready(LoopStep::Done)
                    }
                },
            );
            handle.await.unwrap();
            assert_eq!(ticks.get(), 2);
            assert_eq!(elapsed.elapsed(), Duration::from_secs(1));
            let logs = logs.0.borrow();
            assert_eq!(logs.len(), 1);
            assert_eq!(logs[0].0, LogMethod::Error);
            assert!(logs[0].1.contains("synthetic tick"));
        })
        .await;
}

#[tokio::test]
async fn a_panicking_logger_does_not_skip_the_supervisor_policy() {
    struct PanicsOnError;

    impl Logger for PanicsOnError {
        fn debug(&self, _message: &str) {}
        fn info(&self, _message: &str) {}
        fn warn(&self, _message: &str) {}
        fn error(&self, _message: &str) {
            panic!("synthetic logger failure");
        }
    }

    tokio::task::LocalSet::new()
        .run_until(async {
            let shutdown = CancellationToken::new();
            let handle = spawn_supervised_loop(
                "test.logger",
                Rc::new(PanicsOnError),
                CancellationToken::new(),
                LoopPolicy::RestartWithBackoff {
                    base_backoff: Duration::ZERO,
                    max_backoff: Duration::ZERO,
                    max_consecutive: 1,
                    on_exhausted: Some(shutdown.clone()),
                },
                || -> std::future::Ready<LoopStep> { panic!("synthetic tick") },
            );
            handle.await.unwrap();
            assert!(shutdown.is_cancelled());
        })
        .await;
}

#[test]
fn fault_count_is_scoped_to_the_arming_guard() {
    let arm = test_fault::arm_times("test.fault", 2);
    test_fault::maybe_panic("test.other");
    for _ in 0..2 {
        assert!(contain_sync("test.hook", || test_fault::maybe_panic("test.fault")).is_err());
    }
    test_fault::maybe_panic("test.fault");
    drop(arm);
    test_fault::maybe_panic("test.fault");
}
