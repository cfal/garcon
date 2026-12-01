//! Ports `server-agents/common/src/execution/runtime-events.ts`.

use std::{any::Any, error::Error, rc::Rc};

use async_trait::async_trait;
use futures::future::LocalBoxFuture;
use garcon_base::errors::NamedError;
use garcon_base::log::create_logger;
use garcon_base::panic_containment::{PanicReport, contain_sync};
use garcon_contract::{
    agent_execution::{AgentAttachment, AgentEndpointSelection},
    agent_integration::AgentSettingsEnvelope,
    async_user_questions::AsyncQuestionReply,
    chat_command_contracts::PermissionDecisionPayload,
    chat_modes::{PermissionMode, ThinkingMode},
    chat_types::ChatMessage,
    command_output::CommandWorkingDirectory,
    transcript_seed::CarriedContext,
};
use garcon_interface::{
    execution::{AgentExecutionAdmission, AgentRunningSession},
    execution_v5::{AgentExecutionContextV5, AgentExecutionSubmission},
    host::AgentLogger,
    native_message_source::NativeSourced,
    producer::{
        AgentEstablishedSession, AgentFinalResponse, AgentProducedRow,
        AgentProviderPermissionLifecycle, AgentRunFailureDetail,
    },
    resources::ExecutorResult,
    transcript::AgentNativeSessionRef,
};
use garcon_js::json::Opaque;
use serde_json::Value;

use crate::native_session::provider_metadata::provider_metadata;

pub struct AgentRuntimeExecutionContext {
    pub chat_id: String,
    pub project_path: String,
    pub model: String,
    pub permission_mode: PermissionMode,
    pub thinking_mode: ThinkingMode,
    pub settings: AgentSettingsEnvelope,
    pub endpoint: Option<AgentEndpointSelection>,
    pub run_id: String,
    pub submission: Option<AgentExecutionSubmission>,
    pub admission: Rc<dyn AgentExecutionAdmission>,
}

impl AgentRuntimeExecutionContext {
    pub(super) fn new(
        context: AgentExecutionContextV5,
        admission: Rc<dyn AgentExecutionAdmission>,
    ) -> Self {
        let AgentExecutionContextV5 {
            chat_id,
            project_path,
            model,
            permission_mode,
            thinking_mode,
            settings,
            endpoint,
            run_id,
            producer_binding: _,
            submission,
        } = context;
        Self {
            chat_id,
            project_path,
            model,
            permission_mode,
            thinking_mode,
            settings,
            endpoint,
            run_id,
            submission,
            admission,
        }
    }
}

pub struct AgentRuntimeStartRequest {
    pub context: AgentRuntimeExecutionContext,
    pub prompt: String,
    pub attachments: Vec<AgentAttachment>,
    pub carried_context: Option<CarriedContext>,
}

pub struct AgentRuntimeResumeRequest {
    pub context: AgentRuntimeExecutionContext,
    pub agent_session_id: String,
    pub native_session: Option<AgentNativeSessionRef>,
    pub prompt: String,
    pub attachments: Vec<AgentAttachment>,
}

#[async_trait(?Send)]
pub trait RuntimePermissionResponse {
    fn permission_occurrence_id(&self) -> &str;
    async fn respond(&self, decision: PermissionDecisionPayload) -> ExecutorResult<()>;
}

pub type RuntimeSteerTarget = Rc<dyn Any>;
pub type PrepareDelivery = Rc<dyn Fn() -> LocalBoxFuture<'static, ExecutorResult<()>>>;

pub struct RuntimeSteerRequest {
    pub question_reply: Option<AsyncQuestionReply>,
    pub chat_id: String,
    pub project_path: String,
    pub agent_session_id: String,
    pub native_session: Option<AgentNativeSessionRef>,
    pub target: Option<RuntimeSteerTarget>,
    pub input: String,
    pub client_message_id: String,
    pub prepare_delivery: PrepareDelivery,
}

pub enum ProviderRunOutcome {
    Finished {
        final_response: Option<AgentFinalResponse>,
    },
    Failed {
        error: Option<AgentRunFailureDetail>,
    },
}

