//! Ports `server/legacy/server-agents/shell/src/__tests__/catalog.test.ts`.

#![cfg(any(target_os = "linux", target_os = "macos"))]

use std::os::unix::fs::symlink;

use garcon_agent_shell::catalog::{SHELL_FAMILIES, discover_shells, require_shell};
use garcon_interface::{
    errors::AgentIntegrationError, host::AgentEnvironmentReader, resources::ExecutorResult,
};

/// Answers `PATH` with the directory of the test's shells and nothing else.
struct SearchPath(String);

impl AgentEnvironmentReader for SearchPath {
    fn get(&self, _: &str) -> ExecutorResult<Option<String>> {
        Ok(Some(self.0.clone()))
    }
}

#[tokio::test]
async fn discovers_only_supported_shell_families() {
    let root = tempfile::tempdir().unwrap();
    for family in ["sh", "bash", "zsh", "fish", "pwsh"] {
        symlink(std::env::current_exe().unwrap(), root.path().join(family)).unwrap();
    }
    let environment = SearchPath(root.path().to_str().unwrap().to_owned());
    assert_eq!(
        discover_shells(&environment)
            .unwrap()
            .into_iter()
            .map(|shell| (shell.family, shell.executable))
            .collect::<Vec<_>>(),
        SHELL_FAMILIES
            .into_iter()
            .map(|family| (family, root.path().join(family.as_str())))
            .collect::<Vec<_>>()
    );
    let error = require_shell(&environment, "pwsh")
        .err()
        .and_then(|error| error.downcast::<AgentIntegrationError>().ok())
        .expect("pwsh is not a supported family");
    assert_eq!(error.to_string(), "Selected shell is unavailable: pwsh");
}
