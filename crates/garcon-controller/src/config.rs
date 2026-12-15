use std::collections::BTreeMap;
use std::fmt::Display;
use std::path::PathBuf;
use std::str::FromStr;
use std::time::Duration;

use garcon_contract::base_path::parse_base_path;
use garcon_contract::config_dir::{ConfigDirectoryEnvironment, resolve_config_directory};
use garcon_interface::domain_error::DomainError;
use garcon_js::path::native;
use garcon_js::{is_integer, parse_int, trim};
use garcon_stores::executors::public_url::parse_public_url;

const HELP_ENVIRONMENT: &str = include_str!("help.txt");
const DESCRIPTION_COLUMN: usize = 33;
const HELP: &str = "--help";
const HELP_SHORT: &str = "-h";
const TRUST_PROXY: &str = "--trust-proxy";
const DISABLE_AUTH: &str = "--disable-auth";
const WITH_LOCAL_EXECUTOR: &str = "--with-local-executor";
const WITHOUT_LOCAL_EXECUTOR: &str = "--without-local-executor";
const LEDGER_MIGRATION_DELAY: &str = "GARCON_LEDGER_MIGRATION_DELAY_SECONDS";
const MAX_LEDGER_MIGRATION_DELAY_SECONDS: u64 = 86_400;

enum HelpFlag {
    Value(CliValueFlag),
    Boolean(&'static str, Option<&'static str>),
}

struct OptionHelp {
    flag: HelpFlag,
    description: &'static str,
}

const OPTIONS: [OptionHelp; 14] = [
    OptionHelp {
        flag: HelpFlag::Boolean(HELP, Some(HELP_SHORT)),
        description: "Show this help screen and exit.",
    },
    OptionHelp {
        flag: HelpFlag::Value(CliValueFlag::Port),
        description: "Listen port (0..65535). Use 0 for a random port.",
    },
    OptionHelp {
        flag: HelpFlag::Value(CliValueFlag::BindAddress),
        description: "Bind hostname/address.",
    },
    OptionHelp {
        flag: HelpFlag::Value(CliValueFlag::PublicUrl),
        description: "Public HTTP(S) base URL for executor onboarding.",
    },
    OptionHelp {
        flag: HelpFlag::Value(CliValueFlag::BasePath),
        description: "Mount the webapp and API beneath this path (default: /).",
    },
    OptionHelp {
        flag: HelpFlag::Boolean(TRUST_PROXY, None),
        description: "Trust X-Forwarded-For and X-Real-IP for client addresses.",
    },
    OptionHelp {
        flag: HelpFlag::Boolean(DISABLE_AUTH, None),
        description: "Disable all HTTP/WebSocket authentication checks.",
    },
    OptionHelp {
        flag: HelpFlag::Value(CliValueFlag::ConfigDir),
        description: "Override Garcon config directory.",
    },
    OptionHelp {
        flag: HelpFlag::Value(CliValueFlag::WorkspaceDir),
        description: "Use an explicit workspace directory path.",
    },
    OptionHelp {
        flag: HelpFlag::Value(CliValueFlag::Workspace),
        description: "Use workspace name under config dir (workspace-<name>).",
    },
    OptionHelp {
        flag: HelpFlag::Value(CliValueFlag::ProjectBaseDir),
        description: "Restrict file access to a project root directory.",
    },
    OptionHelp {
        flag: HelpFlag::Boolean(WITH_LOCAL_EXECUTOR, None),
        description: "Start the managed Local executor (default).",
    },
    OptionHelp {
        flag: HelpFlag::Boolean(WITHOUT_LOCAL_EXECUTOR, None),
        description: "Start without a Local executor; only remote executors run chats.",
    },
    OptionHelp {
        flag: HelpFlag::Value(CliValueFlag::ExecutorBinary),
        description: "Local executor binary. Default: garcon-executor beside this binary.",
    },
];

