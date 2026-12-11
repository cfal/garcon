use std::{cell::RefCell, error::Error, rc::Rc};

use async_trait::async_trait;
use garcon_agents_acp::shutdown::AcpShutdown;
use garcon_agents_common::{
    execution::admission::check_signal,
    shared::shared_probe::{InFlightProbes, shared_probe, wait_unless_aborted},
};
use garcon_contract::agent_execution::{AgentAuthSource, AgentAuthStatus};
use garcon_interface::{
    errors::{AgentIntegrationError, AgentIntegrationErrorCode as Code},
    resources::ExecutorResult,
    services::{AgentAuth, AgentAuthLoginCapabilities},
};
use serde_json::Value;
use tokio_util::sync::CancellationToken;

use crate::{
    cli::{
        PROBE_TIMEOUT, STATUS_COMMAND, VERSION_COMMAND, cli_failure, clip, not_fx, parse_object,
        run_fx, unreadable,
    },
    config::FxConfig,
};

const MAX_STATUS_BYTES: usize = 1024 * 1024;
const MAX_VERSION_BYTES: usize = 4 * 1024;
const FX_PERMISSION_MODES: [&str; 3] = ["ask", "auto", "full-access"];
const SIGNED_OUT_AUTH: &str = "missing";
const SIGNED_OUT_DETAIL: &str = "Run fx login on this executor.";
const ENVIRONMENT_SOURCES: [&str; 2] = ["AI_GATEWAY_API_KEY", "VERCEL_OIDC_TOKEN"];
const OAUTH_SOURCE: &str = "fx login";

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct FxStatus {
    pub auth: String,
    pub auth_help: Option<String>,
    pub settings_error: Option<String>,
    pub build_revision: Option<String>,
}

pub(crate) fn parse_fx_status(stdout: &str) -> ExecutorResult<FxStatus> {
    let value = parse_object(stdout).ok_or_else(|| unreadable(STATUS_COMMAND))?;
    let text = |key: &str| {
        value
            .get(key)
            .and_then(Value::as_str)
            .filter(|text| !text.is_empty())
    };
    let is_fx = value.get("kind").and_then(Value::as_str) == Some("status")
        && text("permission_mode").is_some_and(|mode| FX_PERMISSION_MODES.contains(&mode));
    if !is_fx {
        return Err(unreadable(STATUS_COMMAND));
    }
    Ok(FxStatus {
        auth: text("auth")
            .ok_or_else(|| unreadable(STATUS_COMMAND))?
            .to_owned(),
        auth_help: text("auth_help").map(str::to_owned),
        settings_error: text("settings_error").map(str::to_owned),
        build_revision: text("build_revision").map(str::to_owned),
    })
}

pub(crate) fn parse_fx_version(stdout: &str) -> Option<&str> {
    let line = stdout
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())?;
    let mut words = line.split(' ');
    let release = words.next()?;
    let (numbers, revision) = release
        .split_once('-')
        .map_or((release, None), |(numbers, revision)| {
            (numbers, Some(revision))
        });
    let channel = words.next();
    (is_version(numbers)
        && revision.is_none_or(is_revision)
        && matches!(channel, None | Some("(dev)"))
        && words.next().is_none())
    .then_some(line)
}

fn is_version(text: &str) -> bool {
    let mut numbers = text.split('.');
    (0..3).all(|_| numbers.next().is_some_and(is_digits)) && numbers.next().is_none()
}

fn is_digits(text: &str) -> bool {
    !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit())
}

fn is_revision(text: &str) -> bool {
    (7..=40).contains(&text.len()) && text.bytes().all(|byte| byte.is_ascii_hexdigit())
}

fn signed_out(detail: String) -> AgentAuthStatus {
    AgentAuthStatus {
        authenticated: false,
        can_reauth: false,
        label: String::new(),
        source: AgentAuthSource::None,
        detail: Some(detail),
    }
}

pub(crate) fn auth_status(status: &FxStatus) -> AgentAuthStatus {
    if status.auth == SIGNED_OUT_AUTH || status.settings_error.is_some() {
        let detail = status
            .settings_error
            .as_deref()
            .map(|error| format!("The fx settings could not be read: {error}."))
            .or_else(|| status.auth_help.clone())
            .unwrap_or_else(|| SIGNED_OUT_DETAIL.to_owned());
        return signed_out(detail);
    }
    let source = match status.auth.as_str() {
        OAUTH_SOURCE => AgentAuthSource::Oauth,
        source if ENVIRONMENT_SOURCES.contains(&source) => AgentAuthSource::Environment,
        _ => AgentAuthSource::Cli,
    };
    AgentAuthStatus {
        authenticated: true,
        can_reauth: false,
        label: status.auth.clone(),
        source,
        detail: None,
    }
}

