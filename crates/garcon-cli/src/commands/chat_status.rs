use std::io::Write;

use garcon_contract::{
    ask_user_question_response::AskUserQuestionAnswerPayload,
    chat_id::ChatId,
    chat_preamble_selection_contracts::ChatPreambleSelectionTargetResponse,
    chat_snapshot::{ChatSnapshotResponse, ChatSnapshotTranscript},
    chat_transient_feed::TransientFeedRow,
    chat_types::{ChatProcessingPhase, ToolUseChatMessage},
    executors::effective_executor_id,
    queue_state::QueuePauseKind,
};
use serde::Serialize;
use serde_json::json;
use tokio_util::sync::CancellationToken;

use crate::{
    args::connection_options::{CliConnectionOptions, connection_command_prefix},
    client::{GarconClient, GarconClientError},
    errors::{CliError, CliErrorPhase, CliExitCode},
    output::{
        CliOutput,
        shell_quote::shell_quote,
        terminal::{terminal_body, terminal_line},
        transcript_message::{format_permission_requested_tool, format_transcript_message},
    },
};

#[derive(Debug, Serialize)]
#[serde(tag = "kind", rename = "status", rename_all = "camelCase")]
pub struct StatusCliCommand {
    #[serde(flatten)]
    pub connection: CliConnectionOptions,
    pub chat_id: ChatId,
    pub message_limit: u64,
    pub json: bool,
}

pub async fn run_chat_status(
    command: &StatusCliCommand,
    client: &GarconClient,
    output: &mut CliOutput<impl Write, impl Write>,
    signal: Option<&CancellationToken>,
) -> Result<(), GarconClientError> {
    let snapshot = client.get_chat_snapshot(command.chat_id.as_str(), command.message_limit, signal).await
        .map_err(|error| {
            if matches!(&error, GarconClientError::Http(http) if http.error_code.as_deref() == Some("SESSION_NOT_FOUND")) {
                CliError::new(CliErrorPhase::ChatStatus, "Session not found (HTTP 404, SESSION_NOT_FOUND)", CliExitCode::InvalidArguments)
                    .with_cause(error).into()
            } else {
                error
            }
        })?;
    let selection = client
        .chat_selection(command.chat_id.as_str(), signal)
        .await;
    let names = status_selection(selection, signal)?;
    let text = if command.json {
        serde_json::to_value(&snapshot).and_then(|mut value| {
            value["promptsAndScripts"] = json!(names);
            serde_json::to_string_pretty(&value)
        })
    } else {
        let names = match names {
            None => "unavailable".into(),
            Some(names) if names.is_empty() => "none".into(),
            Some(names) => terminal_line(&names.join(", ")),
        };
        format_chat_status(&snapshot, Some(&command.connection), Some(&names))
    }
    .map_err(output_error)?;
    output.result(&text).map_err(output_error)?;
    Ok(())
}

fn status_selection(
    selection: Result<ChatPreambleSelectionTargetResponse, GarconClientError>,
    signal: Option<&CancellationToken>,
) -> Result<Option<Vec<String>>, GarconClientError> {
    match selection {
        Ok(target) => Ok(Some(selection_names(&target))),
        Err(error)
            if signal.is_some_and(CancellationToken::is_cancelled)
                || error.diagnostic().exit_code == CliExitCode::Interrupted =>
        {
            Err(error)
        }
        Err(_) => Ok(None),
    }
}

fn selection_names(target: &ChatPreambleSelectionTargetResponse) -> Vec<String> {
    target
        .selection
        .ordered_preamble_ids
        .iter()
        .map(|id| {
            let entry = target
                .projection
                .eligible_preambles
                .iter()
                .find(|row| row.id == *id);
            let Some(entry) = entry else {
                return id.clone();
            };
            let name = entry.alias.as_ref().unwrap_or(&entry.title);
            format!("{name}{}", id.find(':').map_or("", |i| &id[i..]))
        })
        .collect()
}

