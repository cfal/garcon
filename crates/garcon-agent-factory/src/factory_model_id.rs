//! Ports `server-agents/factory/src/agents/factory/factory-model-id.ts` (TypeScript reference).

pub fn is_factory_custom_model(model: &str) -> bool {
    model.starts_with("custom:")
}

pub fn infer_factory_model_supports_images(model: &str) -> bool {
    ["claude-", "gpt-", "kimi-k2.5", "custom:"]
        .into_iter()
        .any(|prefix| model.starts_with(prefix))
}
