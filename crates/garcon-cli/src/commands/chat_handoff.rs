use std::io::Write;

use garcon_contract::{
    chat_handoff_artifact_contracts::ChatHandoffArtifactResponse, chat_id::ChatId,
    handoff_sizing::AgentSwitchContextWindowTokens,
    transcript_entry_categories::TranscriptEntryCategory,
};
use garcon_js::path::native;
use serde::Serialize;
use sha2::{Digest, Sha256};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::{
    args::connection_options::CliConnectionOptions,
    client::{GarconClient, GarconClientError},
    commands::chat_export::export_category_name,
    errors::{CliError, CliErrorPhase, CliExitCode},
    output::{
        CliOutput,
        atomic_document::{
            DocumentOutput, publish_atomic_document, refuse_existing_document_output,
        },
        terminal::terminal_line,
    },
};

#[derive(Debug, Serialize)]
#[serde(tag = "kind", rename = "handoff", rename_all = "camelCase")]
pub struct HandoffCliCommand {
    #[serde(flatten)]
    pub connection: CliConnectionOptions,
    pub chat_id: ChatId,
    pub context_window_tokens: AgentSwitchContextWindowTokens,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub output_path: Option<String>,
    pub force: bool,
}

pub(crate) fn render_handoff_receipt(
    response: &ChatHandoffArtifactResponse,
    output_path: &str,
) -> String {
    let excluded_count: u64 = response
        .excluded_entry_counts
        .iter()
        .map(|entry| entry.count)
        .sum();
    let excluded = response
        .excluded_entry_counts
        .iter()
        .map(|entry| {
            let category = match entry.category {
                TranscriptEntryCategory::Conversation => "conversation",
                TranscriptEntryCategory::Optional(category) => export_category_name(category),
            };
            format!("{category} {}", entry.count)
        })
        .collect::<Vec<_>>()
        .join(", ");
    let bytes = response.document.as_bytes();
    [
        "operation: read-only handoff artifact".into(),
        format!("chat id: {}", response.chat_id),
        format!("output: {output_path}"),
        format!("generated at: {}", response.generated_at),
        format!("transcript view id: {}", response.transcript_view_id),
        format!("last ordinal: {}", response.last_ordinal),
        format!("context window: {} tokens", response.context_window_tokens),
        format!(
            "usable artifact budget: {} tokens (75%; usage estimated)",
            response.usable_token_budget
        ),
        format!("artifact estimate: {} tokens", response.estimated_tokens),
        format!("fold: {}", response.fold),
        format!("source export entries: {}", response.source_entry_count),
        format!("eligible entries: {}", response.eligible_entry_count),
        format!(
            "fixed-fold excluded entries: {excluded_count} ({})",
            if excluded.is_empty() {
                "none"
            } else {
                &excluded
            }
        ),
        format!(
            "included eligible entries: {}",
            response.included_entry_count
        ),
        format!(
            "budget-omitted eligible entries: {}",
            response.budget_omitted_entry_count
        ),
        format!(
            "abridged included entries: {}",
            response.abridged_entry_count
        ),
        format!("gaps: {} (eligible entries only)", response.gap_count),
        format!(
            "projection truncated: {}",
            if response.projection_truncated {
                "yes"
            } else {
                "no"
            }
        ),
        format!("code units: {}", response.document_code_units),
        format!("bytes: {}", bytes.len()),
        format!("sha256: {:x}", Sha256::digest(bytes)),
    ]
    .iter()
    .map(|line| terminal_line(line))
    .collect::<Vec<_>>()
    .join("\n")
}

pub(crate) async fn run_chat_handoff(
    command: &HandoffCliCommand,
    client: &GarconClient,
    output: &mut CliOutput<impl Write, impl Write>,
    cwd: &str,
    signal: Option<&CancellationToken>,
) -> Result<(), GarconClientError> {
    let phase = CliErrorPhase::HandoffArtifact;
    let path = command
        .output_path
        .as_deref()
        .map(|path| native::resolve(cwd, &[path]));
    let target = path.as_deref().map(|output_path| DocumentOutput {
        output_path,
        phase,
        noun: "handoff artifact",
        no_overwrite_hint: None,
    });
    if let Some(target) = target
        && !command.force
    {
        refuse_existing_document_output(target).await?;
    }
    let response = client
        .get_chat_handoff_artifact(
            command.chat_id.as_str(),
            command.context_window_tokens,
            signal,
        )
        .await?;
    if signal.is_some_and(CancellationToken::is_cancelled) {
        return Err(CliError::new(phase, "terminal interrupted", CliExitCode::Interrupted).into());
    }
    let written = if let Some(target) = target {
        publish_atomic_document(
            target,
            &response.document,
            command.force,
            "garcon-handoff",
            signal,
            Uuid::new_v4,
        )
        .await?;
        output.result(&render_handoff_receipt(&response, target.output_path))
    } else {
        output.document(&response.document)
    };
    written.map_err(|error| {
        CliError::new(phase, error.to_string(), CliExitCode::ConnectionFailure)
            .with_cause(error)
            .into()
    })
}