pub(crate) struct FxProbes {
    pub config: FxConfig,
    identity: InFlightProbes<String>,
    status: InFlightProbes<FxStatus>,
    verified: RefCell<Option<String>>,
}

impl FxProbes {
    pub(crate) fn new(config: FxConfig) -> Self {
        Self {
            config,
            identity: Rc::default(),
            status: Rc::default(),
            verified: RefCell::new(None),
        }
    }

    pub(crate) fn attach(&self, shutdown: AcpShutdown) {
        self.config.attach(shutdown);
    }

    pub(crate) async fn binary(
        &self,
        signal: Option<&CancellationToken>,
    ) -> ExecutorResult<String> {
        let binary = wait_unless_aborted(self.config.binary_async(), signal).await?;
        let verified = self.verified.borrow().as_deref() == Some(binary.as_str());
        if !verified {
            let config = self.config.clone();
            let checked = binary.clone();
            let probe_key = checked.clone();
            let probe = shared_probe(&self.identity, &probe_key, move || {
                Box::pin(async move { check_identity(&config, &checked).await })
            });
            wait_unless_aborted(probe, signal).await?;
            *self.verified.borrow_mut() = Some(binary.clone());
        }
        Ok(binary)
    }

    pub(crate) async fn status(
        &self,
        signal: Option<&CancellationToken>,
    ) -> ExecutorResult<FxStatus> {
        let binary = self.binary(signal).await?;
        let config = self.config.clone();
        let probe = shared_probe(&self.status, &binary, move || {
            Box::pin(async move { read_status(&config).await })
        });
        wait_unless_aborted(probe, signal).await
    }
}

async fn check_identity(config: &FxConfig, binary: &str) -> ExecutorResult<String> {
    let result = run_fx(
        config,
        VERSION_COMMAND,
        &["--version"],
        PROBE_TIMEOUT,
        MAX_VERSION_BYTES,
        None,
    )
    .await?;
    if result.exit_code != Some(0) {
        return Err(not_fx(binary));
    }
    parse_fx_version(&result.stdout)
        .map(str::to_owned)
        .ok_or_else(|| not_fx(binary))
}

async fn read_status(config: &FxConfig) -> ExecutorResult<FxStatus> {
    let result = run_fx(
        config,
        STATUS_COMMAND,
        &["status", "--json"],
        PROBE_TIMEOUT,
        MAX_STATUS_BYTES,
        None,
    )
    .await?;
    if result.exit_code != Some(0) {
        return Err(AgentIntegrationError::new(
            Code::UNAVAILABLE,
            cli_failure(STATUS_COMMAND, &result),
            true,
            None,
        )
        .into());
    }
    parse_fx_status(&result.stdout)
}

pub(crate) struct FxAuth(pub Rc<FxProbes>);

#[async_trait(?Send)]
impl AgentAuth for FxAuth {
    async fn status(&self, signal: CancellationToken) -> ExecutorResult<AgentAuthStatus> {
        Ok(match self.0.status(Some(&signal)).await {
            Ok(status) => auth_status(&status),
            Err(error) => {
                check_signal(Some(&signal))?;
                signed_out(auth_detail(error.as_ref()))
            }
        })
    }

    fn login_capabilities(&self) -> AgentAuthLoginCapabilities {
        AgentAuthLoginCapabilities::default()
    }
}

