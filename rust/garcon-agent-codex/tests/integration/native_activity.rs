use std::{path::Path, rc::Rc};

use garcon_agent_codex::native_activity::create_codex_native_activity_probe;
use garcon_agents_common::native_session::path_native_session::{
    PathNativeSessionCodec, PathNativeSessionValue,
};
use garcon_interface::native_history::{
    AgentNativeActivity, AgentNativeActivityProbe, AgentNativeActivityResult,
};
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

#[tokio::test]
async fn native_activity_ignores_bookkeeping_but_does_not_invent_a_timestamp() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("rollout.jsonl");
    let codecs = Rc::new(PathNativeSessionCodec::new("codex"));
    let reference = codecs
        .encode(PathNativeSessionValue {
            path: path.to_str().map(str::to_owned),
            agent_session_id: Some("synthetic-session".into()),
            model_endpoint_id: None,
        })
        .unwrap();
    let probe = create_codex_native_activity_probe(codecs).unwrap();
    let relevant = r#"{"type":"response_item","timestamp":"2026-08-12T00:00:01.000Z","payload":{"type":"message","role":"assistant","content":[{"type":"output_text","text":"Synthetic answer."}]}}"#;
    let bookkeeping =
        r#"{"type":"turn_context","timestamp":"2026-08-12T00:00:02.000Z","payload":{}}"#;
    let undated =
        r#"{"type":"event_msg","payload":{"type":"user_message","message":"Synthetic prompt."}}"#;
    for (rows, missing_timestamp) in [
        (format!("{relevant}\n{bookkeeping}\n"), false),
        (format!("{relevant}\n{undated}\n{bookkeeping}\n"), true),
    ] {
        tokio::fs::write(&path, rows).await.unwrap();
        let native = probe
            .last_activity(reference.clone(), CancellationToken::new())
            .await
            .unwrap();
        if missing_timestamp {
            assert_eq!(native, AgentNativeActivityResult::Unavailable);
        } else {
            assert!(
                matches!(&native, AgentNativeActivityResult::Ready { value } if value.last_entry_at.as_deref() == Some("2026-08-12T00:00:01.000Z"))
            );
        }
        assert_matches_bun(&path, &native).await;
    }
}

async fn assert_matches_bun(path: &Path, native: &AgentNativeActivityResult) {
    let oracle = tokio::process::Command::new("bun")
        .arg(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/oracles/native-activity.ts"
        ))
        .arg(path)
        .output()
        .await
        .unwrap();
    assert!(
        oracle.status.success(),
        "{}",
        String::from_utf8_lossy(&oracle.stderr)
    );
    assert_eq!(serde_json::to_vec(native).unwrap(), oracle.stdout);
}

#[tokio::test]
async fn tlv5_l09_01_l09_02_a10_codex_uses_the_bounded_tail_and_only_its_creation_timestamp() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("rollout.jsonl");
    let codec = Rc::new(PathNativeSessionCodec::new("codex"));
    let reference = codec
        .encode(PathNativeSessionValue {
            path: path.to_str().map(str::to_owned),
            agent_session_id: Some("synthetic-session".into()),
            model_endpoint_id: None,
        })
        .unwrap();
    let probe = create_codex_native_activity_probe(codec).unwrap();
    let old = json!({
        "type": "event_msg", "timestamp": "2026-08-12T00:00:00Z",
        "payload": {"type": "user_message", "message": "Synthetic old input"},
    });
    let new = |timestamp: Option<Value>, content: &str| {
        let mut entry = json!({
            "type": "response_item",
            "payload": {"type": "message", "role": "assistant", "content": [
                {"type": "output_text", "text": content}
            ]},
        });
        if let Some(timestamp) = timestamp {
            entry["timestamp"] = timestamp;
        }
        entry
    };
    let padding = json!({"type":"turn_context", "payload": {"padding":"x".repeat(256 * 1024)}});
    let housekeeping =
        json!({"type":"turn_context", "timestamp":"2026-08-13T00:00:00Z", "payload": {}});
    let unavailable = AgentNativeActivityResult::Unavailable;
    let ready = AgentNativeActivityResult::Ready {
        value: AgentNativeActivity {
            last_entry_at: Some("2026-08-12T08:00:00.000Z".into()),
        },
    };
    let mut cases = vec![(
        vec![old.clone(), padding.clone(), housekeeping.clone()],
        unavailable.clone(),
    )];
    for text in [
        "Synthetic output",
        "Synthetic rewrite of the same native entry",
    ] {
        cases.push((
            vec![
                old.clone(),
                padding.clone(),
                new(Some(json!("2026-08-12T10:00:00+02:00")), text),
                housekeeping.clone(),
            ],
            ready.clone(),
        ));
    }
    for invalid in [
        None,
        Some(Value::Null),
        Some(json!(42)),
        Some(json!("not an instant")),
    ] {
        cases.push((
            vec![
                old.clone(),
                new(invalid, "Synthetic undatable output"),
                housekeeping.clone(),
            ],
            unavailable.clone(),
        ));
    }
    for (rows, expected) in cases {
        let text = rows
            .iter()
            .map(Value::to_string)
            .collect::<Vec<_>>()
            .join("\n");
        tokio::fs::write(&path, format!("{text}\n")).await.unwrap();
        let native = probe
            .last_activity(reference.clone(), CancellationToken::new())
            .await
            .unwrap();
        assert_eq!(native, expected);
        assert_matches_bun(&path, &native).await;
    }
}
