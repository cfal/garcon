use garcon_contract::{
    chat_types::ChatMessage,
    handoff_sizing::{
        SMALL_HISTORY_NO_COMPACTION_MAX_ESTIMATED_TOKENS, usable_handoff_token_budget,
    },
    transcript_seed::{
        CARRYOVER_INJECTION_MAX_CHARS, CarriedContext, CarriedContextBudgetTooSmall,
        CostedCarriedContext, ProjectionCostBudget, RECENT_TURNS_VERBATIM, RecentTranscript,
        create_carryover_transcript, create_compaction_history, is_projectable_message,
        is_publication_gap_message,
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
    pub budget: CompactionBudget,
}

#[derive(Debug, Clone, Copy)]
pub enum CompactionBudget {
    Initial,
    ReducedHistory(f64),
    ShorterSummary,
}

impl CompactionBudget {
    pub fn maximum_entry_tokens(self) -> Option<f64> {
        match self {
            Self::ReducedHistory(maximum) => Some(maximum),
            _ => None,
        }
    }

    fn summary_target(self) -> usize {
        match self {
            Self::ShorterSummary => 4_000,
            _ => 8_000,
        }
    }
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
        let Some(recent) = RecentTranscript::complete(
            recent_messages(input.messages, start),
            CARRYOVER_INJECTION_MAX_CHARS - SUMMARY_RESERVE_CHARS,
        ) else {
            continue;
        };
        if estimate_handoff_tokens(recent.prefix()) > MAX_RECENT_TOKENS {
            continue;
        }
        if let Some(fitted) = fit_history(&input, Some(older), recent) {
            return Some(fitted);
        }
    }
    let latest = boundaries.first().copied().unwrap_or(0);
    let recent = RecentTranscript::excerpt(
        recent_messages(input.messages, latest),
        EXCERPT_MAX_CHARS,
        ProjectionCostBudget {
            maximum_cost: MAX_RECENT_TOKENS as f64,
            cost: &|text| estimate_handoff_tokens(text) as f64,
        },
    )?;
    fit_history(&input, None, recent)
}

fn recent_messages(messages: &[ChatMessage], start: usize) -> impl Iterator<Item = &ChatMessage> {
    let gap = messages[..start]
        .iter()
        .find(|message| is_publication_gap_message(message));
    gap.into_iter().chain(&messages[start..])
}

fn fit_history(
    input: &CompactionPromptInput<'_>,
    older: Option<&[ChatMessage]>,
    recent: RecentTranscript,
) -> Option<CompactionPrompt> {
    let prompt = |history: &str| {
        build_compaction_prompt(
            history,
            older.map(|_| recent.prefix()),
            input.destination,
            input.budget.summary_target(),
        )
    };
    let fitted = fit_estimated_token_document(
        TokenDocumentBudget {
            usable_tokens: usable_handoff_token_budget(input.context_window_tokens),
            fixed_frame_tokens: estimate_handoff_tokens(&prompt("")) as f64,
            maximum_entry_budget_tokens: input.budget.maximum_entry_tokens(),
            minimum_entry_budget_tokens: Some(1.0),
        },
        |entry_budget| {
            let older_history = create_compaction_history(
                older.unwrap_or(input.messages),
                ProjectionCostBudget {
                    maximum_cost: entry_budget,
                    cost: &|text| estimate_handoff_tokens(text) as f64,
                },
            )?;
            let prompt = prompt(&older_history.context.prefix);
            Some(FittedCompactionPrompt {
                older_history,
                prompt,
            })
        },
        |value| &value.prompt,
        |value| Some(value.older_history.admission_cost.0),
    )?;
    Some(CompactionPrompt {
        prompt: fitted.value.prompt,
        entry_budget_tokens: fitted.entry_budget_tokens,
        recent,
    })
}

