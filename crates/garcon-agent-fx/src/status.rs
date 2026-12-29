use std::{
    cell::{Cell, RefCell},
    error::Error,
    rc::Rc,
    time::Duration,
};

use async_trait::async_trait;
use futures::{FutureExt, future::LocalBoxFuture};
use garcon_agents_common::{
    execution::admission::check_signal,
    shared::shared_probe::{InFlightProbes, SharedProbe, shared_probe, wait_unless_aborted},
};
use garcon_contract::agent_execution::{AgentAuthSource, AgentAuthStatus};
use garcon_interface::{
    errors::{AgentIntegrationError, AgentIntegrationErrorCode as Code},
    resources::ExecutorResult,
    services::{AgentAuth, AgentAuthLoginCapabilities},
};
use garcon_js::{Clock, SystemClock};
use serde_json::Value;
use tokio_util::sync::CancellationToken;

use crate::{
    cli::{FxCommand, clip, not_fx, parse_object, run_fx, unreadable},
    config::FxConfig,
};

const FX_PERMISSION_MODES: [&str; 3] = ["ask", "auto", "full-access"];
const SIGNED_OUT_AUTH: &str = "missing";
const SIGNED_OUT_DETAIL: &str = "Run fx login on this executor.";
const ENVIRONMENT_SOURCES: [&str; 2] = ["AI_GATEWAY_API_KEY", "VERCEL_OIDC_TOKEN"];
const OAUTH_SOURCE: &str = "fx login";
const STATUS_REUSE: Duration = Duration::from_secs(5 * 60);
const STATUS_MAX_STALE: Duration = Duration::from_secs(15 * 60);

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct FxStatus {
    pub auth: String,
    pub auth_help: Option<String>,
    pub build_revision: Option<String>,
    pub model_source: Option<String>,
    pub provider_endpoint: Option<String>,
    pub team: Option<String>,
}

