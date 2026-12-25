use std::path::Path;

use garcon_cases::{CaseError, replay, round_tripped};
use garcon_contract::{
    chat_export_contracts::TranscriptExportCategory,
    chat_types::parse_chat_message,
    transcript_entry_categories::{
        TranscriptEntryCategory, is_transcript_entry_optional_category,
        transcript_entry_category_for_message,
    },
};
use garcon_interface::producer::AgentRunFailureDetail;
use garcon_ledger::contracts::{RunOrigin, RunOutcome};
use serde_json::{Value, json};

use super::*;

fn recorded_entries(
    items: &Value,
) -> Result<Vec<TranscriptExportEntry>, Box<dyn std::error::Error>> {
    items
        .as_array()
        .ok_or("Recorded entries must be an array")?
        .iter()
        .map(|row| {
            let ordinal =
                garcon_js::json::as_number(&row["ordinal"]).ok_or("Missing ordinal")? as u64;
            let category = match row["category"].as_str() {
                Some("conversation") => TranscriptEntryCategory::Conversation,
                _ => TranscriptEntryCategory::Optional(
                    is_transcript_entry_optional_category(&row["category"])
                        .ok_or("Invalid category")?,
                ),
            };
            Ok(match row["kind"].as_str() {
                Some("message") => TranscriptExportEntry::Message {
                    ordinal,
                    category,
                    message: Box::new(
                        parse_chat_message(&row["message"])?.ok_or("Invalid message")?,
                    ),
                },
                Some("run-ended") => TranscriptExportEntry::RunEnded {
                    ordinal,
                    category: is_transcript_entry_optional_category(&row["category"])
                        .ok_or("Invalid terminal category")?,
                    at: row["at"].as_str().ok_or("Missing terminal time")?.into(),
                    outcome: match row["outcome"].as_str() {
                        Some("finished") => RunOutcome::Finished,
                        Some("failed") => RunOutcome::Failed,
                        Some("interrupted") => RunOutcome::Interrupted,
                        _ => return Err("Invalid terminal outcome".into()),
                    },
                    origin: match row["origin"].as_str() {
                        Some("core") => RunOrigin::Core,
                        Some("provider") => RunOrigin::Provider,
                        _ => return Err("Invalid terminal origin".into()),
                    },
                    error: serde_json::from_value::<Option<AgentRunFailureDetail>>(
                        row["error"].clone(),
                    )?,
                },
                _ => return Err("Invalid entry kind".into()),
            })
        })
        .collect()
}

fn render_model(
    fn_name: &str,
    raw: &Value,
    source: Option<&Value>,
) -> Result<Value, Box<dyn std::error::Error>> {
    #[derive(Deserialize)]
    struct Count {
        category: TranscriptExportCategory,
        count: Value,
    }

    let chat = serde_json::from_value(raw["chat"].clone())?;
    let omitted = serde_json::from_value::<Vec<Count>>(raw["omitted"].clone())?
        .into_iter()
        .map(|item| TranscriptExportOmittedCount {
            category: item.category,
            count: garcon_js::json::as_number(&item.count).expect("Guard checked the count") as u64,
        })
        .collect::<Vec<_>>();
    let entries = recorded_entries(&raw["entries"])?;
    let model = Document {
        chat: &chat,
        omitted: &omitted,
        entries: &entries,
    };
    let token = CancellationToken::new();
    let result = match fn_name {
        "renderTranscriptExportMarkdown" => {
            if let Some(source) = source {
                markdown::render(
                    model,
                    &projected_outputs(&recorded_entries(source)?, &token)?,
                    &token,
                )?
            } else {
                markdown::render(model, &projected_outputs(&entries, &token)?, &token)?
            }
        }
        "renderTranscriptExportXml" => xml::render(model, &token)?,
        _ => return Err("Unknown export renderer".into()),
    };
    Ok(Value::String(result))
}

#[test]
fn markdown_and_xml_renderers_match_recorded_bun_documents() {
    let cases = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/cases");
    for name in ["transcript-export-markdown", "transcript-export-xml"] {
        replay(cases.join(name), |fn_name, args| {
            let raw = round_tripped(fn_name, args.first())?
                .ok_or_else(|| CaseError::undeliverable("Missing export model"))?;
            let source = round_tripped(fn_name, args.get(1))?;
            render_model(fn_name, &raw, source.as_deref())
                .map_err(|err| CaseError::undeliverable(err.to_string()))
        });
    }
}

