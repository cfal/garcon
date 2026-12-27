use std::rc::Rc;

use garcon_agents_common::environment::read_environment::read_environment;
use garcon_interface::{host::AgentEnvironmentReader, resources::ExecutorResult};
use garcon_js::path::native as path;

#[derive(Clone)]
pub(crate) struct CodexConfig(Rc<dyn AgentEnvironmentReader>);

impl CodexConfig {
    pub(crate) fn new(environment: Rc<dyn AgentEnvironmentReader>) -> Self {
        Self(environment)
    }

    pub(crate) fn codex_api_key(&self) -> ExecutorResult<Option<String>> {
        self.read("CODEX_API_KEY")
    }

    pub(crate) fn openai_api_key(&self) -> ExecutorResult<Option<String>> {
        self.read("OPENAI_API_KEY")
    }

    pub(crate) fn openai_base_url(&self) -> ExecutorResult<Option<String>> {
        self.read("OPENAI_BASE_URL")
    }

    pub(crate) fn home(&self) -> ExecutorResult<String> {
        match self.explicit_home()? {
            Some(home) if !home.is_empty() => Ok(home),
            _ => Ok(path::join(&[&home_directory()?, ".codex"])),
        }
    }

    pub(crate) fn explicit_home(&self) -> ExecutorResult<Option<String>> {
        self.0.get("CODEX_HOME")
    }

    pub(crate) fn package_version(&self) -> ExecutorResult<String> {
        Ok(self
            .read("npm_package_version")?
            .unwrap_or_else(|| "0.1.0".into()))
    }

    fn read(&self, name: &str) -> ExecutorResult<Option<String>> {
        read_environment(self.0.as_ref(), name)
    }
}

pub(crate) fn home_directory() -> ExecutorResult<String> {
    std::env::home_dir()
        .map(|path| path.to_string_lossy().into_owned())
        .ok_or_else(|| "Home directory is unavailable".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use garcon_test_doubles::TestEnvironment;

    #[test]
    fn uses_codex_home_untrimmed_or_defaults_for_unset_and_empty() {
        let default_home = path::join(&[&home_directory().unwrap(), ".codex"]);

        let unset = CodexConfig::new(Rc::new(TestEnvironment::default()));
        assert_eq!(unset.home().unwrap(), default_home);

        let spaced_value = "/synthetic/codex config home ";
        let spaced = CodexConfig::new(Rc::new(TestEnvironment::new([(
            "CODEX_HOME",
            spaced_value,
        )])));
        assert_eq!(spaced.home().unwrap(), spaced_value);

        let empty = CodexConfig::new(Rc::new(TestEnvironment::new([("CODEX_HOME", "")])));
        assert_eq!(empty.home().unwrap(), default_home);
    }
}
