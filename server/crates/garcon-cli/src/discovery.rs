use std::{error::Error, future::Future, io, time::Duration};

use base64::{
    Engine, alphabet,
    engine::general_purpose::{GeneralPurpose, NO_PAD, URL_SAFE_NO_PAD},
};
use garcon_contract::{
    base_path::parse_base_path,
    cli_runtime_paths::{RuntimeKind, RuntimeSelection, cli_runtime_file},
    server_runtime::{
        CliRuntimeDescriptor, ServerRuntimeContractError, parse_cli_context,
        parse_cli_runtime_descriptor, parse_server_runtime_probe, runtime_proof_payload,
    },
};
use garcon_js::{date_parse::date_parse, json, to_iso_string};
use garcon_outbound::provider_http::{
    Method, Response, header, send_cli_request, sensitive_header, text_body,
};
use hmac::{Hmac, Mac};
use sha2::Sha256;
use tokio::{fs, io::AsyncReadExt};
use tokio_util::sync::CancellationToken;
use url::{Host, Url};

use crate::errors::{CliError, CliErrorPhase, CliExitCode};

const RUNTIME_PROBE_TIMEOUT: Duration = Duration::from_secs(5);
const PROOF_DECODER: GeneralPurpose = GeneralPurpose::new(
    &alphabet::URL_SAFE,
    NO_PAD.with_decode_allow_trailing_bits(true),
);

pub struct RuntimeConnection {
    pub base_url: String,
    pub instance_id: String,
    pub endpoint_instance_id: String,
    pub default_executor_id: String,
    pub workspace_name: Option<String>,
    pub local_capability: String,
    pub workspace_dir: Option<String>,
}

pub struct RuntimeDiscoveryOptions<'a> {
    pub config_dir: &'a str,
    pub runtime: RuntimeSelection,
    pub server_url: Option<&'a str>,
    pub signal: Option<&'a CancellationToken>,
}

pub struct DiscoveredRuntime {
    pub connection: RuntimeConnection,
    pub runtime: RuntimeKind,
}

#[derive(Debug, thiserror::Error)]
#[error("Invalid URL")]
pub struct InvalidServerUrl {
    pub input: String,
    #[source]
    error: url::ParseError,
}

fn discovery_error(message: impl Into<String>) -> CliError {
    CliError::new(
        CliErrorPhase::Discovery,
        message,
        CliExitCode::ConnectionFailure,
    )
}

fn verification_error(message: impl Into<String>) -> CliError {
    CliError::new(
        CliErrorPhase::RuntimeVerification,
        message,
        CliExitCode::ConnectionFailure,
    )
}

pub fn parse_loopback_server_url(value: &str) -> Result<String, CliError> {
    let url = Url::parse(value).map_err(|error| {
        discovery_error("server URL must be an absolute URL").with_cause(InvalidServerUrl {
            input: value.into(),
            error,
        })
    })?;
    if !matches!(url.scheme(), "http" | "https") {
        return Err(discovery_error("server URL must use HTTP or HTTPS"));
    }
    let loopback = match url.host() {
        Some(Host::Domain(host)) => host.eq_ignore_ascii_case("localhost"),
        Some(Host::Ipv4(address)) => address.is_loopback(),
        Some(Host::Ipv6(address)) => address.is_loopback(),
        None => false,
    };
    if !loopback {
        return Err(discovery_error("server URL must use a loopback host"));
    }
    if !url.username().is_empty()
        || url.password().is_some_and(|value| !value.is_empty())
        || url.query().is_some_and(|value| !value.is_empty())
        || url.fragment().is_some_and(|value| !value.is_empty())
    {
        return Err(discovery_error(
            "server URL must not include credentials, query, or fragment",
        ));
    }
    let base = parse_base_path(url.path()).map_err(|error| {
        discovery_error("server URL must contain a valid base path").with_cause(error)
    })?;
    Ok(url.origin().ascii_serialization() + base)
}

fn runtime_name(runtime: RuntimeKind) -> &'static str {
    match runtime {
        RuntimeKind::Controller => "controller",
        RuntimeKind::Executor => "executor",
    }
}

