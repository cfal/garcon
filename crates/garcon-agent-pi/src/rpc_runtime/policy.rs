use super::*;
use crate::session_paths::resolve_pi_path;
use garcon_contract::chat_modes::PermissionMode;
use std::path::{Path, PathBuf};

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Call {
    pub cwd: String,
    pub call_id: String,
    pub parent_call_id: Option<String>,
    pub name: String,
    pub builtin: bool,
    pub cut: bool,
    pub sensitive_cut: bool,
    pub omitted: bool,
    pub input: Option<Value>,
}

#[derive(Debug, PartialEq)]
pub(super) enum Decision {
    Allow,
    Ask,
    Deny(&'static str),
}

impl Call {
    pub(super) fn valid(&self) -> bool {
        Path::new(&self.cwd).is_absolute()
            && !self.call_id.is_empty()
            && !self.name.is_empty()
            && if self.omitted {
                self.input.is_none()
            } else {
                self.input.as_ref().is_some_and(Value::is_object)
            }
    }

    pub(super) async fn decide(
        &self,
        mode: PermissionMode,
        project: String,
        config: &PiConfig,
    ) -> Decision {
        if mode.is_bypass() {
            return Decision::Allow;
        }
        if self.omitted {
            return Decision::Deny("Pi tool input exceeded the permission dialog limit.");
        }
        if self.builtin
            && !self.sensitive_cut
            && (self.name == "tool_search" || self.safe_path(mode, project, config).await)
        {
            return Decision::Allow;
        }
        if mode == PermissionMode::Plan {
            Decision::Deny("This Pi tool call is not allowed in Plan mode.")
        } else {
            Decision::Ask
        }
    }

    async fn safe_path(&self, mode: PermissionMode, project: String, config: &PiConfig) -> bool {
        let read = match self.name.as_str() {
            "read" | "grep" | "find" | "ls" => true,
            "write" | "edit" if mode == PermissionMode::AcceptEdits => false,
            _ => return false,
        };
        let path = match self.input.as_ref().and_then(|i| i.get("path")) {
            Some(Value::String(s)) if !s.is_empty() => s.as_str(),
            None if matches!(self.name.as_str(), "ls" | "grep" | "find") => ".",
            _ => return false,
        };
        let (Ok(home), Ok(agent)) = (config.home_directory(), config.agent_directory_override())
        else {
            return false;
        };
        let agent = agent.unwrap_or_else(|| native::join(&[&home, ".pi", "agent"]));
        let path = path
            .strip_prefix('@')
            .unwrap_or(path)
            .replace(['\u{a0}', '\u{202f}', '\u{205f}', '\u{3000}'], " ")
            .replace(|c| ('\u{2000}'..='\u{200a}').contains(&c), " ");
        let (Ok(path), Ok(agent)) = (
            resolve_pi_path(&path, &self.cwd, &home),
            resolve_pi_path(&agent, &project, &home),
        ) else {
            return false;
        };
        let recursive = matches!(self.name.as_str(), "grep" | "find");
        tokio::task::spawn_blocking(move || {
            inside(
                Path::new(&path),
                Path::new(&project),
                Path::new(&agent),
                Path::new(&home),
                read,
                recursive,
            )
        })
        .await
        .is_ok_and(|r| r == Some(true))
    }
}

fn resolved(path: &Path) -> Option<PathBuf> {
    let mut ancestor = path;
    loop {
        match ancestor.symlink_metadata() {
            Ok(_) => {
                if ancestor != path && !ancestor.is_dir() {
                    return None;
                }
                let canonical = ancestor.canonicalize().ok()?;
                if ancestor == path {
                    return Some(canonical);
                }
                return Some(canonical.join(path.strip_prefix(ancestor).ok()?));
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => ancestor = ancestor.parent()?,
            _ => return None,
        }
    }
}

fn inside(
    path: &Path,
    project: &Path,
    agent: &Path,
    home: &Path,
    read: bool,
    recursive: bool,
) -> Option<bool> {
    let target = if read {
        path.canonicalize().ok()?
    } else {
        resolved(path)?
    };
    let agent = resolved(agent)?;
    if recursive && agent.starts_with(&target) {
        return Some(false);
    }
    if target.starts_with(&agent) {
        return Some(read && target.starts_with(agent.join("skills")));
    }
    if target.starts_with(project.canonicalize().ok()?) {
        return Some(true);
    }
    Some(
        read && [agent.join("skills"), home.join(".agents/skills")]
            .iter()
            .any(|root| root.canonicalize().is_ok_and(|dir| target.starts_with(dir))),
    )
}
