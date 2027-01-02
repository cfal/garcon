use std::collections::HashMap;

use garcon_base::task_worker::TaskFailure;
use garcon_contract::{
    chat_handoff_artifact_contracts::{
        CHAT_HANDOFF_ARTIFACT_EXCLUSION_CATEGORIES, ChatHandoffArtifactExcludedEntryCount,
    },
    chat_types::{ChatMessage, ToolUseChatMessage},
    transcript_notice_details::TranscriptNoticeDetail,
    transcript_projection::{
        PrioritizedProjectionEntry, ProjectionCost, ProjectionInput, projection_priority_level,
        select_prioritized_projection,
    },
    transcript_seed::{is_publication_gap_message, project_tool_use_summary},
};
use garcon_js::{Number, utf16};
use garcon_ledger::export_fold::TranscriptExportEntry;
use tokio_util::sync::CancellationToken;

use super::{check_cancelled, model::*};
use crate::diagnostics::task_failure;
use crate::transcript_export::{
    redact_data_url,
    values::{text_safe, xml_attribute, xml_text},
};

pub(crate) const HANDOFF_ARTIFACT_BODY_MAX_CHARS: usize = 4_000;

pub fn fold_handoff_artifact_entries(
    entries: &[TranscriptExportEntry],
    stop: &CancellationToken,
) -> Result<SourceFold, TaskFailure> {
    let mut source = Vec::new();
    let mut excluded = HashMap::new();
    let mut has_publication_gap = false;
    let mut turn = 0;
    for entry in entries {
        check_cancelled(stop)?;
        match entry {
            TranscriptExportEntry::Message {
                ordinal,
                category,
                message,
            } => {
                has_publication_gap |= is_publication_gap_message(message);
                if garcon_contract::transcript_seed::is_user_turn(message) && !source.is_empty() {
                    turn += 1;
                }
                if let Some(projected) = project_entry(*ordinal, turn, message)? {
                    source.push(projected);
                } else {
                    *excluded.entry(*category).or_insert(0) += 1;
                }
            }
            TranscriptExportEntry::RunEnded { category, .. } => {
                *excluded.entry(garcon_contract::transcript_entry_categories::TranscriptEntryCategory::Optional(*category)).or_insert(0) += 1;
            }
        }
    }
    let excluded_entry_counts = CHAT_HANDOFF_ARTIFACT_EXCLUSION_CATEGORIES
        .iter()
        .filter_map(|category| {
            excluded
                .get(category)
                .map(|&count| ChatHandoffArtifactExcludedEntryCount {
                    category: *category,
                    count,
                })
        })
        .collect();
    Ok(SourceFold {
        eligible_entry_count: source.len() as u64,
        entries: source,
        has_publication_gap,
        source_entry_count: entries.len() as u64,
        excluded_entry_counts,
    })
}

