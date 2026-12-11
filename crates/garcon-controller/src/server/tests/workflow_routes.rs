use std::net::SocketAddr;

use serde_json::{Value, json};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
    task::LocalSet,
};

use super::workspace_write_shutdown::start_with_http_chats;

const REVIEW_LOOP: &str = r#"
local writer = agent { id = "write", prompt = "Draft a synthetic note." }
local review = user_decision {
  id = "review", prompt = "Approve the note.",
  choices = { { id = "approved" } }
}
return workflow {
  name = "Synthetic review",
  inputs = { topic = "text" },
  run = function(wf, inputs)
    local draft = writer:run { topic = inputs.topic }
    review:ask { text = draft.text }
    return draft
  end
}
"#;

async fn exchange(
    address: SocketAddr,
    method: &str,
    path: &str,
    body: Option<&Value>,
) -> (u16, Value) {
    let mut stream = TcpStream::connect(address).await.unwrap();
    let body = body.map(Value::to_string).unwrap_or_default();
    stream
        .write_all(
            format!(
                "{method} /fixture/api/v1/workflows{path} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
                body.len()
            )
            .as_bytes(),
        )
        .await
        .unwrap();
    let mut response = String::new();
    stream.read_to_string(&mut response).await.unwrap();
    let status = response[9..12].parse().unwrap();
    let (_, payload) = response.split_once("\r\n\r\n").unwrap();
    (
        status,
        garcon_js::json::from_str(payload).unwrap_or(Value::Null),
    )
}

#[tokio::test]
async fn simulation_through_the_composed_server_has_no_live_effect() {
    LocalSet::new()
        .run_until(async {
            let (_root, _, controller) = start_with_http_chats(&[]).await;
            let address = SocketAddr::from(([127, 0, 0, 1], controller.address.port()));
            let bundle = json!({"entry": "main.lua", "files": {"main.lua": REVIEW_LOOP}});
            let (status, validated) = exchange(
                address,
                "POST",
                "/validate",
                Some(&json!({"draftRevision": 1, "bundle": bundle})),
            )
            .await;
            assert_eq!(status, 200, "{validated}");
            assert_eq!(validated["draftRevision"], 1);
            let (status, simulated) = exchange(
                address,
                "POST",
                "/simulate",
                Some(&json!({
                    "draftRevision": 2,
                    "bundle": bundle,
                    "inputs": {"topic": "synthetic"},
                    "scenario": [
                        {"branchPath": [], "actionId": "write", "occurrence": 1,
                         "observation": {"agent": {"text": "draft"}}},
                        {"branchPath": [], "actionId": "review", "occurrence": 1,
                         "observation": {"decision": {"choice": "approved", "fields": {}}}}
                    ],
                    "limits": {"maxOperations": 20}
                })),
            )
            .await;
            assert_eq!(status, 200, "{simulated}");
            assert_eq!(simulated["kind"], "simulation");
            let (status, runs) = exchange(address, "GET", "/runs", None).await;
            assert_eq!(status, 200, "{runs}");
            assert_eq!(runs["runs"], json!([]));
            assert!(
                controller
                    .resources
                    .chats
                    .as_ref()
                    .unwrap()
                    .registry()
                    .list_all_chats()
                    .is_empty()
            );
            controller.shutdown().await.unwrap();
        })
        .await;
}
