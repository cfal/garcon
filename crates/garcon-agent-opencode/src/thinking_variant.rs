use garcon_contract::chat_modes::ThinkingMode;
use serde_json::Value;

const THINKING_MODE_ORDER: &[ThinkingMode] = &[
    ThinkingMode::Low,
    ThinkingMode::Medium,
    ThinkingMode::High,
    ThinkingMode::Xhigh,
    ThinkingMode::Max,
];

fn ladder_position(mode: &str) -> Option<usize> {
    THINKING_MODE_ORDER
        .iter()
        .position(|candidate| candidate.as_str() == mode)
}

pub fn thinking_modes_from_variants(variants: &Value) -> Option<Vec<ThinkingMode>> {
    let variants = variants.as_object()?;
    let modes: Vec<&str> = variants
        .keys()
        .map(String::as_str)
        .filter(|key| *key == "none" || ladder_position(key).is_some())
        .collect();
    if modes.is_empty() {
        return None;
    }
    let mut recognized = Vec::with_capacity(modes.len());
    if modes.contains(&"none") {
        recognized.push(ThinkingMode::None);
    }
    recognized.extend(
        THINKING_MODE_ORDER
            .iter()
            .copied()
            .filter(|mode| modes.contains(&mode.as_str())),
    );
    Some(recognized)
}

pub fn resolve_open_code_thinking_variant(
    thinking_mode: Option<&str>,
    declared_modes: Option<&[String]>,
) -> Option<String> {
    let thinking_mode = thinking_mode.filter(|mode| !mode.is_empty())?;
    let declared = |mode: &str| {
        declared_modes.is_some_and(|modes| modes.iter().any(|declared| declared == mode))
    };
    if thinking_mode == "none" {
        return declared("none").then(|| "none".to_owned());
    }
    if thinking_mode == "ultra" {
        return match declared_modes {
            Some(modes) => highest_declared_below("ultra", modes),
            None => Some("max".to_owned()),
        };
    }
    let Some(modes) = declared_modes else {
        return Some(thinking_mode.to_owned());
    };
    if declared(thinking_mode) {
        return Some(thinking_mode.to_owned());
    }
    highest_declared_below(thinking_mode, modes)
}

fn highest_declared_below(ceiling: &str, declared_modes: &[String]) -> Option<String> {
    let ceiling_index = if ceiling == "ultra" {
        THINKING_MODE_ORDER.len()
    } else {
        ladder_position(ceiling)?
    };
    THINKING_MODE_ORDER[..ceiling_index]
        .iter()
        .rev()
        .map(|mode| mode.as_str())
        .find(|candidate| declared_modes.iter().any(|declared| declared == candidate))
        .map(str::to_owned)
}
