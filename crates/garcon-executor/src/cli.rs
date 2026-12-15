use std::collections::HashMap;
use std::ffi::{OsStr, OsString};
use std::net::Ipv6Addr;
use std::path::Path;
use std::process::ExitCode;

use garcon_base::panic_containment::install_panic_hook;
use garcon_base::runtime_thread::{build_server_runtime, run_on_server_thread};
use garcon_contract::config_dir::{ConfigDirectoryEnvironment, resolve_config_directory};
use garcon_contract::{
    cli_runtime_paths::executor_data_directory,
    executor_connection_url::{
        ExecutorSocketUrlOptions, executor_connection_url, parse_connection_url,
        validate_executor_socket_url,
    },
};
use garcon_interface::resources::ExecutorResult;
use garcon_js::{path::native, trim};
use garcon_link::websocket_link::ExecutorListenerTls;
use tokio::task::LocalSet;
use url::Url;

use crate::listener_secret::read_listener_secret;
use crate::managed_local::{ManagedLocalBootstrap, ManagedLocalOptions};
use crate::worker::{Executor, ExecutorWorkerOptions, WorkerConnection};

const HELP: &str = "Garcon executor

Usage:
  garcon-executor [options]       Dials GARCON_CONTROLLER_URL.
  garcon-executor --listen <port> [options]
  garcon-executor connection-url --advertise-url <url> [--config-dir <directory>] [--no-tls]

Options:
  --config-dir <directory>     Config root (overrides GARCON_CONFIG_DIR; default: ~/.garcon).
  --project-base-dir <path>    Worker project base (default: home directory).
  --bind-address <host-or-ip>  Listener bind address (default: 0.0.0.0).
  --advertise-url <url>        Public listener endpoint; overrides GARCON_EXECUTOR_ADVERTISE_URL.
  --tls-cert <path>            Listener PEM certificate/chain; requires --tls-private-key.
  --tls-private-key <path>     Listener PEM private key; requires --tls-cert.
  --no-tls                    Explicitly use WS, including behind a TLS proxy.
  --allow-unverified-tls       Skip certificate verification when dialing WSS.
  --help, -h                   Show this help.

GARCON_CONTROLLER_URL contains the full controller URL, including its Noise secret.
Its credential is consumed before runtime startup; PTY children receive an empty variable.
Do not place credentials in argv or shell history. Environment values remain visible
to privileged processes and some diagnostics. Routine startup output omits secrets;
connection-url explicitly reveals an existing listener credential on stdout.
Listeners require both TLS files or --no-tls, never both. Behind a TLS proxy, bind
the --no-tls listener to a protected interface and advertise the public wss: URL.
Noise encryption and shared-secret authentication remain mandatory, even over ws:.
Worker storage is <config-dir>/executor. Use separate roots for independent workers.
Workspace selectors apply only to controllers.
";

const INVALID_ARGUMENTS: &str = "Invalid executor arguments; use executor --help";

const MANAGED_LOCAL: &str = "managed-local";

const WORKER_CLEARED_ENVIRONMENT: [&str; 4] = [
    "GARCON_AGENT_EXECUTOR_CONFIG",
    "GARCON_WORKSPACE_DIR",
    "GARCON_WORKSPACE",
    "GARCON_CLI_RUNTIME",
];

#[derive(Default)]
pub(crate) struct Environment(Vec<(OsString, OsString)>);

impl From<Vec<(OsString, OsString)>> for Environment {
    fn from(value: Vec<(OsString, OsString)>) -> Self {
        Self(value)
    }
}

impl Environment {
    fn matches(name: &OsStr, key: &str, windows: bool) -> bool {
        if windows {
            name.eq_ignore_ascii_case(OsStr::new(key))
        } else {
            name == OsStr::new(key)
        }
    }

    fn get(&self, key: &str) -> Option<String> {
        environment_value(&self.0, key)
    }

    fn remove(&mut self, key: &str) -> Option<String> {
        let value = self.get(key);
        self.0
            .retain(|(name, _)| !Self::matches(name, key, cfg!(windows)));
        value
    }

    fn config_dir(&self, explicit: Option<&str>) -> ExecutorResult<String> {
        let configured = self
            .get("GARCON_CONFIG_DIR")
            .filter(|path| !path.is_empty());
        let default;
        let path = if let Some(path) = explicit.or(configured.as_deref()) {
            path
        } else {
            let home = environment_home(&self.0).ok_or(home_unavailable())?;
            default = native::join(&[&home, ".garcon"]);
            &default
        };
        Ok(resolve_config_directory(
            Some(path),
            &ConfigDirectoryEnvironment::default(),
            None,
        )?)
    }

    pub(crate) fn for_worker(mut self, config_dir: &str) -> Vec<(OsString, OsString)> {
        for key in WORKER_CLEARED_ENVIRONMENT.into_iter().chain([
            "GARCON_CONTROLLER_URL",
            "GARCON_CONFIG_DIR",
            "GARCON_RUNTIME",
        ]) {
            self.remove(key);
        }
        self.0.push(("GARCON_CONFIG_DIR".into(), config_dir.into()));
        self.0.push(("GARCON_RUNTIME".into(), "executor".into()));
        self.0
    }
}

pub(crate) fn environment_value(environment: &[(OsString, OsString)], key: &str) -> Option<String> {
    environment_value_for_platform(environment, key, cfg!(windows))
}

fn environment_value_for_platform(
    environment: &[(OsString, OsString)],
    key: &str,
    windows: bool,
) -> Option<String> {
    environment
        .iter()
        .rev()
        .find(|(name, _)| Environment::matches(name, key, windows))
        .map(|(_, value)| value.to_string_lossy().into_owned())
}

pub(crate) fn environment_home(environment: &[(OsString, OsString)]) -> Option<String> {
    environment_home_for_platform(environment, cfg!(windows), || {
        std::env::home_dir().map(|home| home.to_string_lossy().into_owned())
    })
}

fn environment_home_for_platform(
    environment: &[(OsString, OsString)],
    windows: bool,
    os_home: impl FnOnce() -> Option<String>,
) -> Option<String> {
    let key = if windows { "USERPROFILE" } else { "HOME" };
    environment_value_for_platform(environment, key, windows)
        .filter(|path| !path.is_empty())
        .or_else(os_home)
        .filter(|path| !trim(path).is_empty())
}

