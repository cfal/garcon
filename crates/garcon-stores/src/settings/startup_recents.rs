use std::collections::{HashMap, HashSet};

use garcon_contract::agent_integration::parse_agent_settings_by_id;
use garcon_contract::agents::AgentId;
use garcon_contract::api_providers::ApiProtocol;
use garcon_contract::chat_modes::{
    DEFAULT_PERMISSION_MODE, DEFAULT_THINKING_MODE, normalize_permission_mode,
    normalize_thinking_mode,
};
use garcon_contract::executors::{LOCAL_EXECUTOR_ID, parse_executor_id};
use garcon_contract::project_pins::{
    ReconciledProjectPins, ordered_project_paths, reconcile_project_pins,
};
use garcon_contract::settings::{
    ExecutionDefaults, ExecutionDefaultsPatch, ExecutorProjectPreferences, RecentAgentSetting,
    RemoteExecutionDefaults, parse_project_preferences_entry,
    readable_executor_project_preferences,
};
use garcon_js::{OptionalNullable, array_index, trim};
use serde_json::{Value, json};

use super::settings_shared::{optional_string, record};

pub(super) const INVALID_EXECUTOR_PROJECT_PREFERENCES: &str =
    "Invalid executor project preferences";
const RECENT_AGENT_SETTINGS_PER_EXECUTOR_LIMIT: usize = 20;

fn optional_path(value: &Value) -> Option<&str> {
    value.as_str().filter(|text| !trim(text).is_empty())
}

pub(super) fn stored_project_paths(value: &Value) -> Vec<String> {
    ordered_project_paths(
        value
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str),
    )
}

pub(super) fn normalize_path_settings(paths: &Value) -> Value {
    let mut result = record(paths);
    if paths["pinnedProjectPaths"].is_array() {
        let pins = reconcile_project_pins(
            &[],
            &stored_project_paths(&paths["pinnedProjectPaths"]),
            &stored_project_paths(&paths["recentProjectPaths"]),
        );
        result.insert("pinnedProjectPaths".into(), json!(pins.pinned_paths));
        result.insert("recentProjectPaths".into(), json!(pins.recent_paths));
    }
    if let Some(owners) = paths["byExecutor"].as_object() {
        let mut owners = owners.clone();
        for (id, preferences) in readable_executor_project_preferences(&paths["byExecutor"]) {
            let ReconciledProjectPins {
                pinned_paths,
                recent_paths,
            } = reconcile_project_pins(&[], &preferences.pinned_paths, &preferences.recent_paths);
            let mut owner = record(&owners[&id]);
            owner.insert("pinnedPaths".into(), json!(pinned_paths));
            owner.insert("recentPaths".into(), json!(recent_paths));
            owners.insert(id, Value::Object(owner));
        }
        result.insert("byExecutor".into(), Value::Object(owners));
    }
    Value::Object(result)
}

pub(super) fn writable_executor_owners(
    paths: &Value,
) -> Result<serde_json::Map<String, Value>, &'static str> {
    match paths.get("byExecutor") {
        None => Ok(Default::default()),
        Some(Value::Object(owners)) => Ok(owners.clone()),
        Some(_) => Err(INVALID_EXECUTOR_PROJECT_PREFERENCES),
    }
}

pub(super) fn writable_executor_preferences(
    owners: &serde_json::Map<String, Value>,
    executor_id: &str,
) -> Result<ExecutorProjectPreferences, &'static str> {
    owners
        .get(executor_id)
        .map_or_else(
            || Some(ExecutorProjectPreferences::default()),
            |owner| parse_project_preferences_entry(executor_id, owner),
        )
        .ok_or(INVALID_EXECUTOR_PROJECT_PREFERENCES)
}

