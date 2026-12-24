use std::{
    error::Error,
    path::{Path, PathBuf},
};

use super::local_executor::EXECUTOR_FILE_NAME;
use crate::config::{ServerConfig, WEB_BUILD_ARCHIVE, initialize_server_config, is_help_requested};

pub struct ControllerStartup(pub(super) Result<Option<ServerConfig>, String>);

/// # Safety
/// Call once from main, before starting a runtime or any other threads.
pub unsafe fn install() -> ControllerStartup {
    garcon_base::panic_containment::install_panic_hook();
    let args: Vec<_> = std::env::args().skip(1).collect();
    let config = prepare(&args);
    if let Ok(Some(config)) = &config {
        // SAFETY: the caller guarantees no other thread can access the process environment.
        unsafe {
            for key in [
                "GARCON_CLI_RUNTIME",
                "GARCON_WORKSPACE",
                "GARCON_WORKSPACE_DIR",
            ] {
                std::env::remove_var(key);
            }
            std::env::set_var("GARCON_CONFIG_DIR", &config.config_dir);
            std::env::set_var("GARCON_RUNTIME", "controller");
        }
    }
    ControllerStartup(config.map_err(|error| error.to_string()))
}

fn prepare(args: &[String]) -> Result<Option<ServerConfig>, Box<dyn Error>> {
    if is_help_requested(args) {
        return Ok(None);
    }
    if args.first().is_some_and(|argument| argument == "executor") {
        return Err(
            "garcon-controller does not run the executor subcommand; run garcon-executor instead"
                .into(),
        );
    }
    let executable = std::env::current_exe()?;
    #[cfg(target_os = "macos")]
    let executable = executable.canonicalize()?;
    let server_root = discover_root(&executable, &std::env::current_dir()?);
    let mut config = initialize_server_config(args, &server_root.to_string_lossy())?;
    if cfg!(target_os = "macos") && config.executor_binary.is_none() {
        config.executor_binary = Some(executable.with_file_name(EXECUTOR_FILE_NAME));
    }
    Ok(Some(config))
}

fn discover_root(executable: &Path, cwd: &Path) -> PathBuf {
    executable
        .ancestors()
        .skip(1)
        .chain([cwd])
        .find(|root| root.join(WEB_BUILD_ARCHIVE).is_file())
        .unwrap_or_else(|| executable.parent().unwrap_or(cwd))
        .to_path_buf()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn discovery_ignores_staging_and_prefers_sibling_then_ancestors_then_cwd() {
        let root = tempfile::tempdir().unwrap();
        let install = root.path().join("install");
        let bin = install.join("bin");
        let executable = bin.join("garcon-controller");
        let cwd = root.path().join("cwd");
        fs::create_dir_all(bin.join("web/build")).unwrap();
        fs::create_dir_all(install.join("web/build")).unwrap();
        fs::create_dir_all(cwd.join("web/build")).unwrap();
        assert_eq!(discover_root(&executable, &cwd), bin);
        fs::write(cwd.join(WEB_BUILD_ARCHIVE), []).unwrap();
        assert_eq!(discover_root(&executable, &cwd), cwd);
        fs::write(install.join(WEB_BUILD_ARCHIVE), []).unwrap();
        assert_eq!(discover_root(&executable, &cwd), install);
        fs::write(bin.join("garcon-web.tar"), []).unwrap();
        assert_eq!(discover_root(&executable, &cwd), bin);
    }
}