impl OptionHelp {
    fn name(&self) -> &'static str {
        match self.flag {
            HelpFlag::Value(flag) => flag.usage().0,
            HelpFlag::Boolean(name, _) => name,
        }
    }

    fn usage(&self) -> String {
        match self.flag {
            HelpFlag::Value(flag) => {
                let (name, placeholder) = flag.usage();
                let placeholder = match flag {
                    CliValueFlag::BindAddress => "<host-or-ip>",
                    _ => placeholder,
                };
                format!("{name} {placeholder}")
            }
            HelpFlag::Boolean(name, Some(alias)) => format!("{name}, {alias}"),
            HelpFlag::Boolean(name, None) => name.to_owned(),
        }
    }
}

pub fn help_text() -> String {
    let mut help = String::from(
        "Garcon Server\n\nUsage:\n  garcon-controller [options]\n  garcon-controller --licenses     Show third-party notices and exit.\n\nOptions:\n",
    );
    for option in &OPTIONS {
        let usage = format!("  {}", option.usage());
        help.push_str(&format!(
            "{usage:<DESCRIPTION_COLUMN$}{}\n",
            option.description
        ));
    }
    help.push('\n');
    help.push_str(HELP_ENVIRONMENT);
    help
}

pub fn is_help_requested(args: &[String]) -> bool {
    args.first().is_none_or(|arg| arg != "executor")
        && args
            .iter()
            .any(|arg| matches!(arg.as_str(), HELP | HELP_SHORT))
}

pub(crate) const WEB_BUILD_ARCHIVE: &str = "garcon-web.tar";

#[derive(Debug, PartialEq)]
pub enum WebBuildSource {
    Archive(PathBuf),
    Directory(PathBuf),
}

#[derive(Debug, PartialEq)]
pub struct ServerConfig {
    pub config_dir: PathBuf,
    pub workspace_dir: PathBuf,
    pub workspace_name: Option<String>,
    pub port: u16,
    pub bind_address: String,
    pub public_url: Option<String>,
    pub base_path: String,
    pub jwt_token_expiry: String,
    pub project_base_path: String,
    pub home_directory_path: PathBuf,
    pub user_shell: String,
    pub max_request_body_size: usize,
    pub max_connections: usize,
    pub max_ws_clients: usize,
    pub ws_idle_timeout: Duration,
    pub ws_backpressure_limit: usize,
    pub ws_max_payload_length: usize,
    pub http_idle_timeout: Duration,
    pub ledger_migration_delay: Duration,
    pub max_sessions: usize,
    pub auth_disabled: bool,
    pub trust_proxy_enabled: bool,
    pub http_compression_enabled: bool,
    pub web_build: WebBuildSource,
    pub local_executor_enabled: bool,
    pub executor_binary: Option<PathBuf>,
}

pub struct ConfigEnvironment<'a> {
    pub variables: &'a BTreeMap<String, String>,
    pub server_root: &'a str,
    pub process_home: &'a str,
}

#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    #[error("{0}")]
    Invalid(String),
    #[error(transparent)]
    Validation(#[from] DomainError),
}

pub fn initialize_server_config(
    args: &[String],
    server_root: &str,
) -> Result<ServerConfig, ConfigError> {
    let variables = std::env::vars_os()
        .filter_map(|(key, value)| Some((key.into_string().ok()?, value.into_string().ok()?)))
        .collect();
    let process_home = std::env::home_dir().unwrap_or_default();
    parse_server_config(
        args,
        &ConfigEnvironment {
            variables: &variables,
            server_root,
            process_home: &process_home.to_string_lossy(),
        },
    )
}

