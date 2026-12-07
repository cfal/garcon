//! Ports `server-agents/shell/src/__tests__/catalog.test.ts` (TypeScript reference).

#![cfg(any(target_os = "linux", target_os = "macos"))]

use std::os::unix::fs::symlink;
use std::rc::Rc;

use garcon_agent_shell::catalog::{SHELL_FAMILIES, ShellCatalog, discover_shells, require_shell};
use garcon_interface::{
    errors::AgentIntegrationError,
    host::AgentEnvironmentReader,
    resources::ExecutorResult,
    services::{AgentCatalog, AgentCatalogRequest},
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

#[tokio::test]
async fn treats_empty_catalog_shell_preferences_as_explicit() {
    struct Environment(String, Option<&'static str>, Option<&'static str>);

    impl AgentEnvironmentReader for Environment {
        fn get(&self, key: &str) -> ExecutorResult<Option<String>> {
            Ok(match key {
                "PATH" => Some(self.0.as_str()),
                "GARCON_TERMINAL_SHELL" => self.1,
                "SHELL" => self.2,
                _ => None,
            }
            .map(str::to_owned))
        }
    }

    let root = tempfile::tempdir().unwrap();
    for family in ["sh", "bash"] {
        symlink(std::env::current_exe().unwrap(), root.path().join(family)).unwrap();
    }
    let path = root.path().to_str().unwrap();
    for (preferred, shell, expected) in [
        (None, None, "bash"),
        (None, Some(""), "sh"),
        (Some(""), Some("/bin/bash"), "sh"),
    ] {
        let catalog = ShellCatalog {
            environment: Rc::new(Environment(path.into(), preferred, shell)),
        };
        let catalog = catalog
            .snapshot(AgentCatalogRequest {
                strict: true,
                require_native_discovery: None,
                signal: Default::default(),
                timeout_ms: None,
                dispatch_deadline: None,
            })
            .await
            .unwrap();
        assert_eq!(catalog.default_model, expected);
    }
}