fn project_entry(
    ordinal: u64,
    turn: usize,
    message: &ChatMessage,
) -> Result<Option<SourceEntry>, TaskFailure> {
    let mut attributes = Vec::new();
    let mut prefix = None;
    let (kind, tag, body, abridged) = match message {
        ChatMessage::ToolUse(tool) => {
            let kind = tool.message_type();
            attributes.push(Attribute::new("type", kind));
            let (text, abridged) = if matches!(
                tool,
                ToolUseChatMessage::Schedule { .. }
                    | ToolUseChatMessage::AntigravityEnterPlanMode { .. }
                    | ToolUseChatMessage::AntigravityExitPlanMode { .. }
            ) {
                let summary = project_tool_use_summary(
                    tool,
                    Some(&|value| redact_data_url(value).into_owned()),
                );
                prefix = summary
                    .prefix_before_literal
                    .map(|s| text_safe(&s).into_owned());
                (text_safe(&summary.text).into_owned(), summary.abridged)
            } else {
                let summary = project_tool_use_summary(tool, None);
                let (text, abridged) = artifact_body(&summary.text);
                (text, abridged || summary.abridged)
            };
            (
                kind,
                EntryTag::ToolCall,
                (!text.is_empty()).then_some(text),
                abridged,
            )
        }
        ChatMessage::User(user) => {
            let value = serde_json::to_value(user).map_err(|err| task_failure(&err))?;
            if value["metadata"]["contentMode"] == "literal" {
                attributes.push(Attribute::new("content-mode", "literal"));
            }
            if let Some(presentation) =
                crate::transcript_rendering::cli_presentation(&value["presentation"])
            {
                attributes.push(Attribute::new("origin", "cli"));
                for key in ["style", "title"] {
                    if let Some(value) = presentation.get(key).and_then(serde_json::Value::as_str) {
                        attributes.push(Attribute::new(key, value));
                    }
                }
            }
            let (body, abridged) = artifact_body(&user.content);
            (
                "user-message",
                EntryTag::User,
                Some(body),
                abridged
                    || user
                        .images
                        .as_ref()
                        .is_some_and(|images| !images.is_empty()),
            )
        }
        ChatMessage::Assistant(assistant) => {
            let (body, abridged) = artifact_body(&assistant.content);
            (
                "assistant-message",
                EntryTag::Assistant,
                Some(body),
                abridged,
            )
        }
        ChatMessage::AssistantProgress(progress) => {
            let (body, abridged) = artifact_body(&progress.content);
            (
                "assistant-progress",
                EntryTag::AssistantProgress,
                Some(body),
                abridged,
            )
        }
        ChatMessage::CommandOutput(command) => {
            use garcon_contract::chat_types::{CommandOutputChannel, CommandOutputFormat};
            attributes.push(Attribute::new(
                "channel",
                match command.channel {
                    CommandOutputChannel::Stdout => "stdout",
                    CommandOutputChannel::Stderr => "stderr",
                },
            ));
            attributes.push(Attribute::new(
                "format",
                match command.format {
                    CommandOutputFormat::Plain => "plain",
                    CommandOutputFormat::Markdown => "markdown",
                },
            ));
            let (body, abridged) = artifact_body(&command.content);
            (
                "command-output",
                EntryTag::CommandOutput,
                Some(body),
                abridged,
            )
        }
        ChatMessage::CommandResult(command) => {
            let result = serde_json::to_value(&command.result).map_err(|err| task_failure(&err))?;
            attributes.push(Attribute::new(
                "outcome",
                result["outcome"].as_str().unwrap_or_default(),
            ));
            let (body, abridged) = artifact_body(&command.content);
            (
                "command-result",
                EntryTag::CommandResult,
                Some(body),
                abridged,
            )
        }
        ChatMessage::Compaction(compaction) => {
            use garcon_contract::chat_types::CompactionTrigger;
            attributes.push(Attribute::new(
                "trigger",
                match compaction.trigger {
                    CompactionTrigger::Auto => "auto",
                    CompactionTrigger::Manual => "manual",
                },
            ));
            let (body, abridged) = artifact_body(&compaction.summary);
            (
                "assistant-message",
                EntryTag::Compaction,
                Some(body),
                abridged,
            )
        }
        ChatMessage::AgentSwitch(switch) => {
            attributes.extend([
                Attribute::new("from-agent", &switch.from_agent_id),
                Attribute::new("to-agent", &switch.to_agent_id),
            ]);
            for (name, value) in [
                ("from-model", &switch.from_model),
                ("to-model", &switch.to_model),
            ] {
                if let Some(value) = value {
                    attributes.push(Attribute::new(name, value));
                }
            }
            ("assistant-message", EntryTag::Handoff, None, false)
        }
        ChatMessage::Notice(notice)
            if notice.detail == Some(TranscriptNoticeDetail::HandoffSummary) =>
        {
            attributes.push(Attribute::new("type", "handoff-summary"));
            let (body, abridged) = artifact_body(&notice.content);
            ("assistant-message", EntryTag::Notice, Some(body), abridged)
        }
        _ => {
            let Some(content) = garcon_contract::transcript_seed::received_envelope(message) else {
                return Ok(None);
            };
            let (body, abridged) = artifact_body(&content);
            ("user-message", EntryTag::User, Some(body), abridged)
        }
    };
    Ok(Some(SourceEntry {
        ordinal,
        turn,
        level: projection_priority_level(kind),
        tag,
        body,
        prefix_before_literal: prefix,
        abridged,
        attributes,
    }))
}