pub fn parse_server_config(
    args: &[String],
    environment: &ConfigEnvironment<'_>,
) -> Result<ServerConfig, ConfigError> {
    if args
        .iter()
        .any(|argument| argument == "--runtime-origin" || argument.starts_with("--runtime-origin="))
    {
        return Err(ConfigError::Invalid(
            "--runtime-origin has been removed; the CLI connects to the private local endpoint."
                .into(),
        ));
    }
    reject_unknown_options(args)?;
    let explicit_config = cli_value(args, CliValueFlag::ConfigDir)?;
    let process_home = Some(environment.process_home).filter(|home| !trim(home).is_empty());
    let configured_home = configured_home(environment.variables, process_home, cfg!(windows));
    let config_from_env = environment.value("GARCON_CONFIG_DIR").map(str::to_owned);
    let default_config = if explicit_config.is_none() && config_from_env.is_none() {
        let home = configured_home.ok_or_else(|| {
            let variable = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
            ConfigError::Invalid(format!(
                "Could not determine the home directory; set {variable} or specify --config-dir / GARCON_CONFIG_DIR."
            ))
        })?;
        Some(native::join(&[home, ".garcon"]))
    } else {
        None
    };
    let config_dir = resolve_config_directory(
        explicit_config.or(default_config.as_deref()),
        &ConfigDirectoryEnvironment {
            garcon_config_dir: config_from_env,
            home: None,
        },
        None,
    )
    .map_err(|error| ConfigError::Invalid(error.to_string()))?;
    let cwd = std::env::current_dir().map_err(|error| ConfigError::Invalid(error.to_string()))?;
    let cwd = cwd.to_string_lossy();
    let (workspace_dir, workspace_name) = parse_workspace(args, environment, &config_dir, &cwd)?;
    let home = configured_home.unwrap_or(&config_dir);
    let project_home = if cfg!(windows) {
        home
    } else {
        process_home.unwrap_or(home)
    };
    let max_ws_clients = environment.size("GARCON_MAX_WS_CLIENTS", 128)?;
    let public_url = cli_value(args, CliValueFlag::PublicUrl)?
        .or_else(|| environment.value("GARCON_PUBLIC_URL"));
    let base_path = parse_base_path(
        cli_value(args, CliValueFlag::BasePath)?
            .or_else(|| environment.value("GARCON_BASE_PATH"))
            .unwrap_or_default(),
    )
    .map_err(|error| ConfigError::Invalid(error.to_string()))?;
    let public_url = public_url.map(parse_public_url).transpose()?;
    if public_url
        .as_ref()
        .is_some_and(|url| url.path() != format!("{base_path}/"))
    {
        return Err(ConfigError::Invalid(
            "Public URL path must match --base-path / GARCON_BASE_PATH".into(),
        ));
    }
    if max_ws_clients < 1 {
        return Err(ConfigError::Invalid(
            "Invalid GARCON_MAX_WS_CLIENTS value: must be at least 1.".into(),
        ));
    }
    Ok(ServerConfig {
        workspace_dir: workspace_dir.into(),
        workspace_name,
        port: parse_port_config(args, environment)?,
        bind_address: non_empty_value(
            cli_value(args, CliValueFlag::BindAddress)?
                .or_else(|| environment.value("GARCON_BIND_ADDRESS")),
            "Invalid --bind-address value: must be a non-empty hostname or IP address.",
        )?
        .unwrap_or("127.0.0.1")
        .to_owned(),
        public_url: public_url.map(Into::into),
        base_path: base_path.to_owned(),
        jwt_token_expiry: environment
            .value("GARCON_JWT_TOKEN_EXPIRY")
            .unwrap_or("30d")
            .into(),
        project_base_path: non_empty_value(
            cli_value(args, CliValueFlag::ProjectBaseDir)?
                .or_else(|| environment.raw_value("GARCON_PROJECT_BASE_DIR")),
            "Invalid --project-base-dir value: must be a non-empty directory path.",
        )?
        .map_or_else(|| project_home.to_owned(), |path| resolve_path(&cwd, path)),
        home_directory_path: resolve_path(&cwd, home).into(),
        config_dir: config_dir.into(),
        user_shell: environment.user_shell().to_owned(),
        max_request_body_size: environment
            .size("GARCON_MAX_REQUEST_BODY_SIZE", 50 * 1024 * 1024)?,
        max_connections: environment.size("GARCON_MAX_CONNECTIONS", 1024)?,
        max_ws_clients,
        ws_idle_timeout: environment.seconds("GARCON_WS_IDLE_TIMEOUT_SECONDS", 16 * 60)?,
        ws_backpressure_limit: environment.size("GARCON_WS_BACKPRESSURE_LIMIT", 2 * 1024 * 1024)?,
        ws_max_payload_length: environment
            .size("GARCON_WS_MAX_PAYLOAD_LENGTH", 16 * 1024 * 1024)?,
        http_idle_timeout: environment.seconds("GARCON_HTTP_IDLE_TIMEOUT_SECONDS", 2 * 60)?,
        ledger_migration_delay: ledger_migration_delay(environment)?,
        max_sessions: environment.size("GARCON_MAX_SESSIONS", 50)?,
        auth_disabled: parse_auth_disabled(args, environment)?,
        trust_proxy_enabled: has_flag(args, TRUST_PROXY)
            || environment.boolean("GARCON_TRUST_PROXY", false)?,
        http_compression_enabled: environment.boolean("GARCON_HTTP_COMPRESSION", true)?,
        web_build: environment.web_build(&cwd)?,
        local_executor_enabled: parse_local_executor_enabled(args, environment)?,
        executor_binary: non_empty_value(
            cli_value(args, CliValueFlag::ExecutorBinary)?
                .or_else(|| environment.raw_value("GARCON_EXECUTOR_BINARY")),
            "Invalid --executor-binary value: must be a non-empty file path.",
        )?
        .map(|path| resolve_path(&cwd, path).into()),
    })
}

