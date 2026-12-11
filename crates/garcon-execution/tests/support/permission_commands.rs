use std::{cell::Cell, rc::Rc};

use async_trait::async_trait;
use garcon_cases::{CaseError, replay, text};
use garcon_chats::chat_transient_feed::ChatTransientFeedStore;
use garcon_contract::{
    chat_command_contracts::{PermissionDecisionCommandRequest, PermissionDecisionPayload},
    chat_transient_feed::ChatTransientControlAction,
    chat_types::{AskUserQuestionPrompt, PermissionRequestMessage, ToolUseChatMessage},
};
use garcon_execution::{
    command_validation_error::CommandValidationError, session_commands::PermissionCommandRouter,
    types::ExecutionOperationResult,
};
use garcon_interface::errors::executor_disconnect::ExecutorSessionLostError;
use garcon_interface::errors::{AgentCallError, AgentDeliveryOutcome};
use serde_json::{Value, json};
use tokio::task::LocalSet;

use super::{TIME, fixture, queue_commands::CHAT, session_commands::commands};

struct PermissionRouter {
    mode: String,
    calls: Cell<usize>,
}

#[async_trait(?Send)]
impl PermissionCommandRouter for PermissionRouter {
    async fn resolve_permission(
        &self,
        _: &str,
        _: &str,
        _: PermissionDecisionPayload,
        _: &ChatTransientControlAction,
        _: f64,
    ) -> ExecutionOperationResult<()> {
        let call = self.calls.get() + 1;
        self.calls.set(call);
        if call != 1 {
            return Ok(());
        }
        match self.mode.as_str() {
            "lost" => Err(ExecutorSessionLostError::new(
                AgentDeliveryOutcome::NotDispatched,
                "synthetic loss",
            )
            .into()),
            "rejected" => Err(AgentCallError::new(
                AgentDeliveryOutcome::Rejected,
                "synthetic rejection",
            )
            .into()),
            "unknown" => Err("synthetic failure".into()),
            _ => Ok(()),
        }
    }
}

async fn trace(mode: &str) -> ExecutionOperationResult<Value> {
    let root = tempfile::tempdir()?;
    let (queue, _) = fixture("receipt");
    let commands = commands(root.path(), queue).await;
    let transient = Rc::new(ChatTransientFeedStore::new("server".into())?);
    if mode != "stale" {
        let tool = if mode == "structured" {
            let question: AskUserQuestionPrompt = serde_json::from_value(json!({
                "id": "mode", "prompt": "Which mode?", "options": [
                    {"id": "fast", "label": "Fast"}, {"id": "careful", "label": "Careful"},
                ],
            }))?;
            ToolUseChatMessage::AskUserQuestion {
                timestamp: TIME.into(),
                tool_id: "tool".into(),
                title: None,
                questions: vec![question],
            }
        } else {
            ToolUseChatMessage::Bash {
                timestamp: TIME.into(),
                tool_id: "tool".into(),
                command: "synthetic".into(),
                description: None,
            }
        };
        transient.permission_requested(
            CHAT,
            "view-1",
            Some("run-1"),
            1,
            PermissionRequestMessage {
                timestamp: TIME.into(),
                permission_occurrence_id: "request-1".into(),
                requested_tool: tool,
                reason: None,
            },
        )?;
    }
    let base = json!({
        "clientRequestId": "request", "chatId": CHAT, "permissionOccurrenceId": "request-1",
        "allow": true, "alwaysAllow": false,
        "control": {"serverInstanceId": "server", "chatId": CHAT, "runId": "run-1", "permissionOccurrenceId": "request-1"},
    });
    let answer = |question_id: &str, options: &[&str]| {
        Some(json!({
            "type": "ask-user-question-response", "outcome": "answered", "answers": [
                {"questionId": question_id, "selectedOptionIds": options},
            ],
        }))
    };
    let responses = if mode == "structured" {
        vec![
            None,
            answer("unknown", &["careful"]),
            answer("mode", &["unknown"]),
            answer("mode", &["fast", "careful"]),
            answer("mode", &["careful"]),
            answer("mode", &["careful"]),
        ]
    } else {
        vec![None; 3]
    };
    let router = Rc::new(PermissionRouter {
        mode: mode.into(),
        calls: Cell::new(0),
    });
    let mut replies = Vec::new();
    for response in responses {
        let mut input = base.clone();
        if let Some(response) = response {
            input["response"] = response;
        }
        let input: PermissionDecisionCommandRequest = serde_json::from_value(input)?;
        let control = input.control.clone();
        let result = commands
            .submit_permission_decision(input, router.clone(), transient.clone())
            .await;
        if mode == "structured" && router.calls.get() == 1 && result.is_ok() {
            transient.permission_settled(CHAT, "view-1", &control.permission_occurrence_id)?;
        }
        replies.push(match result {
            Ok(response) => serde_json::to_value(response)?,
            Err(error) => {
                let failure = error
                    .downcast_ref::<CommandValidationError>()
                    .ok_or(error.to_string())?;
                json!({"error":{
                    "code": failure.code.as_str(), "message": failure.message,
                    "status": failure.status, "retryable": failure.retryable,
                }})
            }
        });
    }
    Ok(json!({"replies":replies,"calls":router.calls.get()}))
}

#[test]
fn permission_decision_retries_match_bun() {
    let local = LocalSet::new();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    replay(
        concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/cases/permission-commands"
        ),
        |name, args| {
            if name != "permissionCommandsTrace" {
                return Err(CaseError::unhandled(name));
            }
            let mode = text(name, args.first())?
                .ok_or_else(|| CaseError::undeliverable("missing scenario"))?;
            runtime
                .block_on(local.run_until(trace(mode)))
                .map_err(|error| CaseError::undeliverable(error.to_string()))
        },
    );
}
