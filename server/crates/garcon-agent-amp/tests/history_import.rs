#![cfg(unix)]

use std::{path::PathBuf, rc::Rc};

use futures::TryStreamExt;
use garcon_agent_amp::AmpAgentIntegration;
use garcon_agents_common::direct::conformance_host::conformance_host;
use garcon_interface::{
    host::AgentEnvironmentReader,
    integration::{AgentIntegration, AgentIntegrationClass},
    native_history::{AgentHistoryImport, AgentHistoryImportRequest, AgentImportedTranscriptRow},
    resources::ExecutorResult,
    transcript::{AgentChatReference, AgentNativeSessionRef},
};
use garcon_js::json::Opaque;
use serde_json::{Value, json};
use tokio::{fs, task::LocalSet};

struct Environment(PathBuf);

impl AgentEnvironmentReader for Environment {
    fn get(&self, name: &str) -> ExecutorResult<Option<String>> {
        Ok((name == "AMP_BINARY").then(|| self.0.to_str().unwrap().into()))
    }
}

struct Fixture {
    root: tempfile::TempDir,
    integration: AgentIntegration,
}

impl Fixture {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let mut host = conformance_host("amp", root.path()).unwrap();
        host.environment = Rc::new(Environment(root.path().join("amp")));
        Self {
            root,
            integration: AmpAgentIntegration.create(host),
        }
    }

    fn put_executable(&self) {
        let script = br#"#!/bin/sh
case "$#" in
    0) exit 2 ;;
esac
for last do :; done
case "$last" in
    missing-thread) printf 'thread not found\n' >&2; exit 1 ;;
    malformed-thread) printf '{\n' ;;
    *) exec /bin/cat ./thread.json ;;
esac
"#;
        garcon_cases::fixtures::write_executable(&self.root.path().join("amp"), script, 0o700)
            .unwrap();
    }

    async fn set_export(&self, value: Value) {
        fs::write(self.root.path().join("thread.json"), value.to_string())
            .await
            .unwrap();
    }

    fn chat(&self, session: Option<&str>) -> AgentChatReference {
        AgentChatReference {
            chat_id: "fixture-chat".into(),
            agent_id: "amp".into(),
            agent_session_id: session.map(str::to_owned),
            project_path: self.root.path().to_str().unwrap().into(),
            model: String::new(),
            native_session: None,
            carry_over_revision: String::new(),
            native_seed_receipt: None,
            settings: self.integration.settings.defaults().unwrap(),
        }
    }

    fn native_chat(&self, id: &str) -> AgentChatReference {
        let mut chat = self.chat(Some(id));
        chat.native_session = Some(AgentNativeSessionRef {
            owner_id: "amp".into(),
            schema_version: 1,
            value: Opaque::from_value(json!({"path":format!("!amp:{id}"), "agentSessionId":id})),
        });
        chat
    }
}

async fn rows(
    importer: &dyn AgentHistoryImport,
    chat: &AgentChatReference,
) -> ExecutorResult<Vec<AgentImportedTranscriptRow>> {
    importer
        .load(
            AgentHistoryImportRequest {
                chat: chat.clone(),
                signal: Default::default(),
            },
            None,
        )
        .try_concat()
        .await
}

async fn verify_repair(
    fixture: &Fixture,
    importer: &dyn AgentHistoryImport,
    chat: &AgentChatReference,
) {
    let text = json!({"type":"text","text":"recognized assistant content"});
    for (role, content) in [
        ("user", json!([{"type":"text"}])),
        ("user", json!([{"type":""}])),
        ("assistant", json!([{"type":""}])),
        ("assistant", json!([text, {"type":""}])),
        ("assistant", json!([{"type":""}, text])),
    ] {
        fixture
            .set_export(json!({
                "created":"2026-08-16T00:00:00.000Z",
                "messages":[{"role":role,"messageId":1,"content":content}],
            }))
            .await;
        assert!(rows(importer, chat).await.is_err(), "{role}: {content}");
    }
    fixture
        .set_export(json!({
            "created":"2026-08-16T00:00:00.000Z", "messages":[
                {"role":"user","messageId":1,"content":[{"type":"future-housekeeping"}]},
                {"role":"assistant","messageId":2,"content":[{"type":"future-housekeeping"}]},
                {"role":"user","messageId":3,"content":[]},
                {"role":"assistant","messageId":4,"content":[]},
            ],
        }))
        .await;
    assert!(rows(importer, chat).await.unwrap().is_empty());
}

#[tokio::test]
async fn tlv5_adopt_07_amp_read_failure_unit_01_retries_the_same_source_after_a_provider_read_failure()
 {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new();
            let importer = fixture
                .integration
                .legacy_history_import
                .as_deref()
                .unwrap();
            assert!(
                rows(importer, &fixture.chat(None))
                    .await
                    .unwrap()
                    .is_empty()
            );
            let selected = fixture.chat(Some("repairable-thread"));
            assert!(rows(importer, &selected).await.is_err());

            fixture.put_executable();
            fixture.set_export(json!({"messages":[]})).await;
            assert!(rows(importer, &selected).await.unwrap().is_empty());
            fixture.integration.lifecycle.stop().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn tlv5_adopt_07_amp_unit_01_retries_the_same_source_after_invalid_content_parts() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new();
            fixture.put_executable();
            let importer = fixture
                .integration
                .legacy_history_import
                .as_deref()
                .unwrap();
            assert!(
                rows(importer, &fixture.chat(None))
                    .await
                    .unwrap()
                    .is_empty()
            );
            verify_repair(&fixture, importer, &fixture.chat(Some("repairable-thread"))).await;
            fixture.integration.lifecycle.stop().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn tlv5_adopt_08_amp_native_unit_01_distinguishes_valid_empty_native_history_from_selected_thread_failures()
 {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new();
            fixture.put_executable();
            fixture.set_export(json!({"messages":[]})).await;
            let importer = fixture
                .integration
                .native_history_import
                .as_deref()
                .unwrap();
            assert!(
                rows(importer, &fixture.native_chat("empty-thread"))
                    .await
                    .unwrap()
                    .is_empty()
            );
            for failure in ["missing-thread", "malformed-thread"] {
                assert!(rows(importer, &fixture.native_chat(failure)).await.is_err());
            }
            verify_repair(
                &fixture,
                importer,
                &fixture.native_chat("repairable-thread"),
            )
            .await;
            fixture.integration.lifecycle.stop().await.unwrap();
        })
        .await;
}
