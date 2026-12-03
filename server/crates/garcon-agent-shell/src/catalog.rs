//! Ports `server/legacy/server-agents/shell/src/catalog.ts`.

use std::{ffi::OsStr, path::PathBuf, rc::Rc};

use async_trait::async_trait;
use garcon_agents_common::which::which_in;
use garcon_contract::agents::AgentModelOption;
use garcon_interface::{
    errors::{AgentIntegrationError, AgentIntegrationErrorCode},
    host::AgentEnvironmentReader,
    resources::ExecutorResult,
    services::{AgentCatalog, AgentCatalogRequest, AgentCatalogSnapshot},
};
use garcon_js::path::native;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShellFamily {
    Sh,
    Bash,
    Zsh,
    Fish,
}

pub const SHELL_FAMILIES: [ShellFamily; 4] = [
    ShellFamily::Sh,
    ShellFamily::Bash,
    ShellFamily::Zsh,
    ShellFamily::Fish,
];

impl ShellFamily {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Sh => "sh",
            Self::Bash => "bash",
            Self::Zsh => "zsh",
            Self::Fish => "fish",
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Sh => "Sh",
            Self::Bash => "Bash",
            Self::Zsh => "Zsh",
            Self::Fish => "Fish",
        }
    }
}

pub fn is_notes_mode(selection: &str) -> bool {
    matches!(selection, "notes" | "notes-markdown")
}

pub struct DiscoveredShell {
    pub family: ShellFamily,
    pub executable: PathBuf,
}

pub fn discover_shells(
    environment: &dyn AgentEnvironmentReader,
) -> ExecutorResult<Vec<DiscoveredShell>> {
    if !cfg!(any(target_os = "linux", target_os = "macos")) {
        return Ok(Vec::new());
    }
    let configured_path = environment.get("PATH")?;
    let fallback_path = std::env::var_os("PATH");
    let path = configured_path
        .as_deref()
        .map(OsStr::new)
        .or(fallback_path.as_deref());
    let cwd = std::env::current_dir().unwrap_or_default();
    Ok(SHELL_FAMILIES
        .into_iter()
        .filter_map(|family| {
            let executable = which_in(OsStr::new(family.as_str()), path, &cwd)?;
            Some(DiscoveredShell { family, executable })
        })
        .collect())
}

pub fn require_shell(
    environment: &dyn AgentEnvironmentReader,
    selection: &str,
) -> ExecutorResult<DiscoveredShell> {
    discover_shells(environment)?
        .into_iter()
        .find(|shell| shell.family.as_str() == selection)
        .ok_or_else(|| {
            AgentIntegrationError::new(
                AgentIntegrationErrorCode::BINARY_NOT_FOUND,
                format!("Selected shell is unavailable: {selection}"),
                false,
                None,
            )
            .into()
        })
}

pub struct ShellCatalog {
    pub environment: Rc<dyn AgentEnvironmentReader>,
}

#[async_trait(?Send)]
impl AgentCatalog for ShellCatalog {
    async fn snapshot(&self, request: AgentCatalogRequest) -> ExecutorResult<AgentCatalogSnapshot> {
        crate::check_signal(Some(&request.signal))?;
        let shells = discover_shells(self.environment.as_ref())?;
        let configured = match self.environment.get("GARCON_TERMINAL_SHELL")? {
            Some(preferred) => preferred,
            None => self
                .environment
                .get("SHELL")?
                .unwrap_or_else(|| "/bin/bash".to_owned()),
        };
        let configured = native::basename(&configured);
        let default_model = shells
            .iter()
            .find(|shell| shell.family.as_str() == configured)
            .or_else(|| shells.first())
            .map_or("notes", |shell| shell.family.as_str());
        let models = shells
            .iter()
            .map(|shell| (shell.family.as_str(), shell.family.label()))
            .chain([("notes", "Notes"), ("notes-markdown", "Notes (Markdown)")])
            .map(|(value, label)| AgentModelOption {
                value: value.to_owned(),
                label: label.to_owned(),
                is_local: Some(true),
                supports_images: None,
                thinking_modes: None,
                api_provider_id: None,
                endpoint_id: None,
                raw_model: None,
                protocol: None,
            })
            .collect();
        Ok(AgentCatalogSnapshot {
            models,
            default_model: default_model.to_owned(),
            requires_strict_model_discovery: true,
            generation: None,
        })
    }
}
