use std::{cell::RefCell, collections::HashSet};

use garcon_contract::{
    agent_execution::{AgentAuthSource, AgentAuthStatus},
    agents::{AgentCatalogEntry, AgentGeneration, AgentId},
};
use garcon_execution::generation_config_source::{
    AgentAuthMap, AgentReadinessEntry, AgentReadinessMap, GenerationDiscoveryAgents,
    GenerationInventory, resolve_generation_context,
};
use garcon_execution::{
    generation_effective::resolve_effective_generation_config,
    title_model::resolve_automatic_title_model_query,
};
use garcon_js::Number;
use tokio::task::LocalSet;

use super::*;

mod effective_generation;

const CANDIDATES: &[&str] = &["claude", "codex", "amp", "factory"];
const OTHERS: &[&str] = &[
    "antigravity",
    "cursor",
    "pi",
    "shell",
    "opencode",
    "direct-anthropic-compatible",
    "direct-openai-compatible",
    "direct-openai-responses-compatible",
];

struct Catalog {
    entries: Vec<AgentCatalogEntry>,
    calls: RefCell<Vec<(&'static str, String)>>,
    auth_mask: usize,
    ready_mask: usize,
    reject_auth: Option<&'static str>,
}

impl Catalog {
    fn roster() -> Vec<AgentCatalogEntry> {
        let mut entries: Vec<AgentCatalogEntry> = garcon_js::json::from_str(include_str!(
            "../../../garcon-execution/tests/fixtures/generation-discovery-catalog.json"
        ))
        .unwrap();
        let seed = entries.remove(0);
        CANDIDATES
            .iter()
            .chain(OTHERS)
            .enumerate()
            .map(|(index, &id)| AgentCatalogEntry {
                id: AgentId::new(id),
                generation: (CANDIDATES.contains(&id)
                    || id.starts_with("direct-")
                    || id == "opencode")
                    .then(|| AgentGeneration {
                        priority: Number(index as f64),
                        model: if CANDIDATES.contains(&id) {
                            format!("synthetic-{id}")
                        } else {
                            String::new()
                        },
                    }),
                ..seed.clone()
            })
            .collect()
    }

    fn selected(
        &self,
        facet: &'static str,
        ids: Option<&HashSet<String>>,
    ) -> impl Iterator<Item = (usize, &AgentCatalogEntry)> {
        let selected: Vec<_> = self
            .entries
            .iter()
            .enumerate()
            .filter(|(_, entry)| ids.is_none_or(|ids| ids.contains(entry.id.as_str())))
            .collect();
        self.calls.borrow_mut().extend(
            selected
                .iter()
                .map(|(_, entry)| (facet, entry.id.as_str().to_owned())),
        );
        selected.into_iter()
    }

    fn auth(&self, ids: Option<&HashSet<String>>) -> ExecutorResult<AgentAuthMap> {
        self.selected("auth", ids)
            .map(|(index, entry)| {
                let id = entry.id.as_str();
                if self.reject_auth == Some(id) {
                    return Err("synthetic auth rejection".into());
                }
                Ok((
                    id.to_owned(),
                    AgentAuthStatus {
                        authenticated: self.auth_mask & (1 << index) != 0,
                        can_reauth: false,
                        label: id.to_owned(),
                        source: AgentAuthSource::None,
                        detail: None,
                    },
                ))
            })
            .collect()
    }

    fn readiness(&self, ids: Option<&HashSet<String>>) -> AgentReadinessMap {
        self.selected("readiness", ids)
            .map(|(index, entry)| {
                let ready = self.ready_mask & (1 << index) != 0;
                (
                    entry.id.as_str().to_owned(),
                    AgentReadinessEntry {
                        ready,
                        native_ready: false,
                        endpoint_ready: ready,
                        reason: String::new(),
                    },
                )
            })
            .collect()
    }
}

#[async_trait(?Send)]
impl GenerationDiscoveryAgents for Catalog {
    async fn get_agent_auth_status_map(&self) -> ExecutorResult<AgentAuthMap> {
        self.auth(None)
    }

