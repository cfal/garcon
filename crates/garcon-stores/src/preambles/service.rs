use std::{collections::HashSet, future::Future, rc::Rc};

use crate::catalog_timestamp::CatalogTimestamp;
use garcon_base::{event_loop::spawn_started, reference_retention::RetainReferences};
use garcon_contract::{
    executors::effective_executor_id,
    preambles::{
        Preamble, PreambleDefinition, PreambleErrorCode, PreambleProjectPathRule, PreambleScope,
        PreamblesInvalidationReason, PreamblesSnapshot, is_preamble_id,
        normalize_ordered_preamble_ids, normalize_preamble_definition_input,
    },
};
use garcon_js::{Clock, to_iso_string};
use serde_json::Value;

use crate::snippets::short_name_coordinator::{SnippetShortNameCoordinator, SnippetShortNameOwner};

use super::{
    Result,
    errors::PreambleDomainError,
    project_path_service::{ProjectInspector, resolve_project_path},
    store::PreambleStore,
};

pub struct PreambleService {
    pub store: Rc<PreambleStore>,
    pub inspect_project: Rc<dyn ProjectInspector>,
    pub short_names: Rc<SnippetShortNameCoordinator>,
    pub retain: RetainReferences,
    pub clock: Rc<dyn Clock>,
    pub new_id: Rc<dyn Fn() -> String>,
    pub on_invalidated: Rc<dyn Fn(PreamblesInvalidationReason)>,
}

impl PreambleService {
    pub async fn create(
        self: &Rc<Self>,
        expected_revision: u64,
        input: &Value,
    ) -> Result<PreamblesSnapshot> {
        let definition = validate_definition(input, None, self.inspect_project.clone()).await?;
        let now = to_iso_string(self.clock.now_ms())?;
        let validate_name = self.check_name(definition.snippet_short_name.clone(), None);
        let service = self.clone();
        self.short_names
            .run_mutation(async move {
                let generate = service.new_id.clone();
                service
                    .mutate(
                        PreamblesInvalidationReason::Created,
                        service.store.create_with_generated_id(
                            expected_revision,
                            move || generate(),
                            move |id| Preamble {
                                id: id.to_owned(),
                                kind: if definition.script.is_some() {
                                    garcon_contract::preambles::PreambleKind::Script
                                } else {
                                    garcon_contract::preambles::PreambleKind::Text
                                },
                                definition,
                                created_at: now.clone(),
                                updated_at: now,
                            },
                            validate_name,
                            service.retain.clone(),
                        ),
                    )
                    .await
            })
            .await
    }

    pub async fn update(
        self: &Rc<Self>,
        expected_revision: u64,
        id: &Value,
        input: &Value,
    ) -> Result<PreamblesSnapshot> {
        let id = preamble_id(id)?.to_owned();
        let current = self
            .store
            .snapshot()
            .preambles
            .into_iter()
            .find(|entry| entry.id == id);
        let definition = validate_definition(
            input,
            current.as_ref().map(|entry| &entry.definition),
            self.inspect_project.clone(),
        )
        .await?;
        let validate_name =
            self.check_name(definition.snippet_short_name.clone(), Some(id.clone()));
        let service = self.clone();
        self.short_names
            .run_mutation(async move {
                let now = CatalogTimestamp::new(service.clock.now_ms())?;
                service
                    .mutate(
                        PreamblesInvalidationReason::Updated,
                        service.store.update(
                            id,
                            definition,
                            now,
                            expected_revision,
                            validate_name,
                            service.retain.clone(),
                        ),
                    )
                    .await
            })
            .await
    }

    pub async fn restore(
        self: &Rc<Self>,
        expected_revision: u64,
        ids: &Value,
    ) -> Result<PreamblesSnapshot> {
        let ids = validate_order(ids)?;
        let now = self.clock.now_ms();
        let created_at = to_iso_string(now)?;
        let updated_at = CatalogTimestamp::new(now)?;
        let service = self.clone();
        self.short_names
            .run_mutation(async move {
                service
                    .mutate(
                        PreamblesInvalidationReason::Updated,
                        service.store.restore_bundled(
                            ids,
                            created_at,
                            updated_at,
                            expected_revision,
                            service.retain.clone(),
                        ),
                    )
                    .await
            })
            .await
    }

    pub async fn remove(
        self: &Rc<Self>,
        expected_revision: u64,
        id: &Value,
    ) -> Result<PreamblesSnapshot> {
        let id = preamble_id(id)?.to_owned();
        let service = self.clone();
        self.short_names
            .run_mutation(async move {
                service
                    .mutate(
                        PreamblesInvalidationReason::Removed,
                        service
                            .store
                            .remove(id, expected_revision, service.retain.clone()),
                    )
                    .await
            })
            .await
    }

