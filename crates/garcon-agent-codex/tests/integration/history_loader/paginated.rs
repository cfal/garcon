use std::rc::Rc;

use futures::FutureExt;
use garcon_agent_codex::app_server::{
    cli::{CodexCommandSource, ResolvedCodexCli},
    client::{CodexAppServerClient, CodexAppServerClientOptions},
    paginated_history_source::PaginatedCodexHistorySource,
};
use garcon_cases::fixtures::write_executable;
use garcon_interface::{
    errors::AgentIntegrationError, native_message_source::get_native_message_revision_source,
};
use serde_json::{Value, json};
use tokio::{fs, task::LocalSet};
use tokio_util::sync::CancellationToken;

const ORACLES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/oracles");

#[tokio::test]
async fn pagination_and_rollout_evidence_match_bun_for_order_and_failures() {
    LocalSet::new().run_until(async {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        let binary = root.join("fake-codex");
        let fixture = format!("{ORACLES}/paginated-history-fixture.ts").replace('\'', "'\\''");
        write_executable(&binary, format!("#!/bin/sh\nexec bun '{fixture}' \"$@\"\n"), 0o755).unwrap();
        let rollout = root.join("rollout.jsonl");
        let evidence = [
            json!({"type":"AgentMessage","id":"first"}),
            json!({"type":"UserMessage","id":"requested","client_id":"synthetic-request","content":[{"type":"text","text":"Steered request."}]}),
            json!({"type":"AgentMessage","id":"last"}),
        ].into_iter().map(|item| format!("{}\n", json!({
            "type":"event_msg", "timestamp":"2026-01-02T03:04:05.000Z",
            "payload":{"type":"item_completed","turn_id":"turn","item":item}
        }))).collect::<String>();
        fs::write(&rollout, evidence).await.unwrap();
        for mode in ["valid", "ambiguous", "repeated-cursor", "orphan", "missing-lineage", "cyclic-lineage"] {
            let actual_trace = root.join(format!("{mode}.rust.jsonl"));
            let create_client = {
                let binary = binary.to_str().unwrap().to_owned();
                let trace = actual_trace.to_str().unwrap().to_owned();
                Rc::new(move || {
                    let binary = binary.clone();
                    let mut options = CodexAppServerClientOptions::new(Rc::new(move |_| {
                        let command = binary.clone();
                        async move { Ok(ResolvedCodexCli { command, source: CodexCommandSource::Path }) }.boxed_local()
                    }));
                    options.env.insert("SYNTHETIC_CODEX_TRACE".into(), trace.clone());
                    options.env.insert("SYNTHETIC_CODEX_MODE".into(), mode.into());
                    Ok(CodexAppServerClient::new(options))
                })
            };
            let source = PaginatedCodexHistorySource {
                native_path: rollout.to_str().unwrap().into(), thread_id: "thread".into(),
                created_at: "2026-01-01T00:00:00.000Z".into(),
                create_client,
            };
            let loaded = source.load(&CancellationToken::new()).await;
            let actual = match loaded {
                Ok(messages) => {
                    let messages = messages.iter().map(|message| json!({
                        "message":message.value, "source":get_native_message_revision_source(message),
                    })).collect::<Vec<_>>();
                    assert_eq!(mode, "valid");
                    assert_eq!(messages[1]["message"]["metadata"]["upstreamRequestId"], "synthetic-request");
                    json!({"messages":messages})
                }
                Err(error) => {
                    assert_ne!(mode, "valid", "{error}");
                    let error = error.downcast_ref::<AgentIntegrationError>().unwrap();
                    json!({"error":error.to_string(),"code":error.code.as_str(),"retryable":error.retryable,"details":error.details})
                }
            };
            let expected = if mode == "valid" {
                include_str!("../../fixtures/paginated-history.json").trim_end()
            } else {
                r#"{"error":"Codex paginated history is unavailable","code":"TRANSCRIPT_UNAVAILABLE","retryable":true,"details":{"operation":"load-paginated-history","provider":"codex","reason":"provider-error"}}"#
            };
            assert_eq!(serde_json::to_string(&actual).unwrap(), expected, "{mode}");
            let trace = fs::read_to_string(actual_trace).await.unwrap();
            let paged: Vec<_> = trace.lines().filter(|line| {
                let row: Value = garcon_js::json::parse(line).unwrap();
                matches!(row["method"].as_str(), Some("thread/items/list" | "thread/turns/list"))
            }).collect();
            let expected_trace = if mode == "repeated-cursor" {
                include_str!("../../fixtures/paginated-history-repeated-cursor.jsonl")
            } else {
                include_str!("../../fixtures/paginated-history-requests.jsonl")
            };
            assert_eq!(paged, expected_trace.lines().collect::<Vec<_>>(), "{mode}");
        }
    }).await;
}
