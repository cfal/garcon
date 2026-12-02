use std::{error::Error, path::PathBuf};

use crate::config::{ServerConfig, initialize_server_config, is_help_requested};

/// The parsed controller startup, with the child discovery environment installed.
pub struct ControllerStartup(pub(super) Result<Option<ServerConfig>, String>);

/// Installs the process panic hook, prepares the controller startup and sets the
/// CLI discovery context inherited by children.
///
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
            "garcon-controller does not run the executor subcommand; run garcon-server executor or garcon-executor instead"
                .into(),
        );
    }
    let server_root = install_root()?;
    Ok(Some(initialize_server_config(
        args,
        &server_root.to_string_lossy(),
    )?))
}

fn install_root() -> std::io::Result<PathBuf> {
    let executable = std::env::current_exe()?;
    let cwd = std::env::current_dir()?;
    let installed = executable
        .ancestors()
        .skip(1)
        .find(|root| root.join("web/build").is_dir());
    if let Some(installed) = installed {
        Ok(installed.to_path_buf())
    } else if cwd.join("web/build").is_dir() {
        Ok(cwd)
    } else {
        Ok(executable
            .parent()
            .map_or(cwd, std::path::Path::to_path_buf))
    }
}
