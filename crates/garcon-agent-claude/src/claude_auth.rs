use std::{ffi::OsStr, process::Stdio, time::Duration};

use garcon_agents_common::lifecycle::{
    process_control::probe_executable_async,
    process_group::{ProcessGroupChild, warn_sweep_failure},
};
use garcon_js::{json, trim};
use serde::Serialize;
use serde_json::Value;

const AUTH_STATUS_TIMEOUT: Duration = Duration::from_secs(15);

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ClaudeAuthStatus {
    pub authenticated: bool,
    pub can_reauth: bool,
    pub label: String,
}

fn parse_claude_auth_status(output: &str) -> Option<Value> {
    let start = output.find('{')?;
    let end = output.rfind('}')?;
    let payload = json::parse(output.get(start..=end)?).ok()?;
    payload.is_object().then_some(payload)
}

pub async fn get_claude_auth_status(
    binary: &OsStr,
    anthropic_base_url: Option<&str>,
    anthropic_api_key: Option<&str>,
) -> ClaudeAuthStatus {
    if anthropic_base_url.is_some_and(|url| !url.is_empty())
        || anthropic_api_key.is_some_and(|key| !key.is_empty())
    {
        return ClaudeAuthStatus {
            authenticated: true,
            can_reauth: false,
            label: String::new(),
        };
    }

    // Running the CLI follows its own configuration directory and auth storage rules.
    let path = std::env::var_os("PATH");
    let output = match probe_executable_async(binary, path.as_deref()).await {
        Ok(()) => {
            match ProcessGroupChild::spawn_with_child_path(binary, path.as_deref(), |command| {
                command
                    .args(["auth", "status"])
                    .envs(std::env::vars_os())
                    .stdin(Stdio::null())
                    .stdout(Stdio::piped())
                    .stderr(Stdio::piped())
                    .kill_on_drop(true);
            }) {
                Ok(child) => tokio::time::timeout(
                    AUTH_STATUS_TIMEOUT,
                    child.wait_with_output(warn_sweep_failure),
                )
                .await
                .map_err(std::io::Error::from)
                .and_then(|result| result),
                Err(error) => Err(error),
            }
        }
        Err(error) => Err(error),
    };
    let Ok(output) = output else {
        return ClaudeAuthStatus {
            authenticated: false,
            can_reauth: true,
            label: String::new(),
        };
    };
    if !output.status.success() {
        return ClaudeAuthStatus {
            authenticated: false,
            can_reauth: true,
            label: String::new(),
        };
    }

    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    let output = [trim(&stdout), trim(&stderr)]
        .into_iter()
        .filter(|output| !output.is_empty())
        .collect::<Vec<_>>()
        .join("\n");
    if let Some(status) = parse_claude_auth_status(&output)
        && status["loggedIn"] == true
    {
        return ClaudeAuthStatus {
            authenticated: true,
            can_reauth: status["authMethod"] != "api_key",
            label: status["email"].as_str().unwrap_or_default().to_owned(),
        };
    }
    ClaudeAuthStatus {
        authenticated: true,
        can_reauth: true,
        label: String::new(),
    }
}

#[cfg(all(test, unix))]
mod tests {
    use std::path::Path;

    use garcon_agents_common::test_support::assert_cli_probe_skipped;
    use garcon_cases::fixtures::write_executable;

    use super::*;

    #[tokio::test]
    async fn reads_only_the_configured_cli_and_short_circuits_environment_overrides() {
        let directory = tempfile::tempdir().unwrap();
        let binary = directory.path().join("fake-claude-auth");
        for (script, expected) in [
            (
                r#"printf '%s\n' '{"loggedIn":true,"authMethod":"claude.ai","email":"synthetic@example.invalid"}'"#,
                (true, true, "synthetic@example.invalid"),
            ),
            (
                r#"printf '%s\n' 'synthetic warning' '{"loggedIn":true,"authMethod":"api_key"}' >&2"#,
                (true, false, ""),
            ),
            ("printf '%s\n' 'synthetic non-JSON'", (true, true, "")),
            ("exit 1", (false, true, "")),
        ] {
            write_executable(
                &binary,
                format!(
                    "#!/bin/sh\n[ \"$1\" = auth ] && [ \"$2\" = status ] || exit 2\n{script}\n"
                ),
                0o700,
            )
            .unwrap();
            let status = get_claude_auth_status(binary.as_os_str(), None, None).await;
            assert_eq!(
                (
                    status.authenticated,
                    status.can_reauth,
                    status.label.as_str()
                ),
                expected
            );
        }

        let missing = directory.path().join("must-not-spawn");
        for (base, key) in [
            (Some("http://synthetic.invalid"), None),
            (None, Some("synthetic-key")),
        ] {
            let status = get_claude_auth_status(missing.as_os_str(), base, key).await;
            assert_eq!(
                (
                    status.authenticated,
                    status.can_reauth,
                    status.label.as_str()
                ),
                (true, false, "")
            );
        }
        let status = get_claude_auth_status(missing.as_os_str(), None, None).await;
        assert_eq!(
            (
                status.authenticated,
                status.can_reauth,
                status.label.as_str()
            ),
            (false, true, "")
        );
    }

    #[tokio::test]
    async fn missing_bare_claude_reports_signed_out_without_launching() {
        let binary = Path::new("garcon-claude-missing-b8e021");
        let status = assert_cli_probe_skipped(
            binary.as_os_str(),
            1,
            get_claude_auth_status(binary.as_os_str(), None, None),
        )
        .await;
        assert!(!status.authenticated);
        assert!(status.can_reauth);
        assert!(status.label.is_empty());
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn hung_auth_probe_is_bounded_and_reaped() {
        use tokio::{
            fs,
            time::{self, Instant, sleep, timeout},
        };
        let directory = tempfile::tempdir().unwrap();
        let binary = directory.path().join("fake-claude-auth");
        write_executable(
            &binary,
            "#!/bin/sh\nprintf '%s' \"$$\" > \"$0.pid\"\nexec /bin/sleep 30\n",
            0o700,
        )
        .unwrap();
        let pid_path = binary.with_extension("pid");
        let local = tokio::task::LocalSet::new();
        let auth = local.spawn_local(async move {
            get_claude_auth_status(binary.as_os_str(), None, None).await
        });
        local
            .run_until(async move {
                let pid = timeout(Duration::from_secs(3), async {
                    loop {
                        if let Ok(pid) = fs::read_to_string(&pid_path).await
                            && !pid.is_empty()
                        {
                            break pid;
                        }
                        sleep(Duration::from_millis(5)).await;
                    }
                })
                .await
                .unwrap();
                time::pause();
                time::advance(AUTH_STATUS_TIMEOUT).await;
                let status = auth.await.unwrap();
                time::resume();
                assert!(!status.authenticated);
                let deadline = Instant::now() + Duration::from_secs(3);
                while fs::try_exists(format!("/proc/{pid}")).await.unwrap() {
                    assert!(Instant::now() < deadline, "auth subprocess was not reaped");
                    sleep(Duration::from_millis(5)).await;
                }
            })
            .await;
    }
}
