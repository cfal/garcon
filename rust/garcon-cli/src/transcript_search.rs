use std::io::Write;

use garcon_contract::chat_search::{TranscriptSearchPhase, TranscriptSearchStatusResponse};
use serde_json::json;
use tokio_util::sync::CancellationToken;

use crate::{
    errors::{CliError, CliErrorPhase, CliExitCode},
    garcon_client::{GarconClient, GarconClientError},
    output::CliOutput,
};

#[derive(Debug, Clone, Copy)]
pub enum TranscriptSearchAction {
    Status,
    Rebuild,
    Enable,
    Disable,
}

pub async fn run_transcript_search_administration(
    action: TranscriptSearchAction,
    json_output: bool,
    client: &GarconClient,
    output: &mut CliOutput<impl Write, impl Write>,
    signal: Option<&CancellationToken>,
) -> Result<(), GarconClientError> {
    let text = match action {
        TranscriptSearchAction::Status => {
            let status = client.get_transcript_search_status(signal).await?;
            if json_output {
                serde_json::to_string_pretty(&status)
            } else {
                Ok(format_transcript_search_status(&status))
            }
        }
        TranscriptSearchAction::Rebuild => {
            let response = client.rebuild_transcript_search(signal).await?;
            if json_output {
                serde_json::to_string_pretty(&response)
            } else {
                Ok(format!(
                    "transcript search: rebuild started\nphase: {}",
                    phase(response.status.status.phase)
                ))
            }
        }
        TranscriptSearchAction::Enable | TranscriptSearchAction::Disable => {
            let enabled = matches!(action, TranscriptSearchAction::Enable);
            let settings = client
                .set_transcript_search_enabled(enabled, signal)
                .await?;
            if json_output {
                serde_json::to_string_pretty(
                    &json!({ "enabled": settings.features.transcript_search.enabled,
                    "settingsVersion": settings.version }),
                )
            } else {
                Ok(format!(
                    "transcript search: {}\nsettings version: {}",
                    if settings.features.transcript_search.enabled {
                        "enabled"
                    } else {
                        "disabled"
                    },
                    settings.version
                ))
            }
        }
    }
    .map_err(output_error)?;
    output.result(&text).map_err(output_error)?;
    Ok(())
}

pub fn format_transcript_search_status(response: &TranscriptSearchStatusResponse) -> String {
    let status = &response.status;
    let chats = &status.chats;
    let stats = &response.query_stats;
    let latency = |p50, p95, max| format!("p50 {p50}, p95 {p95}, max {max}");
    [
        format!("transcript search: {}", phase(status.phase)),
        format!("updated at: {}", status.updated_at),
        format!("chats total: {}", chats.total),
        format!("chats indexed: {}", chats.indexed),
        format!("chats pending: {}", chats.pending),
        format!("chats failed: {}", chats.failed),
        format!("chats unindexed: {}", chats.unindexed),
        format!("queued jobs: {}", status.queued_jobs),
        format!("backlog rows: {}", status.backlog_rows),
        format!(
            "resync: {}",
            status.resync.map_or_else(
                || "none".into(),
                |value| format!("{}/{}", value.completed_chats, value.total_chats)
            )
        ),
        format!(
            "active chat: {}",
            status.active_chat.map_or_else(
                || "none".into(),
                |value| format!("{}/{}", value.position, value.total)
            )
        ),
        format!(
            "last error: {}",
            status.last_error_code.as_deref().unwrap_or("none")
        ),
        format!("queries served: {}", stats.served),
        format!("queries timed out: {}", stats.timed_out),
        format!("queries rejected busy: {}", stats.rejected_busy),
        format!(
            "execution latency ms: {}",
            latency(stats.p50_ms, stats.p95_ms, stats.max_ms)
        ),
        format!(
            "admission latency ms: {}",
            latency(
                stats.admission_p50_ms,
                stats.admission_p95_ms,
                stats.admission_max_ms
            )
        ),
        format!(
            "total latency ms: {}",
            latency(stats.total_p50_ms, stats.total_p95_ms, stats.total_max_ms)
        ),
    ]
    .join("\n")
}

fn phase(phase: TranscriptSearchPhase) -> &'static str {
    match phase {
        TranscriptSearchPhase::Disabled => "disabled",
        TranscriptSearchPhase::Opening => "opening",
        TranscriptSearchPhase::Rebuilding => "rebuilding",
        TranscriptSearchPhase::Ready => "ready",
        TranscriptSearchPhase::Degraded => "degraded",
        TranscriptSearchPhase::Failed => "failed",
    }
}

fn output_error(error: impl std::error::Error + 'static) -> CliError {
    CliError::new(
        CliErrorPhase::ChatSearch,
        error.to_string(),
        CliExitCode::ConnectionFailure,
    )
    .with_cause(error)
}