    pub async fn reorder(
        self: &Rc<Self>,
        expected_revision: u64,
        ids: &Value,
    ) -> Result<PreamblesSnapshot> {
        let ids = validate_order(ids)?;
        let service = self.clone();
        self.short_names
            .track_mutation(async move {
                service
                    .mutate(
                        PreamblesInvalidationReason::Reordered,
                        service
                            .store
                            .reorder(ids, expected_revision, service.retain.clone()),
                    )
                    .await
            })
            .await
    }

    fn check_name(
        &self,
        name: Option<String>,
        id: Option<String>,
    ) -> impl FnOnce() -> Result<()> + use<> {
        let short_names = self.short_names.clone();
        move || {
            if let Some(name) = name
                && short_names
                    .has_conflict(&name, id.as_deref().map(SnippetShortNameOwner::Preamble))
            {
                return Err(PreambleDomainError::new(
                    PreambleErrorCode::SNIPPET_NAME_CONFLICT,
                    format!("A snippet named {name} already exists"),
                    409,
                )
                .into());
            }
            Ok(())
        }
    }

    async fn mutate(
        &self,
        reason: PreamblesInvalidationReason,
        work: impl Future<Output = Result<()>>,
    ) -> Result<PreamblesSnapshot> {
        match work.await {
            Ok(()) => {
                let snapshot = self.store.snapshot();
                (self.on_invalidated)(reason);
                Ok(snapshot)
            }
            Err(error) if error.preamble_committed_unknown() => {
                (self.on_invalidated)(reason);
                Err(PreambleDomainError::new(
                    PreambleErrorCode::CATALOG_SAVE_UNKNOWN,
                    "The preambles catalog was saved, but its durability could not be confirmed. Restart the server before further catalog changes.",
                    503,
                ).into())
            }
            Err(error) => Err(error),
        }
    }
}

pub fn validate_id(id: &Value) -> Result<(), PreambleDomainError> {
    preamble_id(id).map(|_| ())
}

fn preamble_id(value: &Value) -> Result<&str, PreambleDomainError> {
    value
        .as_str()
        .filter(|_| is_preamble_id(value))
        .ok_or_else(validation_error)
}

pub(crate) fn validate_order(value: &Value) -> Result<Vec<String>, PreambleDomainError> {
    normalize_ordered_preamble_ids(value).ok_or_else(validation_error)
}

pub async fn validate_definition(
    value: &Value,
    previous: Option<&PreambleDefinition>,
    inspect: Rc<dyn ProjectInspector>,
) -> Result<PreambleDefinition> {
    let mut definition = normalize_preamble_definition_input(value).ok_or_else(validation_error)?;
    super::scripts::validate_definition(&definition)?;
    let previous = match previous.map(|entry| &entry.scope) {
        Some(PreambleScope::ProjectPaths { rules }) => rules.as_slice(),
        _ => &[],
    };
    if let PreambleScope::ProjectPaths { rules } = &mut definition.scope {
        resolve_rules(rules, previous, inspect).await?;
    }
    Ok(definition)
}

async fn resolve_rules(
    rules: &mut [PreambleProjectPathRule],
    previous: &[PreambleProjectPathRule],
    inspect: Rc<dyn ProjectInspector>,
) -> Result<()> {
    let (send, mut receive) = tokio::sync::mpsc::unbounded_channel();
    let mut pending = 0;
    for (index, rule) in rules.iter().enumerate() {
        if previous.iter().any(|entry| same_rule(entry, rule)) {
            continue;
        }
        let inspect = inspect.clone();
        let rule = rule.clone();
        let send = send.clone();
        pending += 1;
        spawn_started(async move {
            let result = resolve_project_path(&*inspect, rule.project_path, rule.executor_id).await;
            let _ = send.send((index, result));
        });
    }
    drop(send);
    for _ in 0..pending {
        let (index, result) = receive
            .recv()
            .await
            .ok_or("Project inspection did not finish")?;
        rules[index].project_path = result?;
    }
    let mut projects = HashSet::new();
    if !rules.iter().all(|rule| {
        projects.insert((
            effective_executor_id(rule.executor_id.as_deref()),
            rule.project_path.as_str(),
        ))
    }) {
        return Err(PreambleDomainError::new(
            PreambleErrorCode::VALIDATION_FAILED,
            "Project paths must be unique",
            400,
        )
        .into());
    }
    Ok(())
}

fn same_rule(a: &PreambleProjectPathRule, b: &PreambleProjectPathRule) -> bool {
    effective_executor_id(a.executor_id.as_deref())
        == effective_executor_id(b.executor_id.as_deref())
        && a.project_path == b.project_path
        && a.include_nested == b.include_nested
}

fn validation_error() -> PreambleDomainError {
    PreambleDomainError::new(
        PreambleErrorCode::VALIDATION_FAILED,
        "Preamble is invalid",
        400,
    )
}

#[cfg(test)]
mod tests;