fn artifact_body(value: &str) -> (String, bool) {
    let redacted = redact_data_url(value);
    let safe = text_safe(&redacted);
    if utf16::len(&safe) > HANDOFF_ARTIFACT_BODY_MAX_CHARS {
        return (
            format!(
                "{}...",
                utf16::truncate(&safe, HANDOFF_ARTIFACT_BODY_MAX_CHARS - 3)
            ),
            true,
        );
    }
    (safe.into_owned(), redacted.as_ref() != value)
}

pub fn render_handoff_artifact_entry(
    source: &SourceEntry,
    body: Option<&str>,
    abridged: bool,
) -> String {
    let tag = source.tag.as_str();
    let mut text = format!("    <{tag} ordinal=\"{}\"", source.ordinal);
    use std::fmt::Write;
    for attribute in &source.attributes {
        let _ = write!(
            text,
            " {}=\"{}\"",
            attribute.name,
            xml_attribute(&attribute.value)
        );
    }
    if abridged {
        text.push_str(" abridged=\"true\"");
    }
    if let Some(body) = body {
        let _ = write!(
            text,
            ">\n      <text>{}</text>\n    </{tag}>",
            xml_text(body)
        );
    } else {
        text.push_str("/>");
    }
    text
}

struct Adapter<'a> {
    source: &'a SourceEntry,
    full: String,
}

impl PrioritizedProjectionEntry for Adapter<'_> {
    fn level(&self) -> usize {
        self.source.level
    }
    fn turn(&self) -> f64 {
        self.source.turn as f64
    }
    fn text(&self) -> &str {
        &self.full
    }
    fn refit(&self, max: f64, cost: &ProjectionCost<'_>) -> String {
        if cost(&self.full) <= max {
            return self.full.clone();
        }
        let Some(body) = self.source.body.as_deref() else {
            return String::new();
        };
        let candidate = |text: &str| {
            render_handoff_artifact_entry(self.source, Some(&format!("{text}...")), true)
        };
        if cost(&candidate("")) > max {
            return String::new();
        }
        let text = self.source.prefix_before_literal.as_deref().unwrap_or(body);
        let mut boundaries = text.char_indices().map(|(i, _)| i).collect::<Vec<_>>();
        boundaries.push(text.len());
        let mut low = 0;
        let mut high = boundaries.len() - 1;
        while low < high {
            let middle = (low + high).div_ceil(2);
            if cost(&candidate(&text[..boundaries[middle]])) <= max {
                low = middle;
            } else {
                high = middle - 1;
            }
        }
        candidate(&text[..boundaries[low]])
    }
}

