//! The worker's provider roster. Ports `server/legacy/server/runtime/agents/default-agent-integrations.ts`.

use garcon_agent_claude::ClaudeAgentIntegration;
use garcon_agent_direct_anthropic_compatible::DirectAnthropicCompatibleIntegration;
use garcon_agent_direct_openai_compatible::DirectOpenAiCompatibleIntegration;
use garcon_agent_direct_openai_responses_compatible::DirectOpenAiResponsesCompatibleIntegration;
use garcon_agent_opencode::OpenCodeAgentIntegration;
use garcon_interface::integration::AgentIntegrationClass;

pub(crate) fn default_agent_integrations() -> Vec<&'static dyn AgentIntegrationClass> {
    // Original order: Claude, Codex, Direct Responses, Direct Chat, Direct Anthropic,
    // OpenCode, Amp, Cursor, Antigravity, Factory, Pi, Shell (Linux and macOS only).
    vec![
        // Claude
        &ClaudeAgentIntegration,
        // Codex
        &garcon_agent_codex::CodexAgentIntegration,
        &DirectOpenAiResponsesCompatibleIntegration,
        &DirectOpenAiCompatibleIntegration,
        &DirectAnthropicCompatibleIntegration,
        &OpenCodeAgentIntegration,
        // Amp
        &garcon_agent_amp::AmpAgentIntegration,
        // Cursor
        &garcon_agent_cursor::CursorAgentIntegration,
        // Antigravity
        &garcon_agent_antigravity::AntigravityAgentIntegration,
        // Factory
        &garcon_agent_factory::FactoryAgentIntegration,
        // Pi
        &garcon_agent_pi::PiAgentIntegration,
        // Shell (Linux and macOS only)
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        &garcon_agent_shell::ShellIntegration,
    ]
}

#[cfg(test)]
mod tests {
    use std::{path::Path, process::Command, rc::Rc};

    use garcon_interface::native_history::{AgentNativeActivity, AgentNativeActivityResult};
    use garcon_interface::testing::{
        AgentIntegrationConformanceOptions, run_agent_integration_conformance,
    };
    use garcon_interface::transcript::AgentNativeSessionRef;
    use garcon_link::rpc_protocol::{IntegrationManifest, NULLABLE_AGENT_FACETS};
    use garcon_runtime::agents::integration_host::{
        IntegrationHostFactory, IntegrationHostFactoryOptions,
    };
    use garcon_runtime::agents::integration_registry::IntegrationRegistry;
    use serde::Deserialize;
    use serde_json::{Value, json};
    use tokio_util::sync::CancellationToken;

    use super::*;

    const ORIGINAL_ORDER: &[&str] = &[
        "claude",
        "codex",
        "direct-openai-responses-compatible",
        "direct-openai-compatible",
        "direct-anthropic-compatible",
        "opencode",
        "amp",
        "cursor",
        "antigravity",
        "factory",
        "pi",
        "shell",
    ];

    #[derive(Deserialize)]
    struct Metadata {
        packages: Vec<Package>,
    }

    #[derive(Deserialize)]
    struct Package {
        name: String,
        dependencies: Vec<Dependency>,
    }

    #[derive(Deserialize)]
    struct Dependency {
        name: String,
        kind: Option<String>,
    }

    fn expected_roster() -> Vec<String> {
        let metadata = Command::new(env!("CARGO"))
            .current_dir(env!("CARGO_MANIFEST_DIR"))
            .args(["metadata", "--format-version", "1", "--locked", "--no-deps"])
            .output()
            .unwrap();
        assert!(
            metadata.status.success(),
            "{}",
            String::from_utf8_lossy(&metadata.stderr)
        );
        let metadata: Metadata = garcon_js::json::from_slice(&metadata.stdout).unwrap();
        let executor = metadata
            .packages
            .into_iter()
            .find(|package| package.name == "garcon-executor")
            .unwrap();
        let mut ids = executor
            .dependencies
            .into_iter()
            .filter(|dependency| dependency.kind.is_none())
            .filter_map(|dependency| {
                dependency
                    .name
                    .strip_prefix("garcon-agent-")
                    .map(str::to_owned)
            })
            .filter(|id| id != "shell" || cfg!(any(target_os = "linux", target_os = "macos")))
            .collect::<Vec<_>>();
        ids.sort_by_key(|id| {
            ORIGINAL_ORDER
                .iter()
                .position(|&known| known == id)
                .unwrap_or_else(|| {
                    panic!("{id} has no position in the original integration roster")
                })
        });
        ids
    }

    #[test]
    fn linked_integration_crates_are_registered_in_original_order() {
        let classes = default_agent_integrations();
        let actual: Vec<_> = classes.iter().map(|class| class.integration_id()).collect();
        assert_eq!(actual, expected_roster());
    }

    fn fixture_registry(root: &Path) -> IntegrationRegistry {
        let host = IntegrationHostFactory::new(IntegrationHostFactoryOptions {
            workspace_dir: root.to_str().unwrap().into(),
            executor_id: Some("local".into()),
            instance_id: Some("synthetic-executor".into()),
            resolve_credential: Rc::new(|_| {
                Box::pin(async { Err("unexpected credential resolution".into()) })
            }),
            read_environment: Some(Rc::new(|_| None)),
            logger_factory: None,
        });
        IntegrationRegistry::from_classes(&default_agent_integrations(), &host).unwrap()
    }