fn home_unavailable() -> &'static str {
    if cfg!(windows) {
        "Could not determine the home directory; set USERPROFILE or specify the directory explicitly."
    } else {
        "Could not determine the home directory; set HOME or specify the directory explicitly."
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum FlagScope {
    Startup,
    Shared,
    Internal,
}

#[derive(Clone, Copy)]
struct WorkerFlag {
    name: &'static str,
    takes_value: bool,
    scope: FlagScope,
}

const fn worker_flag(name: &'static str, takes_value: bool, scope: FlagScope) -> WorkerFlag {
    WorkerFlag {
        name,
        takes_value,
        scope,
    }
}

const WORKER_FLAGS: [WorkerFlag; 10] = [
    worker_flag("config-dir", true, FlagScope::Shared),
    worker_flag("advertise-url", true, FlagScope::Shared),
    worker_flag("no-tls", false, FlagScope::Shared),
    worker_flag("allow-unverified-tls", false, FlagScope::Startup),
    worker_flag("listen", true, FlagScope::Startup),
    worker_flag("project-base-dir", true, FlagScope::Startup),
    worker_flag("bind-address", true, FlagScope::Startup),
    worker_flag("tls-cert", true, FlagScope::Startup),
    worker_flag("tls-private-key", true, FlagScope::Startup),
    worker_flag(MANAGED_LOCAL, false, FlagScope::Internal),
];

type Flags<'a> = HashMap<&'a str, Option<&'a str>>;

fn parse_flags(args: &[String], reveal: bool) -> Option<Flags<'_>> {
    let mut input = args.iter().map(String::as_str).peekable();
    let mut flags = HashMap::new();
    while let Some(flag) = input.next() {
        if flag == "--" && input.peek().is_none() {
            break;
        }
        let raw = flag.strip_prefix("--")?;
        let (name, inline) = raw
            .split_once('=')
            .map_or((raw, None), |(name, value)| (name, Some(value)));
        let spec = WORKER_FLAGS.iter().find(|spec| spec.name == name)?;
        let accepted = match spec.scope {
            FlagScope::Shared => true,
            FlagScope::Startup => !reveal,
            FlagScope::Internal => false,
        };
        if !accepted {
            return None;
        }
        let value = if spec.takes_value {
            Some(string_flag(inline, &mut input)?)
        } else if inline.is_some() {
            return None;
        } else {
            None
        };
        flags.insert(name, value);
    }
    Some(flags)
}

fn string_flag<'a>(
    inline: Option<&'a str>,
    input: &mut impl Iterator<Item = &'a str>,
) -> Option<&'a str> {
    inline.or_else(|| {
        input
            .next()
            .filter(|value| *value == "-" || !value.starts_with('-'))
    })
}

fn flag_value<'a>(flags: &Flags<'a>, key: &str) -> Option<&'a str> {
    flags.get(key).copied().flatten()
}

fn socket_url(url: &str, no_tls: bool) -> ExecutorResult<String> {
    Ok(validate_executor_socket_url(
        url,
        ExecutorSocketUrlOptions {
            no_tls,
            ..Default::default()
        },
    )?)
}

fn read_worker_cli_options(
    args: &[String],
    environment: &mut Environment,
) -> ExecutorResult<ExecutorWorkerOptions> {
    let controller_url = environment
        .remove("GARCON_CONTROLLER_URL")
        .filter(|url| !url.is_empty());
    if args
        .iter()
        .any(|arg| arg == "--workspace-dir" || arg.starts_with("--workspace-dir="))
    {
        return Err("--workspace-dir is controller-only; use --config-dir <root> for worker storage at <root>/executor".into());
    }
    let flags = parse_flags(args, false).ok_or(INVALID_ARGUMENTS)?;
    let listen = flag_value(&flags, "listen");
    if controller_url.is_some() == listen.is_some() {
        return Err("Choose exactly one of GARCON_CONTROLLER_URL or --listen".into());
    }
    let config_dir = environment.config_dir(flag_value(&flags, "config-dir"))?;
    let project_base_path = flag_value(&flags, "project-base-dir")
        .map(str::to_owned)
        .or_else(|| environment_home(&environment.0))
        .ok_or(home_unavailable())?;
    if trim(&project_base_path).is_empty() {
        return Err("Invalid --project-base-dir value: must be a non-empty directory path.".into());
    }
    let cwd = std::env::current_dir()?;
    let project_base_path = native::resolve(&cwd.to_string_lossy(), &[&project_base_path]);
    let no_tls = flags.contains_key("no-tls");
    let allow_unverified_tls = flags.contains_key("allow-unverified-tls");
    let advertised = flag_value(&flags, "advertise-url")
        .map(str::to_owned)
        .or_else(|| environment.get("GARCON_EXECUTOR_ADVERTISE_URL"))
        .filter(|value| !value.is_empty());
    let cert = flag_value(&flags, "tls-cert");
    let key = flag_value(&flags, "tls-private-key");
    let bind_address = flag_value(&flags, "bind-address");
    let (connection, advertised_url) = if let Some(controller_url) = controller_url {
        if bind_address.is_some() {
            return Err("--bind-address applies only to listeners".into());
        }
        if advertised.is_some() {
            return Err(
                "--advertise-url / GARCON_EXECUTOR_ADVERTISE_URL apply only to listeners".into(),
            );
        }
        if cert.is_some() || key.is_some() {
            return Err("TLS certificate and private key apply only to listeners".into());
        }
        let expected = parse_connection_url(&controller_url)?;
        let url = socket_url(&expected.socket_url, no_tls)?;
        if no_tls && url.starts_with("wss:") {
            return Err("--no-tls conflicts with a WSS controller URL".into());
        }
        if no_tls && allow_unverified_tls {
            return Err("--allow-unverified-tls requires WSS".into());
        }
        (
            WorkerConnection::Dial {
                url,
                secret: expected.secret,
            },
            None,
        )
    } else {
        if allow_unverified_tls {
            return Err("--allow-unverified-tls applies only when dialing".into());
        }
        let port = listen
            .filter(|value| !value.is_empty() && value.bytes().all(|byte| byte.is_ascii_digit()))
            .and_then(|value| value.parse().ok())
            .ok_or("Listener port must be between 0 and 65535")?;
        let bind_address = parse_bind_address(bind_address)?;
        if cert.is_some() != key.is_some() {
            return Err("--tls-cert and --tls-private-key must be supplied together".into());
        }
        if no_tls == cert.is_some() {
            return Err("Choose TLS certificate/private key or --no-tls".into());
        }
        let tls = if let (Some(cert), Some(key)) = (cert, key) {
            Some(read_listener_tls(cert, key)?)
        } else {
            None
        };
        let advertised_url = advertised
            .as_deref()
            .map(|url| socket_url(url, no_tls))
            .transpose()?;
        (
            WorkerConnection::Listen {
                port,
                bind_address,
                tls,
            },
            advertised_url,
        )
    };
    Ok(ExecutorWorkerOptions {
        config_dir,
        project_base_path,
        no_tls,
        allow_unverified_tls,
        connection,
        advertised_url,
    })
}

fn is_managed_local_flag(argument: &str) -> bool {
    argument
        .strip_prefix("--")
        .is_some_and(|flag| flag.split_once('=').map_or(flag, |(name, _)| name) == MANAGED_LOCAL)
}

fn read_managed_local_options(
    args: &[String],
    environment: &Environment,
) -> ExecutorResult<ManagedLocalOptions> {
    let mut input = args.iter().map(String::as_str);
    let mut flags = HashMap::new();
    while let Some(argument) = input.next() {
        let Some(raw) = argument.strip_prefix("--") else {
            if argument == "connection-url" {
                return Err("connection-url is incompatible with --managed-local".into());
            }
            return Err(INVALID_ARGUMENTS.into());
        };
        let (name, inline) = raw
            .split_once('=')
            .map_or((raw, None), |(name, value)| (name, Some(value)));
        match name {
            MANAGED_LOCAL if inline.is_none() => {}
            "config-dir" | "workspace-dir" | "project-base-dir" | "user-shell" => {
                flags.insert(
                    name,
                    string_flag(inline, &mut input).ok_or(INVALID_ARGUMENTS)?,
                );
            }
            "listen"
            | "bind-address"
            | "advertise-url"
            | "tls-cert"
            | "tls-private-key"
            | "no-tls"
            | "allow-unverified-tls" => {
                return Err(format!("--{name} is incompatible with --managed-local").into());
            }
            _ => return Err(INVALID_ARGUMENTS.into()),
        }
    }
    let required = |name: &str| {
        flags
            .get(name)
            .copied()
            .ok_or_else(|| format!("--managed-local requires --{name}"))
    };
    let config_dir = environment.config_dir(Some(required("config-dir")?))?;
    let cwd = std::env::current_dir()?;
    let cwd = cwd.to_string_lossy();
    let directory = |name: &str| {
        let path = required(name)?;
        if trim(path).is_empty() {
            return Err(format!(
                "Invalid --{name} value: must be a non-empty directory path."
            ));
        }
        Ok(native::resolve(&cwd, &[path]))
    };
    let workspace_dir = directory("workspace-dir")?;
    let project_base_path = directory("project-base-dir")?;
    let user_shell = required("user-shell")?;
    if trim(user_shell).is_empty() {
        return Err("Invalid --user-shell value: must be a non-empty shell.".into());
    }
    Ok(ManagedLocalOptions {
        config_dir,
        workspace_dir,
        project_base_path,
        user_shell: user_shell.to_owned(),
    })
}

