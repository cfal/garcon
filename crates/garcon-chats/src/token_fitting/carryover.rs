use garcon_contract::{
    chat_types::ChatMessage,
    handoff_sizing::{
        SMALL_HISTORY_NO_COMPACTION_MAX_ESTIMATED_TOKENS, usable_handoff_token_budget,
    },
    transcript_seed::{
        CARRYOVER_INJECTION_MAX_CHARS, CarriedContext, CarriedContextBudgetTooSmall,
        CostedCarriedContext, ProjectionCostBudget, RECENT_TURNS_VERBATIM, RecentTranscript,
        create_carryover_transcript, create_carryover_transcript_within_cost,
        is_projectable_message, is_publication_gap_message,
    },
};
use serde::Serialize;

use super::budget::{TokenDocumentBudget, estimate_handoff_tokens, fit_estimated_token_document};

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CompactionDestination {
    pub agent_id: String,
    pub model: String,
    pub prompt: Option<String>,
}

#[derive(Debug, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum CarryoverAssessment {
    NoHistory,
    Complete { context: CarriedContext },
    NeedsCompaction,
}

pub struct CompactionPromptInput<'a> {
    pub messages: &'a [ChatMessage],
    pub destination: &'a CompactionDestination,
    pub context_window_tokens: f64,
    pub maximum_entry_budget_tokens: Option<f64>,
}

const SUMMARY_RESERVE_CHARS: usize = 20_000;
const MAX_RECENT_TOKENS: usize = 80_000;
const EXCERPT_MAX_CHARS: usize = 80_000;

#[derive(Debug)]
pub struct CompactionPrompt {
    pub prompt: String,
    pub entry_budget_tokens: f64,
    pub recent: RecentTranscript,
}

pub fn assess_carryover(
    messages: &[ChatMessage],
) -> Result<CarryoverAssessment, CarriedContextBudgetTooSmall> {
    let Some(complete) = create_carryover_transcript(messages, 0.0, None)? else {
        return Ok(CarryoverAssessment::NoHistory);
    };
    if estimate_handoff_tokens(&complete.prefix)
        <= SMALL_HISTORY_NO_COMPACTION_MAX_ESTIMATED_TOKENS as usize
    {
        Ok(CarryoverAssessment::Complete { context: complete })
    } else {
        Ok(CarryoverAssessment::NeedsCompaction)
    }
}

struct FittedCompactionPrompt {
    older_history: CostedCarriedContext,
    prompt: String,
}

pub fn fit_compaction_prompt(input: CompactionPromptInput<'_>) -> Option<CompactionPrompt> {
    let boundaries = input
        .messages
        .iter()
        .enumerate()
        .rev()
        .filter(|(_, message)| matches!(message, ChatMessage::User(_)))
        .map(|(index, _)| index)
        .take(RECENT_TURNS_VERBATIM)
        .collect::<Vec<_>>();
    for &start in boundaries.iter().rev() {
        let older = &input.messages[..start];
        if !older
            .iter()
            .any(|message| is_projectable_message(message) && !is_publication_gap_message(message))
        {
            continue;
        }
        let recent = recent_transcript(
            input.messages,
            start,
            CARRYOVER_INJECTION_MAX_CHARS - SUMMARY_RESERVE_CHARS,
        )?;
        if recent.truncated() || estimate_handoff_tokens(recent.prefix()) > MAX_RECENT_TOKENS {
            continue;
        }
        if let Some(fitted) = fit_history(&input, older, Some(recent.prefix())) {
            return Some(CompactionPrompt {
                prompt: fitted.value.prompt,
                entry_budget_tokens: fitted.entry_budget_tokens,
                recent,
            });
        }
    }
    let latest = boundaries.first().copied().unwrap_or(0);
    let recent = recent_transcript(input.messages, latest, EXCERPT_MAX_CHARS)?;
    let fitted = fit_history(&input, input.messages, None)?;
    Some(CompactionPrompt {
        prompt: fitted.value.prompt,
        entry_budget_tokens: fitted.entry_budget_tokens,
        recent,
    })
}

