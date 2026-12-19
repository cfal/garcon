use std::{
    collections::{BTreeMap, BTreeSet},
    net::SocketAddr,
};

use garcon_contract::workflows::{
    WorkflowBundle, WorkflowProgram, WorkflowSemanticsVersion, WorkflowTarget,
};
use garcon_stores::workflows::records::{
    PinnedBundle, Receipt, RunBudget, RunConsent, RunSnapshot, RunSource, RunTargets,
    StartRunRequest,
};
use serde_json::{Value, json};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
    task::LocalSet,
};

use super::workspace_write_shutdown::start_with_http_chats;
use crate::workflows::WorkflowRunService;

const REVIEW_LOOP: &str = r#"
writer = agent(name="write", prompt="Draft a synthetic note.")
review = user_decision(name="review", prompt="Approve the note.", choices=[{"id": "approved"}])
async def run(wf, inputs):
    draft = await wf.run(writer, { "topic": inputs["topic"] })
    await wf.ask(review, { "text": draft["text"] })
    return draft

workflow(name="Synthetic review", inputs={"topic": "text"}, run=run)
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
            let bundle = json!({"semanticsVersion": "garcon-workflows/3 monty-1.7.0", "entry": "main.py", "files": {"main.py": REVIEW_LOOP}});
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
                    .list_chat_ids()
                    .is_empty()
            );
            controller.shutdown().await.unwrap();
        })
        .await;
}

async fn start_sidebar_run(service: &WorkflowRunService) -> String {
    let bundle = WorkflowBundle {
        entry: "main.py".into(),
        semantics_version: WorkflowSemanticsVersion::Monty,
        files: BTreeMap::from([("main.py".into(), "value = 1".into())]),
    };
    let digest = bundle.digest();
    let run_id = "run-0123456789abcdef0123456789abcdef".to_owned();
    service
        .journal
        .start_run(StartRunRequest {
            receipt: Receipt {
                actor: "browser:local".into(),
                operation_id: "sidebar-http".into(),
                intent_digest: "sha256:sidebar-http".into(),
            },
            run_id: run_id.clone(),
            source: RunSource::Draft {
                bundle: PinnedBundle {
                    digest: digest.clone(),
                    bundle,
                },
            },
            snapshot: RunSnapshot {
                snapshot_version: 1,
                ticket_store_id: None,
                evaluator_version: WorkflowSemanticsVersion::Monty.as_str().into(),
                bundle_digest: digest,
                target: WorkflowTarget {
                    executor_id: "local".into(),
                    project_path: "/projects/synthetic".into(),
                    agent_id: "agent-a".into(),
                },
                name: "Synthetic sidebar".into(),
                inputs: BTreeMap::new(),
                inputs_digest: "sha256:sidebar-inputs".into(),
                program: WorkflowProgram {
                    name: "Synthetic sidebar".into(),
                    inputs: BTreeMap::new(),
                    actions: Vec::new(),
                },
                consent: RunConsent {
                    preview_digest: "sha256:sidebar-preview".into(),
                    bypass_confirmed: false,
                    confirmed_by: "browser:local".into(),
                    confirmed_username: None,
                    confirmed_at: "2025-01-02T00:00:00.000Z".into(),
                },
                targets: RunTargets {
                    executors: BTreeSet::new(),
                    api_providers: BTreeSet::new(),
                },
                budget: RunBudget {
                    launches: 1,
                    per_action: BTreeMap::new(),
                },
            },
        })
        .await
        .unwrap();
    run_id
}

#[tokio::test]
async fn sidebar_snapshot_is_served_without_mutating_workflow_state() {
    LocalSet::new()
        .run_until(async {
            let (_root, _, controller) = start_with_http_chats(&[]).await;
            let address = SocketAddr::from(([127, 0, 0, 1], controller.address.port()));
            let (status, empty) = exchange(address, "GET", "/runs/sidebar", None).await;
            assert_eq!(status, 200, "{empty}");
            assert_eq!(
                empty,
                json!({"revision": 0, "runs": [], "hasMoreTerminal": false})
            );
            let (status, rejected) =
                exchange(address, "GET", "/runs/sidebar?origin=manual", None).await;
            assert_eq!(status, 400, "{rejected}");
            assert_eq!(rejected["errorCode"], "WORKFLOW_VALIDATION_FAILED");
            let service = controller
                .resources
                .workflows
                .as_ref()
                .unwrap()
                .run_service()
                .unwrap();
            let run_id = start_sidebar_run(&service).await;
            let (status, before) = exchange(address, "GET", "/runs", None).await;
            assert_eq!(status, 200, "{before}");
            let revision = service.journal.revision();
            let (status, sidebar) = exchange(address, "GET", "/runs/sidebar", None).await;
            assert_eq!(status, 200, "{sidebar}");
            assert_eq!(sidebar["revision"].as_u64().unwrap(), revision);
            assert_eq!(sidebar["hasMoreTerminal"], false);
            let runs = sidebar["runs"].as_array().unwrap();
            assert_eq!(runs.len(), 1);
            let run = &runs[0];
            assert_eq!(run["runId"], run_id);
            assert_eq!(run["name"], "Synthetic sidebar");
            assert_eq!(run["status"], "running");
            assert_eq!(run["origin"], json!({"kind": "manual"}));
            assert!(run.get("definitionId").is_none());
            assert!(run["updatedAt"].as_str().unwrap().ends_with('Z'));
            assert_eq!(run["journalVersion"].as_u64().unwrap(), 0);
            assert_eq!(
                run["attention"],
                json!({
                    "running": 0,
                    "awaitingDecision": 0,
                    "failed": 0,
                    "unknown": 0,
                    "budgetLimited": 0
                })
            );
            assert_eq!(run["hasUnresolvedAttempts"], false);
            assert_eq!(run["links"], json!([]));
            assert_eq!(run["linksTruncated"], false);
            let (status, after) = exchange(address, "GET", "/runs", None).await;
            assert_eq!(status, 200, "{after}");
            assert_eq!(after, before);
            assert_eq!(service.journal.revision(), revision);
            controller.shutdown().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn sidebar_snapshot_is_unavailable_when_the_workflow_journal_cannot_open() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let workspace = root.path().join("workspace");
            std::fs::create_dir_all(&workspace).unwrap();
            crate::workspace_version::open_workspace(&workspace)
                .await
                .unwrap();
            std::fs::write(
                workspace.join("workflow-journal.sqlite"),
                b"not a workflow journal",
            )
            .unwrap();
            let mut config = super::config(root.path());
            config.auth_disabled = true;
            let controller = super::Controller::start_for_test(config).await.unwrap();
            let address = SocketAddr::from(([127, 0, 0, 1], controller.address.port()));
            let (status, body) = exchange(address, "GET", "/runs/sidebar", None).await;
            assert_eq!(status, 503, "{body}");
            assert_eq!(body["errorCode"], "WORKFLOW_STORAGE_UNAVAILABLE");
            controller.shutdown().await.unwrap();
        })
        .await;
}
