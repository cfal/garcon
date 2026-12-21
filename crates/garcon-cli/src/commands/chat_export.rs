use std::io::Write;

use garcon_contract::{
    chat_export_contracts::{
        TranscriptExportCategory, TranscriptExportFormat, TranscriptExportResponse,
    },
    chat_id::ChatId,
};
use garcon_js::path::native;
use serde::Serialize;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::{
    args::connection_options::CliConnectionOptions,
    client::{GarconClient, GarconClientError},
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
#[serde(tag = "kind", rename = "export", rename_all = "camelCase")]
pub struct ExportCliCommand {
    #[serde(flatten)]
    pub connection: CliConnectionOptions,
    pub chat_id: ChatId,
    pub format: TranscriptExportFormat,
    pub exclusions: Vec<TranscriptExportCategory>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub output_path: Option<String>,
    pub force: bool,
}

pub(crate) fn format_name(format: TranscriptExportFormat) -> &'static str {
    match format {
        TranscriptExportFormat::Markdown => "markdown",
        TranscriptExportFormat::Xml => "xml",
    }
}

pub(crate) fn export_category_name(category: TranscriptExportCategory) -> &'static str {
    use garcon_contract::transcript_entry_categories::TranscriptEntryOptionalCategory::*;
    match category {
        ToolCalls => "tool-calls",
        ToolResults => "tool-results",
        Reasoning => "reasoning",
        Permissions => "permissions",
        Diagnostics => "diagnostics",
        Handoffs => "handoffs",
    }
}

pub(crate) fn render_export_receipt(
    response: &TranscriptExportResponse,
    output_path: &str,
) -> String {
    let omitted = response
        .omitted
        .iter()
        .map(|entry| format!("{} {}", export_category_name(entry.category), entry.count))
        .collect::<Vec<_>>()
        .join(", ");
    [
        format!("chat id: {}", response.chat_id),
        format!("format: {}", format_name(response.format)),
        format!("output: {output_path}"),
        format!("transcript view id: {}", response.transcript_view_id),
        format!("last ordinal: {}", response.last_ordinal),
        format!("entries: {}", response.entry_count),
        format!(
            "omitted: {}",
            if omitted.is_empty() { "none" } else { &omitted }
        ),
        format!("bytes: {}", response.document.len()),
    ]
    .iter()
    .map(|line| terminal_line(line))
    .collect::<Vec<_>>()
    .join("\n")
}

pub(crate) async fn run_chat_export(
    command: &ExportCliCommand,
    client: &GarconClient,
    output: &mut CliOutput<impl Write, impl Write>,
    cwd: &str,
    signal: Option<&CancellationToken>,
) -> Result<(), GarconClientError> {
    let path = command
        .output_path
        .as_deref()
        .map(|path| native::resolve(cwd, &[path]));
    let target = path.as_deref().map(|output_path| DocumentOutput {
        output_path,
        phase: CliErrorPhase::Export,
        noun: "transcript export",
        no_overwrite_hint: None,
    });
    if let Some(target) = target
        && !command.force
    {
        refuse_existing_document_output(target).await?;
    }
    let response = client
        .get_transcript_export(
            command.chat_id.as_str(),
            command.format,
            &command.exclusions,
            signal,
        )
        .await?;
    if signal.is_some_and(CancellationToken::is_cancelled) {
        return Err(CliError::new(
            CliErrorPhase::Export,
            "terminal interrupted",
            CliExitCode::Interrupted,
        )
        .into());
    }
    let written = if let Some(target) = target {
        publish_atomic_document(
            target,
            &response.document,
            command.force,
            "garcon-export",
            signal,
            Uuid::new_v4,
        )
        .await?;
        output.result(&render_export_receipt(&response, target.output_path))
    } else {
        output.document(&response.document)
    };
    written.map_err(|error| {
        CliError::new(
            CliErrorPhase::Export,
            error.to_string(),
            CliExitCode::ConnectionFailure,
        )
        .with_cause(error)
        .into()
    })
}
