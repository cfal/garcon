use std::path::Path;

use garcon_cases::{CaseError, replay, round_tripped};
use garcon_contract::{
    chat_types::parse_chat_message,
    transcript_entry_categories::{TranscriptEntryCategory, is_transcript_entry_optional_category},
};
use garcon_interface::producer::AgentRunFailureDetail;
use garcon_ledger::contracts::{RunOrigin, RunOutcome};
use serde_json::Value;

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