#[derive(Clone, Copy)]
enum CliValueFlag {
    ConfigDir,
    WorkspaceDir,
    Workspace,
    Port,
    BindAddress,
    ProjectBaseDir,
    PublicUrl,
    BasePath,
    ExecutorBinary,
}

fn ledger_migration_delay(environment: &ConfigEnvironment<'_>) -> Result<Duration, ConfigError> {
    let seconds = environment.non_negative_integer(
        LEDGER_MIGRATION_DELAY,
        20,
        MAX_LEDGER_MIGRATION_DELAY_SECONDS,
    )?;
    if seconds > MAX_LEDGER_MIGRATION_DELAY_SECONDS {
        return Err(ConfigError::Invalid(format!(
            "Invalid {LEDGER_MIGRATION_DELAY} value: {seconds}. Must be at most {MAX_LEDGER_MIGRATION_DELAY_SECONDS}."
        )));
    }
    Ok(Duration::from_secs(seconds))
}

fn reject_unknown_options(args: &[String]) -> Result<(), ConfigError> {
    for argument in args.iter().filter(|argument| argument.starts_with("--")) {
        let name = argument
            .split_once('=')
            .map_or(argument.as_str(), |(name, _)| name);
        if !OPTIONS.iter().any(|option| option.name() == name) {
            return Err(ConfigError::Invalid(format!(
                "Unknown option: {name}. Use --help for usage."
            )));
        }
    }
    Ok(())
}

impl CliValueFlag {
    fn usage(self) -> (&'static str, &'static str) {
        match self {
            Self::ConfigDir => ("--config-dir", "<directory>"),
            Self::WorkspaceDir => ("--workspace-dir", "<directory>"),
            Self::Workspace => ("--workspace", "<name>"),
            Self::Port => ("--port", "<number>"),
            Self::BindAddress => ("--bind-address", "<hostname-or-ip>"),
            Self::ProjectBaseDir => ("--project-base-dir", "<directory>"),
            Self::PublicUrl => ("--public-url", "<url>"),
            Self::BasePath => ("--base-path", "<path>"),
            Self::ExecutorBinary => ("--executor-binary", "<path>"),
        }
    }
}