async fn read_runtime_descriptor(
    path: &str,
    runtime: RuntimeKind,
) -> Result<CliRuntimeDescriptor, CliError> {
    let invalid = |reason: &str| discovery_error(format!("runtime file {path}: {reason}"));
    let unreadable = |error: Box<dyn Error>| {
        discovery_error(format!("cannot read a valid runtime file at {path}")).with_cause(error)
    };
    let mut open = fs::OpenOptions::new();
    open.read(true);
    #[cfg(unix)]
    open.custom_flags((rustix::fs::OFlags::NOFOLLOW | rustix::fs::OFlags::NONBLOCK).bits() as i32);
    #[cfg(windows)]
    if fs::symlink_metadata(path)
        .await
        .map_err(|error| unreadable(error.into()))?
        .file_type()
        .is_symlink()
    {
        return Err(invalid("must not be a symbolic link"));
    }
    let mut file = open.open(path).await.map_err(|error| {
        #[cfg(unix)]
        if error.raw_os_error() == Some(rustix::io::Errno::LOOP.raw_os_error()) {
            return invalid("must not be a symbolic link");
        }
        unreadable(error.into())
    })?;
    let metadata = file
        .metadata()
        .await
        .map_err(|error| unreadable(error.into()))?;
    if !metadata.is_file() {
        return Err(invalid("must be a regular file"));
    }
    if metadata.len() > 16_384 {
        return Err(invalid("exceeds the 16 KiB limit"));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if metadata.mode() & 0o077 != 0 {
            return Err(invalid("must be readable only by its owner"));
        }
        if metadata.uid() != rustix::process::getuid().as_raw() {
            return Err(invalid("must be owned by the current user"));
        }
    }
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes)
        .await
        .map_err(|error| unreadable(error.into()))?;
    let value = json::from_str(&String::from_utf8_lossy(&bytes))
        .map_err(|error| unreadable(error.into()))?;
    let descriptor =
        parse_cli_runtime_descriptor(&value).map_err(|error: ServerRuntimeContractError| {
            if error.to_string() == "unsupported runtime schema version" {
                return invalid("schema is unsupported; upgrade Garcon and garcon-cli together")
                    .with_cause(error);
            }
            unreadable(error.into())
        })?;
    if matches!(descriptor, CliRuntimeDescriptor::Controller(_))
        != (runtime == RuntimeKind::Controller)
    {
        return Err(invalid(&format!(
            "does not describe a {} runtime",
            runtime_name(runtime)
        )));
    }
    Ok(descriptor)
}

async fn cancelled(signal: Option<&CancellationToken>) {
    match signal {
        Some(signal) => signal.cancelled().await,
        None => std::future::pending().await,
    }
}

fn interruption() -> CliError {
    CliError::new(
        CliErrorPhase::Discovery,
        "terminal interrupted",
        CliExitCode::Interrupted,
    )
}

fn check_interrupted(signal: Option<&CancellationToken>) -> Result<(), CliError> {
    if signal.is_some_and(CancellationToken::is_cancelled) {
        Err(interruption())
    } else {
        Ok(())
    }
}

async fn with_probe_deadline<T>(
    signal: Option<&CancellationToken>,
    timeout_error: CliError,
    work: impl Future<Output = Result<T, CliError>>,
) -> Result<T, CliError> {
    tokio::select! {
        biased;
        () = cancelled(signal) => Err(interruption()),
        result = tokio::time::timeout(RUNTIME_PROBE_TIMEOUT, work) => result.unwrap_or(Err(timeout_error)),
    }
}

async fn fetch_runtime(url: &str, authorization: Option<&str>) -> Result<Response, Box<dyn Error>> {
    let mut headers = header::HeaderMap::new();
    headers.insert(
        header::ACCEPT,
        header::HeaderValue::from_static("application/json"),
    );
    if let Some(capability) = authorization {
        headers.insert(
            header::AUTHORIZATION,
            sensitive_header(&format!("Bearer {capability}"))?,
        );
    }
    send_cli_request(Method::GET, url, headers, None).await
}