pub fn select_handoff_artifact_entries<'a>(
    entries: &'a [SourceEntry],
    maximum_cost: f64,
    cost: &ProjectionCost<'_>,
    stop: &CancellationToken,
) -> Result<Selection<'a>, TaskFailure> {
    let mut selected = HashMap::new();
    let mut admission_cost = Number(0.0);
    if maximum_cost > 0.0 {
        let all = entries
            .iter()
            .map(|source| {
                check_cancelled(stop)?;
                Ok(Adapter {
                    source,
                    full: render_handoff_artifact_entry(
                        source,
                        source.body.as_deref(),
                        source.abridged,
                    ),
                })
            })
            .collect::<Result<Vec<_>, TaskFailure>>()?;
        let adapters = all.iter().collect::<Vec<_>>();
        let cost_line = |text: &str| {
            if stop.is_cancelled() {
                f64::INFINITY
            } else {
                cost(&format!("{text}\n"))
            }
        };
        let projection = select_prioritized_projection(ProjectionInput {
            entries: &adapters,
            turn_count: entries.last().map_or(0.0, |entry| (entry.turn + 1) as f64),
            maximum_cost,
            truncation_marker_cost: cost("    <gap omitted-entries=\"1\"/>\n"),
            cost: &cost_line,
            recent_turns_verbatim: Some(3.0),
        });
        check_cancelled(stop)?;
        admission_cost = projection.admission_cost;
        for entry in projection.selected {
            let source = entry.entry.source;
            let abridged = source.abridged || entry.text != entry.entry.full;
            selected.insert(
                source.ordinal,
                RenderedEntry {
                    source,
                    abridged,
                    xml: entry.text.into_owned(),
                },
            );
        }
    }
    let included_entry_count = selected.len() as u64;
    let budget_omitted_entry_count = entries.len() as u64 - included_entry_count;
    let abridged_entry_count = selected.values().filter(|entry| entry.abridged).count() as u64;
    let mut nodes = Vec::new();
    let mut previous = None;
    let mut omitted = 0;
    let mut gap_count = 0;
    for source in entries {
        if let Some(entry) = selected.remove(&source.ordinal) {
            if omitted != 0 {
                nodes.push(Node::Gap {
                    gap: Gap {
                        after_ordinal: previous,
                        before_ordinal: Some(source.ordinal),
                        omitted_eligible_entry_count: omitted,
                    },
                });
                gap_count += 1;
                omitted = 0;
            }
            previous = Some(source.ordinal);
            nodes.push(Node::Entry { entry });
        } else {
            omitted += 1;
        }
    }
    if omitted != 0 {
        nodes.push(Node::Gap {
            gap: Gap {
                after_ordinal: previous,
                before_ordinal: None,
                omitted_eligible_entry_count: omitted,
            },
        });
        gap_count += 1;
    }
    Ok(Selection {
        nodes,
        admission_cost,
        included_entry_count,
        budget_omitted_entry_count,
        abridged_entry_count,
        gap_count,
        projection_truncated: budget_omitted_entry_count > 0 || abridged_entry_count > 0,
    })
}

#[test]
fn handoff_preserves_the_name_and_hidden_id_chosen_for_the_agent() {
    let content = "<garcon-message name=\"audit: Review\">\nDone\n</garcon-message>";
    let message = garcon_contract::chat_types::parse_chat_message(&serde_json::json!({
        "type":"user-message", "content":content,
        "presentation":{"origin":"cli","replyFrom":"1787974832309199"}
    }))
    .unwrap()
    .unwrap();
    let entry = project_entry(1, 0, &message).unwrap().unwrap();
    assert_eq!(entry.body.as_deref(), Some(content));
    assert!(entry.attributes.is_empty());
    for (id, title, expected) in [
        (None, "Message from audit: Review", content),
        (
            Some("1787974832309199"),
            "Message from chat 1787974832309199",
            "<garcon-message from=\"1787974832309199\">\nDone\n</garcon-message>",
        ),
    ] {
        let notice = garcon_contract::chat_types::parse_chat_message(&serde_json::json!({
            "type":"transcript-notice","timestamp":"2026-01-01T00:00:00.000Z",
            "title":title,"content":"Done",
            "detail":{"type":"inter-agent-message-received","fromChatId":id}
        }))
        .unwrap()
        .unwrap();
        let entry = project_entry(1, 0, &notice).unwrap().unwrap();
        assert_eq!(entry.body.as_deref(), Some(expected));
        let history =
            garcon_contract::transcript_seed::create_carryover_transcript(&[notice], 0.0, None)
                .unwrap()
                .unwrap();
        assert!(history.prefix.contains("Done"));
    }
}