fn cli_value(args: &[String], option: CliValueFlag) -> Result<Option<&str>, ConfigError> {
    let (flag, value_name) = option.usage();
    let mut matches = args.iter().enumerate().filter_map(|(index, argument)| {
        let rest = argument.strip_prefix(flag)?;
        if rest.is_empty() {
            Some((index, None))
        } else {
            rest.strip_prefix('=').map(|value| (index, Some(value)))
        }
    });
    let Some((index, value)) = matches.next() else {
        return Ok(None);
    };
    if matches.next().is_some() {
        return Err(ConfigError::Invalid(format!(
            "Option may be specified only once: {flag}"
        )));
    }
    if let Some(value) = value {
        return Ok(Some(value));
    }
    args.get(index + 1)
        .filter(|value| !value.starts_with("--"))
        .map(|value| Some(value.as_str()))
        .ok_or_else(|| {
            ConfigError::Invalid(format!(
                "{flag} requires a value. Usage: {flag} {value_name}"
            ))
        })
}

fn has_flag(args: &[String], flag: &str) -> bool {
    args.iter().any(|argument| argument == flag)
}

fn non_empty_value<'a>(
    value: Option<&'a str>,
    error_message: &str,
) -> Result<Option<&'a str>, ConfigError> {
    if value.is_some_and(|value| trim(value).is_empty()) {
        return Err(ConfigError::Invalid(error_message.into()));
    }
    Ok(value)
}

fn parse_port_config(
    args: &[String],
    environment: &ConfigEnvironment<'_>,
) -> Result<u16, ConfigError> {
    if let Some(value) = cli_value(args, CliValueFlag::Port)? {
        return parse_port(value, "--port");
    }
    environment
        .value("GARCON_PORT")
        .map_or(Ok(8080), |value| parse_port(value, "GARCON_PORT"))
}

fn parse_port(value: &str, source: &str) -> Result<u16, ConfigError> {
    let normalized = trim(value);
    if normalized.is_empty() {
        return Err(ConfigError::Invalid(format!(
            "Invalid {source} value: must be an integer between 0 and 65535."
        )));
    }
    let parsed = match normalized.as_bytes() {
        [b'0', radix @ (b'x' | b'X' | b'b' | b'B' | b'o' | b'O'), ..] => {
            let radix = match radix.to_ascii_lowercase() {
                b'x' => 16,
                b'b' => 2,
                _ => 8,
            };
            let digits = &normalized[2..];
            if !digits.chars().all(|character| character.is_digit(radix)) {
                None
            } else {
                parse_int(digits, radix)
            }
        }
        _ => normalized.parse::<f64>().ok(),
    };
    match parsed {
        Some(port) if is_integer(port) && (0.0..=65535.0).contains(&port) => Ok(port as u16),
        _ => Err(ConfigError::Invalid(format!(
            "Invalid {source} value: {value}. Must be an integer between 0 and 65535."
        ))),
    }
}

fn parse_workspace(
    args: &[String],
    environment: &ConfigEnvironment<'_>,
    config_dir: &str,
    cwd: &str,
) -> Result<(String, Option<String>), ConfigError> {
    let explicit_directory = cli_value(args, CliValueFlag::WorkspaceDir)?;
    let explicit_name = cli_value(args, CliValueFlag::Workspace)?;
    if explicit_directory.is_some() && explicit_name.is_some() {
        return Err(ConfigError::Invalid(
            "Choose only one of --workspace or --workspace-dir.".into(),
        ));
    }
    let environment_directory = || {
        if explicit_name.is_none() {
            environment.value("GARCON_WORKSPACE_DIR")
        } else {
            None
        }
    };
    if let Some(directory) = non_empty_value(
        explicit_directory.or_else(environment_directory),
        "Invalid --workspace-dir value: must be a non-empty directory path.",
    )? {
        return Ok((resolve_path(cwd, directory), None));
    }
    let name = non_empty_value(
        explicit_name.or_else(|| environment.value("GARCON_WORKSPACE")),
        "Invalid --workspace value: must be a non-empty name.",
    )?
    .unwrap_or("default");
    if matches!(name, "." | "..") || name.contains(['\\', '/', '\0']) {
        return Err(ConfigError::Invalid(
            "Invalid workspace name: must not contain path separators.".into(),
        ));
    }
    Ok((
        resolve_path(config_dir, &format!("workspace-{name}")),
        Some(name.to_owned()),
    ))
}

