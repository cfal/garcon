use std::rc::Rc;

use garcon_agents_common::environment::read_environment::read_environment;
use garcon_interface::{
    host::{AgentEnvironmentReader, AgentProxyReader, InheritProxy},
    resources::ExecutorResult,
};

pub struct AmpConfig {
    pub(crate) proxy: Rc<dyn AgentProxyReader>,
    environment: Rc<dyn AgentEnvironmentReader>,
}

pub fn create_amp_config(environment: Rc<dyn AgentEnvironmentReader>) -> AmpConfig {
    AmpConfig {
        environment,
        proxy: Rc::new(InheritProxy),
    }
}

impl AmpConfig {
    pub fn with_proxy(mut self, proxy: Rc<dyn AgentProxyReader>) -> Self {
        self.proxy = proxy;
        self
    }
    pub fn binary(&self) -> ExecutorResult<String> {
        Ok(read_environment(self.environment.as_ref(), "AMP_BINARY")?
            .unwrap_or_else(|| "amp".to_owned()))
    }
}
