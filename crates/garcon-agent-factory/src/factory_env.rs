//! Ports `server-agents/factory/src/agents/factory/factory-env.ts` (TypeScript reference).

use indexmap::IndexMap;

// Auto-update stays disabled on every invocation. Airgap is opt-in because
// it hides hosted models in discovery and blocks hosted execution.
pub fn build_factory_cli_env(
    airgap: bool,
    base_env: Option<&IndexMap<String, String>>,
) -> IndexMap<String, String> {
    let mut env = base_env.cloned().unwrap_or_else(|| {
        std::env::vars_os()
            .map(|(key, value)| {
                (
                    key.to_string_lossy().into_owned(),
                    value.to_string_lossy().into_owned(),
                )
            })
            .collect()
    });
    for (key, value) in [
        ("FACTORY_DROID_AUTO_UPDATE_ENABLED", "false"),
        ("FACTORYD_DISABLE_AUTO_UPDATE", "true"),
        ("DROID_DISABLE_AUTO_UPDATE", "true"),
    ] {
        env.insert(key.to_owned(), value.to_owned());
    }
    if airgap {
        env.insert("FACTORY_AIRGAP_ENABLED".to_owned(), "1".to_owned());
    } else {
        env.shift_remove("FACTORY_AIRGAP_ENABLED");
    }
    env
}