fn environment_value<'a>(
    variables: &'a BTreeMap<String, String>,
    name: &str,
    windows: bool,
) -> Option<&'a str> {
    if windows {
        variables
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    } else {
        variables.get(name).map(String::as_str)
    }
}

fn configured_home<'a>(
    variables: &'a BTreeMap<String, String>,
    process_home: Option<&'a str>,
    windows: bool,
) -> Option<&'a str> {
    let key = if windows { "USERPROFILE" } else { "HOME" };
    environment_value(variables, key, windows)
        .filter(|value| !value.is_empty())
        .or(process_home)
        .filter(|value| !trim(value).is_empty())
}

fn resolve_path(cwd: &str, path: &str) -> String {
    native::resolve(cwd, &[path])
}

fn parse_local_executor_enabled(
    args: &[String],
    environment: &ConfigEnvironment<'_>,
) -> Result<bool, ConfigError> {
    match (
        has_flag(args, WITH_LOCAL_EXECUTOR),
        has_flag(args, WITHOUT_LOCAL_EXECUTOR),
    ) {
        (true, true) => Err(ConfigError::Invalid(
            "Choose only one of --with-local-executor or --without-local-executor.".into(),
        )),
        (true, false) => Ok(true),
        (false, true) => Ok(false),
        (false, false) => environment.boolean("GARCON_LOCAL_EXECUTOR", true),
    }
}

fn parse_auth_disabled(
    args: &[String],
    environment: &ConfigEnvironment<'_>,
) -> Result<bool, ConfigError> {
    if has_flag(args, DISABLE_AUTH) {
        return Ok(true);
    }
    if environment
        .value("GARCON_DISABLE_AUTH")
        .is_some_and(|raw| !trim(raw).is_empty())
    {
        return environment.boolean("GARCON_DISABLE_AUTH", false);
    }
    Ok(false)
}