fn read_listener_tls(cert: &str, key: &str) -> ExecutorResult<ExecutorListenerTls> {
    const INVALID: &str = "Unable to load a valid TLS certificate/private-key pair";
    let cert = std::fs::read(cert).map_err(|_| INVALID)?;
    let key = std::fs::read(key).map_err(|_| INVALID)?;
    let tls = ExecutorListenerTls { cert, key };
    tls.validate().map_err(|_| INVALID)?;
    Ok(tls)
}

fn parse_bind_address(value: Option<&str>) -> ExecutorResult<String> {
    let address = value.map_or("0.0.0.0", trim);
    if address.is_empty() {
        return Err("Listener bind address must be a non-empty hostname or IP address".into());
    }
    if address.contains(':') && address.contains('%') {
        return Err("Scoped IPv6 listener bind addresses are not supported".into());
    }
    let hostname = address
        .strip_prefix('[')
        .and_then(|address| address.strip_suffix(']'))
        .unwrap_or(address);
    let ipv6 = hostname.parse::<Ipv6Addr>().is_ok();
    let invalid = "Listener bind address must be a hostname or IP address without a port";
    if !ipv6
        && hostname.chars().any(|c| {
            matches!(c, ':' | '/' | '\\' | '?' | '#' | '@' | '%' | '[' | ']')
                || trim(&c.to_string()).is_empty()
        })
    {
        return Err(invalid.into());
    }
    let url = if ipv6 {
        format!("http://[{hostname}]")
    } else {
        format!("http://{hostname}")
    };
    let url = Url::parse(&url).map_err(|_| invalid)?;
    let canonical = url.host_str().ok_or(invalid)?;
    Ok(if ipv6 {
        canonical.trim_matches(['[', ']'])
    } else {
        canonical
    }
    .to_owned())
}

async fn show_connection_url(args: &[String], environment: &Environment) -> ExecutorResult<()> {
    let flags =
        parse_flags(args, true).ok_or("Invalid connection-url arguments; use executor --help")?;
    let address = flag_value(&flags, "advertise-url")
        .map(str::to_owned)
        .or_else(|| environment.get("GARCON_EXECUTOR_ADVERTISE_URL"))
        .filter(|value| !value.is_empty())
        .ok_or("connection-url requires --advertise-url or GARCON_EXECUTOR_ADVERTISE_URL")?;
    let url = socket_url(&address, flags.contains_key("no-tls"))?;
    let config_dir = environment.config_dir(flag_value(&flags, "config-dir"))?;
    let secret = read_listener_secret(&executor_data_directory(&config_dir)).await?;
    println!("{}", executor_connection_url(&url, &secret)?);
    Ok(())
}

enum WorkerCommand {
    Help,
    ConnectionUrl(Vec<String>, Environment),
    Serve(ExecutorWorkerOptions, Environment),
    ManagedLocal(ManagedLocalOptions),
}

impl WorkerCommand {
    fn child_discovery(&self) -> Option<(&str, &'static str)> {
        match self {
            Self::Serve(options, _) => Some((&options.config_dir, "executor")),
            Self::ManagedLocal(options) => Some((&options.config_dir, "controller")),
            Self::Help | Self::ConnectionUrl(..) => None,
        }
    }
}

fn prepare(arguments: Vec<String>, mut environment: Environment) -> ExecutorResult<WorkerCommand> {
    if arguments.iter().any(|arg| arg == "--help" || arg == "-h") {
        return Ok(WorkerCommand::Help);
    }
    if arguments.iter().any(|arg| is_managed_local_flag(arg)) {
        return read_managed_local_options(&arguments, &environment)
            .map(WorkerCommand::ManagedLocal);
    }
    if arguments.first().is_some_and(|arg| arg == "connection-url") {
        environment.remove("GARCON_CONTROLLER_URL");
        return Ok(WorkerCommand::ConnectionUrl(
            arguments.into_iter().skip(1).collect(),
            environment,
        ));
    }
    let options = read_worker_cli_options(&arguments, &mut environment)?;
    Ok(WorkerCommand::Serve(options, environment))
}

pub struct WorkerStartup {
    command: Result<WorkerCommand, String>,
}

fn matching_cli_files(cli: &Path, target: &Path) -> std::io::Result<bool> {
    use std::io::Read;
    let mut original = std::fs::File::open(cli)?;
    let mut packaged = std::fs::File::open(target)?;
    if original.metadata()?.len() != packaged.metadata()?.len() {
        return Ok(false);
    }
    let mut left = [0; 8192];
    let mut right = [0; 8192];
    loop {
        let size = original.read(&mut left)?;
        if size == 0 {
            return Ok(packaged.read(&mut right)? == 0);
        }
        packaged.read_exact(&mut right[..size])?;
        if left[..size] != right[..size] {
            return Ok(false);
        }
    }
}

fn bundled_cli_path(
    executor: &Path,
    inherited: Option<&OsStr>,
    use_path: Option<&OsStr>,
) -> Option<OsString> {
    if use_path == Some(OsStr::new("1")) {
        return None;
    }
    let directory = executor.parent()?;
    directory.to_str()?;
    let cli = directory.join(format!("garcon-cli{}", std::env::consts::EXE_SUFFIX));
    let bin = directory.join("garcon-cli-only");
    if !bin.symlink_metadata().ok()?.is_dir() || !cli.symlink_metadata().ok()?.is_file() {
        return None;
    }
    let mut entries = bin.read_dir().ok()?;
    let entry = entries.next()?.ok()?;
    if entries.next().is_some() || entry.file_name() != cli.file_name()? {
        return None;
    }
    let target = entry.path();
    let metadata = target.symlink_metadata().ok()?;
    if !metadata.is_file() {
        return None;
    }
    #[cfg(unix)]
    rustix::fs::access(&cli, rustix::fs::Access::EXEC_OK).ok()?;
    #[cfg(unix)]
    rustix::fs::access(&target, rustix::fs::Access::EXEC_OK).ok()?;
    if metadata.len() == 0 || !matching_cli_files(&cli, &target).ok()? {
        return None;
    }
    #[cfg(unix)]
    let inherited = inherited.or(Some(OsStr::new("/bin:/usr/bin")));
    let rest = inherited.into_iter().flat_map(std::env::split_paths);
    std::env::join_paths(std::iter::once(bin).chain(rest)).ok()
}