pub async fn probe_runtime(
    base_url: &str,
    expected_instance_id: &str,
    capability: &str,
    signal: Option<&CancellationToken>,
) -> Result<bool, CliError> {
    check_interrupted(signal)?;
    let mut challenge = [0; 32];
    getrandom::fill(&mut challenge).map_err(|error| verification_error(error.to_string()))?;
    let challenge = URL_SAFE_NO_PAD.encode(challenge);
    let unreachable = || verification_error("runtime probe could not reach the server");
    let invalid = || verification_error("runtime probe returned an invalid response");
    with_probe_deadline(signal, unreachable(), async {
        let response = fetch_runtime(
            &format!("{base_url}/api/v1/runtime?challenge={challenge}"),
            None,
        )
        .await
        .map_err(|error| unreachable().with_cause(error))?;
        if !response.status().is_success() {
            return Err(verification_error(format!(
                "runtime probe failed with HTTP {}",
                response.status().as_u16()
            )));
        }
        let body = text_body(response)
            .await
            .map_err(|error| invalid().with_cause(error))?;
        let raw = json::from_str(&body).map_err(|error| invalid().with_cause(error))?;
        let probe =
            parse_server_runtime_probe(&raw).map_err(|error| invalid().with_cause(error))?;
        if probe.instance_id != expected_instance_id {
            return Ok(false);
        }
        // INFALLIBLE: HMAC accepts a key of any size.
        let mut mac = Hmac::<Sha256>::new_from_slice(capability.as_bytes()).expect("HMAC key");
        mac.update(runtime_proof_payload(&probe.instance_id, &challenge).as_bytes());
        Ok(PROOF_DECODER
            .decode(probe.proof)
            .is_ok_and(|proof| mac.verify_slice(&proof).is_ok()))
    })
    .await
}

struct RuntimeCandidate {
    path: String,
    runtime: RuntimeKind,
    descriptor: CliRuntimeDescriptor,
}

async fn select_runtime(
    options: &RuntimeDiscoveryOptions<'_>,
    warn: &mut dyn FnMut(&str),
) -> Result<(RuntimeCandidate, Option<RuntimeKind>), CliError> {
    use RuntimeKind::{Controller, Executor};
    let kinds: &[RuntimeKind] = match options.runtime {
        RuntimeSelection::Auto => &[Controller, Executor],
        RuntimeSelection::Controller => &[Controller],
        RuntimeSelection::Executor => &[Executor],
    };
    let mut candidates = Vec::new();
    let mut errors = Vec::new();
    for &runtime in kinds {
        check_interrupted(options.signal)?;
        let path = cli_runtime_file(options.config_dir, runtime);
        let result = read_runtime_descriptor(&path, runtime)
            .await
            .and_then(|descriptor| {
                parse_loopback_server_url(&descriptor.endpoint().base_url)?;
                Ok(RuntimeCandidate {
                    path,
                    runtime,
                    descriptor,
                })
            });
        match result {
            Ok(candidate) => candidates.push(candidate),
            Err(error)
                if error
                    .cause
                    .as_deref()
                    .and_then(|error| error.downcast_ref::<io::Error>())
                    .is_some_and(|error| error.kind() == io::ErrorKind::NotFound) => {}
            Err(error) => errors.push(error),
        }
    }
    if !errors.is_empty() {
        if candidates.len() + errors.len() > 1 {
            warn(
                "warning: both runtime files exist; automatic selection failed. Use --runtime controller or --runtime executor to select explicitly.",
            );
        }
        return Err(errors.remove(0));
    }
    if candidates.is_empty() {
        let selection = if kinds.len() == 1 {
            runtime_name(kinds[0])
        } else {
            "Garcon"
        };
        return Err(discovery_error(format!(
            "no {selection} runtime file under {}; start that runtime first",
            options.config_dir
        )));
    }
    let mut chosen = candidates.remove(0);
    let alternative = if let Some(other) = candidates.pop() {
        if date_parse(&other.descriptor.endpoint().started_at)
            > date_parse(&chosen.descriptor.endpoint().started_at)
        {
            let alternative = chosen.runtime;
            chosen = other;
            Some(alternative)
        } else {
            Some(other.runtime)
        }
    } else {
        None
    };
    if alternative.is_some() {
        let date = date_parse(&chosen.descriptor.endpoint().started_at)
            .and_then(|ms| to_iso_string(ms).ok());
        let date = date.ok_or_else(|| discovery_error("Invalid time value"))?;
        warn(&format!(
            "warning: both runtime files exist; selected {} (startedAt {date}). Use --runtime controller or --runtime executor to select explicitly.",
            runtime_name(chosen.runtime)
        ));
    }
    Ok((chosen, alternative))
}

