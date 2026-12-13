use garcon_contract::{
    agent_execution::AgentEndpointSelection, provider_proxy::ProviderProxyPolicy,
};
use garcon_interface::{host::AgentProxyReader, resources::ExecutorResult};
use tokio::process::Command;
use tokio_util::sync::CancellationToken;

use super::admission::check_signal;

pub async fn launch_proxy(
    endpoint: Option<&AgentEndpointSelection>,
    native: &dyn AgentProxyReader,
    signal: &CancellationToken,
) -> ExecutorResult<ProviderProxyPolicy> {
    check_signal(Some(signal))?;
    if let Some(endpoint) = endpoint {
        return Ok(endpoint.proxy.clone());
    }
    let policy = native.resolve(signal.clone()).await?;
    check_signal(Some(signal))?;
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

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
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