/// # Safety
/// Call once from main, before starting a runtime or any other threads.
pub unsafe fn install_runtime_environment(arguments: Vec<String>) -> WorkerStartup {
    install_panic_hook();
    if let Ok(executor) = std::env::current_exe()
        && let Some(path) = bundled_cli_path(
            &executor,
            std::env::var_os("PATH").as_deref(),
            std::env::var_os("GARCON_CLI_USE_PATH").as_deref(),
        )
    {
        // SAFETY: the caller guarantees no other thread can access the process environment.
        unsafe { std::env::set_var("PATH", path) };
    }
    let environment = Environment(std::env::vars_os().collect());
    // SAFETY: the caller guarantees no other thread can access the process environment.
    unsafe { std::env::remove_var("GARCON_CONTROLLER_URL") };
    let command = prepare(arguments, environment);
    if let Some((config_dir, runtime)) = command
        .as_ref()
        .ok()
        .and_then(WorkerCommand::child_discovery)
    {
        // SAFETY: the caller guarantees no other thread can access the process environment.
        unsafe {
            for key in WORKER_CLEARED_ENVIRONMENT {
                std::env::remove_var(key);
            }
            std::env::set_var("GARCON_CONFIG_DIR", config_dir);
            std::env::set_var("GARCON_RUNTIME", runtime);
        }
    }
    WorkerStartup {
        command: command.map_err(|error| error.to_string()),
    }
}

pub fn run(startup: WorkerStartup) -> ExitCode {
    run_on_server_thread("garcon-executor", move || run_worker(startup))
}

fn run_worker(startup: WorkerStartup) -> ExitCode {
    let result = startup
        .command
        .map_err(Box::<dyn std::error::Error>::from)
        .and_then(run_command);
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}

fn run_command(command: WorkerCommand) -> ExecutorResult<()> {
    match command {
        WorkerCommand::Help => {
            print!("{HELP}");
            Ok(())
        }
        WorkerCommand::ConnectionUrl(args, environment) => {
            on_server_runtime(async move { show_connection_url(&args, &environment).await })
        }
        WorkerCommand::Serve(options, environment) => {
            on_server_runtime(Executor::serve(options, environment.0))
        }
        WorkerCommand::ManagedLocal(options) => {
            let bootstrap = ManagedLocalBootstrap::read_from_parent()?;
            on_server_runtime(Executor::serve_managed_local(options, bootstrap))
        }
    }
}

fn on_server_runtime(work: impl Future<Output = ExecutorResult<()>>) -> ExecutorResult<()> {
    let driver = build_server_runtime()?;
    LocalSet::new().block_on(&driver, work)
}

#[cfg(test)]
mod tests {
    use garcon_base::executor_secret::create_executor_secret;

    use super::*;

    fn args(values: &[&str]) -> Vec<String> {
        values.iter().map(|value| (*value).to_owned()).collect()
    }

    fn environment(values: &[(&str, &str)]) -> Environment {
        Environment(
            values
                .iter()
                .map(|(key, value)| ((*key).into(), (*value).into()))
                .collect(),
        )
    }

    #[test]
    fn parse_flags_accepts_each_flag_only_where_it_applies() {
        let parsed = |arguments: &[&str], reveal: bool| {
            parse_flags(&args(arguments), reveal).map(|flags| {
                let mut flags = flags
                    .into_iter()
                    .map(|(name, value)| (name.to_owned(), value.map(str::to_owned)))
                    .collect::<Vec<_>>();
                flags.sort();
                flags
            })
        };
        let value = |name: &str, value: &str| Some(vec![(name.to_owned(), Some(value.to_owned()))]);
        let switch = |name: &str| Some(vec![(name.to_owned(), None)]);
        for name in [
            "listen",
            "project-base-dir",
            "bind-address",
            "tls-cert",
            "tls-private-key",
        ] {
            let option = format!("--{name}");
            assert_eq!(parsed(&[&option, "v"], false), value(name, "v"));
            assert_eq!(parsed(&[&format!("{option}=v")], false), value(name, "v"));
            assert_eq!(parsed(&[&option, "v"], true), None, "{name}");
        }
        for name in ["config-dir", "advertise-url"] {
            let option = format!("--{name}");
            for reveal in [false, true] {
                assert_eq!(parsed(&[&option, "v"], reveal), value(name, "v"));
                assert_eq!(parsed(&[&option, "-"], reveal), value(name, "-"));
                assert_eq!(parsed(&[&option, "--no-tls"], reveal), None);
            }
        }
        assert_eq!(parsed(&["--no-tls", "--"], true), switch("no-tls"));
        assert_eq!(
            parsed(&["--allow-unverified-tls"], false),
            switch("allow-unverified-tls")
        );
        assert_eq!(parsed(&["--allow-unverified-tls"], true), None);
        for refused in [
            "--no-tls=true",
            "--allow-unverified-tls=true",
            "--managed-local",
            "--help",
            "--workspace-dir",
            "--unknown",
            "listen",
        ] {
            assert_eq!(parsed(&[refused], false), None, "{refused}");
        }
    }

    fn mentions(help: &str, option: &str) -> bool {
        let word = |character: char| character.is_ascii_alphanumeric() || character == '-';
        help.match_indices(option).any(|(start, _)| {
            !help[..start].ends_with(word) && !help[start + option.len()..].starts_with(word)
        })
    }

    fn block<'a>(help: &'a str, title: &'a str) -> impl Iterator<Item = &'a str> {
        help.lines()
            .skip_while(move |line| *line != title)
            .skip(1)
            .take_while(|line| !line.is_empty())
    }

    fn usage_synopses(help: &str) -> impl Iterator<Item = &str> {
        block(help, "Usage:").map(|line| line.trim_start().split("  ").next().unwrap_or_default())
    }

    fn long_flags(text: &str) -> impl Iterator<Item = &str> {
        text.split(|character: char| !character.is_ascii_alphanumeric() && character != '-')
            .filter(|token| {
                token
                    .strip_prefix("--")
                    .is_some_and(|name| name.starts_with(|c: char| c.is_ascii_alphabetic()))
            })
    }

    fn declared_flags(help: &str) -> Vec<&str> {
        let option_rows = block(help, "Options:").filter_map(|line| {
            let row = line.strip_prefix("  ")?;
            row.starts_with('-')
                .then(|| row.split("  ").next().unwrap_or_default())
        });
        usage_synopses(help)
            .chain(option_rows)
            .flat_map(long_flags)
            .collect()
    }

    #[test]
    fn help_declares_every_flag_and_never_names_the_internal_one() {
        let declared = declared_flags(HELP);
        for spec in WORKER_FLAGS {
            let option = format!("--{}", spec.name);
            if spec.scope == FlagScope::Internal {
                assert!(!mentions(HELP, &option), "{option}");
            } else {
                assert!(declared.contains(&option.as_str()), "{option}");
            }
        }
        let connection_url = usage_synopses(HELP)
            .find(|synopsis| synopsis.contains(" connection-url "))
            .unwrap();
        for spec in WORKER_FLAGS
            .iter()
            .filter(|spec| spec.scope == FlagScope::Shared)
        {
            let option = format!("--{}", spec.name);
            assert!(
                long_flags(connection_url).any(|flag| flag == option),
                "{option}"
            );
        }
    }

    #[test]
    fn descriptions_and_prose_declare_no_flag() {
        let help = "\
Usage:
  garcon-executor --listen <port> [options]   Listens; see --usage-description

Options:
  --tls-cert <path>            Listener certificate; requires --tls-private-key.
                               Wrapped text naming --wrapped.

Footer prose names --no-tls.
";
        let mut declared = declared_flags(help);
        declared.sort();
        assert_eq!(declared, ["--listen", "--tls-cert"]);
    }