fn recent_transcript(
    messages: &[ChatMessage],
    start: usize,
    max_chars: usize,
) -> Option<RecentTranscript> {
    let gap = messages[..start]
        .iter()
        .find(|message| is_publication_gap_message(message));
    RecentTranscript::project(gap.into_iter().chain(&messages[start..]), max_chars)
}

fn fit_history(
    input: &CompactionPromptInput<'_>,
    older: &[ChatMessage],
    recent: Option<&str>,
) -> Option<super::budget::FittedTokenDocument<FittedCompactionPrompt>> {
    fit_estimated_token_document(
        TokenDocumentBudget {
            usable_tokens: usable_handoff_token_budget(input.context_window_tokens),
            fixed_frame_tokens: estimate_handoff_tokens(&build_compaction_prompt(
                "",
                recent,
                input.destination,
            )) as f64,
            maximum_entry_budget_tokens: input.maximum_entry_budget_tokens,
            minimum_entry_budget_tokens: Some(1.0),
        },
        |entry_budget| {
            let older_history = create_carryover_transcript_within_cost(
                older,
                ProjectionCostBudget {
                    maximum_cost: entry_budget,
                    cost: &|text| estimate_handoff_tokens(text) as f64,
                },
                None,
            )?;
            let prompt =
                build_compaction_prompt(&older_history.context.prefix, recent, input.destination);
            Some(FittedCompactionPrompt {
                older_history,
                prompt,
            })
        },
        |value| &value.prompt,
        |value| Some(value.older_history.admission_cost.0),
    )
}