pub fn format_chat_status(
    snapshot: &ChatSnapshotResponse,
    connection: Option<&CliConnectionOptions>,
    prompts_and_scripts: Option<&str>,
) -> Result<String, serde_json::Error> {
    let chat = &snapshot.chat;
    let queue = &snapshot.control.queue;
    let phase = match snapshot.processing_phase {
        None => "idle",
        Some(ChatProcessingPhase::Running) => "running",
        Some(ChatProcessingPhase::Stopping) => "stopping",
        Some(ChatProcessingPhase::Reconnecting) => "reconnecting",
    };
    let mut lines = vec![
        format!("chat id: {}", chat.id),
        format!(
            "executor: {}",
            effective_executor_id(chat.executor_id.as_deref())
        ),
        format!("status: {phase}"),
        format!("observed at: {}", snapshot.observed_at),
        format!("title: {}", terminal_line(&chat.title)),
        format!("agent: {}", chat.agent_id),
        format!("ownership epoch: {}", chat.agent_ownership_epoch),
        format!("carryover revision: {}", chat.carry_over_revision),
    ];
    for (label, value) in [
        ("model", chat.model.as_deref()),
        ("provider", chat.api_provider_id.as_deref()),
        ("endpoint", chat.model_endpoint_id.as_deref()),
        (
            "protocol",
            chat.model_protocol
                .as_ref()
                .map(|protocol| protocol.as_str()),
        ),
    ] {
        if let Some(value) = value {
            lines.push(format!("{label}: {value}"));
        }
    }
    lines.extend([
        format!("project path: {}", terminal_line(&chat.project_path)),
        format!(
            "tags: {}",
            if chat.tags.is_empty() {
                "none".into()
            } else {
                chat.tags.join(", ")
            }
        ),
    ]);
    if let Some(names) = prompts_and_scripts {
        lines.push(format!("prompts & scripts: {names}"));
    }
    lines.push(format!("queue: {}", queue.entries.len()));
    if let Some(entry) = &queue.steering_entry_id {
        lines.push(format!("queue steering: {entry}"));
    }
    if let Some(pause) = &queue.pause {
        let kind = match pause.kind {
            QueuePauseKind::Manual { .. } => "manual",
            QueuePauseKind::QueuedTurnFailed { .. } => "queued-turn-failed",
            QueuePauseKind::TurnFailed { .. } => "turn-failed",
            QueuePauseKind::CompletionUncertain { .. } => "completion-uncertain",
            QueuePauseKind::Unknown { .. } => "unknown",
        };
        lines.push(format!("queue paused: {kind}"));
    }
    if !snapshot.transient_feed.rows.is_empty() {
        lines.push(format!(
            "pending permissions: {}",
            snapshot.transient_feed.rows.len()
        ));
        for row in &snapshot.transient_feed.rows {
            append_permission(&mut lines, snapshot, row, connection)?;
        }
    }
    match &snapshot.transcript {
        ChatSnapshotTranscript::Unavailable(transcript) => {
            let retryable = if transcript.retryable { "yes" } else { "no" };
            lines.push(format!(
                "transcript: unavailable ({}, retryable: {retryable})",
                transcript.error_code
            ));
            lines.push(format!("transcript message: {}", transcript.message));
        }
        ChatSnapshotTranscript::Available(transcript) => {
            let more = if transcript.has_more {
                ", older messages available"
            } else {
                ""
            };
            lines.push(format!(
                "transcript: view {}, last ordinal {}, showing {}{more}",
                transcript.transcript_view_id,
                transcript.last_ordinal,
                transcript.messages.len(),
            ));
            for entry in &transcript.messages {
                lines.extend([String::new(), format_transcript_message(entry)?]);
            }
        }
        ChatSnapshotTranscript::NotRequested => {}
    }
    Ok(terminal_body(&lines.join("\n")))
}