pub enum AgentRuntimeEvent {
    Rows {
        rows: Vec<AgentProducedRow>,
    },
    Session {
        session: AgentEstablishedSession,
    },
    Notice {
        run_id: String,
        content: String,
        title: Option<String>,
    },
    Permission {
        run_id: String,
        lifecycle: AgentProviderPermissionLifecycle,
        decision: Option<Rc<dyn RuntimePermissionResponse>>,
    },
    RunEnded {
        run_id: String,
        outcome: ProviderRunOutcome,
        working_directory: Option<CommandWorkingDirectory>,
    },
    Steerable,
}

pub type AgentRuntimePublisher = Rc<dyn Fn(AgentRuntimeEvent)>;

#[derive(Clone)]
pub struct AgentRuntimeOperation {
    pub run_id: String,
    pub publish: AgentRuntimePublisher,
}

pub fn runtime_operation(run_id: String, publish: AgentRuntimePublisher) -> AgentRuntimeOperation {
    AgentRuntimeOperation { run_id, publish }
}

/// The original `AgentRuntimeEvent.type` of `event`.
pub fn runtime_event_type(event: &AgentRuntimeEvent) -> &'static str {
    match event {
        AgentRuntimeEvent::Rows { .. } => "rows",
        AgentRuntimeEvent::Session { .. } => "session",
        AgentRuntimeEvent::Notice { .. } => "notice",
        AgentRuntimeEvent::Permission { .. } => "permission",
        AgentRuntimeEvent::RunEnded { .. } => "run-ended",
        AgentRuntimeEvent::Steerable => "steerable",
    }
}

/// Publishes `event` through `publish`. A publisher that panics is contained,
/// as the original contains a thrown exception, and the caller logs the report.
pub fn publish_contained(
    publish: &AgentRuntimePublisher,
    event: AgentRuntimeEvent,
) -> Result<(), PanicReport> {
    contain_sync("runtime_events.publish", || publish(event))
}

/// The failure a contained panic settles its unit of work with, as the
/// original settles a thrown `Error`.
pub fn panic_error(report: &PanicReport) -> Box<dyn Error> {
    Box::new(NamedError {
        name: "Error".to_owned(),
        message: report.summary(),
        code: None,
    })
}

/// Logs a contained panic once, with its backtrace, through a provider logger.
pub fn log_contained_panic(logger: &dyn AgentLogger, message: &str, report: &PanicReport) {
    log_contained_panic_with_context(logger, message, report, []);
}

/// Logs a contained panic at error level: `error`, `location` and
/// `backtrace` first, then the site's context fields, which cannot replace
/// them. Never unwinds, so the caller's cleanup after it still runs.
pub fn log_contained_panic_with_context<'a>(
    logger: &dyn AgentLogger,
    message: &str,
    report: &PanicReport,
    context: impl IntoIterator<Item = (&'a str, Value)>,
) {
    let context = context.into_iter().collect::<Vec<_>>();
    let fields = report.log_fields(&context);
    if let Err(failed) = contain_sync("runtime_events.log_panic", || {
        logger.error(message, Some(&fields));
    }) {
        log_unlogged_panic(message, report, &context, &failed);
    }
}

/// Logs a contained panic at warning level where the original logs a caught
/// error there. `error` carries the bare panic message, as the original's
/// line carries the thrown message; the fields are otherwise those of
/// [`log_contained_panic_with_context`]. Never unwinds.
pub fn warn_contained_panic<'a>(
    logger: &dyn AgentLogger,
    message: &str,
    report: &PanicReport,
    context: impl IntoIterator<Item = (&'a str, Value)>,
) {
    let context = context.into_iter().collect::<Vec<_>>();
    let mut fields = report.log_fields(&context);
    fields.insert(
        "error".to_owned(),
        Opaque::from_value(Value::String(report.message.clone())),
    );
    if let Err(failed) = contain_sync("runtime_events.warn_panic", || {
        logger.warn(message, Some(&fields));
    }) {
        log_unlogged_panic(message, report, &context, &failed);
    }
}

