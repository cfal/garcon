use std::env::{self, var, var_os};
use std::process::Command;

use garcon_controller::server::install_runtime_environment;

fn config_dir() -> String {
    env::current_dir()
        .unwrap()
        .join("fixture-controller-config")
        .into_os_string()
        .into_string()
        .unwrap()
}

fn main() {
    let exe = env::current_exe().unwrap();
    match env::args().nth(1).as_deref() {
        Some("--config-dir") => {
            // SAFETY: this standalone test uses no runtime or test harness threads.
            let _startup = unsafe { install_runtime_environment() };
            assert!(
                Command::new(exe)
                    .arg("--observe")
                    .status()
                    .unwrap()
                    .success()
            );
        }
        Some("--observe") => {
            for key in [
                "GARCON_CLI_RUNTIME",
                "GARCON_WORKSPACE",
                "GARCON_WORKSPACE_DIR",
            ] {
                assert!(var_os(key).is_none(), "child inherited {key}");
            }
            assert_eq!(var("GARCON_CONFIG_DIR").unwrap(), config_dir());
            assert_eq!(var("GARCON_RUNTIME").as_deref(), Ok("controller"));
            assert_eq!(
                var("GARCON_PROJECT_BASE_DIR").as_deref(),
                Ok("fixture-project")
            );
        }
        _ => {
            let result = Command::new(exe)
                .arg("--config-dir")
                .arg(config_dir())
                .env("GARCON_CLI_RUNTIME", "executor")
                .env("GARCON_WORKSPACE", "fixture-workspace")
                .env("GARCON_WORKSPACE_DIR", "fixture-workspace-dir")
                .env("GARCON_CONFIG_DIR", "fixture-inherited-config")
                .env("GARCON_RUNTIME", "worker")
                .env("GARCON_PROJECT_BASE_DIR", "fixture-project")
                .status()
                .unwrap();
            assert!(result.success());
            println!("controller child discovery environment: 1/1 passed");
        }
    }
}
