use std::rc::Rc;

use garcon_agents_common::execution::runtime_events::{
    AgentRuntimeEvent, ProviderRunOutcome, runtime_rows,
};
use garcon_base::panic_containment::{PanicReport, contain_sync};
use garcon_contract::chat_types::ChatMessage;
use garcon_interface::{
    host::AgentLogger, native_message_source::NativeSourced, producer::AgentRunFailureDetail,
};
use garcon_js::json::Opaque;
use indexmap::IndexMap;
use serde_json::{Value, json};

use crate::active_turn::ClaudeActiveTurn;

pub struct ClaudeTurnPublisher {
    logger: Rc<dyn AgentLogger>,
}

impl ClaudeTurnPublisher {
    pub fn new(logger: Rc<dyn AgentLogger>) -> Self {
        Self { logger }
    }

    pub fn event(&self, session_id: &str, turn: &ClaudeActiveTurn, event: AgentRuntimeEvent) {
        let kind = match &event {
            AgentRuntimeEvent::Rows { .. } => "rows",
            AgentRuntimeEvent::Session { .. } => "session",
            AgentRuntimeEvent::Notice { .. } => "notice",
            AgentRuntimeEvent::Permission { .. } => "permission",
            AgentRuntimeEvent::RunEnded { .. } => "run-ended",
            AgentRuntimeEvent::Steerable => "steerable",
        };
        if let Err(report) = contain_sync("claude.turn.publish", || (turn.operation.publish)(event))
        {
            let prefix =
                String::from_utf16_lossy(&session_id.encode_utf16().take(8).collect::<Vec<_>>());
            log_panic(
                self.logger.as_ref(),
                "Claude publisher rejected an event",
                &report,
                [
                    ("sessionId", json!(prefix)),
                    ("runId", json!(turn.operation.run_id)),
                    ("eventType", json!(kind)),
                ],
            );
        }
    }

    pub fn messages(
        &self,
        session_id: &str,
        turn: &ClaudeActiveTurn,
        messages: Vec<NativeSourced<ChatMessage>>,
    ) {
        if messages.is_empty() {
            return;
        }
        self.event(
            session_id,
            turn,
            AgentRuntimeEvent::Rows {
                rows: runtime_rows(messages),
            },
        );
    }

    pub fn finished(&self, session_id: &str, turn: &ClaudeActiveTurn) {
        let final_response = {
            let protocol = turn.protocol.borrow();
            if protocol.abort_requested() || protocol.clean_abort_result_seen() {
                None
            } else {
                protocol.final_response.clone()
            }
        };
        self.run_ended(
            session_id,
            turn,
            ProviderRunOutcome::Finished { final_response },
        );
    }

    pub fn failed(&self, session_id: &str, turn: &ClaudeActiveTurn, message: String) {
        self.run_ended(
            session_id,
            turn,
            ProviderRunOutcome::Failed {
                error: Some(AgentRunFailureDetail {
                    code: "PROVIDER_FAILURE".into(),
                    message: Some(message),
                }),
            },
        );
    }

    fn run_ended(&self, session_id: &str, turn: &ClaudeActiveTurn, outcome: ProviderRunOutcome) {
        self.event(
            session_id,
            turn,
            AgentRuntimeEvent::RunEnded {
                run_id: turn.operation.run_id.clone(),
                outcome,
                working_directory: None,
            },
        );
    }
}

pub(crate) fn log_panic(
    logger: &dyn AgentLogger,
    context: &str,
    report: &PanicReport,
    context_fields: impl IntoIterator<Item = (&'static str, Value)>,
) {
    let fields = IndexMap::from_iter(
        [
            ("error", json!(report.summary())),
            ("location", json!(report.location)),
            ("backtrace", json!(report.backtrace)),
        ]
        .into_iter()
        .chain(context_fields)
        .map(|(key, value)| (key.to_owned(), Opaque::from_value(value))),
    );
    // A failing logger must not undo the boundary that is reporting the panic.
    let _ = contain_sync("claude.panic_log", || logger.error(context, Some(&fields)));
}
