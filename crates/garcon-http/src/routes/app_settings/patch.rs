use std::rc::Rc;

use garcon_contract::{
    generation_prompts::{
        GENERATION_PROMPT_TEMPLATE_MAX_LENGTH, PROMPT_REFINEMENT_USER_PROMPT_TOKEN,
    },
    hidden_bash_command_patterns::{
        HIDDEN_BASH_COMMAND_PATTERN_MAX_COUNT, HIDDEN_BASH_COMMAND_PATTERN_MAX_LENGTH,
        parse_hidden_bash_command_patterns,
    },
    js_safe_u64::JsSafeU64,
    settings::{
        APP_TITLE_MAX_LENGTH, CliSearchFeatures, CliSearchSettings, GENERATION_UI_SETTING_KEYS,
        generation_selection_executor_error, normalize_agent_switch_compaction_ui_settings,
        normalize_chat_title_ui_settings, normalize_commit_message_ui_settings,
        normalize_prompt_refinement_ui_settings, normalize_ticket_chat_ui_settings,
        parse_executor_project_preferences_patch,
    },
    ticket_chat::{TICKET_CHAT_TOKENS, TicketChatPromptError, ticket_chat_prompt_error},
};
use garcon_interface::resources::ExecutorResult;
use garcon_js::{trim, utf16};
use garcon_stores::settings::SettingsStore;
use http::StatusCode;
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{Map, Value, json};

use crate::{http_route_types::RouteResponse, json_route::json_response, route_error::RouteError};

use super::{AppSettingsHost, SearchSettingsError};

struct InvalidPatch {
    code: &'static str,
    message: String,
}

impl InvalidPatch {
    fn settings(message: impl Into<String>) -> Self {
        Self {
            code: "INVALID_REMOTE_SETTINGS",
            message: message.into(),
        }
    }

