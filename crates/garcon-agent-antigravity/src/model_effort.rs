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

// agy encodes only these levels in model IDs and `thought_level` values.
const NATIVE_LEVELS: &[ThinkingMode] = &[
    ThinkingMode::Low,
    ThinkingMode::Medium,
    ThinkingMode::High,
    ThinkingMode::Xhigh,
];

// Ranks requests above xhigh so that they clamp to the highest offered level.
const EFFORT_ORDER: &[ThinkingMode] = &[
    ThinkingMode::Low,
    ThinkingMode::Medium,
    ThinkingMode::High,
    ThinkingMode::Xhigh,
    ThinkingMode::Max,
    ThinkingMode::Ultra,
];

/// The level agy applies when a family is selected without one (verified on 1.5.25).
pub const AGY_DEFAULT_EFFORT: ThinkingMode = ThinkingMode::High;

fn effort_rank(mode: ThinkingMode) -> Option<usize> {
    EFFORT_ORDER.iter().position(|level| *level == mode)
}

fn effort_from_str(value: &str) -> Option<ThinkingMode> {
    NATIVE_LEVELS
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

/// An explicit thinking mode wins over a level encoded in a saved model ID. Without
/// either, the effort is left unset and agy's default level applies.
pub fn model_target(model: &str, thinking_mode: ThinkingMode) -> ModelTarget<'_> {
    let (family, encoded) = split_model_effort(model);
    let effort = match thinking_mode {
        ThinkingMode::None => encoded,
        explicit => Some(explicit),
    };
    ModelTarget { family, effort }
}

impl ModelTarget<'_> {
    pub fn requested_effort(&self) -> ThinkingMode {
        self.effort.unwrap_or(AGY_DEFAULT_EFFORT)
    }

    /// Picks the `session/set_model` ID from the native IDs a session lists. An empty
    /// list proves nothing, so the request is sent as is.
    pub fn listed_model_id(&self, available: &[&str]) -> String {
        if available.is_empty() {
            return match self.effort {
                Some(effort) => format!("{}-{}", self.family, effort.as_str()),
                None => self.family.to_owned(),
            };
        }
        let offered: Vec<&str> = available
            .iter()
            .filter_map(|id| match split_model_effort(id) {
                (family, Some(level)) if family == self.family => Some(level.as_str()),
                _ => None,
            })
            .collect();
        match closest_offered_effort(self.requested_effort(), &offered) {
            Some(level) => format!("{}-{level}", self.family),
            None => self.family.to_owned(),
        }
    }
}

/// Composes the native ID of a family and the level a session reports.
pub fn native_model_id(family: &str, level: Option<&str>) -> String {
    match level.and_then(effort_from_str) {
        Some(level) => format!("{family}-{}", level.as_str()),
        None => family.to_owned(),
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
        assert_eq!(
            split_model_effort("gemini-x-ultra"),
            ("gemini-x-ultra", None)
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
        assert_eq!(target.requested_effort(), ThinkingMode::Low);
        let kept = model_target("gemini-4-neon-medium", ThinkingMode::None);
        assert_eq!(kept.requested_effort(), ThinkingMode::Medium);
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
    fn picks_listed_model_ids() {
        let listed = [
            "gemini-4-carbon-low",
            "gemini-4-carbon-high",
            "gemini-pro-orchestrator-neon",
        ];
        let id = |model, mode| model_target(model, mode).listed_model_id(&listed);
        assert_eq!(
            id("gemini-4-carbon", ThinkingMode::Xhigh),
            "gemini-4-carbon-high"
        );
        assert_eq!(
            id("gemini-4-carbon", ThinkingMode::Medium),
            "gemini-4-carbon-low"
        );
        assert_eq!(
            id("gemini-4-carbon", ThinkingMode::None),
            "gemini-4-carbon-high"
        );
        assert_eq!(
            id("gemini-pro-orchestrator-neon", ThinkingMode::Low),
            "gemini-pro-orchestrator-neon"
        );
        let unlisted = model_target("gemini-4-carbon", ThinkingMode::Low);
        assert_eq!(unlisted.listed_model_id(&[]), "gemini-4-carbon-low");
        assert_eq!(
            native_model_id("gemini-4-neon", Some("xhigh")),
            "gemini-4-neon-xhigh"
        );
        assert_eq!(
            native_model_id("gemini-pro-orchestrator", None),
            "gemini-pro-orchestrator"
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
