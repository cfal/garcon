use garcon_contract::provider_proxy::ProviderProxyPolicy;
use garcon_interface::{
    execution::AgentExecutionAdmission, host::AgentProxyReader, resources::ExecutorResult,
};
use tokio::process::Command;
use tokio_util::sync::CancellationToken;

use super::admission::{assert_execution_open, check_signal};

pub async fn launch_proxy(
    profile: Option<&ProviderProxyPolicy>,
    native: &dyn AgentProxyReader,
    signal: &CancellationToken,
) -> ExecutorResult<ProviderProxyPolicy> {
    check_signal(Some(signal))?;
    if let Some(policy) = profile {
        return Ok(policy.clone());
    }
    let policy = native.resolve(signal.clone()).await?;
    check_signal(Some(signal))?;
    Ok(policy)
}

pub async fn launch_proxy_for_admission(
    profile: Option<&ProviderProxyPolicy>,
    native: &dyn AgentProxyReader,
    admission: Option<&dyn AgentExecutionAdmission>,
) -> ExecutorResult<ProviderProxyPolicy> {
    let signal = admission
        .map(|admission| admission.signal().clone())
        .unwrap_or_default();
    let policy = launch_proxy(profile, native, &signal).await?;
    if let Some(admission) = admission {
        assert_execution_open(admission)?;
    }
    Ok(policy)
}

pub const PROXY_ENV_VARS: [&str; 8] = [
    "HTTP_PROXY",
    "http_proxy",
    "HTTPS_PROXY",
    "https_proxy",
    "NO_PROXY",
    "no_proxy",
    "ALL_PROXY",
    "all_proxy",
];

pub fn apply_proxy(command: &mut Command, policy: &ProviderProxyPolicy) {
    if matches!(policy, ProviderProxyPolicy::Inherit) {
        return;
    }
    for name in PROXY_ENV_VARS {
        command.env_remove(name);
    }
    if let ProviderProxyPolicy::Custom {
        http_proxy,
        https_proxy,
        no_proxy,
    } = policy
    {
        for (name, value) in [
            ("HTTP_PROXY", http_proxy.as_deref()),
            ("HTTPS_PROXY", https_proxy.as_deref()),
            ("NO_PROXY", Some(no_proxy.as_str())),
        ] {
            if let Some(value) = value {
                command
                    .env(name, value)
                    .env(name.to_ascii_lowercase(), value);
            }
        }
    }
}

#[cfg(feature = "test-support")]
pub mod testing {
    use super::*;
    use std::cell::Cell;

    pub struct TestProxy {
        calls: Cell<usize>,
        reply: fn(usize) -> ExecutorResult<ProviderProxyPolicy>,
    }

    impl TestProxy {
        pub fn new(reply: fn(usize) -> ExecutorResult<ProviderProxyPolicy>) -> Self {
            Self {
                calls: Cell::new(0),
                reply,
            }
        }

        pub fn direct() -> Self {
            Self::new(|_| Ok(ProviderProxyPolicy::Direct))
        }

        pub fn https_only() -> Self {
            Self::new(|_| {
                Ok(ProviderProxyPolicy::Custom {
                    http_proxy: None,
                    https_proxy: Some("http://proxy.example:3128".into()),
                    no_proxy: String::new(),
                })
            })
        }

        pub fn unavailable() -> Self {
            Self::new(|_| Err("proxy unavailable".into()))
        }

        pub fn calls(&self) -> usize {
            self.calls.get()
        }
    }

    #[async_trait::async_trait(?Send)]
    impl AgentProxyReader for TestProxy {
        async fn resolve(&self, _: CancellationToken) -> ExecutorResult<ProviderProxyPolicy> {
            let call = self.calls.get() + 1;
            self.calls.set(call);
            (self.reply)(call)
        }
    }

    pub fn https_proxy_wrapper(script: &str) -> String {
        let checks = r#"#!/bin/sh
[ "$HTTPS_PROXY" = http://proxy.example:3128 ] && [ "$https_proxy" = "$HTTPS_PROXY" ] || exit 81
[ "${HTTP_PROXY+x}${http_proxy+x}${ALL_PROXY+x}${all_proxy+x}" = "" ] || exit 82
[ "${NO_PROXY-unset}:${no_proxy-unset}" = : ] || exit 83
"#;
        format!(
            r#"{checks}exec "${{0%/*}}/{script}" "$@"
"#
        )
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[tokio::test]
    async fn applies_only_to_the_selected_child_and_removes_all_fallbacks() {
        let run = |policy| async move {
            let mut command = Command::new("/usr/bin/env");
            command.env_clear().env("KEEP", "original");
            for name in ["HTTP_PROXY", "HTTPS_PROXY", "ALL_PROXY", "NO_PROXY"] {
                command
                    .env(name, "upper")
                    .env(name.to_ascii_lowercase(), "lower");
            }
            apply_proxy(&mut command, &policy);
            let output = command.output().await.unwrap();
            assert!(output.status.success());
            let mut entries = String::from_utf8(output.stdout)
                .unwrap()
                .lines()
                .map(str::to_owned)
                .collect::<Vec<_>>();
            entries.sort();
            entries
        };
        let (direct, custom, inherit) = tokio::join!(
            run(ProviderProxyPolicy::Direct),
            run(ProviderProxyPolicy::Custom {
                http_proxy: None,
                https_proxy: Some("http://proxy.test".into()),
                no_proxy: String::new()
            }),
            run(ProviderProxyPolicy::Inherit)
        );
        assert_eq!(direct, ["KEEP=original"]);
        assert_eq!(
            custom,
            [
                "HTTPS_PROXY=http://proxy.test",
                "KEEP=original",
                "NO_PROXY=",
                "https_proxy=http://proxy.test",
                "no_proxy="
            ]
        );
        assert_eq!(inherit.len(), 9);
        assert!(inherit.contains(&"ALL_PROXY=upper".into()));
        assert!(inherit.contains(&"all_proxy=lower".into()));
    }
}
