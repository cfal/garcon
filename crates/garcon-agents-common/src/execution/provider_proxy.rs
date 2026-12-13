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

pub fn apply_proxy(command: &mut Command, policy: &ProviderProxyPolicy) {
    if matches!(policy, ProviderProxyPolicy::Inherit) {
        return;
    }
    for name in ["HTTP_PROXY", "HTTPS_PROXY", "NO_PROXY", "ALL_PROXY"] {
        command
            .env_remove(name)
            .env_remove(name.to_ascii_lowercase());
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