fn auth_detail(error: &(dyn Error + 'static)) -> String {
    match error.downcast_ref::<AgentIntegrationError>() {
        Some(error) if error.code == Code::BINARY_NOT_FOUND => error.message.clone(),
        _ => clip(&error.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SIGNED_OUT: &str = concat!(
        "{\"kind\":\"status\",\"model\":\"synthetic/model\",\"model_origin\":\"default\",\"effort\":\"auto\",",
        "\"update_channel\":\"stable\",\"build_channel\":\"stable\",\"build_revision\":\"1da8221cafc4\",",
        "\"auth\":\"missing\",\"auth_refreshable\":false,",
        "\"auth_help\":\"fx needs access to Vercel AI Gateway. Run fx login to sign in.\",",
        "\"permission_mode\":\"auto\",\"mode\":\"auto\",\"workspace\":\"/work\",\"fx_home\":\"/home/synthetic/.fx\",",
        "\"history_turns\":0,\"session_permission_grants\":0,\"agent_step_limit\":0,\"ultrafast_requested\":false}"
    );

    fn signed_in(status: &str, auth: &str) -> String {
        status.replace("\"auth\":\"missing\"", &format!("\"auth\":\"{auth}\""))
    }

    #[test]
    fn reads_the_signed_out_status_without_claiming_readiness() {
        let status = parse_fx_status(SIGNED_OUT).unwrap();
        assert_eq!(status.auth, "missing");
        assert_eq!(status.build_revision.as_deref(), Some("1da8221cafc4"));
        assert_eq!(
            auth_status(&status),
            AgentAuthStatus {
                authenticated: false,
                can_reauth: false,
                label: String::new(),
                source: AgentAuthSource::None,
                detail: Some(
                    "fx needs access to Vercel AI Gateway. Run fx login to sign in.".into()
                ),
            }
        );
    }

    #[test]
    fn names_the_native_sign_in_source_without_offering_reauthentication() {
        for (auth, source) in [
            ("fx login", AgentAuthSource::Oauth),
            ("AI_GATEWAY_API_KEY", AgentAuthSource::Environment),
            ("VERCEL_OIDC_TOKEN", AgentAuthSource::Environment),
            ("configured provider", AgentAuthSource::Cli),
        ] {
            let status = parse_fx_status(&signed_in(SIGNED_OUT, auth)).unwrap();
            assert_eq!(
                auth_status(&status),
                AgentAuthStatus {
                    authenticated: true,
                    can_reauth: false,
                    label: auth.into(),
                    source,
                    detail: None,
                },
                "{auth}"
            );
        }
    }

    #[test]
    fn a_blank_sign_in_help_falls_back_to_login_guidance() {
        let status = parse_fx_status(&SIGNED_OUT.replace(
            "\"auth_help\":\"fx needs access to Vercel AI Gateway. Run fx login to sign in.\",",
            "",
        ))
        .unwrap();
        assert_eq!(status.auth_help, None);
        assert_eq!(
            auth_status(&status).detail.as_deref(),
            Some(SIGNED_OUT_DETAIL)
        );
    }

    #[test]
    fn unreadable_profile_settings_never_report_a_sign_in() {
        let unreadable = SIGNED_OUT.replacen(
            "\"permission_mode\"",
            "\"settings_error\":\"UnknownSetting\",\"permission_mode\"",
            1,
        );
        let status = parse_fx_status(&signed_in(&unreadable, "fx login")).unwrap();
        let status = auth_status(&status);
        assert!(!status.authenticated);
        assert_eq!(
            status.detail.as_deref(),
            Some("The fx settings could not be read: UnknownSetting.")
        );
    }

    #[test]
    fn refuses_output_that_did_not_come_from_fx() {
        for (name, output) in [
            ("empty", String::new()),
            ("not json", "fx 1.0.0".to_owned()),
            (
                "another kind",
                "{\"kind\":\"models\",\"auth\":\"missing\"}".to_owned(),
            ),
            (
                "no permission mode",
                SIGNED_OUT
                    .replace("\"permission_mode\":\"auto\",", "")
                    .to_owned(),
            ),
            (
                "foreign permission mode",
                SIGNED_OUT.replace(
                    "\"permission_mode\":\"auto\"",
                    "\"permission_mode\":\"yolo\"",
                ),
            ),
            (
                "no sign-in state",
                SIGNED_OUT.replace("\"auth\":\"missing\",", ""),
            ),
        ] {
            let error = parse_fx_status(&output).unwrap_err();
            assert_eq!(
                error
                    .downcast_ref::<AgentIntegrationError>()
                    .map(|e| e.code),
                Some(Code::UNAVAILABLE),
                "{name}"
            );
        }
    }

    #[test]
    fn reads_only_a_release_version_line() {
        assert_eq!(parse_fx_version("0.0.20\n"), Some("0.0.20"));
        assert_eq!(
            parse_fx_version("0.0.17-f1862c5 (dev)\n"),
            Some("0.0.17-f1862c5 (dev)")
        );
        assert_eq!(parse_fx_version("0.0.17 (dev)\n"), Some("0.0.17 (dev)"));
        for other in [
            "fx version 0.0.20",
            "v0.0.20",
            "0.0",
            "0.0.20.1",
            "0.0.20-stable",
            "0.0.17-unknown (dev)",
            "0.0.17 (nightly)",
            "0.0.20 extra",
            "",
            "\n\n",
            "0.0.20-f1862c5-abc",
        ] {
            assert_eq!(parse_fx_version(other), None, "{other:?}");
        }
    }
}
