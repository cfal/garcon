pub mod api_providers;
pub mod auth;
pub mod browser_policy_store;
mod catalog_timestamp;
pub mod chat_boards;
pub mod chat_canvas;
pub mod credentials;
pub mod diagnostics;
pub mod error;
pub mod executors;
pub mod fault_points;
pub mod persistence;
pub mod preambles;
pub mod private_sqlite;
mod revisioned_catalog;
pub mod scheduled_prompts;
pub mod settings;
pub mod shares;
pub mod snippets;
pub mod telegram_settings_store;
pub mod tickets;
pub mod workflows;

fn stored_script_rules(
    raw: &serde_json::Value,
) -> garcon_contract::script_permissions::ExecutorScriptRules {
    use garcon_contract::script_permissions::{ExecutorScriptRules, ScriptLimit, ScriptPreset};
    serde_json::from_value(raw.clone()).unwrap_or_else(|_| ExecutorScriptRules {
        scope: serde_json::from_value(raw["scope"].clone()).unwrap_or_default(),
        limit: ScriptLimit::Preset(
            ScriptPreset::from_complete_earlier_rules(&raw["rules"]).unwrap_or(ScriptPreset::Off),
        ),
    })
}