fn append_permission(
    lines: &mut Vec<String>,
    snapshot: &ChatSnapshotResponse,
    row: &TransientFeedRow,
    connection: Option<&CliConnectionOptions>,
) -> Result<(), serde_json::Error> {
    let message = &row.message;
    let instance = &snapshot.transient_feed.server_instance_id;
    lines.extend([
        String::new(),
        format!("permission occurrence: {}", row.permission_occurrence_id),
        format!("permission run: {}", row.run_id),
        format!("permission server instance: {instance}"),
        format!("requested tool: {}", message.requested_tool.message_type()),
        format!(
            "requested tool details:\n{}",
            format_permission_requested_tool(&message.requested_tool)?
        ),
    ]);
    if let Some(reason) = message.reason.as_ref().filter(|reason| !reason.is_empty()) {
        lines.push(format!("permission reason: {}", terminal_line(reason)));
    }
    let command = |verb: &str, args: Vec<String>| {
        connection.map(|connection| {
            let mut parts = connection_command_prefix(connection);
            parts.extend([
                verb.into(),
                shell_quote(snapshot.chat.id.as_str()),
                shell_quote(&row.permission_occurrence_id),
            ]);
            parts.extend(args);
            parts.extend([
                "--run".into(),
                shell_quote(&row.run_id),
                "--server-instance".into(),
                shell_quote(instance),
            ]);
            parts.join(" ")
        })
    };
    if let ToolUseChatMessage::AskUserQuestion { questions, .. } = &message.requested_tool {
        let free_text = questions
            .iter()
            .any(|question| question.allow_free_text == Some(true));
        let notes = questions
            .iter()
            .any(|question| question.allow_notes == Some(true));
        let options = questions
            .iter()
            .any(|question| !question.options.is_empty());
        let empty = (options || free_text)
            && questions.iter().any(|question| {
                question.options.is_empty() && question.allow_free_text != Some(true)
            });
        lines.push(if free_text {
            "action: use permission-answer with the exact question IDs above and option selections or free text where allowed"
        } else if options {
            "action: use permission-answer with the exact question and option IDs above"
        } else {
            "action: use permission-answer with the exact question IDs above and empty option selections"
        }.into());
        if empty {
            lines.push("empty selections: questions without options or free text require selectedOptionIds: []".into());
        }
        if notes {
            lines.push("notes: selected options may include text when allowNotes is true".into());
        }
        if connection.is_some() {
            for (enabled, label, selected, text) in [
                (
                    !free_text || options,
                    "answer command template",
                    options,
                    None,
                ),
                (
                    free_text,
                    "text answer command template",
                    false,
                    Some("ANSWER_TEXT"),
                ),
                (
                    notes,
                    "option with notes command template",
                    true,
                    Some("NOTE_TEXT"),
                ),
                (empty, "empty selection command template", false, None),
            ] {
                if !enabled {
                    continue;
                }
                let payload = serde_json::to_string(&[AskUserQuestionAnswerPayload {
                    question_id: "QUESTION_ID".into(),
                    selected_option_ids: if selected {
                        vec!["OPTION_ID".into()]
                    } else {
                        vec![]
                    },
                    text: text.map(str::to_owned),
                }])?;
                if let Some(text) = command(
                    "permission-answer",
                    vec!["--answers".into(), shell_quote(&payload)],
                ) {
                    lines.push(format!("{label}: {text}"));
                }
            }
        }
    } else if let Some(text) = command("permission-decision", vec!["allow".into()]) {
        lines.push(format!("allow command: {text}"));
    }
    if let Some(text) = command("permission-decision", vec!["deny".into()]) {
        lines.push(format!("deny command: {text}"));
    }
    Ok(())
}

fn output_error(error: impl std::error::Error + 'static) -> CliError {
    CliError::new(
        CliErrorPhase::ChatStatus,
        error.to_string(),
        CliExitCode::ConnectionFailure,
    )
    .with_cause(error)
}

#[test]
fn cancelled_selection_read_propagates_the_body_error() {
    let signal = CancellationToken::new();
    signal.cancel();
    let error = CliError::new(
        CliErrorPhase::ChatStatus,
        "Unreadable body",
        CliExitCode::ConnectionFailure,
    );
    let result = status_selection(Err(error.into()), Some(&signal));
    assert_eq!(result.unwrap_err().diagnostic().message, "Unreadable body");
}