fn build_compaction_prompt(
    older_history: &str,
    recent_context: Option<&str>,
    destination: &CompactionDestination,
    summary_target: usize,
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
    lines.push(format!(
        "Keep the summary under {summary_target} characters."
    ));
    lines.extend(
        [
            "Recent completions, user corrections, and blockers supersede older plans.",
            "Preserve relevant paths and identifiers, uncommitted changes, and pending operations.",
            "Separate verified test results from unverified work. Flag gaps in the evidence.",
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

    fn large_history(mut rows: Vec<Value>) -> Vec<ChatMessage> {
        for row in &mut rows {
            row["timestamp"] = json!("2026-01-01T00:00:00Z");
        }
        let messages = parse_chat_messages(&Value::Array(rows)).unwrap();
        assert_eq!(
            assess_carryover(&messages).unwrap(),
            CarryoverAssessment::NeedsCompaction
        );
        messages
    }

    fn fit(rows: Vec<Value>, window: f64) -> CompactionPrompt {
        let messages = large_history(rows);
        let fitted = fit_compaction_prompt(CompactionPromptInput {
            messages: &messages,
            destination: &CompactionDestination {
                agent_id: "synthetic".into(),
                model: "fixture".into(),
                prompt: Some("Verify the result".into()),
            },
            context_window_tokens: window,
            budget: CompactionBudget::Initial,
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
            for _ in 0..12 {
                rows.push(json!({"type":"assistant-message", "content":"界".repeat(8_000)}));
            }
            rows.push(json!({"type":"user-message", "content":"earlier request"}));
            rows.push(json!({"type":"assistant-message", "content":"b".repeat(8_000)}));
            for index in 0..kept {
                rows.push(json!({"type":"user-message", "content":format!("correction {index}")}));
            }
            for _ in 0..28 {
                rows.push(json!({"type":"assistant-message", "content":"a".repeat(8_000)}));
            }
            let fitted = fit(rows, 500_000.0);
            let (older, recent) = fitted.prompt.split_once("<recent-context>").unwrap();
            assert!(older.contains("earlier request"));
            assert!(!older.contains("correction 0"));
            assert!(recent.contains("correction 0"));
            let context = fitted.recent.with_summary(&"&".repeat(4_000)).unwrap();
            assert_eq!(context.prefix.matches("<user>").count(), kept);
            assert_eq!(context.prefix.matches("<publication-gap>").count(), 1);
            assert!(!context.prefix.contains("earlier request"));
            assert!(!context.prefix.contains("<earlier-turns-truncated/>"));
            assert!(utf16::len(&context.prefix) > 240_000);
            assert!(utf16::len(&context.prefix) <= CARRYOVER_INJECTION_MAX_CHARS);
        }
    }

    #[test]
    fn excerpts_bound_tokens_even_when_the_newest_turn_fits_the_character_limit() {
        for turns in 1..=2 {
            let mut rows = Vec::new();
            for index in 0..turns {
                rows.push(json!({"type":"user-message", "content":format!("request {index}")}));
                for _ in 0..10 {
                    rows.push(
                        json!({"type":"assistant-message", "content":"\u{2705},".repeat(3_900)}),
                    );
                }
            }
            let fitted = fit(rows, 200_000.0);
            let recent = fitted.recent.prefix();
            assert!(estimate_handoff_tokens(recent) <= MAX_RECENT_TOKENS);
            assert!(utf16::len(recent) <= EXCERPT_MAX_CHARS);
            assert!(recent.contains("<earlier-turns-truncated/>"));
            assert!(recent.contains(&format!("request {}", turns - 1)));
            assert!(recent.contains("<assistant>"));
        }
    }

    #[test]
    fn shrinks_recent_context_or_declines_when_only_the_truncation_marker_fits() {
        let mut rows = vec![json!({"type":"user-message", "content":"original objective"})];
        for _ in 0..16 {
            rows.push(json!({"type":"assistant-message", "content":"界".repeat(8_000)}));
        }
        let first_turn = rows.len();
        for index in 0..3 {
            rows.push(json!({"type":"user-message", "content":format!("request {index}")}));
            rows.push(json!({"type":"assistant-message", "content":"界".repeat(4_000)}));
        }
        let messages = large_history(rows);
        let recent = create_carryover_transcript(&messages[first_turn..], 0.0, None)
            .unwrap()
            .unwrap();
        let fit_with_tight_budget = |messages: &[ChatMessage], recent: Option<&str>| {
            let mut destination = CompactionDestination {
                agent_id: "synthetic".into(),
                model: "fixture".into(),
                prompt: Some("a".into()),
            };
            let budget = CompactionBudget::Initial;
            let frame = build_compaction_prompt("", recent, &destination, budget.summary_target());
            let window = 200_000.0;
            let available =
                usable_handoff_token_budget(window) as usize - estimate_handoff_tokens(&frame);
            let marker_only_tokens = 60;
            destination.prompt = Some("a ".repeat(available - marker_only_tokens + 1));
            fit_compaction_prompt(CompactionPromptInput {
                messages,
                destination: &destination,
                context_window_tokens: window,
                budget,
            })
        };
        let fitted = fit_with_tight_budget(&messages, Some(&recent.prefix)).unwrap();
        let fallback = fit_with_tight_budget(&messages[..first_turn], None);
        assert_eq!(fitted.recent.prefix().matches("<user>").count(), 2);
        assert!(fallback.is_none());
        assert!(fitted.prompt.contains("original objective"));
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
