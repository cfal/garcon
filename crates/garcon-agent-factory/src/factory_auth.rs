//! Ports `server-agents/factory/src/agents/factory/factory-auth.ts` (TypeScript reference).

use garcon_interface::resources::ExecutorResult;

use crate::{config::FactoryConfig, factory_paths::get_factory_auth_paths};

pub async fn is_factory_authenticated(config: &FactoryConfig) -> ExecutorResult<bool> {
    if config.api_key()?.is_some() {
        return Ok(true);
    }
    let [first, second, third] = get_factory_auth_paths(config.home_override()?.as_deref())?;
    let (first, second, third) = tokio::join!(
        tokio::fs::metadata(first),
        tokio::fs::metadata(second),
        tokio::fs::metadata(third),
    );
    Ok([first, second, third]
        .into_iter()
        .any(|stat| stat.is_ok_and(|stat| stat.is_file() && stat.len() > 0)))
}
