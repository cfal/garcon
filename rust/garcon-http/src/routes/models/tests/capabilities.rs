use super::*;

struct Catalog(Vec<AgentCatalogEntry>);

#[async_trait(?Send)]
impl ModelCatalog for Catalog {
    async fn get_agent_catalog_entries(
        &self,
        _: &str,
        _: Option<&[String]>,
    ) -> ExecutionOperationResult<Vec<AgentCatalogEntry>> {
        Ok(self.0.clone())
    }

    fn get_catalog(&self, _: &str) -> ExecutionOperationResult<Vec<ApiProviderCatalogEntry>> {
        Ok(vec![])
    }
}

fn agent(id: &str, fields: Value) -> Value {
    let mut base = serde_json::to_value(entry()).unwrap();
    base["id"] = json!(id);
    base["defaultSettings"]["ownerId"] = json!(id);
    base["generation"] = Value::Null;
    base["defaultModel"] = json!("");
    base["models"] = json!([]);
    base.as_object_mut()
        .unwrap()
        .extend(fields.as_object().unwrap().clone());
    base
}

#[tokio::test]
async fn returns_catalog_agents_with_capability_metadata() {
    LocalSet::new().run_until(async {
        let codex_models = [
            ("gpt-5.5", "GPT-5.5"), ("gpt-6-astra", "GPT-6-Astra"), ("gpt-6.1-sol", "GPT-6.1-Sol"),
            ("gpt-6-sol", "GPT-6-Sol"), ("gpt-6-luna", "GPT-6-Luna"), ("gpt-5.6-sol", "GPT-5.6-Sol"),
            ("gpt-5.6-terra", "GPT-5.6-Terra"), ("gpt-5.6-luna", "GPT-5.6-Luna"), ("gpt-5.4", "GPT-5.4"),
            ("gpt-5.3-codex", "GPT-5.3 Codex"), ("gpt-5.3-codex-spark", "GPT-5.3 Codex Spark"),
        ].map(|(value, label)| json!({"value": value, "label":label, "supportsImages": value != "gpt-5.3-codex-spark"}));
        let mut expected = vec![
            agent("claude", json!({"label":"Claude", "supportsFork":true,"supportsForkAtMessage":true,
                "supportsForkWhileRunning":true,"supportsSteering":false,"supportsUpdateProjectPath":true,
                "supportsImages":true,"defaultModel":"opus","models":[{"value":"opus","label":"Opus","supportsImages":true}]})),
            agent("codex", json!({"label":"Codex", "supportsFork":true,"supportsForkAtMessage":true,
                "supportsForkWhileRunning":true,"supportsSteering":true,"supportsUpdateProjectPath":true,
                "supportsImages":true,"defaultModel":"gpt-5.5","models":codex_models})),
            agent("opencode", json!({"label":"OpenCode", "supportsFork":true,"supportsForkAtMessage":false,
                "supportsForkWhileRunning":false,"supportsUpdateProjectPath":true,"supportsImages":false})),
            agent("amp", json!({"label":"Amp", "defaultModel":"default", "models":[{"value":"default","label":"Default"}]})),
            agent("factory", json!({"label":"Factory", "supportsFork":false,"supportsForkAtMessage":false,
                "supportsUpdateProjectPath":false,"supportsImages":false,"defaultModel":"claude-opus-4-6",
                "models":[{"value":"claude-opus-4-6","label":"Claude Opus 4-6"}]})),
            agent("pi", json!({"label":"Pi", "supportsFork":true,"supportsForkAtMessage":false,
                "supportsUpdateProjectPath":true,"supportsImages":false,"acceptsApiProviderEndpoints":false,
                "supportedProtocols":[],"defaultModel":"github-copilot/gpt-5.4", "models":[
                {"value":"github-copilot/gpt-5.4","label":"github-copilot: gpt-5.4","supportsImages":true}]})),
        ];
        for (id, label, protocol) in [
            ("direct-anthropic-compatible", "Direct (Anthropic)", "anthropic-messages"),
            ("direct-openai-compatible", "Direct (Chat Completions)", "openai-compatible"),
            ("direct-openai-responses-compatible", "Direct (Responses)", "openai-compatible"),
        ] {
            expected.push(agent(id, json!({"label":label,"supportsFork":true,"supportsForkAtMessage":true,
                "supportsForkWhileRunning":false,"supportsUpdateProjectPath":true,"supportsImages":true,
                "acceptsApiProviderEndpoints":true,"supportedProtocols":[protocol]})));
        }
        let entries = garcon_js::json::from_str(&json!(expected).to_string()).unwrap();
        let response = get_full_catalog(Rc::new(Catalog(entries)), &cache(), "local", "fixture", &HeaderMap::new()).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let body: Value = garcon_js::json::from_slice(response.body().as_deref().unwrap()).unwrap();
        assert_eq!(body, json!({"catalog":{"agents":expected,"apiProviders":[]}}));
    }).await;
}
