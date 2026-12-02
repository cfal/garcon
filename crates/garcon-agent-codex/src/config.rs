use std::rc::Rc;

use garcon_agents_common::environment::read_environment::read_environment;
use garcon_interface::{host::AgentEnvironmentReader, resources::ExecutorResult};
use garcon_js::path::native as path;

#[derive(Clone)]
pub struct CodexConfig(Rc<dyn AgentEnvironmentReader>);

impl CodexConfig {
    pub fn new(environment: Rc<dyn AgentEnvironmentReader>) -> Self {
        Self(environment)
    }

    pub fn codex_api_key(&self) -> ExecutorResult<Option<String>> {
        self.read("CODEX_API_KEY")
    }

    pub fn openai_api_key(&self) -> ExecutorResult<Option<String>> {
        self.read("OPENAI_API_KEY")
    }

    pub fn openai_base_url(&self) -> ExecutorResult<Option<String>> {
        self.read("OPENAI_BASE_URL")
    }

    pub fn home(&self) -> ExecutorResult<String> {
        match self.read("CODEX_HOME")? {
            Some(home) => Ok(home),
            None => Ok(path::join(&[&home_directory()?, ".codex"])),
        }
    }

    pub fn package_version(&self) -> ExecutorResult<String> {
        Ok(self
            .read("npm_package_version")?
            .unwrap_or_else(|| "0.1.0".into()))
    }

    fn read(&self, name: &str) -> ExecutorResult<Option<String>> {
        read_environment(self.0.as_ref(), name)
    }
}

pub fn home_directory() -> ExecutorResult<String> {
    std::env::home_dir()
        .map(|path| path.to_string_lossy().into_owned())
        .ok_or_else(|| "Home directory is unavailable".into())
}
