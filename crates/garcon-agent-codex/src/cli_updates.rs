use std::{rc::Rc, sync::LazyLock};

use futures::FutureExt;
use garcon_agents_common::cli_update::{
    cli_update_service::{
        CliUpdateService, CliUpdateServiceOptions, CliUpdateTarget, NativeReleaseSource,
    },
    install_resolution::{CliInstallDefinition, NativeCliInstaller},
    installer_environment::{Environment, installer_environment},
    latest_version::channel_latest_version,
};
use garcon_base::log::AgentLogger;
use garcon_interface::resources::ExecutorResult;
use garcon_js::json::{Opaque, from_str};
use regex::Regex;

use crate::{app_server::cli::resolve_codex_cli, config::CodexConfig};

const CODEX_NATIVE_CHANNEL: &str = "https://releases.openai.com/codex/channels/latest";

fn codex_update_environment(config: &CodexConfig) -> ExecutorResult<Environment> {
    let overrides = config
        .explicit_home()?
        .map(|home| Environment::from([("CODEX_HOME".into(), home)]))
        .unwrap_or_default();
    Ok(installer_environment(overrides))
}

pub fn codex_standalone_home(command_path: &str) -> Option<&str> {
    static PATH: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^((?s:.)*)/(?i-u:packages/standalone)/").expect("standalone Codex path")
    });
    let replaced = command_path.replace('\\', "/");
    let prefix = PATH.captures(&replaced)?.get(1)?.range();
    let home = &command_path[prefix];
    let root = home.is_empty()
        || matches!(home.as_bytes(), [letter, b':'] if letter.is_ascii_alphabetic());
    command_path.get(..home.len() + usize::from(root))
}

pub fn parse_codex_channel_release(body: &str) -> Option<String> {
    static VERSION: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^rust-v([0-9]+\.[0-9]+\.[0-9]+)$").expect("standalone Codex version")
    });
    let release: Opaque = from_str(body).ok()?;
    let tag = release["tag_name"].as_str()?;
    Some(VERSION.captures(tag)?.get(1)?.as_str().into())
}

pub(crate) fn create_codex_cli_updates(
    installer_locks: Rc<garcon_base::keyed_lock::KeyedLock>,
    config: CodexConfig,
    logger: Rc<dyn AgentLogger>,
) -> CliUpdateService {
    CliUpdateService::new(CliUpdateServiceOptions {
        installer_locks,
        label: "Codex CLI".into(),
        definition: CliInstallDefinition {
            package_name: "@openai/codex".into(),
            native: NativeCliInstaller {
                owns_command_path: Rc::new(|command| codex_standalone_home(command).is_some()),
                args: vec!["update".into()],
                env: Some(Rc::new(|paths| {
                    codex_standalone_home(&paths.real)
                        .or_else(|| codex_standalone_home(&paths.resolved))
                        .map_or_else(Environment::new, |home| {
                            Environment::from([("CODEX_HOME".into(), home.into())])
                        })
                })),
            },
        },
        target: Rc::new(|| {
            async {
                let override_path = std::env::var_os("GARCON_CODEX_CLI");
                Ok(CliUpdateTarget {
                    command: resolve_codex_cli(
                        override_path
                            .as_deref()
                            .map(std::ffi::OsStr::to_string_lossy)
                            .as_deref(),
                    )?
                    .command,
                    bundled: false,
                })
            }
            .boxed_local()
        }),
        environment: Rc::new(move || codex_update_environment(&config)),
        native_release: Rc::new(|| {
            async {
                Ok(NativeReleaseSource {
                    key: CODEX_NATIVE_CHANNEL.into(),
                    lookup: channel_latest_version(
                        CODEX_NATIVE_CHANNEL.into(),
                        parse_codex_channel_release,
                    ),
                })
            }
            .boxed_local()
        }),
        on_updated: None,
        logger,
        clock: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_standalone_home_with_ascii_case_folding_across_lines() {
        assert_eq!(
            codex_standalone_home("/home/u/.codex/PACKAGES/Standalone/bin/codex"),
            Some("/home/u/.codex")
        );
        assert_eq!(
            codex_standalone_home("C:\\Codex\npath\\packages\\standalone\\codex.exe"),
            Some("C:\\Codex\npath")
        );
        assert_eq!(
            codex_standalone_home("/home/u/.codex/packages/\u{17F}tandalone/bin"),
            None
        );
    }

    #[test]
    fn reads_the_channel_release_with_ascii_digits_only() {
        assert_eq!(
            parse_codex_channel_release(r#"{"tag_name":"rust-v0.171.0"}"#),
            Some("0.171.0".into())
        );
        assert_eq!(
            parse_codex_channel_release(r#"{"tag_name":"rust-v0.171.\u0663"}"#),
            None
        );
    }

    #[tokio::test]
    async fn passes_codex_home_on_only_if_it_is_set() {
        const CHILD_FLAG: &str = "GARCON_CODEX_UPDATE_ENV_TEST_CHILD";
        if std::env::var_os(CHILD_FLAG).is_some() {
            assert_installer_environment_cases();
            return;
        }
        let mut child = tokio::process::Command::new(std::env::current_exe().unwrap());
        child
            .args([
                "--exact",
                "cli_updates::tests::passes_codex_home_on_only_if_it_is_set",
                "--nocapture",
            ])
            .env(CHILD_FLAG, "1")
            .env_remove("CODEX_HOME");
        garcon_cases::child_test::run_passing_child_test(child).await;
    }

    fn assert_installer_environment_cases() {
        use garcon_test_doubles::TestEnvironment;

        let unset = CodexConfig::new(Rc::new(TestEnvironment::default()));
        let unset_env = codex_update_environment(&unset).unwrap();
        assert_eq!(unset_env.get("CODEX_HOME"), None);

        let spaced_value = "/synthetic/codex updates home ";
        let spaced = CodexConfig::new(Rc::new(TestEnvironment::new([(
            "CODEX_HOME",
            spaced_value,
        )])));
        let spaced_env = codex_update_environment(&spaced).unwrap();
        assert_eq!(
            spaced_env.get("CODEX_HOME").map(String::as_str),
            Some(spaced_value)
        );

        let empty = CodexConfig::new(Rc::new(TestEnvironment::new([("CODEX_HOME", "")])));
        let empty_env = codex_update_environment(&empty).unwrap();
        assert_eq!(empty_env.get("CODEX_HOME").map(String::as_str), Some(""));
    }
}