    #[test]
    fn help_names_only_the_native_worker_binary() {
        let usage = HELP.split("\n\nOptions:").next().unwrap();
        assert!(
            usage.contains("\n  garcon-executor [options]       Dials GARCON_CONTROLLER_URL.\n")
        );
        assert!(!HELP.contains("garcon executor") && !HELP.contains("bun "));
    }

    #[test]
    fn config_root_prefers_the_flag_then_environment_then_home_and_rejects_workspace_flags() {
        let root = tempfile::tempdir().unwrap();
        let home = root.path().to_str().unwrap();
        let secret = create_executor_secret().unwrap();
        let dial = format!("wss://controller.example/executor#secret={secret}");
        let mut env = environment(&[
            ("HOME", home),
            ("USERPROFILE", home),
            ("GARCON_CONTROLLER_URL", &dial),
        ]);
        assert_eq!(
            read_worker_cli_options(&[], &mut env).unwrap().config_dir,
            root.path().join(".garcon").to_str().unwrap()
        );
        let explicit = root.path().join("explicit");
        let explicit = explicit.to_str().unwrap();
        let inherited = root.path().join("inherited");
        let inherited = inherited.to_str().unwrap();
        let configured = || {
            environment(&[
                ("HOME", home),
                ("USERPROFILE", home),
                ("GARCON_CONTROLLER_URL", &dial),
                ("GARCON_CONFIG_DIR", inherited),
            ])
        };
        assert_eq!(
            read_worker_cli_options(&[], &mut configured())
                .unwrap()
                .config_dir,
            inherited
        );
        assert_eq!(
            read_worker_cli_options(&args(&["--config-dir", explicit]), &mut configured())
                .unwrap()
                .config_dir,
            explicit
        );
        for (flags, message) in [
            (&["--config-dir", ""][..], "non-empty"),
            (
                &["--workspace-dir", home],
                "--workspace-dir is controller-only",
            ),
            (&["--workspace", "default"], "Invalid executor arguments"),
        ] {
            let error = read_worker_cli_options(&args(flags), &mut configured())
                .err()
                .unwrap();
            assert!(error.to_string().contains(message), "{error}");
        }
    }

    #[test]
    fn worker_cli_reports_connection_url_refusals_with_their_validation_messages() {
        let root = tempfile::tempdir().unwrap();
        let home = root.path().to_str().unwrap();
        let secret = create_executor_secret().unwrap();
        for (url, message) in [
            ("not a url".to_owned(), "Invalid executor connection URL"),
            (
                "wss://controller.example/executor#secret=short".to_owned(),
                "Invalid executor connection credential",
            ),
            (
                format!("ws://controller.example/executor#secret={secret}"),
                "Executor connections require TLS unless no-TLS mode is explicit",
            ),
        ] {
            let mut env = environment(&[
                ("HOME", home),
                ("USERPROFILE", home),
                ("GARCON_CONTROLLER_URL", &url),
            ]);
            let error = read_worker_cli_options(&[], &mut env).err().unwrap();
            assert_eq!(error.to_string(), message, "{url}");
        }
    }

    #[test]
    fn windows_home_uses_only_a_case_insensitive_userprofile() {
        let worker = environment(&[("HOME", "shell-home"), ("UserProfile", "profile")]);
        let os_home = || Some("os-profile".into());
        assert_eq!(
            environment_home_for_platform(&worker.0, true, os_home).as_deref(),
            Some("profile")
        );
        assert_eq!(
            environment_home_for_platform(&worker.0, false, os_home).as_deref(),
            Some("shell-home")
        );
        let worker = environment(&[("HOME", "shell-home"), ("UserProfile", " \t")]);
        assert_eq!(
            environment_home_for_platform(&worker.0, true, os_home),
            None
        );
        for worker in [
            environment(&[("HOME", "shell-home"), ("UserProfile", "")]),
            environment(&[("HOME", "shell-home")]),
        ] {
            assert_eq!(
                environment_home_for_platform(&worker.0, true, os_home).as_deref(),
                Some("os-profile")
            );
            assert_eq!(
                environment_home_for_platform(&worker.0, true, || None),
                None
            );
        }
    }

    #[test]
    fn unix_home_uses_the_os_home_only_for_an_unset_or_empty_home() {
        let os_home = || Some("os-home".into());
        for worker in [environment(&[]), environment(&[("HOME", "")])] {
            assert_eq!(
                environment_home_for_platform(&worker.0, false, os_home).as_deref(),
                Some("os-home")
            );
            assert_eq!(
                environment_home_for_platform(&worker.0, false, || None),
                None
            );
            assert_eq!(
                environment_home_for_platform(&worker.0, false, || Some(" \t".into())),
                None
            );
        }
        let worker = environment(&[("HOME", " \t")]);
        assert_eq!(
            environment_home_for_platform(&worker.0, false, os_home),
            None
        );
    }

    #[test]
    fn project_base_uses_the_flag_or_home_and_ignores_the_controller_setting() {
        let root = tempfile::tempdir().unwrap();
        let home = root.path().to_str().unwrap();
        let explicit = root.path().join("projects");
        let explicit = explicit.to_str().unwrap();
        for inherited in ["controller-projects", "", " \t"] {
            let mut configured = environment(&[
                ("HOME", home),
                ("USERPROFILE", home),
                ("GARCON_PROJECT_BASE_DIR", inherited),
            ]);
            assert_eq!(
                read_worker_cli_options(&args(&["--listen", "0", "--no-tls"]), &mut configured)
                    .unwrap()
                    .project_base_path,
                home
            );
            assert_eq!(
                read_worker_cli_options(
                    &args(&["--listen", "0", "--no-tls", "--project-base-dir", explicit]),
                    &mut configured,
                )
                .unwrap()
                .project_base_path,
                explicit
            );
        }
    }

