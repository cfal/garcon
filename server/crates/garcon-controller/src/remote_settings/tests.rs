use garcon_contract::{
    agent_execution::{AgentAuthSource, AgentAuthStatus},
    agents::{AgentCatalogEntry, AgentGeneration},
};
use garcon_execution::generation_config_source::{AgentAuthMap, AgentReadinessMap};
use garcon_js::Number;

use super::*;

struct Catalog;

#[async_trait(?Send)]
impl GenerationDiscoveryAgents for Catalog {
    async fn get_agent_auth_status_map(&self) -> ExecutorResult<AgentAuthMap> {
        Ok([("claude", false), ("codex", true), ("opencode", true)]
            .into_iter()
            .map(|(id, authenticated)| {
                (
                    id.into(),
                    AgentAuthStatus {
                        authenticated,
                        can_reauth: false,
                        label: id.into(),
                        source: AgentAuthSource::None,
                        detail: None,
                    },
                )
            })
            .collect())
    }

    async fn get_agent_readiness_map(&self, _: &AgentAuthMap) -> ExecutorResult<AgentReadinessMap> {
        Ok(Default::default())
    }

    async fn get_agent_catalog_entries(&self) -> ExecutorResult<Vec<AgentCatalogEntry>> {
        let mut entries: Vec<AgentCatalogEntry> = garcon_js::json::from_str(include_str!(
            "../../../garcon-execution/tests/fixtures/generation-discovery-catalog.json"
        ))
        .unwrap();
        let seed = entries.remove(0);
        Ok([
            ("codex", 10.0, "synthetic-codex"),
            ("opencode", 20.0, "synthetic-opencode"),
        ]
        .into_iter()
        .map(|(id, priority, model)| AgentCatalogEntry {
            id: id.into(),
            generation: Some(AgentGeneration {
                priority: Number(priority),
                model: model.into(),
            }),
            ..seed.clone()
        })
        .collect())
    }
}

#[tokio::test]
async fn auto_resolves_generation_defaults_without_auto_enabling_compaction() {
    let projection = serde_json::to_value(
        effective_settings(&json!({}), Rc::new(Catalog))
            .await
            .unwrap(),
    )
    .unwrap();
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
}
