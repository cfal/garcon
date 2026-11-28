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
use garcon_interface::host::AgentLogger;
use garcon_js::json::{Opaque, from_str};
use regress::Regex;

use crate::{app_server::cli::resolve_codex_cli, config::CodexConfig};

const CODEX_NATIVE_CHANNEL: &str = "https://releases.openai.com/codex/channels/latest";

pub fn codex_standalone_home(command_path: &str) -> Option<&str> {
    static PATH: LazyLock<Regex> = LazyLock::new(|| {
        // INFALLIBLE: The fixed ECMAScript expression is valid.
        Regex::with_flags(r"^(.*)/packages/standalone/", "is").expect("standalone Codex path")
    });
    let replaced = command_path.replace('\\', "/");
    let prefix = PATH.find(&replaced)?.group(1)?;
    let home = &command_path[prefix];
    let root = home.is_empty()
        || matches!(home.as_bytes(), [letter, b':'] if letter.is_ascii_alphabetic());
    command_path.get(..home.len() + usize::from(root))
}

pub fn parse_codex_channel_release(body: &str) -> Option<String> {
    static VERSION: LazyLock<Regex> = LazyLock::new(|| {
        // INFALLIBLE: The fixed ECMAScript expression is valid.
        Regex::new(r"^rust-v(\d+\.\d+\.\d+)$").expect("standalone Codex version")
    });
    let release: Opaque = from_str(body).ok()?;
    let tag = release["tag_name"].as_str()?;
    Some(tag[VERSION.find(tag)?.group(1)?].into())
}

pub fn create_codex_cli_updates(
    config: CodexConfig,
    logger: Rc<dyn AgentLogger>,
) -> CliUpdateService {
    CliUpdateService::new(CliUpdateServiceOptions {
        label: "Codex CLI".into(),
        definition: CliInstallDefinition {
            package_name: "@openai/codex".into(),
            native: NativeCliInstaller {
                owns_command_path: Rc::new(|command| codex_standalone_home(command).is_some()),
                args: vec!["update".into()],
                env: Some(Rc::new(|paths| {
                    // The install was classified as native only if one of these paths matched.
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
        environment: Rc::new(move || {
            Ok(installer_environment(Environment::from([(
                "CODEX_HOME".into(),
                config.home()?,
            )])))
        }),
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
