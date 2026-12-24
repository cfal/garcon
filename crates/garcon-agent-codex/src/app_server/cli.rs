use std::sync::LazyLock;

use garcon_agents_common::environment::executable_override::resolve_executable_override;
use garcon_interface::resources::ExecutorResult;
use garcon_js::{path::native as path, trim};
use regex::Regex;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedCodexCli {
    pub command: String,
    pub source: CodexCommandSource,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CodexCommandSource {
    Env,
    Path,
}

pub(crate) const CODEX_CLI_NOT_FOUND: &str = "Codex CLI was not found on this executor. Put Codex on the service PATH or set GARCON_CODEX_CLI to its executable (codex.exe on Windows).";

pub fn resolve_codex_cli(override_value: Option<&str>) -> ExecutorResult<ResolvedCodexCli> {
    let Some(command) = override_value.map(trim).filter(|value| !value.is_empty()) else {
        return Ok(ResolvedCodexCli {
            command: if cfg!(windows) { "codex.exe" } else { "codex" }.into(),
            source: CodexCommandSource::Path,
        });
    };
    let command = if path::is_absolute(command) || path::basename(command) == command {
        command.into()
    } else {
        resolve_executable_override(command, None, &std::env::current_dir()?.to_string_lossy())
    };
    Ok(ResolvedCodexCli {
        command,
        source: CodexCommandSource::Env,
    })
}

#[derive(Debug, thiserror::Error)]
#[error(
    "Codex app-server requires Codex CLI 0.179.0 or newer. Upgrade it on this executor or set GARCON_CODEX_CLI."
)]
pub struct IncompatibleCodex;

pub fn assert_compatible_codex(user_agent: &str) -> Result<(), IncompatibleCodex> {
    static VERSION: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(concat!(
            r"^[^[\s\x{FEFF}--\x{85}]/]+/([0-9]+)\.([0-9]+)\.([0-9]+)",
            r"(?:[-+]|[\s\x{FEFF}--\x{85}]|$)",
        ))
        .expect("Codex version pattern")
    });
    let version = VERSION.captures(user_agent).ok_or(IncompatibleCodex)?;
    let part = |index| {
        version
            .get(index)
            .map(|part| part.as_str().parse::<f64>().unwrap_or(f64::INFINITY))
            .ok_or(IncompatibleCodex)
    };
    if [part(1)?, part(2)?, part(3)?] < [0.0, 179.0, 0.0] {
        Err(IncompatibleCodex)
    } else {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_user_agent_version_with_ecmascript_white_space() {
        assert!(assert_compatible_codex("codex_cli_rs/0.179.0 (Linux)").is_ok());
        assert!(assert_compatible_codex("codex_cli_rs/0.179.0\u{FEFF}").is_ok());
        assert!(assert_compatible_codex("codex_cli_rs/0.179.1 (Linux)").is_ok());
        assert!(assert_compatible_codex("codex_cli_rs/0.178.99 (Linux)").is_err());
        assert!(assert_compatible_codex("codex_cli_rs/0.179.0\u{85}").is_err());
        assert!(assert_compatible_codex("codex\u{FEFF}cli/0.179.0").is_err());
    }
}
