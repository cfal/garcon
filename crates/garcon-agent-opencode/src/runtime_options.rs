use std::{rc::Rc, time::Duration};

use futures::{FutureExt, future::LocalBoxFuture};
use garcon_base::log::AgentLogger;
use garcon_interface::abort_signal::AbortSignal;
use garcon_interface::resources::ExecutorResult;
use garcon_js::{Clock, SystemClock};
use tokio_util::task::TaskTracker;

use super::{
    instance_lifecycle::OpenCodeInstance, server_instance::create_open_code_instance,
    session_identity_plugin::SessionIdentityPlugin,
};

const DEFAULT_STARTUP_TIMEOUT: Duration = Duration::from_secs(15);
const DEFAULT_MODEL_DISCOVERY_TIMEOUT: Duration = Duration::from_secs(3);
const DEFAULT_REQUEST_TIMEOUT: Duration = Duration::from_secs(10);
const DEFAULT_UNAVAILABLE_RETRY: Duration = Duration::from_secs(60);
const DEFAULT_SSE_RETRY_DELAY: Duration = Duration::from_secs(3);
const DEFAULT_SSE_HEARTBEAT_TIMEOUT: Duration = Duration::from_secs(30);
const DEFAULT_MODEL_CACHE_TTL: Duration = Duration::from_secs(5 * 60);
const DEFAULT_SHUTDOWN_STARTUP_GRACE: Duration = Duration::from_millis(100);
const DEFAULT_SHUTDOWN_FORK_GRACE: Duration = Duration::from_secs(3);

pub struct OpenCodeLaunch {
    pub signal: AbortSignal,
    pub proxy: garcon_contract::provider_proxy::ProviderProxyPolicy,
}

pub(crate) type OpenCodeInstanceFactory =
    Rc<dyn Fn(OpenCodeLaunch) -> LocalBoxFuture<'static, ExecutorResult<Rc<OpenCodeInstance>>>>;

#[derive(Default)]
pub struct OpenCodeRuntimeOptions {
    pub proxy: Option<Rc<dyn garcon_interface::host::AgentProxyReader>>,
    pub logger: Option<Rc<dyn AgentLogger>>,
    pub startup_timeout: Option<Duration>,
    pub model_discovery_timeout: Option<Duration>,
    pub request_timeout: Option<Duration>,
    pub unavailable_retry: Option<Duration>,
    pub sse_retry_delay: Option<Duration>,
    pub sse_heartbeat_timeout: Option<Duration>,
    pub model_cache_ttl: Option<Duration>,
    pub shutdown_startup_grace: Option<Duration>,
    pub shutdown_native_fork_grace: Option<Duration>,
    pub idle_retirement_delay: Option<Duration>,
    pub idle_retirement_check_interval: Option<Duration>,
    pub clock: Option<Rc<dyn Clock>>,
    pub new_id: Option<Rc<dyn Fn() -> String>>,
    pub create_instance: Option<OpenCodeInstanceFactory>,
    pub find_executable: Option<Rc<dyn Fn() -> bool>>,
}

pub struct NormalizedOpenCodeRuntimeOptions {
    pub proxy: Rc<dyn garcon_interface::host::AgentProxyReader>,
    pub startup_timeout: Duration,
    pub model_discovery_timeout: Duration,
    pub request_timeout: Duration,
    pub unavailable_retry: Duration,
    pub sse_retry_delay: Duration,
    pub sse_heartbeat_timeout: Duration,
    pub model_cache_ttl: Duration,
    pub shutdown_startup_grace: Duration,
    pub shutdown_native_fork_grace: Duration,
    pub clock: Rc<dyn Clock>,
    pub requires_executable: bool,
    pub create_instance: OpenCodeInstanceFactory,
    pub find_executable: Option<Rc<dyn Fn() -> bool>>,
}