pub(super) fn sanitize_path_settings(raw: &Value) -> (Value, bool) {
    let raw_paths = &raw["paths"];
    let mut paths = record(&normalize_path_settings(raw_paths));
    let recent = stored_project_paths(paths.get("recentProjectPaths").unwrap_or(&Value::Null));
    paths.insert("recentProjectPaths".into(), json!(recent));
    let paths = Value::Object(paths);
    let migrated = ["pinnedProjectPaths", "recentProjectPaths", "byExecutor"]
        .iter()
        .any(|key| paths.get(key) != raw_paths.get(key));
    (paths, migrated)
}

fn protocol(value: &Value) -> Option<ApiProtocol> {
    match value.as_str() {
        Some("openai-compatible") => Some(ApiProtocol::OpenAiCompatible),
        Some("anthropic-messages") => Some(ApiProtocol::AnthropicMessages),
        _ => None,
    }
}

pub(super) fn sanitize_recent_agent_setting(raw: &Value) -> Option<RecentAgentSetting> {
    let executor = parse_executor_id(&raw["executorId"])?;
    Some(RecentAgentSetting {
        executor_id: if executor == LOCAL_EXECUTOR_ID {
            OptionalNullable::ABSENT
        } else {
            OptionalNullable::some(executor)
        },
        agent_id: AgentId::new(optional_string(&raw["agentId"])?),
        model: optional_string(&raw["model"])?.into(),
        api_provider_id: optional_string(&raw["apiProviderId"]).map(str::to_owned),
        model_endpoint_id: optional_string(&raw["modelEndpointId"]).map(str::to_owned),
        model_protocol: protocol(&raw["modelProtocol"]),
    })
}

pub(super) fn dedupe_recent_agent_settings(
    entries: Vec<RecentAgentSetting>,
) -> Vec<RecentAgentSetting> {
    let mut seen = HashSet::new();
    let mut counts: HashMap<String, usize> = HashMap::new();
    entries
        .into_iter()
        .filter(|entry| {
            let executor = entry.executor_id.as_deref().unwrap_or(LOCAL_EXECUTOR_ID);
            let protocol = entry.model_protocol.map_or("", ApiProtocol::as_str);
            let key = [
                executor,
                entry.agent_id.as_str(),
                &entry.model,
                entry.api_provider_id.as_deref().unwrap_or(""),
                entry.model_endpoint_id.as_deref().unwrap_or(""),
                protocol,
            ]
            .join("\u{1f}");
            let count = counts.entry(executor.into()).or_default();
            if *count == RECENT_AGENT_SETTINGS_PER_EXECUTOR_LIMIT || !seen.insert(key) {
                return false;
            }
            *count += 1;
            true
        })
        .collect()
}

pub(super) fn sanitize_recent_agent_settings(raw: &Value) -> (Vec<RecentAgentSetting>, bool) {
    let Some(items) = raw.as_array() else {
        return (Vec::new(), true);
    };
    let entries = dedupe_recent_agent_settings(
        items
            .iter()
            .filter_map(sanitize_recent_agent_setting)
            .collect(),
    );
    let migrated = entries.len() != items.len();
    (entries, migrated)
}

pub(super) fn sanitize_execution_defaults(raw: &Value) -> ExecutionDefaults {
    ExecutionDefaults {
        permission_mode: normalize_permission_mode(&raw["permissionMode"], DEFAULT_PERMISSION_MODE),
        thinking_mode: normalize_thinking_mode(&raw["thinkingMode"], DEFAULT_THINKING_MODE),
        agent_settings_by_id: parse_agent_settings_by_id(&raw["agentSettingsById"])
            .unwrap_or_default(),
    }
}

fn sanitize_execution_defaults_patch(raw: &Value) -> ExecutionDefaultsPatch {
    ExecutionDefaultsPatch {
        permission_mode: raw
            .get("permissionMode")
            .map(|mode| normalize_permission_mode(mode, DEFAULT_PERMISSION_MODE)),
        thinking_mode: raw
            .get("thinkingMode")
            .map(|mode| normalize_thinking_mode(mode, DEFAULT_THINKING_MODE)),
        agent_settings_by_id: parse_agent_settings_by_id(&raw["agentSettingsById"]),
    }
}

