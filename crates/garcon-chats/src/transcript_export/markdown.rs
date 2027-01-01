use std::{collections::HashMap, fmt::Write};

use garcon_base::task_worker::TaskFailure;
use garcon_contract::chat_types::ChatMessage;
use garcon_ledger::export_fold::TranscriptExportEntry;
use tokio_util::sync::CancellationToken;

use super::{
    Document, check_cancelled,
    values::{Entry, text_safe},
};
use crate::diagnostics::task_failure;

pub(super) fn render(
    model: Document<'_>,
    projected: &HashMap<u64, ChatMessage>,
    token: &CancellationToken,
) -> Result<String, TaskFailure> {
    let mut output = format!(
        "# Transcript export \u{2014} {}\n\nChat `{}` \u{b7} Agent `{}`",
        single_line(&model.chat.title),
        inline(model.chat.id.as_str()),
        inline(&model.chat.agent_id)
    );
    if let Some(model) = &model.chat.model {
        let _ = write!(output, " \u{b7} Model `{}`", inline(model));
    }
    output.push('\n');
    for (index, omitted) in model
        .omitted
        .iter()
        .filter(|count| count.count > 0)
        .enumerate()
    {
        output.push_str(if index == 0 { "\n> Omitted: " } else { ", " });
        let category =
            serde_json::to_value(omitted.category).map_err(|error| task_failure(&error))?;
        let _ = write!(
            output,
            "{} {}",
            category.as_str().unwrap_or_default(),
            omitted.count
        );
    }
    if model.omitted.iter().any(|count| count.count > 0) {
        output.push('\n');
    }
    output.push('\n');
    for entry in model.entries {
        check_cancelled(token)?;
        let projection = match entry {
            TranscriptExportEntry::Message { ordinal, .. } => projected.get(ordinal),
            TranscriptExportEntry::RunEnded { .. } => None,
        };
        append_entry(&mut output, Entry::new(entry, projection)?);
    }
    output.truncate(output.trim_end_matches('\n').len());
    output.push('\n');
    Ok(output)
}

fn append_entry(output: &mut String, entry: Entry) {
    let label = entry
        .preambles
        .as_ref()
        .map_or_else(|| entry_label(&entry), |p| p.label().into());
    let _ = write!(output, "## [{}] {label}", entry.ordinal);
    if let Some(cli) = &entry.cli {
        output.push_str(" \u{2014} CLI");
        if let Some(style) = &cli.style {
            let _ = write!(output, " {style}");
        }
        if let Some(title) = &cli.title {
            let _ = write!(output, ": {}", single_line(title));
        }
    }
    output.push_str("\n\n");
    let preamble_text = entry
        .preambles
        .as_ref()
        .map(|preambles| text_safe(&preambles.titles()).into_owned());
    let body = preamble_text.as_deref().or(entry.text.as_deref());
    if let Some(text) = body {
        if entry.preambles.is_some() {
            let line = single_line(text);
            let line = line.trim_start();
            let digits = line.bytes().take_while(u8::is_ascii_digit).count();
            for (index, c) in line.char_indices() {
                if r"\`*_{}[]()!|>~<&".contains(c)
                    || (index == 0 && "#+-=".contains(c))
                    || (c == '.'
                        && (1..=9).contains(&digits)
                        && index == digits
                        && line[index + 1..]
                            .chars()
                            .next()
                            .is_none_or(char::is_whitespace))
                {
                    output.push('\\');
                }
                output.push(c);
            }
            output.push('\n');
        } else if entry.literal {
            append_fence(output, text, "text");
        } else {
            let _ = writeln!(output, "{text}");
        }
        output.push('\n');
    }

    let tool_id = entry
        .tool_id
        .as_ref()
        .map(|id| ("tool id", id.as_str(), false));
    let fields = entry
        .fields
        .iter()
        .map(|field| (field.name.as_str(), field.value.as_str(), field.is_json));
    let mut previous_multiline = false;
    for (index, (name, value, is_json)) in tool_id.into_iter().chain(fields).enumerate() {
        let multiline = value.contains(['\n', '`']);
        if index > 0 && (multiline || previous_multiline) {
            output.push('\n');
        }
        if multiline {
            let _ = write!(output, "- {name}:\n\n");
            append_fence(output, value, if is_json { "json" } else { "text" });
        } else {
            let _ = writeln!(output, "- {name}: `{value}`");
        }
        previous_multiline = multiline;
    }
    if entry.tool_id.is_some() || !entry.fields.is_empty() {
        output.push('\n');
    }
    if !entry.images.is_empty() {
        output.push_str("Attachments:\n\n");
        for image in entry.images {
            let mime = image.mime_type.as_deref().unwrap_or("unknown media type");
            let _ = writeln!(
                output,
                "- {} ({}, {} encoded bytes) [body omitted from export]",
                single_line(&image.name),
                single_line(mime),
                image.encoded_bytes
            );
        }
        output.push('\n');
    }
}

fn append_fence(output: &mut String, value: &str, language: &str) {
    let (mut longest, mut current) = (0, 0);
    for byte in value.bytes() {
        current = if byte == b'`' { current + 1 } else { 0 };
        longest = longest.max(current);
    }
    let fence = "`".repeat(3.max(longest + 1));
    let _ = writeln!(output, "{fence}{language}\n{value}\n{fence}");
}

fn entry_label(entry: &Entry) -> String {
    match entry.tag() {
        "user" => "User".into(),
        "assistant" => "Assistant".into(),
        "tool-call" => format!("Tool call \u{2014} {}", entry.kind),
        "permission" => format!(
            "Permission \u{2014} {}",
            entry.kind.trim_start_matches("permission-")
        ),
        "cli-row" => "CLI row".into(),
        tag => {
            let mut label = tag.replace('-', " ");
            if let Some(first) = label.get_mut(..1) {
                first.make_ascii_uppercase();
            }
            label
        }
    }
}

fn inline(text: &str) -> String {
    single_line(text).replace('`', "\\`")
}

fn single_line(text: &str) -> String {
    let mut output = String::with_capacity(text.len());
    let mut previous_break = false;
    for c in text_safe(text).chars() {
        let line_break = matches!(c, '\r' | '\n');
        if !line_break {
            output.push(c);
        } else if !previous_break {
            output.push(' ');
        }
        previous_break = line_break;
    }
    output
}
