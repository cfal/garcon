use std::{collections::HashSet, rc::Rc};

use garcon_contract::{
    chat_id::ChatId,
    chat_title_contracts::{
        CHAT_TITLE_MAX_BYTES, fit_derived_chat_title, is_chat_title_within_limit,
    },
};
use garcon_interface::domain_error::AssertAuthority;
use garcon_js::trim;
use serde_json::Value;

use super::settings_shared::record;
use super::store::Mutation;
use super::{ProjectSettings, SettingsChange, SettingsStore};
use crate::error::StoreResult;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionNameUpdate {
    pub title: String,
    pub changed: bool,
}

impl SettingsStore {
    pub fn chat_name(&self, chat_id: &str) -> Option<String> {
        if chat_id.is_empty() {
            return None;
        }
        self.snapshot().chat_names[chat_id]
            .as_str()
            .map(str::to_owned)
    }

    pub async fn set_session_name(
        &self,
        chat_id: &str,
        title: &str,
    ) -> StoreResult<SessionNameUpdate> {
        self.set_session_name_with_authority(chat_id, title, None)
            .await
    }

    pub async fn set_session_name_with_authority(
        &self,
        chat_id: &str,
        title: &str,
        authority: Option<AssertAuthority>,
    ) -> StoreResult<SessionNameUpdate> {
        self.mutate(|settings| {
            if let Some(check) = authority {
                check()?;
            }
            name_mutation(settings, chat_id, title)
        })
        .await
    }

    pub async fn set_session_name_detached(
        self: &Rc<Self>,
        chat_id: String,
        title: String,
    ) -> StoreResult<SessionNameUpdate> {
        self.mutate_detached(move |settings| name_mutation(settings, &chat_id, &title))
            .await
    }

    pub async fn set_session_name_if_absent(
        &self,
        chat_id: &str,
        title: &str,
    ) -> StoreResult<bool> {
        self.mutate(|settings| {
            if settings.chat_names[chat_id]
                .as_str()
                .is_some_and(|title| !title.is_empty())
            {
                return Ok(Mutation::Unchanged(false));
            }
            Ok(match update_name(settings, chat_id, trim(title))? {
                Some(notification) => Mutation::Save(true, vec![notification]),
                None => Mutation::Unchanged(true),
            })
        })
        .await
    }

    pub async fn set_derived_session_name(
        &self,
        chat: &ChatId,
        source: &ChatId,
        list_chat_ids: impl FnOnce() -> Vec<ChatId>,
        resolve_title: impl Fn(&ChatId, Option<&str>) -> String,
    ) -> StoreResult<String> {
        self.mutate(|settings| {
            let title_for =
                |id: &ChatId| resolve_title(id, settings.chat_names[id.as_str()].as_str());
            let source_title = title_for(source);
            let occupied = list_chat_ids()
                .iter()
                .filter(|id| *id != chat)
                .map(title_for)
                .collect::<HashSet<_>>();
            let mut suffix = 1;
            let mut title = fit_derived_chat_title(&source_title, &format!(" ({suffix})"));
            while occupied.contains(&title) {
                suffix += 1;
                title = fit_derived_chat_title(&source_title, &format!(" ({suffix})"));
            }
            Ok(match update_name(settings, chat, &title)? {
                Some(notification) => Mutation::Save(title, vec![notification]),
                None => Mutation::Unchanged(title),
            })
        })
        .await
    }

    pub async fn remove_session_name(&self, chat_id: &ChatId) -> StoreResult<()> {
        let chat_id = chat_id.as_str();
        self.mutate(|settings| {
            let mut names = record(&settings.chat_names);
            names.shift_remove(chat_id);
            settings.chat_names = Value::Object(names).into();
            Ok(Mutation::Save((), Vec::new()))
        })
        .await
    }
}

fn name_mutation(
    settings: &mut ProjectSettings,
    chat_id: &str,
    title: &str,
) -> StoreResult<Mutation<SessionNameUpdate>> {
    let title = trim(title);
    let notification = update_name(settings, chat_id, title)?;
    let result = SessionNameUpdate {
        title: title.into(),
        changed: notification.is_some(),
    };
    Ok(match notification {
        Some(notification) => Mutation::Save(result, vec![notification]),
        None => Mutation::Unchanged(result),
    })
}

fn update_name(
    settings: &mut ProjectSettings,
    chat_id: &str,
    title: &str,
) -> StoreResult<Option<SettingsChange>> {
    if !is_chat_title_within_limit(title) {
        return Err(
            format!("Chat title must be at most {CHAT_TITLE_MAX_BYTES} UTF-8 bytes").into(),
        );
    }
    if settings.chat_names[chat_id].as_str().unwrap_or("") == title {
        return Ok(None);
    }
    let mut names = record(&settings.chat_names);
    if title.is_empty() {
        names.shift_remove(chat_id);
    } else if chat_id != "__proto__" {
        names.insert(chat_id.into(), Value::String(title.into()));
    }
    settings.chat_names = Value::Object(names).into();
    Ok(Some(SettingsChange::SessionName {
        chat_id: chat_id.into(),
        title: title.into(),
    }))
}

#[cfg(test)]
mod tests;