    #[tokio::test]
    async fn listen_parsing_writes_no_storage_and_startup_reuses_the_private_secret() {
        let root = tempfile::tempdir().unwrap();
        let config = root.path().to_str().unwrap();
        let flags = args(&["--listen", "0", "--no-tls", "--config-dir", config]);
        let home = || environment(&[("HOME", config), ("USERPROFILE", config)]);
        for _ in 0..2 {
            let options = read_worker_cli_options(&flags, &mut home()).unwrap();
            assert_eq!(options.config_dir, config);
            assert!(matches!(options.connection, WorkerConnection::Listen {
                port: 0, bind_address, tls: None
            } if bind_address == "0.0.0.0"));
            assert!(!root.path().join("executor").exists());
        }
        let unverified_listener = [flags.clone(), args(&["--allow-unverified-tls"])].concat();
        assert!(
            read_worker_cli_options(&unverified_listener, &mut home())
                .err()
                .unwrap()
                .to_string()
                .contains("only when dialing")
        );
        let data = executor_data_directory(config);
        let first = crate::listener_secret::load_listener_secret(&data)
            .await
            .unwrap();
        assert_eq!(
            crate::listener_secret::load_listener_secret(&data)
                .await
                .unwrap(),
            first
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                std::fs::metadata(root.path().join("executor/executor-secret.json"))
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o777,
                0o600
            );
        }
        let url = "wss://controller.example/prefix?tag=x&tag=y";
        let credential = format!("{url}#secret={first}");
        for unverified in [false, true] {
            let mut env = environment(&[
                ("HOME", config),
                ("USERPROFILE", config),
                ("GARCON_CONTROLLER_URL", &credential),
            ]);
            let flags = if unverified {
                args(&["--allow-unverified-tls", "--config-dir", config])
            } else {
                args(&["--config-dir", config])
            };
            let options = read_worker_cli_options(&flags, &mut env).unwrap();
            assert!(
                matches!(options.connection, WorkerConnection::Dial { url: actual, secret } if actual == url && secret == first)
            );
            assert_eq!(options.allow_unverified_tls, unverified);
        }
    }

    #[test]
    fn bind_address_policy_is_independent_of_the_advertised_and_dial_urls() {
        let root = tempfile::tempdir().unwrap();
        let config = root.path().to_str().unwrap();
        let home = || environment(&[("HOME", config), ("USERPROFILE", config)]);
        let advertised = "wss://public.example/any-prefix?route=worker&tag=a&tag=b";
        let mut flags = args(&[
            "--listen",
            "0",
            "--no-tls",
            "--config-dir",
            config,
            "--advertise-url",
            advertised,
            "--bind-address",
            "127.0.0.1",
        ]);
        let options = read_worker_cli_options(&flags, &mut home()).unwrap();
        assert!(
            matches!(options.connection, WorkerConnection::Listen { port: 0, bind_address, tls: None } if bind_address == "127.0.0.1")
        );
        assert_eq!(options.advertised_url.as_deref(), Some(advertised));
        *flags.last_mut().unwrap() = " ".into();
        assert!(
            read_worker_cli_options(&flags, &mut home())
                .err()
                .unwrap()
                .to_string()
                .contains("non-empty hostname or IP address")
        );
        for address in ["fe80::1%eth0", "[fe80::1%eth0]"] {
            *flags.last_mut().unwrap() = address.into();
            assert!(
                read_worker_cli_options(&flags, &mut home())
                    .err()
                    .unwrap()
                    .to_string()
                    .contains("Scoped IPv6")
            );
            assert!(!root.path().join("executor/executor-secret.json").exists());
        }
        let secret = create_executor_secret().unwrap();
        let dial =
            format!("ws://controller.example/any-prefix?route=worker&tag=a&tag=b#secret={secret}");
        let configured = || {
            environment(&[
                ("HOME", config),
                ("USERPROFILE", config),
                ("GARCON_CONTROLLER_URL", &dial),
            ])
        };
        assert!(
            read_worker_cli_options(
                &args(&["--no-tls", "--bind-address", "127.0.0.1"]),
                &mut configured()
            )
            .err()
            .unwrap()
            .to_string()
            .contains("only to listeners")
        );
        let options = read_worker_cli_options(&args(&["--no-tls"]), &mut configured()).unwrap();
        assert!(
            matches!(options.connection, WorkerConnection::Dial { url, secret: actual } if url == "ws://controller.example/any-prefix?route=worker&tag=a&tag=b" && actual == secret)
        );
        assert!(options.no_tls);
        assert!(read_worker_cli_options(&[], &mut configured()).is_err());
    }

    #[test]
    fn validation_errors_hide_credentials_even_when_the_flags_are_invalid() {
        let secret = create_executor_secret().unwrap();
        for flags in [
            &[][..],
            &["--listen", "NaN"],
            &["--listen", "99999"],
            &["--connect", &secret, "--listen", "0"],
            &["--unexpected", &secret],
        ] {
            let error = read_worker_cli_options(&args(flags), &mut Environment(Vec::new()))
                .err()
                .unwrap();
            assert!(!error.to_string().contains(&secret));
        }
    }

    #[test]
    fn listener_tls_and_public_url_validation_are_independent_and_fail_closed() {
        let root = tempfile::tempdir().unwrap();
        let config = root.path().to_str().unwrap();
        let inherited = "wss://public.example/proxy?target=worker";
        let home = || {
            environment(&[
                ("HOME", config),
                ("USERPROFILE", config),
                ("GARCON_EXECUTOR_ADVERTISE_URL", inherited),
            ])
        };
        for args_ in [
            &["--listen", "0"][..],
            &["--listen", "0", "--tls-cert", "/missing"],
            &["--listen", "0", "--tls-private-key", "/missing"],
            &[
                "--listen",
                "0",
                "--no-tls",
                "--tls-cert",
                "/missing",
                "--tls-private-key",
                "/missing",
            ],
            &[
                "--listen",
                "0",
                "--tls-cert",
                "/missing",
                "--tls-private-key",
                "/missing",
            ],
        ] {
            assert!(read_worker_cli_options(&args(args_), &mut home()).is_err());
        }
        let dial = format!(
            "wss://controller.example/executor#secret={}",
            create_executor_secret().unwrap()
        );
        let mut dialing = environment(&[
            ("HOME", config),
            ("USERPROFILE", config),
            ("GARCON_CONTROLLER_URL", &dial),
        ]);
        assert!(
            read_worker_cli_options(&args(&["--tls-cert", "/missing"]), &mut dialing)
                .err()
                .unwrap()
                .to_string()
                .contains("only to listeners")
        );
        assert_eq!(
            read_worker_cli_options(&args(&["--listen", "0", "--no-tls"]), &mut home())
                .unwrap()
                .advertised_url
                .as_deref(),
            Some(inherited)
        );
        let mut flags = args(&[
            "--listen",
            "0",
            "--no-tls",
            "--advertise-url",
            "wss://override.example/",
        ]);
        assert_eq!(
            read_worker_cli_options(&flags, &mut home())
                .unwrap()
                .advertised_url
                .as_deref(),
            Some("wss://override.example/")
        );
        for unsafe_address in [
            "ws://0.0.0.0/executor",
            "wss://host/#secret=invalid",
            "wss://user:password@host/",
        ] {
            *flags.last_mut().unwrap() = unsafe_address.into();
            assert!(read_worker_cli_options(&flags, &mut home()).is_err());
            let mut env = environment(&[
                ("HOME", config),
                ("USERPROFILE", config),
                ("GARCON_EXECUTOR_ADVERTISE_URL", unsafe_address),
            ]);
            assert!(
                read_worker_cli_options(&args(&["--listen", "0", "--no-tls"]), &mut env).is_err()
            );
        }
    }

    #[test]
    fn rejects_controller_only_flags_and_consumes_credentials_before_validation() {
        let url = format!(
            "wss://worker.example/executor#secret={}",
            create_executor_secret().unwrap()
        );
        for (flags, failure) in [
            (
                &["--workspace-dir=/somewhere"][..],
                "--workspace-dir is controller-only; use --config-dir <root> for worker storage at <root>/executor",
            ),
            (
                &["--connect", &url],
                "Invalid executor arguments; use executor --help",
            ),
            (
                &["--allow-insecure-development"],
                "Invalid executor arguments; use executor --help",
            ),
            (
                &["--listen", "0"],
                "Choose exactly one of GARCON_CONTROLLER_URL or --listen",
            ),
            (
                &["--no-tls"],
                "--no-tls conflicts with a WSS controller URL",
            ),
        ] {
            let mut env = environment(&[
                ("GARCON_CONTROLLER_URL", &url),
                ("HOME", "fixture-home"),
                ("USERPROFILE", "fixture-home"),
            ]);
            let error = read_worker_cli_options(&args(flags), &mut env)
                .err()
                .unwrap();
            assert_eq!(error.to_string(), failure);
            assert!(env.get("GARCON_CONTROLLER_URL").is_none());
        }
        let mut env = environment(&[
            ("GARCON_CONTROLLER_URL", &url),
            ("HOME", "fixture-home"),
            ("USERPROFILE", "fixture-home"),
        ]);
        let options =
            read_worker_cli_options(&args(&["--allow-unverified-tls"]), &mut env).unwrap();
        assert!(options.allow_unverified_tls);
        assert!(
            matches!(options.connection, WorkerConnection::Dial { url, .. } if url == "wss://worker.example/executor")
        );
        assert!(env.get("GARCON_CONTROLLER_URL").is_none());
    }

    #[test]
    fn listener_parsing_does_not_create_storage_and_keeps_the_advertised_address_separate() {
        let root = tempfile::tempdir().unwrap();
        let config = root.path().to_str().unwrap();
        let mut env = environment(&[
            ("GARCON_CONFIG_DIR", config),
            ("HOME", config),
            ("USERPROFILE", config),
            (
                "GARCON_EXECUTOR_ADVERTISE_URL",
                "wss://proxy.example/prefix?tag=x&tag=y",
            ),
        ]);
        let options = read_worker_cli_options(
            &args(&["--listen=0", "--no-tls", "--bind-address", "127.1"]),
            &mut env,
        )
        .unwrap();
        assert_eq!(options.config_dir, config);
        assert_eq!(options.project_base_path, config);
        assert_eq!(
            options.advertised_url.as_deref(),
            Some("wss://proxy.example/prefix?tag=x&tag=y")
        );
        assert!(
            matches!(options.connection, WorkerConnection::Listen { port: 0, bind_address, tls: None } if bind_address == "127.0.0.1")
        );
        assert!(!root.path().join("executor").exists());
        for (flags, expected) in [
            (
                &["--listen", "65536", "--no-tls"][..],
                "Listener port must be between 0 and 65535",
            ),
            (
                &["--listen", "0"],
                "Choose TLS certificate/private key or --no-tls",
            ),
            (
                &["--listen", "0", "--tls-cert", "cert"],
                "--tls-cert and --tls-private-key must be supplied together",
            ),
            (
                &["--listen", "0", "--no-tls", "--allow-unverified-tls"],
                "--allow-unverified-tls applies only when dialing",
            ),
        ] {
            let error = read_worker_cli_options(&args(flags), &mut env)
                .err()
                .unwrap();
            assert_eq!(error.to_string(), expected);
        }
    }

    #[test]
    fn canonicalizes_listener_bind_addresses_and_rejects_ports_and_scoped_ipv6() {
        for (raw, expected) in [
            ("0", "0.0.0.0"),
            ("127.1", "127.0.0.1"),
            ("localhost", "localhost"),
            ("::1", "::1"),
            ("[::1]", "::1"),
            ("::", "::"),
        ] {
            assert_eq!(parse_bind_address(Some(raw)).unwrap(), expected);
        }
        for raw in [
            "localhost:8080",
            "http://localhost",
            "user@localhost",
            "localhost/path",
            "localhost?query",
            "localhost#fragment",
        ] {
            assert_eq!(
                parse_bind_address(Some(raw)).unwrap_err().to_string(),
                "Listener bind address must be a hostname or IP address without a port"
            );
        }
        for raw in ["fe80::1%eth0", "[fe80::1%eth0]"] {
            assert_eq!(
                parse_bind_address(Some(raw)).unwrap_err().to_string(),
                "Scoped IPv6 listener bind addresses are not supported"
            );
        }
    }

    fn managed_local_args(root: &str) -> Vec<String> {
        args(&[
            "--managed-local",
            "--config-dir",
            root,
            "--workspace-dir",
            "workspace",
            "--project-base-dir=projects",
            "--user-shell",
            "/bin/sh",
        ])
    }

    fn managed_local_error(arguments: &[String]) -> String {
        let secret = create_executor_secret().unwrap();
        let dial = format!("ws://127.0.0.1:1/executor#secret={secret}");
        let environment =
            environment(&[("HOME", "fixture-home"), ("GARCON_CONTROLLER_URL", &dial)]);
        let error = prepare(arguments.to_vec(), environment)
            .err()
            .unwrap()
            .to_string();
        assert!(!error.contains(&secret));
        error
    }

    #[test]
    fn managed_local_takes_every_path_from_the_controller_and_ignores_a_dial_credential() {
        let root = tempfile::tempdir().unwrap();
        let config = root.path().to_str().unwrap();
        let secret = create_executor_secret().unwrap();
        let dial = format!("ws://127.0.0.1:1/executor#secret={secret}");
        let environment = environment(&[
            ("HOME", config),
            ("GARCON_CONTROLLER_URL", &dial),
            ("GARCON_CONFIG_DIR", "inherited"),
        ]);
        let Ok(WorkerCommand::ManagedLocal(options)) =
            prepare(managed_local_args(config), environment)
        else {
            panic!("managed-local arguments were refused");
        };
        let cwd = std::env::current_dir().unwrap();
        let cwd = cwd.to_str().unwrap();
        assert_eq!(options.config_dir, config);
        assert_eq!(options.workspace_dir, native::resolve(cwd, &["workspace"]));
        assert_eq!(
            options.project_base_path,
            native::resolve(cwd, &["projects"])
        );
        assert_eq!(options.user_shell, "/bin/sh");
        assert!(!root.path().join("executor").exists());
    }

    #[test]
    fn managed_local_requires_the_controller_paths_and_refuses_remote_worker_options() {
        let full = managed_local_args("/config");
        for (flag, omitted) in [
            ("config-dir", 1..3),
            ("workspace-dir", 3..5),
            ("project-base-dir", 5..6),
            ("user-shell", 6..8),
        ] {
            let mut partial = full.clone();
            partial.drain(omitted);
            assert_eq!(
                managed_local_error(&partial),
                format!("--managed-local requires --{flag}"),
            );
        }
        for (extra, message) in [
            (
                &["--listen", "0"][..],
                "--listen is incompatible with --managed-local",
            ),
            (
                &["--no-tls"],
                "--no-tls is incompatible with --managed-local",
            ),
            (
                &["--advertise-url", "ws://127.0.0.1:1/"],
                "--advertise-url is incompatible with --managed-local",
            ),
            (
                &["--bind-address=127.0.0.1"],
                "--bind-address is incompatible with --managed-local",
            ),
            (
                &["--tls-cert", "cert.pem"],
                "--tls-cert is incompatible with --managed-local",
            ),
            (
                &["--tls-private-key", "key.pem"],
                "--tls-private-key is incompatible with --managed-local",
            ),
            (
                &["--allow-unverified-tls"],
                "--allow-unverified-tls is incompatible with --managed-local",
            ),
            (&["--workspace", "default"], INVALID_ARGUMENTS),
            (&["--user-shell"], INVALID_ARGUMENTS),
            (&["stray"], INVALID_ARGUMENTS),
        ] {
            let arguments = [full.clone(), args(extra)].concat();
            assert_eq!(managed_local_error(&arguments), message, "{extra:?}");
        }
        assert_eq!(
            managed_local_error(&[args(&["connection-url"]), full.clone()].concat()),
            "connection-url is incompatible with --managed-local"
        );
        let mut inline = full.clone();
        inline[0] = "--managed-local=yes".into();
        assert_eq!(managed_local_error(&inline), INVALID_ARGUMENTS);
        let secret = create_executor_secret().unwrap();
        assert_eq!(
            managed_local_error(&[full.clone(), vec![secret]].concat()),
            INVALID_ARGUMENTS
        );
        for (flag, blank, message) in [
            (
                "--workspace-dir",
                " \t",
                "Invalid --workspace-dir value: must be a non-empty directory path.",
            ),
            (
                "--project-base-dir",
                "",
                "Invalid --project-base-dir value: must be a non-empty directory path.",
            ),
            (
                "--user-shell",
                " ",
                "Invalid --user-shell value: must be a non-empty shell.",
            ),
        ] {
            let arguments = [full.clone(), vec![format!("{flag}={blank}")]].concat();
            assert_eq!(managed_local_error(&arguments), message);
        }
    }

    #[cfg(unix)]
    #[test]
    fn bundled_cli_skips_non_utf8_directory() {
        use std::os::unix::ffi::OsStrExt;

        let root = tempfile::tempdir().unwrap();
        let directory = root.path().join(OsStr::from_bytes(b"bundle\xff"));
        std::fs::create_dir(&directory).unwrap();
        let bin = directory.join("garcon-cli-only");
        std::fs::create_dir(&bin).unwrap();
        for parent in [&directory, &bin] {
            std::fs::copy("/bin/sh", parent.join("garcon-cli")).unwrap();
        }
        let executor = directory.join("garcon-executor");
        assert!(bundled_cli_path(&executor, Some(OsStr::new("/bin")), None).is_none());
    }

    #[cfg(windows)]
    #[test]
    fn bundled_cli_windows_child_uses_operator_git() {
        let root = tempfile::tempdir().unwrap();
        let bin = root.path().join("bin");
        let isolated = bin.join("garcon-cli-only");
        std::fs::create_dir_all(&isolated).unwrap();
        let system = Path::new(&std::env::var_os("SystemRoot").unwrap()).join("System32");
        let good = system.join("hostname.exe");
        let bad = system.join("where.exe");
        for directory in [&bin, &isolated] {
            std::fs::copy(&good, directory.join("garcon-cli.exe")).unwrap();
        }
        let inherited = root.path().join("operator");
        std::fs::create_dir(&inherited).unwrap();
        std::fs::copy(&bad, inherited.join("garcon-cli.exe")).unwrap();
        std::fs::copy(&bad, bin.join("git.exe")).unwrap();
        std::fs::copy(&good, inherited.join("git.exe")).unwrap();
        let path = bundled_cli_path(
            &bin.join("garcon-executor.exe"),
            Some(inherited.as_os_str()),
            None,
        )
        .unwrap();
        let status = std::process::Command::new(system.join("cmd.exe"))
            .args(["/d", "/c", "garcon-cli && git"])
            .current_dir(root.path())
            .env("PATH", path)
            .status()
            .unwrap();
        assert!(status.success());
    }

    #[test]
    fn bundled_cli_respects_path_override_and_executor_only_installs() {
        let root = tempfile::tempdir().unwrap();
        let executor = root.path().join("garcon-executor");
        let inherited = OsStr::new("custom");
        assert!(bundled_cli_path(&executor, Some(inherited), None).is_none());
        let cli = root
            .path()
            .join(format!("garcon-cli{}", std::env::consts::EXE_SUFFIX));
        std::fs::write(&cli, b"cli").unwrap();
        assert!(bundled_cli_path(&executor, Some(inherited), None).is_none());
        let bin = root.path().join("garcon-cli-only");
        std::fs::create_dir(&bin).unwrap();
        let isolated = bin.join(cli.file_name().unwrap());
        std::fs::copy(&cli, &isolated).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert!(bundled_cli_path(&executor, Some(inherited), None).is_none());
            if !rustix::process::getuid().is_root() {
                std::fs::set_permissions(&cli, std::fs::Permissions::from_mode(0o601)).unwrap();
                assert!(bundled_cli_path(&executor, Some(inherited), None).is_none());
            }
            std::fs::set_permissions(&cli, std::fs::Permissions::from_mode(0o700)).unwrap();
            assert!(bundled_cli_path(&executor, Some(inherited), None).is_none());
            std::fs::copy(&cli, &isolated).unwrap();
            let path = bundled_cli_path(&executor, None, None).unwrap();
            assert_eq!(
                path,
                std::env::join_paths([bin.as_path(), Path::new("/bin"), Path::new("/usr/bin")])
                    .unwrap()
            );
            let path = bundled_cli_path(&executor, Some(OsStr::new("")), None).unwrap();
            assert_eq!(
                path,
                std::env::join_paths([bin.as_path(), Path::new("")]).unwrap()
            );
        }
        assert!(bundled_cli_path(&executor, Some(inherited), Some(OsStr::new("1"))).is_none());
        let inherited = std::env::join_paths([Path::new(inherited), root.path()]).unwrap();
        let path = bundled_cli_path(&executor, Some(&inherited), None).unwrap();
        assert_eq!(
            std::env::split_paths(&path).collect::<Vec<_>>(),
            [bin.as_path(), Path::new("custom"), root.path()]
        );
        let extra = bin.join("git");
        std::fs::write(&extra, []).unwrap();
        assert!(bundled_cli_path(&executor, Some(&inherited), None).is_none());
        std::fs::remove_file(extra).unwrap();
        std::fs::write(isolated, b"old").unwrap();
        assert!(bundled_cli_path(&executor, Some(&inherited), None).is_none());
    }

    #[test]
    fn managed_local_children_keep_the_controller_cli_runtime() {
        let root = tempfile::tempdir().unwrap();
        let config = root.path().to_str().unwrap();
        let home = || environment(&[("HOME", config), ("USERPROFILE", config)]);
        let managed = prepare(managed_local_args(config), home()).unwrap();
        assert_eq!(managed.child_discovery(), Some((config, "controller")));
        let standalone = prepare(
            args(&["--listen", "0", "--no-tls", "--config-dir", config]),
            home(),
        )
        .unwrap();
        assert_eq!(standalone.child_discovery(), Some((config, "executor")));
        for command in [args(&["--help"]), args(&["connection-url", "--no-tls"])] {
            assert_eq!(prepare(command, home()).unwrap().child_discovery(), None);
        }
    }

    #[test]
    fn worker_children_get_the_worker_selectors_without_inherited_controller_state() {
        let env = environment(&[
            ("GARCON_CONFIG_DIR", "inherited"),
            ("GARCON_RUNTIME", "controller"),
            ("GARCON_CLI_RUNTIME", "controller"),
            ("GARCON_WORKSPACE", "workspace"),
            ("GARCON_WORKSPACE_DIR", "/old/workspace"),
            ("GARCON_CONTROLLER_URL", "secret"),
            ("GARCON_AGENT_EXECUTOR_CONFIG", "old-config"),
            ("TEST_SENTINEL", "keep"),
        ]);
        let env = Environment::from(env.for_worker("/worker"));
        assert_eq!(env.get("GARCON_CONFIG_DIR").as_deref(), Some("/worker"));
        assert_eq!(env.get("GARCON_RUNTIME").as_deref(), Some("executor"));
        assert_eq!(env.get("TEST_SENTINEL").as_deref(), Some("keep"));
        for key in [
            "GARCON_CLI_RUNTIME",
            "GARCON_WORKSPACE",
            "GARCON_WORKSPACE_DIR",
            "GARCON_CONTROLLER_URL",
            "GARCON_AGENT_EXECUTOR_CONFIG",
        ] {
            assert!(env.get(key).is_none(), "{key} was inherited");
        }
    }
}
