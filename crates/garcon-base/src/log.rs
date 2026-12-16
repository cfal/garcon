use std::{fmt, rc::Rc};

use garcon_js::json::Opaque;
use indexmap::IndexMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum LogLevel {
    Debug,
    Info,
    Warn,
    Error,
    Silent,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum LogMethod {
    Debug,
    Info,
    Warn,
    Error,
}

impl LogLevel {
    fn rank(self) -> u8 {
        match self {
            LogLevel::Debug => 10,
            LogLevel::Info => 20,
            LogLevel::Warn => 30,
            LogLevel::Error => 40,
            LogLevel::Silent => 50,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            LogLevel::Debug => "debug",
            LogLevel::Info => "info",
            LogLevel::Warn => "warn",
            LogLevel::Error => "error",
            LogLevel::Silent => "silent",
        }
    }
}

impl LogMethod {
    fn rank(self) -> u8 {
        match self {
            LogMethod::Debug => 10,
            LogMethod::Info => 20,
            LogMethod::Warn => 30,
            LogMethod::Error => 40,
        }
    }
}

impl fmt::Display for LogLevel {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

const DEFAULT_LOG_LEVEL: LogLevel = LogLevel::Info;

pub fn configured_level(raw: Option<&str>) -> LogLevel {
    let Some(raw) = raw else {
        return DEFAULT_LOG_LEVEL;
    };
    match garcon_js::trim(raw).to_lowercase().as_str() {
        "debug" => LogLevel::Debug,
        "info" => LogLevel::Info,
        "warn" => LogLevel::Warn,
        "error" => LogLevel::Error,
        "silent" => LogLevel::Silent,
        _ => DEFAULT_LOG_LEVEL,
    }
}

fn should_log(method: LogMethod, configured: LogLevel) -> bool {
    method.rank() >= configured.rank()
}

pub trait Sink {
    fn write(&self, method: LogMethod, line: &str);
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stream {
    Stdout,
    Stderr,
}

fn stream_of(method: LogMethod) -> Stream {
    match method {
        LogMethod::Debug | LogMethod::Info => Stream::Stdout,
        LogMethod::Warn | LogMethod::Error => Stream::Stderr,
    }
}

#[derive(Debug, Default, Clone, Copy)]
pub struct Console;

impl Sink for Console {
    fn write(&self, method: LogMethod, line: &str) {
        match stream_of(method) {
            Stream::Stdout => println!("{line}"),
            Stream::Stderr => eprintln!("{line}"),
        }
    }
}

impl<T: Sink + ?Sized> Sink for &'_ T {
    fn write(&self, method: LogMethod, line: &str) {
        (**self).write(method, line);
    }
}

pub trait Logger {
    fn debug(&self, message: &str);
    fn info(&self, message: &str);
    fn warn(&self, message: &str);
    fn error(&self, message: &str);
}

pub trait AgentLogger {
    fn debug(&self, message: &str, fields: Option<&IndexMap<String, Opaque>>);
    fn info(&self, message: &str, fields: Option<&IndexMap<String, Opaque>>);
    fn warn(&self, message: &str, fields: Option<&IndexMap<String, Opaque>>);
    fn error(&self, message: &str, fields: Option<&IndexMap<String, Opaque>>);
}

#[derive(Debug, Clone)]
pub struct ScopedLogger<S: Sink = Console> {
    prefix: String,
    level: LogLevel,
    sink: S,
}

pub const LOG_LEVEL_VARIABLE: &str = "GARCON_LOG_LEVEL";

pub fn create_logger(scope: &str) -> ScopedLogger {
    let raw = std::env::var(LOG_LEVEL_VARIABLE).ok();
    ScopedLogger::with_sink(scope, configured_level(raw.as_deref()), Console)
}

pub struct PhaseTimer<S: Sink = Console> {
    logger: ScopedLogger<S>,
    phase: &'static str,
    started: f64,
    outcome: &'static str,
}

impl PhaseTimer {
    pub fn start(scope: &'static str, phase: &'static str) -> Self {
        Self::with_logger(create_logger(scope), phase)
    }
}

impl<S: Sink> PhaseTimer<S> {
    fn with_logger(logger: ScopedLogger<S>, phase: &'static str) -> Self {
        let started = crate::performance_clock::performance_now_ms();
        if should_log(LogMethod::Debug, logger.level) {
            logger.debug(&format!("phase={phase} start_ms={started:.3}"));
        }
        Self {
            logger,
            phase,
            started,
            outcome: "cancelled",
        }
    }

    pub fn finish(mut self, outcome: &'static str) {
        self.outcome = outcome;
    }

    pub fn result<T, E>(self, result: Result<T, E>) -> Result<T, E> {
        self.finish(if result.is_ok() { "ok" } else { "failed" });
        result
    }
}

impl<S: Sink> Drop for PhaseTimer<S> {
    fn drop(&mut self) {
        if !should_log(LogMethod::Debug, self.logger.level) {
            return;
        }
        let elapsed = crate::performance_clock::performance_now_ms() - self.started;
        self.logger.debug(&format!(
            "phase={} outcome={} elapsed_ms={elapsed:.3}",
            self.phase, self.outcome
        ));
    }
}

pub fn create_agent_logger(scope: &str) -> Rc<dyn AgentLogger> {
    Rc::new(AgentLoggerAdapter(create_logger(scope)))
}

struct AgentLoggerAdapter<S: Sink>(ScopedLogger<S>);

pub(crate) type AgentLogFields = IndexMap<String, Opaque>;

pub(crate) fn line_with_fields(message: &str, fields: &AgentLogFields) -> String {
    match serde_json::to_string(fields) {
        Ok(fields) => format!("{message} {fields}"),
        Err(_) => message.to_owned(),
    }
}

impl<S: Sink> AgentLoggerAdapter<S> {
    fn log(&self, method: LogMethod, message: &str, fields: Option<&AgentLogFields>) {
        match fields {
            Some(fields) => self.0.emit(method, &line_with_fields(message, fields)),
            None => self.0.emit(method, message),
        }
    }
}

impl<S: Sink> AgentLogger for AgentLoggerAdapter<S> {
    fn debug(&self, message: &str, fields: Option<&AgentLogFields>) {
        self.log(LogMethod::Debug, message, fields);
    }

    fn info(&self, message: &str, fields: Option<&AgentLogFields>) {
        self.log(LogMethod::Info, message, fields);
    }

    fn warn(&self, message: &str, fields: Option<&AgentLogFields>) {
        self.log(LogMethod::Warn, message, fields);
    }

    fn error(&self, message: &str, fields: Option<&AgentLogFields>) {
        self.log(LogMethod::Error, message, fields);
    }
}

impl<S: Sink> ScopedLogger<S> {
    pub fn with_sink(scope: &str, level: LogLevel, sink: S) -> ScopedLogger<S> {
        ScopedLogger {
            prefix: format!("[{scope}]"),
            level,
            sink,
        }
    }

    fn emit(&self, method: LogMethod, message: &str) {
        if !should_log(method, self.level) {
            return;
        }
        self.sink
            .write(method, &format!("{} {message}", self.prefix));
    }
}

impl<S: Sink> Logger for ScopedLogger<S> {
    fn debug(&self, message: &str) {
        self.emit(LogMethod::Debug, message);
    }

    fn info(&self, message: &str) {
        self.emit(LogMethod::Info, message);
    }

    fn warn(&self, message: &str) {
        self.emit(LogMethod::Warn, message);
    }

    fn error(&self, message: &str) {
        self.emit(LogMethod::Error, message);
    }
}

impl<T: Logger + ?Sized> Logger for &'_ T {
    fn debug(&self, message: &str) {
        (**self).debug(message);
    }

    fn info(&self, message: &str) {
        (**self).info(message);
    }

    fn warn(&self, message: &str) {
        (**self).warn(message);
    }

    fn error(&self, message: &str) {
        (**self).error(message);
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use super::*;

    #[derive(Debug, Default)]
    struct RecordedConsole {
        lines: RefCell<Vec<(LogMethod, String)>>,
    }

    impl Sink for RecordedConsole {
        fn write(&self, method: LogMethod, line: &str) {
            self.lines.borrow_mut().push((method, line.to_owned()));
        }
    }

    impl RecordedConsole {
        fn written(&self, method: LogMethod) -> Vec<String> {
            self.lines
                .borrow()
                .iter()
                .filter(|(written, _)| *written == method)
                .map(|(_, line)| line.clone())
                .collect()
        }

        fn count(&self, method: LogMethod) -> usize {
            self.written(method).len()
        }
    }

    fn logger(level: LogLevel, console: &RecordedConsole) -> ScopedLogger<&RecordedConsole> {
        ScopedLogger::with_sink("test", level, console)
    }

    #[test]
    fn phase_timer_reports_success_failure_and_cancellation() {
        let console = RecordedConsole::default();
        let start = || PhaseTimer::with_logger(logger(LogLevel::Debug, &console), "open");
        assert_eq!(start().result(Ok::<_, ()>(42)), Ok(42));
        assert_eq!(start().result(Err::<(), _>("failed")), Err("failed"));
        drop(start());
        let lines = console.written(LogMethod::Debug);
        assert_eq!(lines.len(), 6);
        for (pair, outcome) in lines
            .as_chunks::<2>()
            .0
            .iter()
            .zip(["ok", "failed", "cancelled"])
        {
            assert!(pair[0].starts_with("[test] phase=open start_ms="));
            assert!(
                pair[1].starts_with(&format!("[test] phase=open outcome={outcome} elapsed_ms="))
            );
        }
        drop(PhaseTimer::with_logger(
            logger(LogLevel::Info, &console),
            "quiet",
        ));
        assert_eq!(console.count(LogMethod::Debug), 6);
    }

    #[test]
    fn filters_below_the_configured_log_level_and_prefixes_messages() {
        let console = RecordedConsole::default();
        let logger = logger(LogLevel::Warn, &console);
        logger.info("hidden");
        logger.warn("visible");
        assert!(console.written(LogMethod::Info).is_empty());
        assert_eq!(console.written(LogMethod::Warn), ["[test] visible"]);
    }

    #[test]
    fn supports_debug_logging_when_enabled() {
        let console = RecordedConsole::default();
        ScopedLogger::with_sink("debug-scope", LogLevel::Debug, &console).debug("details");
        assert_eq!(console.written(LogMethod::Debug), ["[debug-scope] details"]);
    }

    #[test]
    fn logs_agent_fields_after_the_message_at_the_requested_level() {
        let console = RecordedConsole::default();
        let logger = AgentLoggerAdapter(logger(LogLevel::Debug, &console));
        let fields = IndexMap::from([("source".to_owned(), Opaque::from_value("agent".into()))]);
        logger.debug("start", Some(&fields));
        logger.info("ready", None);
        logger.warn("warning", Some(&fields));
        logger.error("failed", None);
        assert_eq!(
            *console.lines.borrow(),
            [
                (
                    LogMethod::Debug,
                    r#"[test] start {"source":"agent"}"#.to_owned()
                ),
                (LogMethod::Info, "[test] ready".to_owned()),
                (
                    LogMethod::Warn,
                    r#"[test] warning {"source":"agent"}"#.to_owned()
                ),
                (LogMethod::Error, "[test] failed".to_owned()),
            ]
        );
    }

    #[test]
    fn captures_the_configured_level_when_the_logger_is_created() {
        let console = RecordedConsole::default();
        let first_read = configured_level(Some("warn"));
        let logger = ScopedLogger::with_sink("stable-level", first_read, &console);
        assert_eq!(configured_level(Some("debug")), LogLevel::Debug);

        logger.info("still hidden");
        logger.warn("visible");

        assert!(console.written(LogMethod::Info).is_empty());
        assert_eq!(console.written(LogMethod::Warn), ["[stable-level] visible"]);
    }

    #[test]
    fn reads_the_level_from_its_raw_value() {
        for (raw, expected) in [
            (Some("debug"), LogLevel::Debug),
            (Some("DEBUG"), LogLevel::Debug),
            (Some(" warn "), LogLevel::Warn),
            (Some("\tError\n"), LogLevel::Error),
            (Some("\u{feff}Warn\u{a0}"), LogLevel::Warn),
            (Some("\u{85}Warn"), LogLevel::Info),
            (Some("silent"), LogLevel::Silent),
            (Some("verbose"), LogLevel::Info),
            (Some(""), LogLevel::Info),
            (Some("   "), LogLevel::Info),
            (Some("tostring"), LogLevel::Info),
            (Some(" Constructor "), LogLevel::Info),
            (Some("__proto__"), LogLevel::Info),
            (None, LogLevel::Info),
        ] {
            assert_eq!(configured_level(raw), expected, "{raw:?}");
        }
    }

    #[test]
    fn a_method_logs_at_and_above_its_level() {
        for level in [
            LogLevel::Debug,
            LogLevel::Info,
            LogLevel::Warn,
            LogLevel::Error,
            LogLevel::Silent,
        ] {
            let console = RecordedConsole::default();
            let logger = logger(level, &console);
            logger.debug("d");
            logger.info("i");
            logger.warn("w");
            logger.error("e");
            for method in [
                LogMethod::Debug,
                LogMethod::Info,
                LogMethod::Warn,
                LogMethod::Error,
            ] {
                assert_eq!(
                    console.count(method),
                    usize::from(method.rank() >= level.rank()),
                    "{method:?} at {level:?}"
                );
            }
        }
    }

    #[test]
    fn a_logger_passed_by_reference_still_logs() {
        let console = RecordedConsole::default();
        let logger = logger(LogLevel::Info, &console);
        let by_reference: &dyn Logger = &logger;
        by_reference.error("failed");
        assert_eq!(console.written(LogMethod::Error), ["[test] failed"]);
    }

    #[test]
    fn reads_the_level_from_the_log_level_variable() {
        assert_eq!(LOG_LEVEL_VARIABLE, "GARCON_LOG_LEVEL");
    }

    #[test]
    fn writes_debug_and_info_to_stdout_and_warn_and_error_to_stderr() {
        assert_eq!(stream_of(LogMethod::Debug), Stream::Stdout);
        assert_eq!(stream_of(LogMethod::Info), Stream::Stdout);
        assert_eq!(stream_of(LogMethod::Warn), Stream::Stderr);
        assert_eq!(stream_of(LogMethod::Error), Stream::Stderr);
    }
}