impl ConfigEnvironment<'_> {
    fn web_build(&self, cwd: &str) -> Result<WebBuildSource, ConfigError> {
        match (
            self.value("GARCON_WEB_BUILD_FILE"),
            self.value("GARCON_WEB_BUILD_DIR"),
        ) {
            (Some(_), Some(_)) => Err(ConfigError::Invalid(
                "GARCON_WEB_BUILD_FILE and GARCON_WEB_BUILD_DIR cannot both be set.".into(),
            )),
            (Some(file), None) => Ok(WebBuildSource::Archive(resolve_path(cwd, file).into())),
            (None, Some(dir)) => Ok(WebBuildSource::Directory(resolve_path(cwd, dir).into())),
            (None, None) => Ok(WebBuildSource::Archive(
                resolve_path(self.server_root, WEB_BUILD_ARCHIVE).into(),
            )),
        }
    }

    fn user_shell(&self) -> &str {
        if cfg!(windows) {
            "powershell.exe"
        } else {
            self.value("GARCON_TERMINAL_SHELL")
                .or_else(|| self.value("SHELL"))
                .unwrap_or("/bin/bash")
        }
    }

    fn value(&self, name: &str) -> Option<&str> {
        self.raw_value(name).filter(|value| !value.is_empty())
    }

    fn raw_value(&self, name: &str) -> Option<&str> {
        environment_value(self.variables, name, cfg!(windows))
    }

    fn size(&self, name: &str, fallback: usize) -> Result<usize, ConfigError> {
        self.non_negative_integer(name, fallback, usize::MAX)
    }

    fn seconds(&self, name: &str, fallback: u64) -> Result<Duration, ConfigError> {
        self.non_negative_integer(name, fallback, u64::MAX)
            .map(Duration::from_secs)
    }

    fn non_negative_integer<T: FromStr + Display>(
        &self,
        name: &str,
        fallback: T,
        max: T,
    ) -> Result<T, ConfigError> {
        let Some(raw) = self.value(name) else {
            return Ok(fallback);
        };
        let normalized = trim(raw);
        if normalized.is_empty() || !normalized.bytes().all(|byte| byte.is_ascii_digit()) {
            return Err(ConfigError::Invalid(format!(
                "Invalid {name} value: {raw}. Must be a non-negative integer."
            )));
        }
        normalized.parse().map_err(|_| {
            ConfigError::Invalid(format!(
                "Invalid {name} value: {raw}. Must be at most {max}."
            ))
        })
    }

    fn boolean(&self, name: &str, fallback: bool) -> Result<bool, ConfigError> {
        let Some(raw) = self.value(name) else {
            return Ok(fallback);
        };
        match trim(raw).to_lowercase().as_str() {
            "1" | "true" | "yes" | "on" => Ok(true),
            "0" | "false" | "no" | "off" => Ok(false),
            _ => Err(ConfigError::Invalid(format!(
                "Invalid {name} value: {raw}. Must be a boolean-like value."
            ))),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ledger_migration_delay_rejects_values_an_instant_cannot_hold() {
        let parse = |value: &str| {
            let variables = BTreeMap::from([(LEDGER_MIGRATION_DELAY.into(), value.into())]);
            ledger_migration_delay(&ConfigEnvironment {
                variables: &variables,
                server_root: "/fixture",
                process_home: "/fixture/home",
            })
        };
        assert_eq!(parse("0").unwrap(), Duration::ZERO);
        assert_eq!(parse("86400").unwrap(), Duration::from_secs(86_400));
        for invalid in ["86401", "18446744073709551615", "-1", "1.5"] {
            assert!(parse(invalid).is_err(), "{invalid}");
        }
    }

    #[test]
    fn windows_environment_keys_are_ascii_case_insensitive() {
        let mut variables = BTreeMap::from([
            ("HOME".into(), "configured-home".into()),
            ("UserProfile".into(), "profile".into()),
            ("Garcon_Port".into(), "9001".into()),
        ]);
        assert_eq!(
            environment_value(&variables, "GARCON_PORT", true),
            Some("9001")
        );
        assert_eq!(environment_value(&variables, "GARCON_PORT", false), None);
        assert_eq!(
            configured_home(&variables, Some("os-profile"), true),
            Some("profile")
        );
        assert_eq!(
            configured_home(&variables, Some("os-profile"), false),
            Some("configured-home")
        );
        variables.insert("UserProfile".into(), " ".into());
        assert_eq!(configured_home(&variables, Some("os-profile"), true), None);
        variables.insert("UserProfile".into(), String::new());
        assert_eq!(
            configured_home(&variables, Some("os-profile"), true),
            Some("os-profile")
        );
        variables.remove("UserProfile");
        assert_eq!(
            configured_home(&variables, Some("os-profile"), true),
            Some("os-profile")
        );
        assert_eq!(configured_home(&variables, None, true), None);
    }

    #[cfg(windows)]
    #[test]
    fn windows_defaults_use_userprofile_for_config_and_project_paths() {
        let cwd = std::env::current_dir().unwrap();
        let profile = cwd.join("fixture-profile");
        let profile_path = profile.to_str().unwrap();
        let variables = BTreeMap::from([
            ("HOME".into(), "fixture-shell-home".into()),
            ("UserProfile".into(), profile_path.into()),
        ]);
        let config = parse_server_config(
            &[],
            &ConfigEnvironment {
                variables: &variables,
                server_root: cwd.to_str().unwrap(),
                process_home: "fixture-process-home",
            },
        )
        .unwrap();
        assert_eq!(config.config_dir, profile.join(".garcon"));
        assert_eq!(config.project_base_path, profile_path);
        assert_eq!(config.home_directory_path, profile);
    }
}
