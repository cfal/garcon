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

enum PathAccess {
    Read,
    Search,
    Edit,
    Write,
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
        let access = match self.name.as_str() {
            "read" | "ls" => PathAccess::Read,
            "grep" | "find" => PathAccess::Search,
            "edit" if mode == PermissionMode::AcceptEdits => PathAccess::Edit,
            "write" if mode == PermissionMode::AcceptEdits => PathAccess::Write,
            _ => return false,
        };
        let path = match self.input.as_ref().and_then(|i| i.get("path")) {
            Some(Value::String(s)) if !s.is_empty() => s.as_str(),
            None if matches!(self.name.as_str(), "ls" | "grep" | "find") => ".",
            _ => return false,
        };
        if path.starts_with('@')
            || path.contains(|c| {
                matches!(
                    c,
                    '\u{a0}' | '\u{2000}'..='\u{200a}' | '\u{202f}' | '\u{205f}' | '\u{3000}'
                )
            })
        {
            return false;
        }
        let (Ok(home), Ok(agent)) = (config.home_directory(), config.agent_directory_override())
        else {
            return false;
        };
        let agent = agent.unwrap_or_else(|| native::join(&[&home, ".pi", "agent"]));
        let (Ok(path), Ok(agent)) = (
            resolve_pi_path(path, &self.cwd, &home),
            resolve_pi_path(&agent, &project, &home),
        ) else {
            return false;
        };
        tokio::task::spawn_blocking(move || {
            inside(
                Path::new(&path),
                Path::new(&project),
                Path::new(&agent),
                Path::new(&home),
                access,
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

fn protected_edit_name(name: &str, windows: bool) -> bool {
    let name = if windows {
        let base = name.split_once(':').map_or(name, |(base, _)| base);
        base.trim_end_matches(['.', ' '])
    } else {
        name
    };
    name.eq_ignore_ascii_case(".pi") || name.eq_ignore_ascii_case(".git")
}

fn inside(
    path: &Path,
    project: &Path,
    agent: &Path,
    home: &Path,
    access: PathAccess,
) -> Option<bool> {
    let read = matches!(access, PathAccess::Read | PathAccess::Search);
    let target = match access {
        PathAccess::Write => resolved(path)?,
        _ => path.canonicalize().ok()?,
    };
    let agent = resolved(agent)?;
    if matches!(access, PathAccess::Search) && agent.starts_with(&target) {
        return Some(false);
    }
    if target.starts_with(&agent) {
        return Some(read && target.starts_with(agent.join("skills")));
    }
    let project = project.canonicalize().ok()?;
    if let Ok(relative) = target.strip_prefix(&project) {
        if read {
            return Some(true);
        }
        if relative
            .iter()
            .any(|part| protected_edit_name(&part.to_string_lossy(), cfg!(windows)))
        {
            return Some(false);
        }
        for name in [".pi", ".git"] {
            if target.starts_with(resolved(&project.join(name))?) {
                return Some(false);
            }
        }
        return Some(true);
    }
    Some(
        read && [agent.join("skills"), home.join(".agents/skills")]
            .iter()
            .any(|root| root.canonicalize().is_ok_and(|dir| target.starts_with(dir))),
    )
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    #[test]
    fn windows_edit_names_ignore_streams_and_trailing_dots_and_spaces() {
        for name in [".pi.", ".pi ", ".git.", ".git:x", ".GiT. :x"] {
            assert!(protected_edit_name(name, true));
            assert!(!protected_edit_name(name, false));
        }
    }

    #[test]
    fn edits_protect_link_destinations_and_ignore_names_above_the_project() -> ExecutorResult<()> {
        let home = tempfile::tempdir()?;
        let project = home.path().join(".pi/project");
        let agent = home.path().join("agent");
        std::fs::create_dir_all(project.join("config"))?;
        symlink("config", project.join(".pi"))?;
        std::fs::write(project.join(".git"), "synthetic")?;
        let allowed = |name: &str| {
            inside(
                &project.join(name),
                &project,
                &agent,
                home.path(),
                PathAccess::Write,
            ) == Some(true)
        };
        assert!(!allowed(".pi/extensions/x.ts"));
        assert!(!allowed("config/extensions/x.ts"));
        assert!(!allowed(".git"));
        assert!(allowed("note"));
        std::fs::rename(project.join("config"), project.join("moved"))?;
        assert!(!allowed("note"));
        Ok(())
    }
}
