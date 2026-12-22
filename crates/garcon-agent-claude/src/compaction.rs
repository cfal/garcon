use garcon_contract::chat_types::CompactionTrigger;
use garcon_js::{Number, json::as_number, trim};
use serde::Serialize;
use serde_json::Value;

pub(crate) const COMPACT_SUMMARY_PREAMBLE: &str =
    "This session is being continued from a previous conversation";

#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct CompactionInfo {
    pub trigger: CompactionTrigger,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pre_tokens: Option<Number>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub post_tokens: Option<Number>,
}

pub(crate) fn parse_compact_metadata(metadata: &Value) -> CompactionInfo {
    let number = |snake, camel| {
        as_number(&metadata[snake])
            .or_else(|| as_number(&metadata[camel]))
            .map(Number)
    };
    CompactionInfo {
        trigger: if metadata["trigger"] == "auto" {
            CompactionTrigger::Auto
        } else {
            CompactionTrigger::Manual
        },
        pre_tokens: number("pre_tokens", "preTokens"),
        post_tokens: number("post_tokens", "postTokens"),
    }
}

pub(crate) fn extract_compaction_summary(text: &str) -> &str {
    trim(text.split_once("Summary:").map_or(text, |(_, body)| body))
}

pub(crate) fn compaction_summary_text(content: &Value) -> Option<&str> {
    let text = match content {
        Value::String(text) => text.as_str(),
        Value::Array(parts) => {
            let [part] = parts.as_slice() else {
                return None;
            };
            if part["type"] != "text" {
                return None;
            }
            part["text"].as_str()?
        }
        _ => return None,
    };
    is_compaction_summary_text(text).then_some(text)
}

pub(crate) fn is_compaction_summary_text(text: &str) -> bool {
    text.starts_with(COMPACT_SUMMARY_PREAMBLE)
}

#[cfg(test)]
mod tests {
    use garcon_cases::{CaseError, replay, text, unknown};
    use serde_json::{Value, json};

    use super::*;

    #[test]
    fn compaction_summary_content_accepts_only_stored_and_live_summary_shapes() {
        let summary = format!("{COMPACT_SUMMARY_PREAMBLE}. Summary: synthetic summary");
        for content in [
            json!(summary.as_str()),
            json!([{"type":"text","text":summary.as_str()}]),
        ] {
            assert_eq!(
                compaction_summary_text(&content).map(extract_compaction_summary),
                Some("synthetic summary")
            );
        }
        for content in [
            json!("ordinary user input"),
            json!(42),
            json!([]),
            json!([{"type":"text","text":summary.as_str()},{"type":"text","text":"extra"}]),
            json!([{"type":"text","text":summary.as_str()},{"type":"tool_result","tool_use_id":"tool-1","content":"output"}]),
            json!([{"type":"tool_result","tool_use_id":"tool-1","content":summary.as_str()}]),
        ] {
            assert_eq!(compaction_summary_text(&content), None);
        }
    }

    #[test]
    fn recorded_compaction_helpers_match() {
        replay(
            concat!(env!("CARGO_MANIFEST_DIR"), "/tests/cases/compaction"),
            |function, args| match function {
                "parseCompactMetadata" => {
                    let input = unknown(function, args.first())?;
                    let result = parse_compact_metadata(&input);
                    Ok(garcon_js::json::from_slice(&serde_json::to_vec(&result).unwrap()).unwrap())
                }
                "extractCompactionSummary" => Ok(Value::String(
                    extract_compaction_summary(text(function, args.first())?.unwrap()).to_owned(),
                )),
                "isCompactionSummaryText" => Ok(json!(is_compaction_summary_text(
                    text(function, args.first())?.unwrap()
                ))),
                _ => Err(CaseError::unhandled(function)),
            },
        );
    }
}
