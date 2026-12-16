#![cfg(any(target_os = "linux", target_os = "macos"))]

use std::os::unix::fs::symlink;
use std::rc::Rc;

use garcon_agent_shell::catalog::{SHELL_FAMILIES, ShellCatalog, require_shell_async};
use garcon_interface::{
    errors::AgentIntegrationError,
    services::{AgentCatalog, AgentCatalogRequest},
};
use garcon_test_doubles::TestEnvironment;

#[tokio::test]
async fn discovers_only_supported_shell_families() {
    let root = tempfile::tempdir().unwrap();
    for family in ["sh", "bash", "zsh", "fish", "pwsh"] {
        symlink(std::env::current_exe().unwrap(), root.path().join(family)).unwrap();
    }
    let environment = Rc::new(TestEnvironment::new([(
        "PATH",
        root.path().to_str().unwrap(),
    )]));
    let catalog = ShellCatalog {
        environment: environment.clone(),
    };
    let snapshot = catalog.snapshot(catalog_request()).await.unwrap();
    assert_eq!(
        snapshot
            .models
            .iter()
            .map(|model| model.value.as_str())
            .collect::<Vec<_>>(),
        SHELL_FAMILIES
            .into_iter()
            .map(|family| family.as_str())
            .chain(["notes", "notes-markdown"])
            .collect::<Vec<_>>()
    );
    for family in SHELL_FAMILIES {
        let shell = require_shell_async(environment.as_ref(), family.as_str())
            .await
            .unwrap();
        assert_eq!(shell.family, family);
        assert_eq!(shell.executable, root.path().join(family.as_str()));
    }
    let error = require_shell_async(environment.as_ref(), "pwsh")
        .await
        .err()
        .and_then(|error| error.downcast::<AgentIntegrationError>().ok())
        .expect("pwsh is not a supported family");
    assert_eq!(error.to_string(), "Selected shell is unavailable: pwsh");
}

#[tokio::test]
async fn treats_empty_catalog_shell_preferences_as_explicit() {
    let root = tempfile::tempdir().unwrap();
    for family in ["sh", "bash"] {
        symlink(std::env::current_exe().unwrap(), root.path().join(family)).unwrap();
    }
    let path = root.path().to_str().unwrap();
    for (variables, expected) in [
        (vec![("PATH", path)], "bash"),
        (vec![("PATH", path), ("SHELL", "")], "sh"),
        (
            vec![
                ("PATH", path),
                ("GARCON_TERMINAL_SHELL", ""),
                ("SHELL", "/bin/bash"),
            ],
            "sh",
        ),
    ] {
        let catalog = ShellCatalog {
            environment: Rc::new(TestEnvironment::new(variables)),
        };
        let catalog = catalog.snapshot(catalog_request()).await.unwrap();
        assert_eq!(catalog.default_model, expected);
    }
}

fn catalog_request() -> AgentCatalogRequest {
    AgentCatalogRequest {
        strict: true,
        require_native_discovery: None,
        signal: Default::default(),
        timeout_ms: None,
        dispatch_deadline: None,
    }
}
