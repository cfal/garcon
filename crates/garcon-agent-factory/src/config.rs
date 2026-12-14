use std::rc::Rc;

use garcon_agents_common::environment::read_environment::read_environment;
use garcon_interface::{
    host::{AgentEnvironmentReader, AgentProxyReader, InheritProxy},
    resources::ExecutorResult,
};

pub struct FactoryConfig {
    pub(crate) proxy: Rc<dyn AgentProxyReader>,
    environment: Rc<dyn AgentEnvironmentReader>,
}

pub fn create_factory_config(environment: Rc<dyn AgentEnvironmentReader>) -> FactoryConfig {
    FactoryConfig {
        environment,
        proxy: Rc::new(InheritProxy),
    }
}

impl FactoryConfig {
    pub fn with_proxy(mut self, proxy: Rc<dyn AgentProxyReader>) -> Self {
        self.proxy = proxy;
        self
    }
    pub fn binary(&self) -> ExecutorResult<String> {
        Ok(
            read_environment(self.environment.as_ref(), "FACTORY_BINARY")?
                .unwrap_or_else(|| "droid".to_owned()),
        )
    }

    pub fn api_key(&self) -> ExecutorResult<Option<String>> {
        read_environment(self.environment.as_ref(), "FACTORY_API_KEY")
    }

    pub fn home_override(&self) -> ExecutorResult<Option<String>> {
        read_environment(self.environment.as_ref(), "FACTORY_HOME_OVERRIDE")
    }
}