pub(super) fn normalize_open_code_runtime_options(
    options: &OpenCodeRuntimeOptions,
    processes: &TaskTracker,
    plugin: &SessionIdentityPlugin,
) -> NormalizedOpenCodeRuntimeOptions {
    NormalizedOpenCodeRuntimeOptions {
        proxy: options
            .proxy
            .clone()
            .unwrap_or_else(|| Rc::new(garcon_interface::host::InheritProxy)),
        startup_timeout: options.startup_timeout.unwrap_or(DEFAULT_STARTUP_TIMEOUT),
        model_discovery_timeout: options
            .model_discovery_timeout
            .unwrap_or(DEFAULT_MODEL_DISCOVERY_TIMEOUT),
        request_timeout: options.request_timeout.unwrap_or(DEFAULT_REQUEST_TIMEOUT),
        unavailable_retry: options
            .unavailable_retry
            .unwrap_or(DEFAULT_UNAVAILABLE_RETRY),
        sse_retry_delay: options.sse_retry_delay.unwrap_or(DEFAULT_SSE_RETRY_DELAY),
        sse_heartbeat_timeout: options
            .sse_heartbeat_timeout
            .unwrap_or(DEFAULT_SSE_HEARTBEAT_TIMEOUT),
        model_cache_ttl: options.model_cache_ttl.unwrap_or(DEFAULT_MODEL_CACHE_TTL),
        shutdown_startup_grace: options
            .shutdown_startup_grace
            .unwrap_or(DEFAULT_SHUTDOWN_STARTUP_GRACE),
        shutdown_native_fork_grace: options
            .shutdown_native_fork_grace
            .unwrap_or(DEFAULT_SHUTDOWN_FORK_GRACE),
        clock: options
            .clock
            .clone()
            .unwrap_or_else(|| Rc::new(SystemClock)),
        requires_executable: options.create_instance.is_none(),
        create_instance: options.create_instance.clone().unwrap_or_else(|| {
            let processes = processes.clone();
            let plugin = plugin.clone();
            Rc::new(move |launch| {
                let OpenCodeLaunch { signal, proxy } = launch;
                create_open_code_instance(signal, proxy, processes.clone(), plugin.clone())
                    .boxed_local()
            })
        }),
        find_executable: options.find_executable.clone(),
    }
}

#[cfg(test)]
mod tests {
    use garcon_js::ManualClock;

    use super::*;

    #[test]
    fn normalizes_default_timers_and_does_not_require_an_executable_for_an_injected_factory() {
        let processes = TaskTracker::new();
        let plugin = SessionIdentityPlugin::default();
        let defaults = normalize_open_code_runtime_options(
            &OpenCodeRuntimeOptions::default(),
            &processes,
            &plugin,
        );
        assert_eq!(defaults.startup_timeout, Duration::from_millis(15_000));
        assert_eq!(
            defaults.model_discovery_timeout,
            Duration::from_millis(3_000)
        );
        assert_eq!(defaults.request_timeout, Duration::from_millis(10_000));
        assert_eq!(defaults.unavailable_retry, Duration::from_millis(60_000));
        assert_eq!(defaults.sse_retry_delay, Duration::from_millis(3_000));
        assert_eq!(
            defaults.sse_heartbeat_timeout,
            Duration::from_millis(30_000)
        );
        assert_eq!(defaults.model_cache_ttl, Duration::from_millis(300_000));
        assert_eq!(defaults.shutdown_startup_grace, Duration::from_millis(100));
        assert_eq!(
            defaults.shutdown_native_fork_grace,
            Duration::from_millis(3_000)
        );
        assert!(defaults.requires_executable);
        let overrides = normalize_open_code_runtime_options(
            &OpenCodeRuntimeOptions {
                clock: Some(Rc::new(ManualClock::new(32))),
                create_instance: Some(Rc::new(|_| {
                    panic!("does not start an instance during normalization")
                })),
                startup_timeout: Some(Duration::ZERO),
                ..Default::default()
            },
            &processes,
            &plugin,
        );
        assert!(!overrides.requires_executable);
        assert_eq!(overrides.clock.now_ms(), 32);
        assert_eq!(overrides.startup_timeout, Duration::ZERO);
    }
}