pub(crate) fn parse_fx_status(stdout: &str) -> ExecutorResult<FxStatus> {
    let value = parse_object(stdout).ok_or_else(|| unreadable(FxCommand::Status))?;
    let text = |key: &str| {
        value
            .get(key)
            .and_then(Value::as_str)
            .filter(|text| !text.is_empty())
    };
    let is_fx = value.get("kind").and_then(Value::as_str) == Some("status")
        && text("permission_mode").is_some_and(|mode| FX_PERMISSION_MODES.contains(&mode));
    if !is_fx {
        return Err(unreadable(FxCommand::Status).into());
    }
    Ok(FxStatus {
        auth: text("auth")
            .ok_or_else(|| unreadable(FxCommand::Status))?
            .to_owned(),
        auth_help: text("auth_help").map(str::to_owned),
        build_revision: text("build_revision").map(str::to_owned),
        model_source: text("model_source").map(str::to_owned),
        provider_endpoint: text("provider_endpoint").map(str::to_owned),
        team: text("team").map(str::to_owned),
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

fn auth_status(status: &FxStatus) -> AgentAuthStatus {
    if status.auth == SIGNED_OUT_AUTH {
        let detail = status
            .auth_help
            .clone()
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

#[derive(Clone)]
struct CachedStatus {
    binary: String,
    status: FxStatus,
    fetched_at: i64,
}

impl CachedStatus {
    fn fresh(&self, now: i64) -> bool {
        now.saturating_sub(self.fetched_at) < STATUS_REUSE.as_millis() as i64
    }

    fn can_revalidate(&self, now: i64) -> bool {
        now.saturating_sub(self.fetched_at) < STATUS_MAX_STALE.as_millis() as i64
    }
}

pub(crate) struct FxStatusSnapshot {
    pub binary: String,
    pub status: FxStatus,
    pub generation: u64,
    pub cached: bool,
    pub refresh: Option<SharedProbe<FxStatus>>,
}

pub(crate) type RunFxStatus = dyn Fn(String) -> LocalBoxFuture<'static, ExecutorResult<FxStatus>>;

pub(crate) struct FxProbes {
    pub config: FxConfig,
    version: InFlightProbes<()>,
    status: InFlightProbes<FxStatus>,
    version_checked_path: Rc<RefCell<Option<String>>>,
    status_cache: Rc<RefCell<Option<CachedStatus>>>,
    status_generation: Rc<Cell<u64>>,
    run_status: Rc<RunFxStatus>,
    clock: Rc<dyn Clock>,
}

impl FxProbes {
    pub(crate) fn new(config: FxConfig) -> Self {
        let run_config = config.clone();
        Self::with_status_runner_and_clock(
            config,
            Rc::new(move |binary| {
                let config = run_config.clone();
                async move {
                    let stdout = run_fx(&config, &binary, FxCommand::Status).await?;
                    parse_fx_status(&stdout)
                }
                .boxed_local()
            }),
            Rc::new(SystemClock),
        )
    }

    pub(crate) fn with_status_runner_and_clock(
        config: FxConfig,
        run_status: Rc<RunFxStatus>,
        clock: Rc<dyn Clock>,
    ) -> Self {
        Self {
            config,
            version: Rc::default(),
            status: Rc::default(),
            version_checked_path: Rc::new(RefCell::new(None)),
            status_cache: Rc::default(),
            status_generation: Rc::default(),
            run_status,
            clock,
        }
    }

    pub(crate) fn is_current_binary(&self, binary: &str) -> bool {
        self.version_checked_path.borrow().as_deref() == Some(binary)
    }

    pub(crate) fn is_current_status(&self, binary: &str, generation: u64) -> bool {
        self.is_current_binary(binary) && self.status_generation.get() == generation
    }

    pub(crate) fn current_cached_status(&self, binary: &str) -> Option<FxStatus> {
        self.status_cache
            .borrow()
            .as_ref()
            .filter(|cached| cached.binary == binary)
            .map(|cached| cached.status.clone())
    }

    pub(crate) async fn version_checked_binary(
        &self,
        signal: Option<&CancellationToken>,
    ) -> ExecutorResult<String> {
        let binary = wait_unless_aborted(self.config.binary_async(), signal).await?;
        if self.version_checked_path.borrow().as_deref() != Some(binary.as_str()) {
            self.advance_status_generation();
            let probe = shared_probe(&self.version, &binary, || {
                let config = self.config.clone();
                let binary = binary.clone();
                Box::pin(async move { check_version(&config, &binary).await })
            });
            wait_unless_aborted(probe, signal).await?;
            *self.version_checked_path.borrow_mut() = Some(binary.clone());
        }
        Ok(binary)
    }

    fn refresh_status(&self, binary: &str, generation: u64) -> SharedProbe<FxStatus> {
        let cached = self.status_cache.clone();
        let current_binary = self.version_checked_path.clone();
        let current_generation = self.status_generation.clone();
        let run_status = self.run_status.clone();
        let clock = self.clock.clone();
        shared_probe(&self.status, &format!("{generation}:{binary}"), || {
            let binary = binary.to_owned();
            Box::pin(async move {
                let result = run_status(binary.clone()).await;
                if let Ok(status) = &result
                    && current_generation.get() == generation
                    && current_binary.borrow().as_deref() == Some(binary.as_str())
                {
                    cached.replace(Some(CachedStatus {
                        binary: binary.clone(),
                        status: status.clone(),
                        fetched_at: clock.now_ms(),
                    }));
                }
                result
            })
        })
    }

    fn advance_status_generation(&self) -> u64 {
        let generation = self.status_generation.get().wrapping_add(1);
        self.status_generation.set(generation);
        self.status_cache.take();
        generation
    }

    pub(crate) fn revalidate_status(&self, binary: &str, generation: u64) -> SharedProbe<FxStatus> {
        self.refresh_status(binary, generation)
    }

    pub(crate) async fn status(
        &self,
        signal: Option<&CancellationToken>,
    ) -> ExecutorResult<FxStatusSnapshot> {
        let binary = self.version_checked_binary(signal).await?;
        let generation = self.advance_status_generation();
        let probe = self.refresh_status(&binary, generation);
        Ok(FxStatusSnapshot {
            binary,
            status: wait_unless_aborted(probe, signal).await?,
            generation,
            cached: false,
            refresh: None,
        })
    }

    pub(crate) async fn cached_status(
        &self,
        signal: Option<&CancellationToken>,
    ) -> ExecutorResult<FxStatusSnapshot> {
        let binary = self.version_checked_binary(signal).await?;
        let now = self.clock.now_ms();
        let generation = self.status_generation.get();
        let cached = self
            .status_cache
            .borrow()
            .as_ref()
            .filter(|cached| cached.binary == binary)
            .cloned();
        if let Some(cached) = cached {
            if cached.fresh(now) {
                return Ok(FxStatusSnapshot {
                    binary,
                    status: cached.status,
                    generation,
                    cached: true,
                    refresh: None,
                });
            }
            if cached.can_revalidate(now) {
                let refresh = self.refresh_status(&binary, generation);
                return Ok(FxStatusSnapshot {
                    binary,
                    status: cached.status,
                    generation,
                    cached: true,
                    refresh: Some(refresh),
                });
            }
        }
        let refreshing = self.refresh_status(&binary, generation);
        Ok(FxStatusSnapshot {
            binary,
            status: wait_unless_aborted(refreshing, signal).await?,
            generation,
            cached: false,
            refresh: None,
        })
    }
}

async fn check_version(config: &FxConfig, binary: &str) -> ExecutorResult<()> {
    let stdout = run_fx(config, binary, FxCommand::Version).await?;
    if parse_fx_version(&stdout).is_none() {
        return Err(not_fx(binary));
    }
    Ok(())
}

pub(crate) struct FxAuth(pub Rc<FxProbes>);

#[async_trait(?Send)]
impl AgentAuth for FxAuth {
    async fn status(&self, signal: CancellationToken) -> ExecutorResult<AgentAuthStatus> {
        let shutdown = &self.0.config.shutdown;
        let _admitted = shutdown.admit()?;
        let result = self.0.status(Some(&signal)).await;
        check_signal(Some(&signal))?;
        shutdown.assert_open()?;
        Ok(match result {
            Ok(snapshot) => auth_status(&snapshot.status),
            Err(error) => signed_out(auth_detail(error.as_ref())),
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

    #[tokio::test]
    async fn shutdown_is_not_a_signed_out_status() {
        let probes = Rc::new(FxProbes::new(FxConfig::new(Rc::new(
            garcon_test_doubles::TestEnvironment::default(),
        ))));
        let shutdown = probes.config.shutdown.clone();
        shutdown.signal().cancel();
        let error = FxAuth(probes)
            .status(CancellationToken::new())
            .await
            .unwrap_err();
        assert_eq!(
            error.to_string(),
            shutdown.assert_open().unwrap_err().to_string()
        );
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

    #[cfg(unix)]
    #[tokio::test]
    async fn ordinary_status_reuses_and_revalidates_while_strict_and_auth_reads_stay_fresh() {
        use crate::config::{FX_BINARY_VARIABLE, FxConfig};
        use garcon_test_doubles::TestEnvironment;
        use std::{fs, os::unix::fs::PermissionsExt};
        use tokio::sync::oneshot;

        tokio::task::LocalSet::new()
            .run_until(async {
                let directory = tempfile::tempdir().unwrap();
                let binary = directory.path().join("fx");
                let calls = Rc::new(Cell::new(0));
                let auth = Rc::new(RefCell::new("AI_GATEWAY_API_KEY".to_owned()));
                fs::write(&binary, "#!/bin/sh\necho 0.0.20\n").unwrap();
                fs::set_permissions(&binary, fs::Permissions::from_mode(0o700)).unwrap();
                let environment = TestEnvironment::new([(
                    FX_BINARY_VARIABLE,
                    binary.to_string_lossy().into_owned(),
                )]);
                let (release_second, held_second) = oneshot::channel();
                let held_second = Rc::new(RefCell::new(Some(held_second)));
                let attempts = calls.clone();
                let runner: Rc<RunFxStatus> = Rc::new({
                    let auth = auth.clone();
                    let attempts = attempts.clone();
                    move |_| {
                        let attempt = attempts.replace(attempts.get() + 1);
                        let auth = auth.borrow().clone();
                        let held = if attempt == 1 {
                            held_second.borrow_mut().take()
                        } else {
                            None
                        };
                        async move {
                            if let Some(held) = held {
                                held.await?;
                            }
                            parse_fx_status(&format!(
                                "{{\"kind\":\"status\",\"permission_mode\":\"ask\",\"auth\":\"{auth}\"}}"
                            ))
                        }
                        .boxed_local()
                    }
                });
                let clock = Rc::new(garcon_js::ManualClock::new(0));
                let probes = Rc::new(FxProbes::with_status_runner_and_clock(
                    FxConfig::new(Rc::new(environment)),
                    runner,
                    clock.clone(),
                ));
                let first = probes.cached_status(None).await.unwrap().status;
                assert_eq!(first.auth, "AI_GATEWAY_API_KEY");
                assert_eq!(probes.cached_status(None).await.unwrap().status, first);
                assert_eq!(calls.get(), 1);

                *auth.borrow_mut() = "fx login".to_owned();
                clock.advance(STATUS_REUSE.as_millis() as i64);
                assert_eq!(probes.cached_status(None).await.unwrap().status, first);
                assert_eq!(probes.cached_status(None).await.unwrap().status, first);
                let refresh = probes.status.borrow().values().next().cloned().unwrap();
                release_second.send(()).unwrap();
                assert_eq!(refresh.await.unwrap().auth, "fx login");
                assert_eq!(calls.get(), 2);
                assert_eq!(probes.cached_status(None).await.unwrap().status.auth, "fx login");

                *auth.borrow_mut() = "VERCEL_OIDC_TOKEN".to_owned();
                assert_eq!(
                    probes.status(None).await.unwrap().status.auth,
                    "VERCEL_OIDC_TOKEN"
                );
                assert_eq!(
                    probes.cached_status(None).await.unwrap().status.auth,
                    "VERCEL_OIDC_TOKEN"
                );
                *auth.borrow_mut() = "fx login".to_owned();
                let status = FxAuth(probes.clone())
                    .status(CancellationToken::new())
                    .await
                    .unwrap();
                assert_eq!(status.label, "fx login");
                assert_eq!(probes.cached_status(None).await.unwrap().status.auth, "fx login");
                assert_eq!(calls.get(), 4);

                *auth.borrow_mut() = "AI_GATEWAY_API_KEY".to_owned();
                clock.advance(STATUS_MAX_STALE.as_millis() as i64);
                assert_eq!(
                    probes.cached_status(None).await.unwrap().status.auth,
                    "AI_GATEWAY_API_KEY"
                );
                assert_eq!(calls.get(), 5);
            })
            .await;
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn strict_status_does_not_join_or_accept_an_older_generation_probe() {
        use crate::config::{FX_BINARY_VARIABLE, FxConfig};
        use garcon_test_doubles::TestEnvironment;
        use std::{fs, os::unix::fs::PermissionsExt};
        use tokio::sync::oneshot;

        tokio::task::LocalSet::new()
            .run_until(async {
                let directory = tempfile::tempdir().unwrap();
                let binary = directory.path().join("fx");
                fs::write(&binary, "#!/bin/sh\necho 0.0.20\n").unwrap();
                fs::set_permissions(&binary, fs::Permissions::from_mode(0o700)).unwrap();
                let environment = TestEnvironment::new([(
                    FX_BINARY_VARIABLE,
                    binary.to_string_lossy().into_owned(),
                )]);
                let config = FxConfig::new(Rc::new(environment));
                let (release, held) = oneshot::channel();
                let (started, running) = oneshot::channel();
                let started = Rc::new(RefCell::new(Some(started)));
                let held = Rc::new(RefCell::new(Some(held)));
                let calls = Rc::new(Cell::new(0));
                let runner: Rc<RunFxStatus> = Rc::new({
                    let calls = calls.clone();
                    move |_| {
                        let attempt = calls.replace(calls.get() + 1);
                        let held = if attempt == 0 {
                            held.borrow_mut().take()
                        } else {
                            None
                        };
                        let started = if attempt == 0 {
                            started.borrow_mut().take()
                        } else {
                            None
                        };
                        async move {
                            if attempt == 0 {
                                if let Some(started) = started {
                                    let _ = started.send(());
                                }
                                return Ok(held.unwrap().await?);
                            }
                            Ok(FxStatus {
                                auth: "new".to_owned(),
                                auth_help: None,
                                build_revision: None,
                                model_source: None,
                                provider_endpoint: None,
                                team: None,
                            })
                        }
                        .boxed_local()
                    }
                });
                let probes = Rc::new(FxProbes::with_status_runner_and_clock(
                    config,
                    runner,
                    Rc::new(SystemClock),
                ));
                let ordinary = tokio::task::spawn_local({
                    let probes = probes.clone();
                    async move { probes.cached_status(None).await }
                });
                running.await.unwrap();
                let strict = probes.status(None).await.unwrap().status;
                assert_eq!(strict.auth, "new");
                release
                    .send(FxStatus {
                        auth: "old".to_owned(),
                        auth_help: None,
                        build_revision: None,
                        model_source: None,
                        provider_endpoint: None,
                        team: None,
                    })
                    .unwrap();
                assert_eq!(ordinary.await.unwrap().unwrap().status.auth, "old");
                assert_eq!(probes.cached_status(None).await.unwrap().status.auth, "new");
                assert_eq!(calls.get(), 2);
            })
            .await;
    }
}
