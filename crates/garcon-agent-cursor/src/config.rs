use std::rc::Rc;

use garcon_agents_common::environment::read_environment::read_environment;

use garcon_agents_acp::shutdown::AcpShutdown;
use garcon_interface::{host::AgentEnvironmentReader, resources::ExecutorResult};

#[derive(Clone)]
pub struct CursorConfig {
    environment: Rc<dyn AgentEnvironmentReader>,
    pub(crate) proxy: Rc<dyn garcon_interface::host::AgentProxyReader>,
    pub(crate) shutdown: Option<AcpShutdown>,
}

impl CursorConfig {
    pub fn new(environment: Rc<dyn AgentEnvironmentReader>) -> Self {
        Self {
            environment,
            proxy: Rc::new(garcon_interface::host::InheritProxy),
            shutdown: None,
        }
    }

    pub(crate) fn with_shutdown(mut self, shutdown: AcpShutdown) -> Self {
        self.shutdown = Some(shutdown);
        self
    }

    pub fn binary(&self) -> ExecutorResult<String> {
        for name in ["GARCON_CURSOR_BINARY", "CURSOR_BINARY"] {
            if let Some(value) = read_environment(&*self.environment, name)? {
                return Ok(value);
            }
        }
        Ok("cursor-agent".into())
    }

    pub fn api_key(&self) -> ExecutorResult<Option<String>> {
        read_environment(&*self.environment, "CURSOR_API_KEY")
    }
}
