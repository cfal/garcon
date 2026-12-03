//! Ports `server/legacy/server-agents/amp/src/agents/amp/amp-auth.ts`.

use std::process::Stdio;

use garcon_agents_common::lifecycle::process_control::probe_executable;
use garcon_contract::agent_execution::{AgentAuthSource, AgentAuthStatus};
use garcon_js::trim;
use tokio::process::Command;

use crate::config::AmpConfig;

pub async fn get_amp_auth_status(config: &AmpConfig) -> AgentAuthStatus {
    let output = async {
        let executable = config.binary().ok()?;
        let path = std::env::var_os("PATH");
        let probe = probe_executable(&executable, path.as_deref(), || async {
            Command::new(&executable)
                .arg("usage")
                .stdin(Stdio::null())
                .kill_on_drop(true)
                .output()
                .await
        });
        probe.ok()?.await.ok()
    }
    .await;
    let output = output.filter(|output| output.status.success());
    let label = output
        .as_ref()
        .and_then(|output| {
            let text = String::from_utf8_lossy(&output.stdout);
            text.match_indices("Signed in as ")
                .find_map(|(index, prefix)| {
                    let rest = &text[index + prefix.len()..];
                    let end = rest
                        .find(|c: char| trim(c.encode_utf8(&mut [0; 4])).is_empty())
                        .unwrap_or(rest.len());
                    (end > 0).then(|| rest[..end].to_owned())
                })
        })
        .unwrap_or_else(|| "Amp".to_owned());
    let authenticated = output.is_some();
    AgentAuthStatus {
        authenticated,
        can_reauth: false,
        label,
        source: if authenticated {
            AgentAuthSource::Cli
        } else {
            AgentAuthSource::None
        },
        detail: None,
    }
}