    #[tokio::test]
    async fn tlv5_l09_01_l09_02_a10_factory_and_pi_probe_only_the_latest_relevant_tail_entry() {
        tokio::task::LocalSet::new()
            .run_until(async {
                let root = tempfile::tempdir().unwrap();
                let registry = fixture_registry(root.path());
                for id in ["factory", "pi"] {
                    let integration = registry.require(id).unwrap();
                    let probe = integration.native_activity.as_ref().unwrap();
                    let path = root.path().join(format!("{id}.jsonl"));
                    let reference = AgentNativeSessionRef {
                        owner_id: id.into(),
                        schema_version: 1,
                        value: json!({"path": path, "agentSessionId": "synthetic-session"}).into(),
                    };
                    let message = |timestamp: Option<Value>, text: &str| {
                        let mut row = json!({
                            "type": "message",
                            "message": {"role": "assistant", "content": [{"type": "text", "text": text}]},
                        });
                        if let Some(timestamp) = timestamp {
                            row["timestamp"] = timestamp;
                        }
                        row
                    };
                    let later = json!("2026-08-13T00:00:00Z");
                    let prior = message(Some(later.clone()), "Synthetic prior row");
                    let housekeeping = if id == "factory" {
                        let mut hidden = message(Some(later.clone()), "Synthetic internal row");
                        hidden["visibility"] = json!("llm_only");
                        hidden
                    } else {
                        json!({"type":"session", "timestamp":later})
                    };
                    let padding = json!({"type":"metadata", "padding":"x".repeat(256 * 1024)});
                    let unavailable = AgentNativeActivityResult::Unavailable;
                    let ready = |at: Option<&str>| AgentNativeActivityResult::Ready {
                        value: AgentNativeActivity {
                            last_entry_at: at.map(str::to_owned),
                        },
                    };
                    let expected_at = ready(Some("2026-08-12T08:00:00.000Z"));
                    let mut cases = vec![
                        ("housekeeping only", vec![housekeeping.clone()], ready(None)),
                        (
                            "prior row beyond default tail",
                            vec![prior.clone(), padding.clone(), housekeeping.clone()],
                            unavailable.clone(),
                        ),
                    ];
                    for text in ["Synthetic answer", "Synthetic rewrite"] {
                        cases.push((
                            text,
                            vec![
                                padding.clone(),
                                prior.clone(),
                                message(Some(json!("2026-08-12T10:00:00+02:00")), text),
                                housekeeping.clone(),
                            ],
                            expected_at.clone(),
                        ));
                    }
                    for (name, timestamp, expected) in [
                        ("absent time", None, unavailable.clone()),
                        ("null time", Some(Value::Null), unavailable.clone()),
                        ("invalid time", Some(json!("not an instant")), unavailable.clone()),
                        (
                            "epoch milliseconds",
                            Some(json!(1000)),
                            if id == "factory" {
                                ready(Some("1970-01-01T00:00:01.000Z"))
                            } else {
                                unavailable
                            },
                        ),
                    ] {
                        cases.push((
                            name,
                            vec![prior.clone(), message(timestamp, "Synthetic answer"), housekeeping.clone()],
                            expected,
                        ));
                    }
                    for (name, rows, expected) in cases {
                        let text = rows.iter().map(Value::to_string).collect::<Vec<_>>().join("\n");
                        tokio::fs::write(&path, format!("{text}\n")).await.unwrap();
                        let native = probe
                            .last_activity(reference.clone(), CancellationToken::new())
                            .await
                            .unwrap();
                        assert_eq!(native, expected, "{id}: {name}");
                        let original = tokio::process::Command::new("bun")
                            .arg(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/oracles/native-activity.ts"))
                            .arg(id)
                            .arg(&path)
                            .output()
                            .await
                            .unwrap();
                        assert!(original.status.success(), "{}", String::from_utf8_lossy(&original.stderr));
                        let original: AgentNativeActivityResult =
                            garcon_js::json::from_slice(&original.stdout).unwrap();
                        assert_eq!(native, original, "{id}: {name}");
                    }
                }
            })
            .await;
    }

    #[tokio::test]
    async fn registered_integrations_match_the_manifest_and_conform() {
        tokio::task::LocalSet::new()
            .run_until(async {
                let root = tempfile::tempdir().unwrap();
                let registry = fixture_registry(root.path());
                let classes = default_agent_integrations();
                assert_eq!(registry.list().len(), classes.len());
                for class in classes {
                    let integration = registry.require(class.integration_id()).unwrap();
                    let history_facets = match class.integration_id() {
                        "direct-openai-responses-compatible"
                        | "direct-openai-compatible"
                        | "direct-anthropic-compatible"
                        | "shell" => (false, true, true),
                        "antigravity" => (false, false, true),
                        "claude" | "codex" | "opencode" | "amp" | "cursor" | "factory" | "pi" => {
                            (true, true, true)
                        }
                        id => panic!("Unclassified history facets for {id}"),
                    };
                    assert_eq!(
                        (
                            integration.legacy_history_import.is_some(),
                            integration.native_history_import.is_some(),
                            integration.native_sessions.is_some(),
                        ),
                        history_facets,
                        "history facets for {}",
                        class.integration_id()
                    );
                    let manifest = IntegrationManifest::from_integration(&integration).unwrap();
                    assert_eq!(manifest.descriptor.id, class.integration_id());
                    assert_eq!(manifest.scope.integration_id, class.integration_id());
                    assert_eq!(
                        manifest
                            .capabilities
                            .keys()
                            .map(String::as_str)
                            .collect::<Vec<_>>(),
                        NULLABLE_AGENT_FACETS
                    );
                    run_agent_integration_conformance(AgentIntegrationConformanceOptions {
                        integration_id: class.integration_id(),
                        api_version: class.api_version(),
                        integration: integration.as_ref(),
                    })
                    .await
                    .unwrap();
                }
            })
            .await;
    }
}