#[test]
fn exports_show_progress_updates_as_marked_assistant_words_that_cannot_be_excluded() {
    let chat: TranscriptExportChatMetadata = serde_json::from_value(json!({
        "id": "1785337200123456", "title": "Synthetic title", "agentId": "codex", "model": null,
    }))
    .unwrap();
    let messages = [
        json!({"type": "user-message", "content": "Synthetic prompt"}),
        json!({"type": "assistant-progress", "content": "Synthetic progress note"}),
        json!({"type": "assistant-message", "content": "Synthetic answer"}),
        json!({"type": "thinking", "content": "Synthetic reasoning"}),
    ];
    let parsed = |raw: &Value| parse_chat_message(raw).unwrap().unwrap();
    assert_eq!(
        transcript_entry_category_for_message(&parsed(&messages[1])),
        TranscriptEntryCategory::Conversation
    );
    let entries = || {
        messages
            .iter()
            .enumerate()
            .map(|(index, raw)| {
                let message = parsed(raw);
                TranscriptExportEntry::Message {
                    ordinal: index as u64 + 1,
                    category: transcript_entry_category_for_message(&message),
                    message: Box::new(message),
                }
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(entries().len(), 4);
    let filtered =
        filter_transcript_export_entries(entries(), &[TranscriptExportCategory::Reasoning]);
    assert_eq!(filtered.entries.len(), 3);
    assert_eq!(
        serde_json::to_value(&filtered.omitted).unwrap(),
        json!([{"category": "reasoning", "count": 1}])
    );
    let token = CancellationToken::new();
    let omitted = [];
    let render = |entries: &[TranscriptExportEntry]| {
        let document = || Document {
            chat: &chat,
            omitted: &omitted,
            entries,
        };
        (
            markdown::render(
                document(),
                &projected_outputs(entries, &token).unwrap(),
                &token,
            )
            .unwrap(),
            xml::render(document(), &token).unwrap(),
        )
    };
    let (markdown, xml) = render(&filtered.entries);
    assert_eq!(
        markdown,
        concat!(
            "# Transcript export \u{2014} Synthetic title\n\n",
            "Chat `1785337200123456` \u{b7} Agent `codex`\n\n",
            "## [1] User\n\nSynthetic prompt\n\n",
            "## [2] Assistant progress\n\nSynthetic progress note\n\n",
            "## [3] Assistant\n\nSynthetic answer\n",
        )
    );
    assert_eq!(
        xml,
        concat!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<transcript-export version=\"1\">\n",
            "  <chat id=\"1785337200123456\" title=\"Synthetic title\" agent=\"codex\"/>\n",
            "  <entries>\n",
            "    <user ordinal=\"1\">\n      <text>Synthetic prompt</text>\n    </user>\n",
            "    <assistant-progress ordinal=\"2\">\n      <text>Synthetic progress note</text>\n    </assistant-progress>\n",
            "    <assistant ordinal=\"3\">\n      <text>Synthetic answer</text>\n    </assistant>\n",
            "  </entries>\n</transcript-export>\n",
        )
    );
}

#[test]
fn exports_preserve_inter_agent_senders_without_envelopes() {
    let chat: TranscriptExportChatMetadata = serde_json::from_value(json!({
        "id": "1785337200123456", "title": "Synthetic title", "agentId": "codex", "model": null,
    }))
    .unwrap();
    let entries = [
        json!({
            "type": "user-message", "timestamp": "2026-01-01T00:00:00.000Z",
            "content": "Synthetic follow-up",
            "metadata": {"interAgentMessage": {"fromChatId": "1787974832309199", "format": "envelope"}},
        }),
        json!({
            "type": "user-message", "timestamp": "2026-01-01T00:00:01.000Z",
            "content": "Synthetic hidden follow-up",
            "metadata": {"interAgentMessage": {"fromChatId": null, "format": "envelope"}},
        }),
    ]
    .iter()
    .enumerate()
    .map(|(index, raw)| {
        let message = parse_chat_message(raw).unwrap().unwrap();
        TranscriptExportEntry::Message {
            ordinal: index as u64 + 1,
            category: TranscriptEntryCategory::Conversation,
            message: Box::new(message),
        }
    })
    .collect::<Vec<_>>();
    let omitted = [];
    let document = || Document {
        chat: &chat,
        omitted: &omitted,
        entries: &entries,
    };
    let token = CancellationToken::new();
    let markdown = markdown::render(
        document(),
        &projected_outputs(&entries, &token).unwrap(),
        &token,
    )
    .unwrap();
    let xml = xml::render(document(), &token).unwrap();

    assert!(markdown.contains("Synthetic follow-up"));
    assert!(markdown.contains("- inter-agent-from: `1787974832309199`"));
    assert!(markdown.contains("- inter-agent-from: `another chat`"));
    assert!(xml.contains("<field name=\"inter-agent-from\">1787974832309199</field>"));
    assert!(xml.contains("<field name=\"inter-agent-from\">another chat</field>"));
    assert!(!markdown.contains("<garcon-message"));
    assert!(!xml.contains("<garcon-message"));
}

#[test]
fn data_url_redaction_matches_recorded_bun_strings() {
    let cases =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/cases/transcript-export-redaction");
    replay(cases, |fn_name, args| {
        if fn_name != "redactDataUrl" {
            return Err(CaseError::unhandled(fn_name));
        }
        let arg = round_tripped(fn_name, args.first())?
            .ok_or_else(|| CaseError::undeliverable("Missing redaction input"))?;
        let text = arg
            .as_str()
            .ok_or_else(|| CaseError::undeliverable("Expected redaction text"))?;
        Ok(Value::String(redact_data_url(text).into_owned()))
    });
}