    fn title(code: &'static str, message: &str) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct SettingsInput {
    paths: Value,
    ui: Value,
    #[serde(deserialize_with = "supplied")]
    features: Option<Value>,
    #[serde(rename = "expectedTelegramRevision")]
    expected_telegram_revision: Value,
}

#[derive(Deserialize, Default)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
struct FeatureInput {
    #[serde(deserialize_with = "supplied")]
    transcript_search: Option<Value>,
}

#[derive(Deserialize)]
struct EnabledInput {
    enabled: bool,
}

fn supplied<'de, D: Deserializer<'de>>(input: D) -> Result<Option<Value>, D::Error> {
    Value::deserialize(input).map(Some)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PathInput {
    #[serde(default, deserialize_with = "supplied")]
    by_executor: Option<Value>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct UiInput {
    #[serde(default, deserialize_with = "supplied")]
    app_identity: Option<Value>,
    #[serde(default, deserialize_with = "supplied")]
    hidden_bash_command_patterns: Option<Value>,
    #[serde(default)]
    notifications: Value,
}

#[derive(Deserialize)]
struct IdentityInput {
    #[serde(default, deserialize_with = "supplied")]
    title: Option<Value>,
}

#[derive(Deserialize)]
struct NotificationInput {
    #[serde(default)]
    telegram: Value,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PromptInput {
    #[serde(default, deserialize_with = "supplied")]
    custom_prompt: Option<Value>,
}

fn section<'de, T: Deserialize<'de>>(input: &'de Value) -> Option<T> {
    input.as_object()?;
    T::deserialize(input).ok()
}

struct Patch {
    paths: Option<Map<String, Value>>,
    ui: Option<Map<String, Value>>,
    telegram_enabled_at: Option<u64>,
    transcript_search: Option<bool>,
}

pub(super) async fn apply(
    settings: Rc<SettingsStore>,
    host: Rc<dyn AppSettingsHost>,
    input: Value,
    disable_idle_timeout: impl FnOnce(),
    context: &crate::http_route_types::HttpRouteContext,
) -> ExecutorResult<RouteResponse> {
    context.assert_current()?;
    let Patch {
        paths,
        ui,
        telegram_enabled_at,
        transcript_search,
    } = match parse(input) {
        Ok(patch) => patch,
        Err(error) => {
            return RouteError::envelope(StatusCode::BAD_REQUEST, error.code, error.message, false)
                .into_response();
        }
    };
    let telegram_admission = ui
        .as_ref()
        .and_then(|ui| ui.get("notifications"))
        .is_some_and(|notifications| notifications["telegram"].is_object())
        .then(|| host.admit_telegram_change());
    if let Some(ui) = &ui {
        host.assert_generation_selections_supported(ui).await?;
    }
    if transcript_search.is_some() {
        disable_idle_timeout();
    }
    context.assert_current()?;
    let mutation_host = host.clone();
    let reply_settings = settings.clone();
    let rejected = context
        .workspace_write(async move {
            let _telegram_admission = telegram_admission;
            if let Some(enabled) = transcript_search {
                match mutation_host.set_search_enabled(enabled).await {
                    Ok(()) => (),
                    Err(SearchSettingsError::Lifecycle { code, message }) => {
                        return Ok(Some(
                            RouteError::envelope(
                                StatusCode::INTERNAL_SERVER_ERROR,
                                code,
                                message,
                                false,
                            )
                            .into_response()?,
                        ));
                    }
                    Err(SearchSettingsError::Other(error)) => return Err(error),
                }
            }
            match (ui, telegram_enabled_at) {
                (Some(ui), Some(revision)) => {
                    mutation_host.enable_telegram(revision, &ui).await?;
                }
                (Some(ui), None) => {
                    settings.set_ui_settings(&ui).await?;
                }
                (None, _) => {}
            }
            if let Some(paths) = &paths {
                settings.set_path_settings(paths).await?;
            }
            Ok(None)
        })
        .await?;
    if let Some(reply) = rejected {
        return Ok(reply);
    }
    #[derive(Serialize)]
    struct Updated<T> {
        success: bool,
        settings: T,
    }
    if context.is_forwarded_cli() {
        return Ok(json_response(
            StatusCode::OK,
            &Updated {
                success: true,
                settings: CliSearchSettings {
                    version: reply_settings.snapshot().remote_settings_version,
                    features: CliSearchFeatures {
                        transcript_search: reply_settings.feature_settings().transcript_search,
                    },
                },
            },
        )?);
    }
    Ok(json_response(
        StatusCode::OK,
        &Updated {
            success: true,
            settings: host.remote_settings_snapshot().await?,
        },
    )?)
}

fn parse(input: Value) -> Result<Patch, InvalidPatch> {
    let input = if input.is_object() {
        serde_json::from_value::<SettingsInput>(input)
            .map_err(|_| InvalidPatch::settings("Invalid settings."))?
    } else {
        SettingsInput::default()
    };
    if section::<PathInput>(&input.paths)
        .and_then(|paths| paths.by_executor)
        .is_some_and(|entry| parse_executor_project_preferences_patch(&entry).is_none())
    {
        return Err(InvalidPatch::settings(
            "Invalid executor project preferences.",
        ));
    }
    let paths = match input.paths {
        Value::Object(paths) => Some(paths),
        _ => None,
    };
    let ui = &input.ui;
    for key in GENERATION_UI_SETTING_KEYS {
        if let Some(error) = generation_selection_executor_error(&ui[key]) {
            return Err(InvalidPatch::settings(error));
        }
    }
    if let Some(error) = generation_prompt_error(ui) {
        return Err(InvalidPatch::settings(error));
    }
    let ui = sanitize_ui_patch(input.ui)?;
    let telegram_enabled_at = if ui
        .as_ref()
        .and_then(|ui| ui.get("notifications"))
        .is_some_and(|notifications| notifications["telegram"]["enabled"] == true)
    {
        let revision = JsSafeU64::deserialize(&input.expected_telegram_revision).map_err(|_| {
            InvalidPatch::settings(
                "expectedTelegramRevision is required to enable Telegram notifications",
            )
        })?;
        Some(revision.get())
    } else {
        None
    };
    let mut transcript_search = None;
    if let Some(features) = input.features {
        let invalid_search =
            || InvalidPatch::settings("features.transcriptSearch.enabled must be a boolean");
        if !features.is_object() {
            return Err(invalid_search());
        }
        let features = serde_json::from_value::<FeatureInput>(features)
            .map_err(|_| InvalidPatch::settings("Unknown feature setting."))?;
        if let Some(search) = features.transcript_search {
            let search = garcon_contract::strict_json::decode::<EnabledInput>(&search)
                .map_err(|_| invalid_search())?;
            transcript_search = Some(search.enabled);
        }
    }
    if telegram_enabled_at.is_some() && transcript_search.is_some() {
        return Err(InvalidPatch::settings(
            "Telegram notifications cannot be enabled together with feature settings",
        ));
    }
    Ok(Patch {
        paths,
        ui,
        telegram_enabled_at,
        transcript_search,
    })
}

fn sanitize_ui_patch(raw: Value) -> Result<Option<Map<String, Value>>, InvalidPatch> {
    let Some(input) = section::<UiInput>(&raw) else {
        return Ok(None);
    };
    let Value::Object(mut patch) = raw else {
        return Ok(None);
    };
    let patterns = input.hidden_bash_command_patterns.map(|patterns| {
        parse_hidden_bash_command_patterns(&patterns).ok_or_else(|| InvalidPatch::settings(format!(
            "ui.hiddenBashCommandPatterns must contain at most {HIDDEN_BASH_COMMAND_PATTERN_MAX_COUNT} valid regex or glob patterns of at most {HIDDEN_BASH_COMMAND_PATTERN_MAX_LENGTH} characters each"
        )))
    }).transpose()?;
    if let Some(identity) = input.app_identity {
        patch.insert("appIdentity".into(), sanitize_identity(&identity)?);
    }
    normalize(&mut patch, "chatTitle", normalize_chat_title_ui_settings);
    normalize(
        &mut patch,
        "agentSwitchCompaction",
        normalize_agent_switch_compaction_ui_settings,
    );
    normalize(
        &mut patch,
        "commitMessage",
        normalize_commit_message_ui_settings,
    );
    normalize(
        &mut patch,
        "promptRefinement",
        normalize_prompt_refinement_ui_settings,
    );
    normalize(&mut patch, "ticketChat", normalize_ticket_chat_ui_settings);
    if let Some(patterns) = patterns {
        patch.insert("hiddenBashCommandPatterns".into(), json!(patterns));
    }
    if let Some(notifications) = section::<NotificationInput>(&input.notifications)
        && notifications.telegram.is_object()
    {
        let notification = section::<EnabledInput>(&notifications.telegram).map_or_else(
            || json!({}),
            |setting| json!({"telegram": {"enabled": setting.enabled}}),
        );
        patch.insert("notifications".into(), notification);
    }
    Ok((!patch.is_empty()).then_some(patch))
}

fn normalize<T: Serialize>(
    patch: &mut Map<String, Value>,
    key: &str,
    parse: impl FnOnce(&Value) -> Option<T>,
) {
    let Some(raw) = patch.get(key) else { return };
    if let Some(value) = parse(raw) {
        patch.insert(key.into(), json!(value));
    } else if !raw.as_object().is_some_and(Map::is_empty) {
        patch.shift_remove(key);
    }
}

fn sanitize_identity(identity: &Value) -> Result<Value, InvalidPatch> {
    let Some(identity) = section::<IdentityInput>(identity) else {
        return Ok(Value::Null);
    };
    let Some(title) = identity.title else {
        return Ok(json!({}));
    };
    let title = title
        .as_str()
        .map(trim)
        .ok_or_else(|| InvalidPatch::title("title_invalid", "Title must be text."))?;
    if title.is_empty() {
        return Err(InvalidPatch::title("title_required", "Title is required."));
    }
    if utf16::len(title) > APP_TITLE_MAX_LENGTH {
        return Err(InvalidPatch::title("title_too_long", "Title is too long."));
    }
    Ok(json!({"title": title}))
}

fn generation_prompt_error(ui: &Value) -> Option<String> {
    let too_long = |target| {
        format!(
            "{target}.customPrompt must be at most {GENERATION_PROMPT_TEMPLATE_MAX_LENGTH} characters."
        )
    };
    for target in ["commitMessage", "promptRefinement"] {
        let Some(prompt) =
            section::<PromptInput>(&ui[target]).and_then(|input| input.custom_prompt)
        else {
            continue;
        };
        let Some(prompt) = prompt.as_str() else {
            return Some(format!("{target}.customPrompt must be a string."));
        };
        if utf16::len(prompt) > GENERATION_PROMPT_TEMPLATE_MAX_LENGTH {
            return Some(too_long(target));
        }
        if target == "promptRefinement"
            && !trim(prompt).is_empty()
            && !prompt.contains(PROMPT_REFINEMENT_USER_PROMPT_TOKEN)
        {
            return Some(format!(
                "{target}.customPrompt must include {PROMPT_REFINEMENT_USER_PROMPT_TOKEN}."
            ));
        }
    }
    let prompt = section::<PromptInput>(&ui["ticketChat"])?.custom_prompt?;
    let Some(prompt) = prompt.as_str() else {
        return Some("ticketChat.customPrompt must be a string.".into());
    };
    Some(match ticket_chat_prompt_error(prompt)? {
        TicketChatPromptError::TooLong => too_long("ticketChat"),
        TicketChatPromptError::MissingTicketId => format!(
            "ticketChat.customPrompt must include {}.",
            TICKET_CHAT_TOKENS[0].1
        ),
        TicketChatPromptError::UnknownVariable => format!(
            "ticketChat.customPrompt supports only {}.",
            TICKET_CHAT_TOKENS
                .iter()
                .map(|(_, token)| *token)
                .collect::<Vec<_>>()
                .join(", ")
        ),
    })
}

#[cfg(test)]
mod feature_tests {
    use super::*;

    #[test]
    fn rejects_unknown_features_even_alongside_valid_search_settings() {
        for unknown in [Value::Null, json!({"manualStarts":true})] {
            assert!(
                parse(
                    json!({"features":{"automation":unknown,"transcriptSearch":{"enabled":true}}})
                )
                .is_err()
            );
        }
    }
}
