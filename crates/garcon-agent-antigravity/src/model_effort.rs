//! Maps Garcon thinking modes onto agy model families and `thought_level` values.
//!
//! agy lists each model once per thinking level (`gemini-4-neon-high`), while its
//! ACP `model` option names the family (`gemini-4-neon`) and a separate
//! `thought_level` option carries the level. Garcon exposes families as catalog
//! models and the level as the agent's thinking mode, like Codex and Claude.

use garcon_contract::chat_modes::{THINKING_MODE_VALUES, ThinkingMode};

pub const ANTIGRAVITY_THINKING_MODES: &[ThinkingMode] = &[
    ThinkingMode::None,
    ThinkingMode::Low,
    ThinkingMode::Medium,
    ThinkingMode::High,
    ThinkingMode::Xhigh,
];

/// The level agy applies when a family is selected without one (verified on 1.5.25).
pub const AGY_DEFAULT_EFFORT: ThinkingMode = ThinkingMode::High;

/// The thinking level agy encodes as `value` in model IDs and `thought_level`.
pub fn native_level(value: &str) -> Option<ThinkingMode> {
    ANTIGRAVITY_THINKING_MODES
        .iter()
        .copied()
        .filter(|mode| *mode != ThinkingMode::None)
        .find(|mode| mode.as_str() == value)
}

/// Splits a native model ID into its family and the thinking level it encodes.
pub fn split_model_effort(model: &str) -> (&str, Option<ThinkingMode>) {
    model
        .rsplit_once('-')
        .filter(|(family, _)| !family.is_empty())
        .and_then(|(family, suffix)| Some((family, Some(native_level(suffix)?))))
        .unwrap_or((model, None))
}

/// Removes a trailing thinking-level label such as ` (High)` from a model label.
pub fn family_label(label: &str) -> &str {
    label
        .strip_suffix(')')
        .and_then(|stripped| stripped.rsplit_once(" ("))
        .filter(|(family, level)| {
            !family.trim().is_empty() && native_level(&level.to_ascii_lowercase()).is_some()
        })
        .map_or(label, |(family, _)| family)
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

    /// The native ID: `<family>-<level>`, or the bare family without a level.
    pub fn native_model_id(&self) -> String {
        match self.effort {
            Some(effort) => format!("{}-{}", self.family, effort.as_str()),
            None => self.family.to_owned(),
        }
    }

    /// Picks the `session/set_model` ID from the native IDs a session lists. A family
    /// without listed levels is sent bare, which agy accepts with its default level.
    pub fn listed_model_id(&self, available: &[&str]) -> String {
        let offered = available
            .iter()
            .filter_map(|id| match split_model_effort(id) {
                (family, level) if family == self.family => level,
                _ => None,
            });
        ModelTarget {
            family: self.family,
            effort: closest_offered_effort(self.requested_effort(), offered),
        }
        .native_model_id()
    }
}

fn effort_rank(mode: ThinkingMode) -> usize {
    THINKING_MODE_VALUES
        .iter()
        .position(|candidate| *candidate == mode)
        .unwrap_or_default()
}

/// Picks the highest offered level that does not exceed the request, or the lowest
/// offered level when every offered level is higher.
pub fn closest_offered_effort(
    requested: ThinkingMode,
    offered: impl IntoIterator<Item = ThinkingMode>,
) -> Option<ThinkingMode> {
    let offered: Vec<ThinkingMode> = offered.into_iter().collect();
    let requested = effort_rank(requested);
    let below = offered
        .iter()
        .copied()
        .filter(|level| effort_rank(*level) <= requested)
        .max_by_key(|level| effort_rank(*level));
    below.or_else(|| {
        offered
            .iter()
            .copied()
            .min_by_key(|level| effort_rank(*level))
    })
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
        assert_eq!(unlisted.listed_model_id(&[]), "gemini-4-carbon");
        assert_eq!(unlisted.native_model_id(), "gemini-4-carbon-low");
    }

    #[test]
    fn clamps_to_offered_levels() {
        use ThinkingMode::*;
        let carbon = [Low, Medium, High];
        assert_eq!(closest_offered_effort(Xhigh, carbon), Some(High));
        assert_eq!(closest_offered_effort(Ultra, carbon), Some(High));
        assert_eq!(closest_offered_effort(Medium, carbon), Some(Medium));
        assert_eq!(closest_offered_effort(Low, [High, Xhigh]), Some(High));
        assert_eq!(closest_offered_effort(High, []), Option::None);
    }
}