    async fn get_agent_readiness_map(&self, _: &AgentAuthMap) -> ExecutorResult<AgentReadinessMap> {
        Ok(self.readiness(None))
    }

    async fn get_agent_catalog_entries(&self) -> ExecutorResult<Vec<AgentCatalogEntry>> {
        Ok(self
            .selected("catalog", None)
            .map(|(_, entry)| entry.clone())
            .collect())
    }
}

#[async_trait(?Send)]
impl SettingsGenerationDiscovery for Catalog {
    fn local_generation_inventory(&self) -> ExecutorResult<GenerationInventory> {
        Ok(self
            .entries
            .iter()
            .map(|entry| (entry.id.as_str().to_owned(), entry.generation.clone()))
            .collect())
    }
    async fn auth_for(&self, ids: &HashSet<String>) -> ExecutorResult<AgentAuthMap> {
        self.auth(Some(ids))
    }
    async fn readiness_for(
        &self,
        _: &AgentAuthMap,
        ids: &HashSet<String>,
    ) -> ExecutorResult<AgentReadinessMap> {
        Ok(self.readiness(Some(ids)))
    }
    async fn catalog_for(&self, id: &str) -> ExecutorResult<Option<AgentCatalogEntry>> {
        self.calls.borrow_mut().push(("catalog", id.into()));
        Ok(self
            .entries
            .iter()
            .find(|entry| entry.id.as_str() == id)
            .cloned())
    }
}

#[tokio::test]
async fn auto_resolves_generation_defaults_without_auto_enabling_compaction() {
    let tasks = LocalSet::new();
    let catalog = Rc::new(Catalog {
        entries: Catalog::roster(),
        calls: RefCell::default(),
        auth_mask: 2,
        ready_mask: 0,
        reject_auth: None,
    });
    let full = resolve_generation_context(catalog.as_ref()).await;
    let before = catalog.calls.take();
    let all: Vec<_> = CANDIDATES.iter().chain(OTHERS).copied().collect();
    for facet in ["auth", "readiness", "catalog"] {
        assert_eq!(
            before
                .iter()
                .filter(|(name, _)| *name == facet)
                .map(|(_, id)| id.as_str())
                .collect::<Vec<_>>(),
            all
        );
    }

    let ui = json!({});
    let projection =
        serde_json::to_value(effective_settings(&ui, catalog.as_ref()).await.unwrap()).unwrap();
    let expected =
        effective_settings_from_context(&ui, &std::array::from_fn(|_| full.clone())).unwrap();
    assert_eq!(projection, serde_json::to_value(expected).unwrap());
    let after = catalog.calls.take();
    assert_eq!(
        after,
        ["auth", "readiness"]
            .into_iter()
            .flat_map(|facet| { CANDIDATES.iter().map(move |id| (facet, (*id).to_owned())) })
            .collect::<Vec<_>>()
    );
    for target in GENERATION_UI_SETTING_KEYS {
        let selection = &projection[target];
        assert_eq!(selection["agentId"], "codex", "{target}");
        assert_eq!(selection["model"], "synthetic-codex", "{target}");
        assert_eq!(selection["source"], "auto", "{target}");
    }
    assert_eq!(projection["chatTitle"]["enabled"], true);
    assert_eq!(projection["agentSwitchCompaction"]["enabled"], false);
    assert!(projection["commitMessage"].get("enabled").is_none());
    assert!(projection["promptRefinement"].get("enabled").is_none());

    let disabled = tasks
        .run_until(resolve_automatic_title_model_query(
            catalog.clone(),
            &json!({"enabled": false}),
            None,
        ))
        .await
        .unwrap();
    assert!(disabled.is_none());
    assert!(catalog.calls.take().is_empty());
    let automatic = tasks
        .run_until(resolve_automatic_title_model_query(
            catalog.clone(),
            &Value::Null,
            None,
        ))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(automatic.selection.agent_id, "codex");
    assert_eq!(automatic.selection.model, "synthetic-codex");
    assert_eq!(catalog.calls.take(), after);

    let saved = json!({
        "chatTitle": {"agentId": "antigravity", "enabled": false},
        "agentSwitchCompaction": {"agentId": "antigravity"},
        "commitMessage": {"agentId": "antigravity"},
        "promptRefinement": {"agentId": "antigravity"}
    });
    effective_settings(&saved, catalog.as_ref()).await.unwrap();
    assert_eq!(
        catalog.calls.take(),
        [("catalog", "antigravity".to_owned())]
    );

    let roster = catalog.entries.clone();
    for (reject_auth, target, enabled) in [("antigravity", "codex", true), ("claude", "amp", false)]
    {
        let catalog = Catalog {
            entries: roster.clone(),
            calls: RefCell::default(),
            auth_mask: 2,
            ready_mask: 0,
            reject_auth: Some(reject_auth),
        };
        assert!(
            resolve_generation_context(&catalog)
                .await
                .auth_by_agent
                .is_empty()
        );
        let projection =
            serde_json::to_value(effective_settings(&ui, &catalog).await.unwrap()).unwrap();
        assert_eq!(projection["chatTitle"]["agentId"], target);
        assert_eq!(projection["chatTitle"]["enabled"], enabled);
    }
    for entries in [
        roster.clone(),
        roster
            .iter()
            .filter(|entry| entry.generation.is_none())
            .cloned()
            .collect(),
        roster
            .iter()
            .filter(|entry| {
                entry
                    .generation
                    .as_ref()
                    .is_none_or(|generation| generation.model.is_empty())
            })
            .cloned()
            .collect(),
        Vec::new(),
    ] {
        for auth_mask in [0, 1, 2, 4, 8, 15] {
            for ready_mask in [0, 1, 2, 4, 8, 15] {
                let catalog = Rc::new(Catalog {
                    entries: entries.clone(),
                    calls: RefCell::default(),
                    auth_mask,
                    ready_mask,
                    reject_auth: None,
                });
                let full = resolve_generation_context(catalog.as_ref()).await;
                for agent in [
                    None,
                    Some("antigravity"),
                    Some("claude"),
                    Some("opencode"),
                    Some("missing-agent"),
                ] {
                    for model in [
                        None,
                        Some(""),
                        Some("synthetic-claude"),
                        Some("synthetic-model"),
                        Some("unknown"),
                    ] {
                        for enabled in [None, Some(false), Some(true)] {
                            let saved = json!({"agentId": agent, "model": model, "enabled": enabled,
                                "apiProviderId": "synthetic-profile", "modelEndpointId": "synthetic-endpoint"});
                            let ui = Value::Object(
                                GENERATION_UI_SETTING_KEYS
                                    .into_iter()
                                    .map(|key| (key.into(), saved.clone()))
                                    .collect(),
                            );
                            let contexts = std::array::from_fn(|_| {
                                if agent.is_some() && model.is_some_and(|model| !model.is_empty()) {
                                    GenerationContext::default()
                                } else {
                                    full.clone()
                                }
                            });
                            let expected = effective_settings_from_context(&ui, &contexts).unwrap();
                            let reduced = effective_settings(&ui, catalog.as_ref()).await.unwrap();
                            assert_eq!(
                                serde_json::to_value(reduced).unwrap(),
                                serde_json::to_value(expected).unwrap(),
                                "{saved}"
                            );
                            let title =
                                resolve_effective_generation_config(&saved, &contexts[0]).unwrap();
                            let expected_title = (title.enabled
                                && !title.agent_id.is_empty()
                                && !title.model.is_empty())
                            .then_some(title);
                            let actual_title = tasks
                                .run_until(resolve_automatic_title_model_query(
                                    catalog.clone(),
                                    &saved,
                                    None,
                                ))
                                .await
                                .unwrap()
                                .map(|query| query.selection);
                            assert_eq!(actual_title, expected_title, "{saved}");
                            catalog.calls.take();
                        }
                    }
                }
            }
        }
    }
}
