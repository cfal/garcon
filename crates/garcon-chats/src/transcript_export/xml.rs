use std::fmt::Write;

use garcon_base::task_worker::TaskFailure;
use garcon_contract::chat_export_contracts::TRANSCRIPT_EXPORT_CATEGORIES;
use tokio_util::sync::CancellationToken;

use super::{
    Document, check_cancelled,
    values::{Entry, xml_attribute as attribute, xml_text as text},
};
use crate::diagnostics::task_failure;

pub(super) fn render(
    model: Document<'_>,
    token: &CancellationToken,
) -> Result<String, TaskFailure> {
    let mut output = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<transcript-export version=\"1\">\n  <chat id=\"{}\" title=\"{}\" agent=\"{}\"",
        attribute(model.chat.id.as_str()),
        attribute(&model.chat.title),
        attribute(&model.chat.agent_id)
    );
    if let Some(model) = &model.chat.model {
        let _ = write!(output, " model=\"{}\"", attribute(model));
    }
    output.push_str("/>\n");
    let mut has_omitted = false;
    for category in TRANSCRIPT_EXPORT_CATEGORIES {
        if let Some(omitted) = model
            .omitted
            .iter()
            .find(|count| count.category == *category)
            .filter(|count| count.count > 0)
        {
            if !has_omitted {
                output.push_str("  <omitted");
                has_omitted = true;
            }
            let category = serde_json::to_value(category).map_err(|error| task_failure(&error))?;
            let _ = write!(
                output,
                " {}=\"{}\"",
                category.as_str().unwrap_or_default(),
                omitted.count
            );
        }
    }
    if has_omitted {
        output.push_str("/>\n");
    }
    output.push_str("  <entries>\n");
    for entry in model.entries {
        check_cancelled(token)?;
        append_entry(&mut output, Entry::new(entry, None)?);
    }
    output.push_str("  </entries>\n</transcript-export>\n");
    Ok(output)
}

fn append_entry(output: &mut String, entry: Entry) {
    if let Some(preambles) = &entry.preambles {
        let tag = if preambles.applied {
            "preambles-applied"
        } else {
            "preambles-updated"
        };
        let _ = writeln!(output, "    <{tag} ordinal=\"{}\">", entry.ordinal);
        for (id, title) in &preambles.items {
            let _ = writeln!(
                output,
                "      <preamble id=\"{}\" title=\"{}\"/>",
                attribute(id),
                attribute(title)
            );
        }
        let _ = writeln!(output, "    </{tag}>");
        return;
    }
    let tag = entry.tag();
    let _ = write!(output, "    <{tag} ordinal=\"{}\"", entry.ordinal);
    if matches!(tag, "tool-call" | "permission") {
        let _ = write!(output, " type=\"{}\"", attribute(&entry.kind));
    }
    if let Some(id) = &entry.tool_id {
        let _ = write!(output, " tool-id=\"{}\"", attribute(id));
    }
    if let Some(cli) = &entry.cli {
        output.push_str(" origin=\"cli\"");
        if let Some(style) = &cli.style {
            let _ = write!(output, " style=\"{style}\"");
        }
        if let Some(title) = &cli.title {
            let _ = write!(output, " title=\"{}\"", attribute(title));
        }
    }
    if entry.text.is_none() && entry.fields.is_empty() && entry.images.is_empty() {
        output.push_str("/>\n");
        return;
    }
    output.push_str(">\n");
    if let Some(content) = &entry.text {
        let _ = writeln!(output, "      <text>{}</text>", text(content));
    }
    for field in &entry.fields {
        let encoding = if field.is_json {
            " encoding=\"json\""
        } else {
            ""
        };
        let _ = writeln!(
            output,
            "      <field name=\"{}\"{encoding}>{}</field>",
            attribute(&field.name),
            text(&field.value)
        );
    }
    if !entry.images.is_empty() {
        output.push_str("      <images bodies-omitted=\"true\">\n");
        for image in &entry.images {
            let _ = write!(output, "        <image name=\"{}\"", attribute(&image.name));
            if let Some(mime) = &image.mime_type {
                let _ = write!(output, " media-type=\"{}\"", attribute(mime));
            }
            let _ = writeln!(output, " encoded-bytes=\"{}\"/>", image.encoded_bytes);
        }
        output.push_str("      </images>\n");
    }
    let _ = writeln!(output, "    </{tag}>");
}
