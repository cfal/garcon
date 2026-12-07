//! Ports `server-agents/amp/src/config.ts` (TypeScript reference).

use std::rc::Rc;

use garcon_agents_common::environment::read_environment::read_environment;
use garcon_interface::{host::AgentEnvironmentReader, resources::ExecutorResult};

pub struct AmpConfig(Rc<dyn AgentEnvironmentReader>);

pub fn create_amp_config(environment: Rc<dyn AgentEnvironmentReader>) -> AmpConfig {
    AmpConfig(environment)
}

impl AmpConfig {
    pub fn binary(&self) -> ExecutorResult<String> {
        Ok(read_environment(self.0.as_ref(), "AMP_BINARY")?.unwrap_or_else(|| "amp".to_owned()))
    }
}
