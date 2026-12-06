//! Maps Garcon thinking modes onto agy model families and `thought_level` values.
//!
//! agy lists each model once per thinking level (`gemini-4-neon-high`), while its
//! ACP `model` option names the family (`gemini-4-neon`) and a separate
//! `thought_level` option carries the level. Garcon exposes families as catalog
//! models and the level as the agent's thinking mode, like Codex and Claude.

use garcon_contract::chat_modes::ThinkingMode;

pub const ANTIGRAVITY_THINKING_MODES: &[ThinkingMode] = &[
    ThinkingMode::None,
    ThinkingMode::Low,
    ThinkingMode::Medium,
    ThinkingMode::High,
    ThinkingMode::Xhigh,
];

const EFFORT_LEVELS: &[ThinkingMode] = &[
    ThinkingMode::Low,
    ThinkingMode::Medium,
    ThinkingMode::High,
    ThinkingMode::Xhigh,
    ThinkingMode::Max,
    ThinkingMode::Ultra,
];

fn effort_rank(mode: ThinkingMode) -> Option<usize> {
    EFFORT_LEVELS.iter().position(|level| *level == mode)
}

fn effort_from_str(value: &str) -> Option<ThinkingMode> {
    EFFORT_LEVELS
        .iter()
        .copied()
        .find(|level| level.as_str() == value)
}

/// Splits a native model ID into its family and the thinking level it encodes.
pub fn split_model_effort(model: &str) -> (&str, Option<ThinkingMode>) {
    model
        .rsplit_once('-')
        .and_then(|(family, suffix)| {
            let effort = effort_from_str(suffix)?;
            (!family.is_empty()).then_some((family, Some(effort)))
        })
        .unwrap_or((model, None))
}

/// Removes a trailing thinking-level label such as ` (High)` from a model label.
pub fn family_label(label: &str) -> &str {
    let Some(stripped) = label.strip_suffix(')') else {
        return label;
    };
    let Some((family, effort)) = stripped.rsplit_once(" (") else {
        return label;
    };
    if effort_from_str(&effort.to_ascii_lowercase()).is_some() && !family.trim().is_empty() {
        family
    } else {
        label
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ModelTarget<'a> {
    pub family: &'a str,
    pub effort: Option<ThinkingMode>,
}

/// An explicit thinking mode wins over a level encoded in a saved model ID; with no
/// thinking mode, a saved level is kept and a bare family uses agy's default level.
pub fn model_target(model: &str, thinking_mode: ThinkingMode) -> ModelTarget<'_> {
    let (family, encoded) = split_model_effort(model);
    let effort = match thinking_mode {
        ThinkingMode::None => encoded,
        explicit => Some(explicit),
    };
    ModelTarget { family, effort }
}

impl ModelTarget<'_> {
    pub fn native_model_id(&self) -> String {
        match self.effort {
            Some(effort) => format!("{}-{}", self.family, effort.as_str()),
            None => self.family.to_owned(),
        }
    }
}

/// Picks the highest offered level that does not exceed the request, or the lowest
/// offered level when every offered level is higher.
pub fn closest_offered_effort<'a>(requested: ThinkingMode, offered: &[&'a str]) -> Option<&'a str> {
    let requested = effort_rank(requested)?;
    let ranked = offered
        .iter()
        .filter_map(|value| Some((effort_rank(effort_from_str(value)?)?, *value)));
    let below = ranked
        .clone()
        .filter(|(rank, _)| *rank <= requested)
        .max_by_key(|(rank, _)| *rank);
    below
        .or_else(|| ranked.min_by_key(|(rank, _)| *rank))
        .map(|(_, value)| value)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_known_levels_only() {
        assert_eq!(
            split_model_effort("gemini-4-neon-xhigh"),
            ("gemini-4-neon", Some(ThinkingMode::Xhigh))
        );
        assert_eq!(
            split_model_effort("claude-opus-5-5-low"),
            ("claude-opus-5-5", Some(ThinkingMode::Low))
        );
        assert_eq!(
            split_model_effort("gemini-pro-orchestrator-neon"),
            ("gemini-pro-orchestrator-neon", None)
        );
        assert_eq!(split_model_effort("high"), ("high", None));
        assert_eq!(split_model_effort("-high"), ("-high", None));
    }

    #[test]
    fn strips_level_labels() {
        assert_eq!(family_label("Gemini 4 Neon (High)"), "Gemini 4 Neon");
        assert_eq!(family_label("Gemini 4 Neon (XHigh)"), "Gemini 4 Neon");
        assert_eq!(family_label("Orchestrator (Neon)"), "Orchestrator (Neon)");
        assert_eq!(family_label("(High)"), "(High)");
    }

    #[test]
    fn explicit_mode_overrides_saved_level() {
        let target = model_target("gemini-4-neon-high", ThinkingMode::Low);
        assert_eq!(target.native_model_id(), "gemini-4-neon-low");
        let kept = model_target("gemini-4-neon-high", ThinkingMode::None);
        assert_eq!(kept.native_model_id(), "gemini-4-neon-high");
        let family = model_target("gemini-4-neon", ThinkingMode::None);
        assert_eq!(
            family,
            ModelTarget {
                family: "gemini-4-neon",
                effort: None
            }
        );
    }

    #[test]
    fn clamps_to_offered_levels() {
        let carbon = ["low", "medium", "high"];
        assert_eq!(
            closest_offered_effort(ThinkingMode::Xhigh, &carbon),
            Some("high")
        );
        assert_eq!(
            closest_offered_effort(ThinkingMode::Ultra, &carbon),
            Some("high")
        );
        assert_eq!(
            closest_offered_effort(ThinkingMode::Medium, &carbon),
            Some("medium")
        );
        assert_eq!(
            closest_offered_effort(ThinkingMode::Low, &["high", "xhigh"]),
            Some("high")
        );
        assert_eq!(closest_offered_effort(ThinkingMode::High, &[]), None);
        assert_eq!(closest_offered_effort(ThinkingMode::None, &carbon), None);
    }
}