/// Writes a report its provider logger failed to log, and that failure, to
/// the process log.
fn log_unlogged_panic(
    message: &str,
    report: &PanicReport,
    context: &[(&str, Value)],
    failed: &PanicReport,
) {
    let logger = create_logger("panic");
    report.log_with(&logger, message, context);
    failed.log(
        &logger,
        "Provider logger panicked while logging a panic report",
    );
}

#[async_trait(?Send)]
pub trait AgentRuntimeExecution {
    async fn start(
        &self,
        request: AgentRuntimeStartRequest,
        publish: AgentRuntimePublisher,
    ) -> ExecutorResult<AgentEstablishedSession>;
    async fn resume(
        &self,
        request: AgentRuntimeResumeRequest,
        publish: AgentRuntimePublisher,
    ) -> ExecutorResult<()>;
    async fn abort(&self, agent_session_id: &str) -> ExecutorResult<bool>;
    fn running_sessions(&self) -> Vec<AgentRunningSession>;
}

pub fn runtime_rows(
    messages: impl IntoIterator<Item = NativeSourced<ChatMessage>>,
) -> Vec<AgentProducedRow> {
    messages
        .into_iter()
        .map(|message| {
            let provider_meta = provider_metadata(&message);
            AgentProducedRow {
                message: message.value,
                provider_meta,
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use garcon_base::panic_containment::contain_sync;
    use indexmap::IndexMap;
    use serde_json::json;

    use super::*;
    use crate::test_support::{LogLevel, RecordingLogger};

    fn planted() -> PanicReport {
        contain_sync("runtime_events.test", || panic!("planted")).unwrap_err()
    }

    fn keys(fields: &Value) -> Vec<String> {
        fields.as_object().unwrap().keys().cloned().collect()
    }

    #[test]
    fn logs_a_contained_panic_with_its_report_then_its_context() {
        let report = planted();
        let logger = RecordingLogger::default();
        log_contained_panic_with_context(
            &logger,
            "Context failed",
            &report,
            [
                ("sessionId", json!("session-1")),
                ("error", json!("replaced")),
            ],
        );
        log_contained_panic(&logger, "Bare failed", &report);

        let calls = logger.calls();
        assert_eq!(calls[0].1, "Context failed");
        assert_eq!(
            keys(&calls[0].2),
            ["error", "location", "backtrace", "sessionId"]
        );
        assert_eq!(calls[0].2["sessionId"], "session-1");
        assert_eq!(calls[0].2["error"], "runtime_events.test panicked: planted");
        assert!(calls[0].2["backtrace"].as_str().is_some());
        assert_eq!(keys(&calls[1].2), ["error", "location", "backtrace"]);
    }

    #[test]
    fn warns_with_the_bare_panic_message_and_a_null_location() {
        let mut report = planted();
        report.location = None;
        let logger = RecordingLogger::default();
        warn_contained_panic(&logger, "Rejected", &report, [("eventType", json!("rows"))]);

        let (level, message, fields) = &logger.calls()[0];
        assert_eq!(*level, LogLevel::Warn);
        assert_eq!(message, "Rejected");
        assert_eq!(
            keys(fields),
            ["error", "location", "backtrace", "eventType"]
        );
        assert_eq!(fields["error"], "planted");
        assert_eq!(fields["location"], Value::Null);
    }

    struct Panicking;

    impl AgentLogger for Panicking {
        fn debug(&self, _: &str, _: Option<&IndexMap<String, Opaque>>) {}
        fn info(&self, _: &str, _: Option<&IndexMap<String, Opaque>>) {}
        fn warn(&self, _: &str, _: Option<&IndexMap<String, Opaque>>) {
            panic!("planted logger panic");
        }
        fn error(&self, _: &str, _: Option<&IndexMap<String, Opaque>>) {
            panic!("planted logger panic");
        }
    }

    #[test]
    fn a_panicking_provider_logger_does_not_unwind_into_the_caller() {
        let report = planted();
        log_contained_panic_with_context(&Panicking, "Failed", &report, [("chatId", json!("1"))]);
        warn_contained_panic(&Panicking, "Rejected", &report, []);
    }
}