pub(super) fn full_execution_defaults_patch(
    defaults: &ExecutionDefaults,
) -> ExecutionDefaultsPatch {
    ExecutionDefaultsPatch {
        permission_mode: Some(defaults.permission_mode),
        thinking_mode: Some(defaults.thinking_mode),
        agent_settings_by_id: Some(defaults.agent_settings_by_id.clone()),
    }
}

pub(super) fn sanitize_execution_defaults_settings(raw: &Value) -> (RemoteExecutionDefaults, bool) {
    let raw_global = &raw["global"];
    let global = sanitize_execution_defaults(raw_global);
    let mut defaults = RemoteExecutionDefaults {
        global,
        by_agent: Default::default(),
    };
    if !raw.is_object() {
        return (defaults, true);
    }
    let mut migrated = !raw_global.is_object()
        || execution_fields_changed(
            raw_global,
            json!(defaults.global.permission_mode),
            json!(defaults.global.thinking_mode),
        );
    if let Some(by_agent) = raw["byAgent"].as_object() {
        let mut entries: Vec<_> = by_agent.iter().collect();
        entries.sort_by_key(|(id, _)| array_index(id).unwrap_or(u64::MAX));
        for (id, candidate) in entries {
            let normalized = trim(id);
            if normalized.is_empty() || !candidate.is_object() {
                migrated = true;
                continue;
            }
            let patch = sanitize_execution_defaults_patch(candidate);
            migrated |= execution_fields_changed(
                candidate,
                json!(patch.permission_mode),
                json!(patch.thinking_mode),
            );
            if normalized != "__proto__" {
                defaults.by_agent.insert(AgentId::new(normalized), patch);
            }
        }
    } else {
        migrated = raw.get("byAgent").is_some();
    }
    order_execution_defaults_keys(&mut defaults);
    (defaults, migrated)
}

pub(super) fn order_execution_defaults_keys(defaults: &mut RemoteExecutionDefaults) {
    defaults.by_agent.sort_by(|left, _, right, _| {
        array_index(left.as_str())
            .unwrap_or(u64::MAX)
            .cmp(&array_index(right.as_str()).unwrap_or(u64::MAX))
    });
}

fn execution_fields_changed(raw: &Value, permission_mode: Value, thinking_mode: Value) -> bool {
    raw.get("permissionMode")
        .is_some_and(|old| old != &permission_mode)
        || raw
            .get("thinkingMode")
            .is_some_and(|old| old != &thinking_mode)
        || raw.get("agentSettingsById").is_some()
}

pub(super) fn record_recent_project_path(
    paths: &Value,
    project_path: &Value,
    target_executor: &Value,
) -> Result<Value, &'static str> {
    let normalized = normalize_path_settings(paths);
    let Some(path) = optional_path(project_path) else {
        return Ok(normalized);
    };
    let executor = parse_executor_id(target_executor).ok_or("Invalid executor ID")?;
    let mut updated = record(&normalized);
    let recorded = |previous: &[String]| {
        ordered_project_paths(std::iter::once(path).chain(previous.iter().map(String::as_str)))
    };
    if executor == LOCAL_EXECUTOR_ID {
        let previous = stored_project_paths(&normalized["recentProjectPaths"]);
        updated.insert("recentProjectPaths".into(), json!(recorded(&previous)));
    } else {
        let mut owners = writable_executor_owners(&normalized)?;
        let mut preferences = writable_executor_preferences(&owners, &executor)?;
        preferences.recent_paths = recorded(&preferences.recent_paths);
        owners.insert(executor, json!(preferences));
        updated.insert("byExecutor".into(), Value::Object(owners));
    }
    Ok(Value::Object(updated))
}