pub async fn discover_runtime(
    options: RuntimeDiscoveryOptions<'_>,
    mut warn: impl FnMut(&str),
) -> Result<DiscoveredRuntime, CliError> {
    let (candidate, alternative) = select_runtime(&options, &mut warn).await?;
    match connect_runtime(&candidate, &options).await {
        Ok(connection) => Ok(DiscoveredRuntime {
            connection,
            runtime: candidate.runtime,
        }),
        Err(error) => {
            check_interrupted(options.signal)?;
            let guidance = match alternative {
                Some(runtime) => format!("Use --runtime {} only if you intend to switch roles", runtime_name(runtime)),
                None => "Check that the selected runtime is running and available; restart it if it has exited".into(),
            };
            Err(CliError::new(
                error.phase,
                format!(
                    "{} runtime at {}: {}. No fallback was attempted. {guidance}",
                    runtime_name(candidate.runtime),
                    candidate.path,
                    error.message
                ),
                CliExitCode::ConnectionFailure,
            )
            .with_cause(error))
        }
    }
}

async fn connect_runtime(
    candidate: &RuntimeCandidate,
    options: &RuntimeDiscoveryOptions<'_>,
) -> Result<RuntimeConnection, CliError> {
    check_interrupted(options.signal)?;
    let descriptor = candidate.descriptor.endpoint();
    let base_url = parse_loopback_server_url(&descriptor.base_url)?;
    if let Some(server_url) = options.server_url
        && parse_loopback_server_url(server_url)? != base_url
    {
        return Err(verification_error(
            "--server must exactly match the URL in the selected runtime descriptor",
        ));
    }
    if !probe_runtime(
        &base_url,
        &descriptor.instance_id,
        &descriptor.local_capability,
        options.signal,
    )
    .await?
    {
        return Err(verification_error(format!(
            "the selected {} does not match {}; restart that runtime or select another role explicitly",
            runtime_name(candidate.runtime),
            candidate.path
        )));
    }
    let invalid = || discovery_error("could not retrieve a valid CLI context");
    let context = with_probe_deadline(options.signal, invalid(), async {
        let response = fetch_runtime(
            &format!("{base_url}/api/v1/cli/context"),
            Some(&descriptor.local_capability),
        )
        .await
        .map_err(|error| invalid().with_cause(error))?;
        if !response.status().is_success() {
            return Err(discovery_error(format!(
                "CLI context unavailable (HTTP {})",
                response.status().as_u16()
            )));
        }
        let body = text_body(response)
            .await
            .map_err(|error| invalid().with_cause(error))?;
        let raw = json::from_str(&body).map_err(|error| invalid().with_cause(error))?;
        parse_cli_context(&raw).map_err(|error| invalid().with_cause(error))
    })
    .await?;
    let workspace_dir = match &candidate.descriptor {
        CliRuntimeDescriptor::Controller(controller) => {
            if context.server_instance_id != descriptor.instance_id {
                return Err(discovery_error(
                    "controller changed during discovery; start a new CLI invocation",
                ));
            }
            Some(controller.workspace_dir.clone())
        }
        CliRuntimeDescriptor::ExecutorCli(_) => None,
    };
    Ok(RuntimeConnection {
        base_url,
        instance_id: context.server_instance_id,
        endpoint_instance_id: descriptor.instance_id.clone(),
        default_executor_id: context.default_executor_id,
        workspace_name: context.workspace_name,
        local_capability: descriptor.local_capability.clone(),
        workspace_dir,
    })
}