fn build_compaction_prompt(
    older_history: &str,
    recent_context: Option<&str>,
    destination: &CompactionDestination,
) -> String {
    let mut lines = vec![
        "Summarize the prior conversation below so another coding agent can continue the work."
            .into(),
        format!(
            "It will be continued by {} using {}.",
            destination.agent_id, destination.model
        ),
    ];
    if let Some(prompt) = destination
        .prompt
        .as_ref()
        .filter(|prompt| !prompt.is_empty())
    {
        lines.push(format!("Their next instruction is: {prompt}"));
    }
    lines.push("Bias the summary toward what that instruction needs.".into());
    if recent_context.is_some() {
        lines.push("Use older history and recent context to determine the current state. Recent context accompanies the summary, so avoid repeating it in detail.".into());
    } else {
        lines.push("Summarize the entire supplied history, including the newest turn. Only a bounded excerpt will accompany the summary.".into());
    }
    lines.extend(
        [
            "Recent completions, reversals, and blockers supersede older plans.",
            "",
            "Reply with a single <summary> element containing these sections in order:",
            "the original objective, decisions and constraints already established, files changed,",
            "the current state of the work, and the immediate next step.",
            "Do not include a <carried-context> element and do not repeat the transcript verbatim.",
            "",
            "<older-history>",
            older_history,
            "</older-history>",
        ]
        .into_iter()
        .map(str::to_owned),
    );
    if let Some(recent) = recent_context {
        lines.extend(
            ["", "<recent-context>", recent, "</recent-context>"]
                .into_iter()
                .map(str::to_owned),
        );
    }
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use garcon_contract::chat_types::parse_chat_messages;
    use garcon_js::utf16;
    use serde_json::{Value, json};

    use super::*;

    fn fit(mut rows: Vec<Value>, window: f64) -> CompactionPrompt {
        for row in &mut rows {
            row["timestamp"] = json!("2026-01-01T00:00:00Z");
        }
        let messages = parse_chat_messages(&Value::Array(rows)).unwrap();
        assert_eq!(
            assess_carryover(&messages).unwrap(),
            CarryoverAssessment::NeedsCompaction
        );
        let fitted = fit_compaction_prompt(CompactionPromptInput {
            messages: &messages,
            destination: &CompactionDestination {
                agent_id: "synthetic".into(),
                model: "fixture".into(),
                prompt: Some("Verify the result".into()),
            },
            context_window_tokens: window,
            maximum_entry_budget_tokens: None,
        })
        .unwrap();
        assert!(
            estimate_handoff_tokens(&fitted.prompt) as f64 <= usable_handoff_token_budget(window)
        );
        fitted
    }

    #[test]
    fn retains_the_largest_whole_suffix_with_space_for_an_escaped_summary() {
        for kept in 1..=3 {
            let mut rows = vec![
                json!({"type":"transcript-notice", "content":"gap", "detail":{"type":"publication-gap"}}),
                json!({"type":"user-message", "content":"original objective"}),
            ];
            for index in 0..7 {
                rows.push(json!({"type":"assistant-message", "content":format!("earlier {index} {}", "&".repeat(7_990))}));
            }
            for index in 0..kept {
                rows.push(json!({"type":"user-message", "content":format!("correction {index}")}));
            }
            let fitted = fit(rows, 500_000.0);
            let (older, recent) = fitted.prompt.split_once("<recent-context>").unwrap();
            assert!(older.contains("earlier 0"));
            assert!(!older.contains("correction 0"));
            assert!(recent.contains("correction 0"));
            let context = fitted.recent.with_summary(&"&".repeat(3_990)).unwrap();
            assert_eq!(context.prefix.matches("<user>").count(), kept);
            assert_eq!(context.prefix.matches("<publication-gap>").count(), 1);
            assert!(!context.prefix.contains("earlier 0"));
            assert!(!context.prefix.contains("<earlier-turns-truncated/>"));
            assert!(utf16::len(&context.prefix) <= CARRYOVER_INJECTION_MAX_CHARS);
        }
    }

    #[test]
    fn summarizes_a_single_tool_heavy_turn_and_keeps_its_request_and_latest_result() {
        let mut rows = vec![json!({"type":"user-message","content":"fix the parser"})];
        for index in 0..3_000 {
            rows.push(
                json!({"type":"bash-tool-use", "toolId":format!("tool-{index}"),
                "command":format!("command-{index} {}", "x".repeat(140))}),
            );
        }
        rows.push(json!({"type":"assistant-message","content":"verification failed"}));
        let fitted = fit(rows, 500_000.0);
        assert!(!fitted.prompt.contains("<recent-context>"));
        assert_eq!(fitted.prompt.matches("fix the parser").count(), 1);
        assert!(fitted.prompt.contains("command-0 "));
        let context = fitted.recent.with_summary("unresolved").unwrap();
        assert!(context.prefix.contains("<earlier-turns-truncated/>"));
        assert!(context.prefix.contains("fix the parser"));
        assert!(context.prefix.contains("verification failed"));
        assert!(context.prefix.contains("command-2999 "));
        assert!(!context.prefix.contains("command-0 "));
        assert!(utf16::len(&context.prefix) <= CARRYOVER_INJECTION_MAX_CHARS);
    }

    #[test]
    fn token_dense_turns_shrink_even_when_the_character_limit_would_fit() {
        for turns in 1..=3 {
            let mut rows = Vec::new();
            for index in 0..turns {
                rows.push(json!({"type":"user-message","content":format!("request {index}")}));
                for _ in 0..(18 / turns) {
                    rows.push(json!({"type":"assistant-message","content":"界".repeat(8_000)}));
                }
            }
            let fitted = fit(rows, 200_000.0);
            assert!(fitted.prompt.contains("request 0"));
            assert!(
                fitted
                    .recent
                    .prefix()
                    .contains(&format!("request {}", turns - 1))
            );
            assert!(estimate_handoff_tokens(fitted.recent.prefix()) <= MAX_RECENT_TOKENS);
        }
    }
}
