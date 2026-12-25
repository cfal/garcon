use std::{
    collections::{BTreeMap, BTreeSet},
    net::SocketAddr,
};

use garcon_contract::workflows::{
    WorkflowBundle, WorkflowProgram, WorkflowSemanticsVersion, WorkflowTarget,
};
use garcon_stores::workflows::{
    errors::WorkflowStoreErrorKind,
    records::{
        PinnedBundle, PublishRequest, Receipt, RunBudget, RunConsent, RunSnapshot, RunSource,
        RunTargets, StartRunRequest,
    },
    store::WORKFLOW_DATABASE_FILE,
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
async def run(wf, inputs):
    draft = await wf.start_chat_blocking("Draft a synthetic note about " + inputs["topic"], name="write")
    await wf.ask("Approve the note: " + draft["text"], name="review", choices=[{"id": "approved"}])
    return draft["text"]

workflow(name="Synthetic review", inputs={"topic": "text"}, run=run)
"#;

async fn exchange(
    address: SocketAddr,
    method: &str,
    path: &str,
    body: Option<&Value>,
) -> (u16, Value) {
    exchange_path(
        address,
        method,
        &format!("/fixture/api/v1/workflows{path}"),
        body,
    )
    .await
}

async fn exchange_path(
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
                "{method} {path} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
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
            let bundle = json!({"semanticsVersion": WorkflowSemanticsVersion::Monty, "entry": "main.py", "files": {"main.py": REVIEW_LOOP}});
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
            assert_eq!(simulated["status"], "completed", "{simulated}");
            assert_eq!(simulated["result"], "draft");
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

#[tokio::test]
async fn a_saved_run_can_choose_its_project_after_launch_and_restart() {
    LocalSet::new()
        .run_until(async {
            let (root, _, controller) = start_with_http_chats(&[]).await;
            let address = SocketAddr::from(([127, 0, 0, 1], controller.address.port()));
            let source = r#"
async def run(wf, inputs):
    answer = await wf.ask("Choose a reviewer and a project", name="pick", fields={"reviewer": "model", "project": "project"})
    result = await wf.start_chat_blocking("Review the synthetic change.", name="review", model=answer["reviewer"], project=answer["project"])
    return result["text"]

workflow(name="Synthetic first question", run=run)
"#;
            let publish = json!({
                "requestId":"publish-question", "definitionId":"question", "name":"Synthetic first question",
                "bundle":{"semanticsVersion": WorkflowSemanticsVersion::Monty, "entry":"main.py", "files":{"main.py":source}}
            });
            let (status, saved) = exchange(address, "POST", "/definitions/publish", Some(&publish)).await;
            assert_eq!(status, 200, "{saved}");
            let mut launch = json!({
                "source":{"published":{"definitionId":saved["definitionId"],"revision":saved["revision"]}},
                "target":{"executorId":"local","projectPath":"","agentId":""},
                "inputs":{}, "budget":{}
            });
            let (status, preview) = exchange(address, "POST", "/preview", Some(&launch)).await;
            assert_eq!(status, 200, "{preview}");
            launch["requestId"] = json!("start-question");
            launch["confirmBypass"] = json!(false);
            launch["previewDigest"] = preview["previewDigest"].clone();
            let (status, started) = exchange(address, "POST", "/runs", Some(&launch)).await;
            assert_eq!(status, 200, "{started}");
            let id = garcon_contract::chat_id::ChatId::parse_str(started["run"]["runId"].as_str().unwrap()).unwrap();
            let detail_path = format!("/runs/detail?runId={id}");
            tokio::time::timeout(std::time::Duration::from_secs(10), async {
                loop {
                    let (status, detail) = exchange(address, "GET", &detail_path, None).await;
                    assert_eq!(status, 200, "{detail}");
                    if detail["pending"][0]["actionId"] == "pick" {
                        break;
                    }
                    assert_eq!(detail["run"]["status"], "running", "{detail}");
                    tokio::time::sleep(std::time::Duration::from_millis(20)).await;
                }
            }).await.unwrap();
            assert_eq!(controller.chats().registry().snapshot().workflow_runs[&id].project_path, "");
            controller.shutdown().await.unwrap();

            let mut config = super::config(root.path());
            config.auth_disabled = true;
            let controller = super::Controller::start_for_test(config).await.unwrap();
            let address = SocketAddr::from(([127, 0, 0, 1], controller.address.port()));
            let (status, replayed) = exchange(address, "POST", "/runs", Some(&launch)).await;
            assert_eq!(status, 200, "{replayed}");
            assert_eq!(replayed["run"]["runId"], id.as_str());
            let (status, detail) = exchange(address, "GET", &detail_path, None).await;
            assert_eq!(status, 200, "{detail}");
            assert_eq!(detail["pending"][0]["actionId"], "pick", "{detail}");
            let registry = controller.chats().registry().snapshot();
            assert_eq!(registry.workflow_runs.len(), 1);
            assert_eq!(registry.workflow_runs[&id].project_path, "");
            assert_eq!(registry.workflow_runs[&id].executor_id, "");
            controller.chats().registry().remove_workflow_run(&id).await.unwrap();
            controller.shutdown().await.unwrap();

            let mut config = super::config(root.path());
            config.auth_disabled = true;
            let controller = super::Controller::start_for_test(config).await.unwrap();
            let repaired = controller.chats().registry().snapshot();
            assert_eq!(repaired.workflow_runs.len(), 1);
            assert_eq!(repaired.workflow_runs[&id], registry.workflow_runs[&id]);
            controller.shutdown().await.unwrap();
        })
        .await;
}

async fn start_sidebar_run(service: &WorkflowRunService) -> String {
    start_sidebar_run_with_id(service, "1783725900000123").await
}

async fn start_sidebar_run_with_id(service: &WorkflowRunService, id: &str) -> String {
    service
        .journal
        .start_run(
            garcon_contract::workflows::WorkflowRunOrigin::Manual,
            sidebar_start(id),
        )
        .await
        .unwrap();
    id.to_owned()
}

pub(super) fn sidebar_start(id: &str) -> StartRunRequest {
    let bundle = WorkflowBundle {
        run_defaults: None,
        entry: "main.py".into(),
        semantics_version: WorkflowSemanticsVersion::Monty,
        files: BTreeMap::from([("main.py".into(), "value = 1".into())]),
    };
    let digest = bundle.digest();
    StartRunRequest {
        receipt: Receipt {
            actor: "browser:local".into(),
            operation_id: format!("sidebar-http-{id}"),
            intent_digest: format!("sha256:sidebar-http-{id}"),
        },
        run_id: id.to_owned(),
        source: RunSource::Unsaved {
            bundle: Box::new(PinnedBundle {
                digest: digest.clone(),
                bundle,
            }),
        },
        snapshot: RunSnapshot {
            snapshot_version: 1,
            chat_rights: None,
            ticket_store_id: None,
            evaluator_version: WorkflowSemanticsVersion::Monty.as_str().into(),
            bundle_digest: digest,
            target: WorkflowTarget {
                permission_mode: None,
                script_permissions: None,
                model_spec: None,
                project_spec: None,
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
                selections: Vec::new(),
                executors: BTreeSet::new(),
                api_providers: BTreeSet::new(),
            },
            budget: RunBudget {
                launches: 1,
                per_action: BTreeMap::new(),
            },
        },
    }
}

#[tokio::test]
async fn deleting_a_starting_chat_keeps_the_run_and_its_historical_origin() {
    LocalSet::new()
        .run_until(async {
            let (_root, _, controller) = start_with_http_chats(&[FIRST_CHAT]).await;
            let address = address_of(&controller);
            let service = controller
                .resources
                .workflows
                .as_ref()
                .unwrap()
                .run_service()
                .unwrap();
            let parent = garcon_contract::chat_id::ChatId::parse_str(FIRST_CHAT).unwrap();
            service
                .start_registered(sidebar_start(SECOND_RUN), Some(parent))
                .await
                .unwrap();
            let origin = json!({"kind":"chat","chatId":FIRST_CHAT});
            let (status, list) = exchange_path(address, "GET", CHATS_PATH, None).await;
            assert_eq!(status, 200, "{list}");
            assert_eq!(list["workflowRuns"][0]["parentChatId"], FIRST_CHAT);
            let (status, body) = exchange_path(
                address,
                "DELETE",
                CHATS_PATH,
                Some(&json!({"chatId":FIRST_CHAT})),
            )
            .await;
            assert_eq!(status, 200, "{body}");
            let (status, list) = exchange_path(address, "GET", CHATS_PATH, None).await;
            assert_eq!(status, 200, "{list}");
            assert_eq!(list["sidebarOrder"], json!([SECOND_RUN]));
            assert!(list["workflowRuns"][0].get("parentChatId").is_none());
            assert_eq!(list["workflowRuns"][0]["origin"], origin);
            let (status, filtered) = exchange(address, "GET", "/runs?origin=chat", None).await;
            assert_eq!(status, 200, "{filtered}");
            assert_eq!(filtered["runs"][0]["origin"], origin);
            controller.shutdown().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn chat_list_serves_workflow_summaries_without_mutating_workflow_state() {
    LocalSet::new()
        .run_until(async {
            let (_root, _, controller) = start_with_http_chats(&[]).await;
            let address = SocketAddr::from(([127, 0, 0, 1], controller.address.port()));
            let (status, empty) =
                exchange_path(address, "GET", "/fixture/api/v1/chats", None).await;
            assert_eq!(status, 200, "{empty}");
            assert_eq!(empty["sessions"], json!([]));
            assert_eq!(empty["total"], 0);
            assert_eq!(empty["lastSelectedChatId"], Value::Null);
            assert_eq!(empty["workflowRuns"], json!([]));
            assert_eq!(empty["workflowRunsAvailable"], true);
            assert_eq!(empty["sidebarOrder"], json!([]));
            for legacy in ["revision", "runs", "runIds", "orders", "hasMoreTerminal"] {
                assert!(empty.get(legacy).is_none(), "{legacy}");
            }
            let (status, _) = exchange(address, "GET", "/runs/sidebar", None).await;
            assert_eq!(status, 404);
            let (service, run_id) = owned_branch(&controller, &[]).await;
            let (status, before) = exchange(address, "GET", "/runs", None).await;
            assert_eq!(status, 200, "{before}");
            let revision = service.journal.revision();
            let (status, sidebar) =
                exchange_path(address, "GET", "/fixture/api/v1/chats", None).await;
            assert_eq!(status, 200, "{sidebar}");
            assert_eq!(sidebar["sidebarOrder"], json!([run_id]));
            assert_eq!(sidebar["workflowRunsAvailable"], true);
            assert_eq!(sidebar["total"], 0);
            let runs = sidebar["workflowRuns"].as_array().unwrap();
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
            assert_eq!(run["projectPath"], "/projects/synthetic");
            assert_eq!(run["executorId"], "local");
            let (status, after) = exchange(address, "GET", "/runs", None).await;
            assert_eq!(status, 200, "{after}");
            assert_eq!(after, before);
            assert_eq!(service.journal.revision(), revision);
            controller.shutdown().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn chat_list_keeps_chats_while_workflow_storage_is_unreadable() {
    LocalSet::new()
        .run_until(async {
            let (root, controller, before) = seed_interleaved_sidebar().await;
            controller.shutdown().await.unwrap();
            let store = workspace_file(root.path(), WORKFLOW_DATABASE_FILE);
            let saved = root.path().join("saved-workflows.sqlite");
            std::fs::copy(&store, &saved).unwrap();
            std::fs::write(&store, b"not a workflow journal").unwrap();
            let controller = start_seeded(root.path()).await;
            expect_chats_without_runs(
                address_of(&controller),
                &before,
                "WORKFLOW_STORAGE_UNAVAILABLE",
            )
            .await;
            assert_eq!(std::fs::read(&store).unwrap(), b"not a workflow journal");
            controller.shutdown().await.unwrap();

            std::fs::copy(&saved, &store).unwrap();
            let controller = start_seeded(root.path()).await;
            expect_runs_restored(address_of(&controller), &before).await;
            controller.shutdown().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn chat_list_keeps_chats_while_the_workflow_schema_is_incompatible() {
    LocalSet::new()
        .run_until(async {
            let (root, controller, before) = seed_interleaved_sidebar().await;
            controller.shutdown().await.unwrap();
            set_evaluator_version(root.path(), "synthetic-future-evaluator");
            let controller = start_seeded(root.path()).await;
            expect_chats_without_runs(
                address_of(&controller),
                &before,
                "WORKFLOW_SCHEMA_INCOMPATIBLE",
            )
            .await;
            controller.shutdown().await.unwrap();

            set_evaluator_version(root.path(), WorkflowSemanticsVersion::Monty.as_str());
            let controller = start_seeded(root.path()).await;
            expect_runs_restored(address_of(&controller), &before).await;
            controller.shutdown().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn chat_list_keeps_chats_after_a_storage_fault_and_the_deletion_names_storage() {
    LocalSet::new()
        .run_until(async {
            let (root, controller, before) = seed_interleaved_sidebar().await;
            let address = address_of(&controller);
            let runs = run_ids(&before);
            let first = runs[0];
            let detail = |run: &str| format!("/runs/detail?runId={run}");
            let (status, opened) = exchange(address, "GET", &detail(first), None).await;
            assert_eq!(status, 200, "{opened}");
            let store = workspace_file(root.path(), WORKFLOW_DATABASE_FILE);
            let reader = rusqlite::Connection::open(store).unwrap();
            let lock = reader.unchecked_transaction().unwrap();
            let singleton = lock.query_row("SELECT count(*) FROM workflow_meta", [], |row| {
                row.get::<_, i64>(0)
            });
            assert_eq!(singleton.unwrap(), 1);
            let service = controller
                .resources
                .workflows
                .as_ref()
                .unwrap()
                .run_service()
                .unwrap();
            let bundle = WorkflowBundle {
                run_defaults: None,
                entry: "main.py".into(),
                semantics_version: WorkflowSemanticsVersion::Monty,
                files: BTreeMap::from([("main.py".into(), "value = 1".into())]),
            };
            let digest = bundle.digest();
            let error = service
                .journal
                .publish(PublishRequest {
                    receipt: Receipt {
                        actor: "browser:local".into(),
                        operation_id: "sidebar-lock-save".into(),
                        intent_digest: digest.clone(),
                    },
                    definition_id: "synthetic-lock-definition".into(),
                    name: "Synthetic locked definition".into(),
                    expected_head: None,
                    bundle: PinnedBundle { digest, bundle },
                })
                .await
                .unwrap_err();
            assert_eq!(error.kind, WorkflowStoreErrorKind::Unavailable);
            drop(lock);
            drop(reader);

            expect_chats_without_runs(address, &before, "WORKFLOW_STORAGE_UNAVAILABLE").await;
            controller.shutdown().await.unwrap();

            let controller = start_seeded(root.path()).await;
            expect_runs_restored(address_of(&controller), &before).await;
            controller.shutdown().await.unwrap();
        })
        .await;
}

const CHATS_PATH: &str = "/fixture/api/v1/chats";
const FIRST_CHAT: &str = "1783725900000456";
const SECOND_CHAT: &str = "1783725900000457";
const SECOND_RUN: &str = "1783725900000124";

fn address_of(controller: &super::Controller) -> SocketAddr {
    SocketAddr::from(([127, 0, 0, 1], controller.address.port()))
}

fn workspace_file(root: &std::path::Path, name: impl AsRef<std::path::Path>) -> std::path::PathBuf {
    root.join("workspace").join(name)
}

fn run_ids(list: &Value) -> Vec<&str> {
    list["workflowRuns"]
        .as_array()
        .unwrap()
        .iter()
        .map(|run| run["runId"].as_str().unwrap())
        .collect()
}

fn chat_ids(list: &Value) -> Vec<&str> {
    list["sessions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|chat| chat["id"].as_str().unwrap())
        .collect()
}

async fn start_seeded(root: &std::path::Path) -> super::Controller {
    let mut config = super::config(root);
    config.auth_disabled = true;
    super::Controller::start_for_test(config).await.unwrap()
}

async fn seed_interleaved_sidebar() -> (tempfile::TempDir, super::Controller, Value) {
    let (root, _, controller) = start_with_http_chats(&[FIRST_CHAT, SECOND_CHAT]).await;
    let address = address_of(&controller);
    let (service, run) = owned_branch(&controller, &[]).await;
    let second = start_sidebar_run_with_id(&service, SECOND_RUN).await;
    service
        .registry
        .register_workflow_run(
            garcon_contract::chat_id::ChatId::parse_str(&second).unwrap(),
            garcon_chats::registry_contracts::WorkflowRunEntry {
                parent_chat_id: None,
                definition_id: Some("example".into()),
                project_path: "/projects/synthetic".into(),
                executor_id: "local".into(),
                title: "Synthetic second sidebar".into(),
            },
        )
        .await
        .unwrap();
    service.registry.flush().await.unwrap();
    drop(service);
    let pin = json!({"chatId": run, "isPinned": true});
    let (status, reply) =
        exchange_path(address, "PUT", "/fixture/api/v1/chats/pin", Some(&pin)).await;
    assert_eq!(status, 200, "{reply}");
    for (chat, reference) in [(FIRST_CHAT, second.as_str()), (SECOND_CHAT, FIRST_CHAT)] {
        let reorder = json!({
            "chatId": chat,
            "placement": {"kind": "relative", "referenceChatId": reference, "position": "after"}
        });
        let (status, reply) = exchange_path(
            address,
            "POST",
            "/fixture/api/v1/chats/reorder",
            Some(&reorder),
        )
        .await;
        assert_eq!(status, 200, "{reply}");
    }
    let (status, before) = exchange_path(address, "GET", CHATS_PATH, None).await;
    assert_eq!(status, 200, "{before}");
    assert_eq!(before["workflowRunsAvailable"], true);
    assert_eq!(
        before["sidebarOrder"],
        json!([run, second, FIRST_CHAT, SECOND_CHAT])
    );
    (root, controller, before)
}

fn set_evaluator_version(root: &std::path::Path, version: &str) {
    let database =
        rusqlite::Connection::open(workspace_file(root, WORKFLOW_DATABASE_FILE)).unwrap();
    let changed = database
        .execute("UPDATE workflow_runs SET evaluator_version = ?1", [version])
        .unwrap();
    assert!(changed > 0);
}

async fn expect_chats_without_runs(address: SocketAddr, before: &Value, refusal: &str) {
    let (status, list) = exchange_path(address, "GET", CHATS_PATH, None).await;
    assert_eq!(status, 200, "{list}");
    assert_eq!(list["workflowRunsAvailable"], false, "{list}");
    assert_eq!(list["workflowRuns"], json!([]), "{list}");
    let chats = chat_ids(before);
    let chat_order: Vec<&str> = before["sidebarOrder"]
        .as_array()
        .unwrap()
        .iter()
        .map(|id| id.as_str().unwrap())
        .filter(|id| chats.contains(id))
        .collect();
    assert_eq!(list["sidebarOrder"], json!(chat_order), "{list}");
    assert_eq!(chat_ids(&list), chats, "{list}");

    let snapshot_path = format!("/fixture/api/v1/chats/snapshot?chatId={FIRST_CHAT}&limit=1");
    let (status, snapshot) = exchange_path(address, "GET", &snapshot_path, None).await;
    assert_eq!(status, 200, "{snapshot}");
    assert_eq!(snapshot["chat"]["id"], FIRST_CHAT);
    let (status, renamed) = exchange_path(
        address,
        "PUT",
        "/fixture/api/v1/app/session-name",
        Some(&json!({
            "chatId": FIRST_CHAT,
            "title": "Synthetic chat used while runs are unavailable"
        })),
    )
    .await;
    assert_eq!(status, 200, "{renamed}");
    let (status, refused) = exchange_path(
        address,
        "DELETE",
        CHATS_PATH,
        Some(&json!({"chatId": FIRST_CHAT})),
    )
    .await;
    assert_eq!(status, 503, "{refused}");
    assert_eq!(refused["errorCode"], refusal, "{refused}");
    let (status, runs) = exchange(address, "GET", "/runs", None).await;
    assert_eq!(status, 503, "{runs}");
    assert_eq!(runs["errorCode"], refusal, "{runs}");
    let (status, list) = exchange_path(address, "GET", CHATS_PATH, None).await;
    assert_eq!(status, 200, "{list}");
    assert_eq!(chat_ids(&list), chats, "{list}");
}

async fn expect_runs_restored(address: SocketAddr, before: &Value) {
    let (status, recovered) = exchange_path(address, "GET", CHATS_PATH, None).await;
    assert_eq!(status, 200, "{recovered}");
    assert_eq!(recovered["workflowRunsAvailable"], true, "{recovered}");
    assert_eq!(recovered["sidebarOrder"], before["sidebarOrder"]);
    assert_eq!(run_ids(&recovered), run_ids(before));
}

async fn owned_branch(
    controller: &super::Controller,
    children: &[&str],
) -> (std::rc::Rc<WorkflowRunService>, String) {
    use garcon_chats::registry_contracts::WorkflowRunEntry;
    use garcon_contract::chat_id::ChatId;

    let service = controller
        .resources
        .workflows
        .as_ref()
        .unwrap()
        .run_service()
        .unwrap();
    let run = start_sidebar_run(&service).await;
    service
        .registry
        .register_workflow_run(
            ChatId::parse_str(&run).unwrap(),
            WorkflowRunEntry {
                parent_chat_id: None,
                definition_id: Some("example".into()),
                project_path: "/projects/synthetic".into(),
                executor_id: "local".into(),
                title: "Synthetic sidebar".into(),
            },
        )
        .await
        .unwrap();
    for &child in children {
        let reservation = service
            .registry
            .reserve_workflow_child(ChatId::parse_str(child).unwrap(), &run)
            .unwrap();
        controller
            .chats()
            .execution
            .start_commands
            .transcript_store
            .register_chat_key(child)
            .unwrap();
        service
            .registry
            .register_chat(
                garcon_chats::store::NewChatRegistryEntry::new(
                    ChatId::parse_str(child).unwrap(),
                    "codex".into(),
                    "fixture-model".into(),
                    "/fixture".into(),
                    garcon_contract::preambles::ChatPreambleSelection {
                        revision: 0,
                        ordered_preamble_ids: vec![],
                    },
                ),
                Some(&reservation),
            )
            .unwrap();
        drop(reservation);
    }
    service.registry.flush().await.unwrap();
    (service, run)
}

#[tokio::test]
async fn cross_run_reference_rejects_branch_deletion_before_archiving() {
    use garcon_contract::workflows::{WorkflowCause, WorkflowOperationKind};
    use garcon_stores::workflows::{
        identity::operation_id,
        records::{AttemptReservation, ClaimOutcome, ClaimRequest, JournalCommit, NewOperation},
    };
    LocalSet::new()
        .run_until(async {
            let child = "1783725900000789";
            let (_root, _, controller) = start_with_http_chats(&[]).await;
            let address = SocketAddr::from(([127, 0, 0, 1], controller.address.port()));
            let (service, run) = owned_branch(&controller, &[child]).await;
            let other = start_sidebar_run_with_id(&service, "1783725900000124").await;
            let operation = operation_id(&other, &[], 0);
            service
                .journal
                .commit(
                    other.clone(),
                    JournalCommit {
                        expected_version: 0,
                        operations: vec![NewOperation {
                            id: operation.clone(),
                            branch_path: vec![],
                            sequence: 0,
                            action_id: "probe".into(),
                            occurrence: 1,
                            kind: WorkflowOperationKind::Agent,
                            intent_digest: "sha256:probe".into(),
                            data: BTreeMap::new(),
                            fork_source: None,
                            causes: vec![WorkflowCause::Entry],
                            source: None,
                        }],
                        subscriptions: vec![],
                        deliveries: vec![],
                        terminal: None,
                    },
                )
                .await
                .unwrap();
            let claim = service
                .journal
                .claim(ClaimRequest {
                    run_id: other,
                    operation_id: operation,
                    reservation: AttemptReservation {
                        executor_id: "local".into(),
                        chat_id: Some(child.into()),
                        request_id: "probe-request".into(),
                        turn_id: "probe-turn".into(),
                        client_message_id: "probe-message".into(),
                    },
                })
                .await
                .unwrap();
            assert!(matches!(claim, ClaimOutcome::Claimed { .. }));
            let (status, body) = exchange(
                address,
                "POST",
                "/runs/stop",
                Some(&json!({"requestId":"stop-owner","runId":run})),
            )
            .await;
            assert_eq!(status, 200, "{body}");
            assert!(service.journal.references_chat(child));
            let revision = service.journal.revision();
            let (status, body) = exchange(
                address,
                "POST",
                "/runs/delete",
                Some(
                    &json!({"requestId":"delete-owner","runId":run,"expectedChildChatIds":[child]}),
                ),
            )
            .await;
            assert_eq!(status, 409, "{body}");
            assert_eq!(body["errorCode"], "WORKFLOW_CONFLICT");
            assert_eq!(service.journal.revision(), revision);
            assert!(
                service
                    .journal
                    .pending_deletions()
                    .await
                    .unwrap()
                    .is_empty()
            );
            assert!(
                service
                    .journal
                    .run_summary(run.clone())
                    .await
                    .unwrap()
                    .archived_at
                    .is_none()
            );
            assert!(!service.settings.is_archived(&run));
            assert!(!service.settings.is_archived(child));
            assert!(service.registry.has_chat(child));
            assert!(service.journal.references_chat(child));
            controller.shutdown().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn explicit_branch_delete_removes_only_owned_chats() {
    LocalSet::new()
        .run_until(async {
            let existing = "1783725900000456";
            let child = "1783725900000789";
            let (_root, _, controller) = start_with_http_chats(&[existing]).await;
            let address = SocketAddr::from(([127, 0, 0, 1], controller.address.port()));
            let (service, run) = owned_branch(&controller, &[child]).await;
            let ledgers = &controller.chats().execution.start_commands.transcript_store;
            let original = ledgers.capture_chat_key(existing).unwrap();
            let reparented = service
                .registry
                .set_delegation_parent_phased(
                    existing,
                    Some(garcon_contract::chat_id::ChatId::parse_str(child).unwrap()),
                )
                .await
                .unwrap()
                .unwrap();
            assert!(reparented.changed);
            assert_eq!(
                service
                    .registry
                    .get_chat(existing)
                    .unwrap()
                    .parent_chat_id
                    .as_deref(),
                Some(child)
            );
            let deletion =
                json!({"requestId":"delete-branch","runId":run,"expectedChildChatIds":[child]});
            let (status, body) = exchange(address, "POST", "/runs/delete", Some(&deletion)).await;
            assert_eq!(status, 409, "{body}");
            assert!(service.registry.has_chat(child));
            let (status, body) = exchange(
                address,
                "POST",
                "/runs/stop",
                Some(&json!({"requestId":"stop-branch","runId":run})),
            )
            .await;
            assert_eq!(status, 200, "{body}");
            let empty = json!({"requestId":"delete-empty","runId":run,"expectedChildChatIds":[]});
            let (status, body) = exchange(address, "POST", "/runs/delete", Some(&empty)).await;
            assert_eq!(status, 409, "{body}");
            assert_eq!(body["errorCode"], "WORKFLOW_CONFLICT");
            assert!(service.registry.has_chat(child));
            assert!(service.registry.has_entry(&run));
            let (status, body) = exchange(address, "POST", "/runs/delete", Some(&deletion)).await;
            assert_eq!(status, 200, "{body}");
            assert!(!service.registry.has_entry(&run));
            assert!(!service.registry.has_chat(child));
            assert!(service.registry.has_chat(existing));
            assert_eq!(ledgers.capture_chat_key(existing).unwrap(), original);
            let (status, body) = exchange(address, "POST", "/runs/delete", Some(&deletion)).await;
            assert_eq!(status, 200, "{body}");
            let changed =
                json!({"requestId":"delete-branch","runId":run,"expectedChildChatIds":[]});
            let (status, body) = exchange(address, "POST", "/runs/delete", Some(&changed)).await;
            assert_eq!(status, 409, "{body}");
            controller.shutdown().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn an_older_database_leaves_run_chats_archivable_and_deletable() {
    use garcon_contract::chat_id::ChatId;

    LocalSet::new()
        .run_until(async {
            let pinned = "1783725900000456";
            let normal = "1783725900000457";
            let child = "1783725900000789";
            let (root, _, controller) = start_with_http_chats(&[pinned, normal]).await;
            let (service, run) = owned_branch(&controller, &[child]).await;
            service
                .settings
                .ensure_in_normal(&ChatId::parse_str(normal).unwrap())
                .await
                .unwrap();
            service
                .settings
                .ensure_workflow_order(&ChatId::parse_str(&run).unwrap(), false)
                .await
                .unwrap();
            service
                .settings
                .ensure_in_normal(&ChatId::parse_str(child).unwrap())
                .await
                .unwrap();
            assert!(service.settings.toggle_pin(pinned).await.unwrap());
            let before = service.settings.snapshot();
            drop(service);
            controller.shutdown().await.unwrap();

            rusqlite::Connection::open(root.path().join("workspace/workflows.sqlite"))
                .unwrap()
                .pragma_update(
                    None,
                    "user_version",
                    garcon_stores::workflows::limits::WORKFLOW_SCHEMA_VERSION - 1,
                )
                .unwrap();
            let mut config = super::config(root.path());
            config.auth_disabled = true;
            let controller = super::Controller::start_for_test(config).await.unwrap();
            let service = controller
                .resources
                .workflows
                .as_ref()
                .unwrap()
                .run_service()
                .unwrap();
            let child_id = ChatId::parse_str(child).unwrap();
            assert!(!service.registry.has_entry(&run));
            assert!(service.registry.has_chat(child));
            assert!(
                !service
                    .registry
                    .snapshot()
                    .workflow_parents
                    .contains_key(&child_id)
            );
            assert!(
                root.path()
                    .join("workspace/workflows-previous")
                    .join(format!(
                        "v{}",
                        garcon_stores::workflows::limits::WORKFLOW_SCHEMA_VERSION - 1
                    ))
                    .join("workflow-runs")
                    .join(&run)
                    .is_dir()
            );
            service
                .settings
                .set_archived(child.to_owned(), true, |_| true)
                .await
                .unwrap();
            assert!(service.settings.is_archived(child));

            let chats = controller.chats();
            chats
                .execution
                .session_commands
                .delete_chat_locked(child_id, &chats.ownership, &service.settings)
                .await
                .unwrap();
            let after = service.settings.snapshot();
            assert!(!service.registry.has_chat(child));
            assert!(service.registry.has_chat(pinned));
            assert!(service.registry.has_chat(normal));
            assert_eq!(after.pinned_chat_ids, before.pinned_chat_ids);
            assert_eq!(
                after.normal_chat_ids,
                before
                    .normal_chat_ids
                    .iter()
                    .filter(|id| id.as_str() != child && id.as_str() != run.as_str())
                    .cloned()
                    .collect::<Vec<_>>()
            );
            assert_eq!(after.archived_chat_ids, before.archived_chat_ids);
            controller.shutdown().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn startup_preserves_survivors_until_fresh_confirmation_and_replays_completion() {
    use garcon_contract::{
        chat_id::ChatId,
        workflows::{WorkflowBrowserActor, workflow_json_digest},
    };
    LocalSet::new()
        .run_until(async {
            let first = "1783725900000789";
            let replaced = "1783725900000790";
            let (root, _, controller) = start_with_http_chats(&[]).await;
            let (service, run) = owned_branch(&controller, &[first, replaced]).await;
            let address = SocketAddr::from(([127, 0, 0, 1], controller.address.port()));
            let (status, body) = exchange(
                address,
                "POST",
                "/runs/stop",
                Some(&json!({"requestId":"stop-partial","runId":run})),
            )
            .await;
            assert_eq!(status, 200, "{body}");
            let deletion =
                json!({"requestId":"delete-partial","runId":run,"expectedChildChatIds":[first,replaced]});
            service
                .journal
                .begin_deletion(
                    Receipt {
                        actor: WorkflowBrowserActor::Local.to_string(),
                        operation_id: "delete-partial".into(),
                        intent_digest: workflow_json_digest(deletion.clone()),
                    },
                    run.clone(),
                    Some(vec![first.into(), replaced.into()]),
                )
                .await
                .unwrap();
            let chats = controller.chats();
            chats
                .execution
                .session_commands
                .delete_chat_locked(
                    ChatId::parse_str(replaced).unwrap(),
                    &chats.ownership,
                    &service.settings,
                )
                .await
                .unwrap();
            super::add_controller_chat(&controller, replaced);
            service.registry.flush().await.unwrap();
            drop(service);
            controller.shutdown().await.unwrap();

            let mut config = super::config(root.path());
            config.auth_disabled = true;
            let controller = super::Controller::start_for_test(config).await.unwrap();
            let service = controller.resources.workflows.as_ref().unwrap().run_service().unwrap();
            assert!(service.settings.is_archived(&run));
            assert!(service.settings.is_archived(first));
            assert!(!service.settings.is_archived(replaced));
            assert!(service.journal.pending_archives().await.unwrap().is_empty());
            service.settings.set_archived(first.to_owned(), false, |_| true).await.unwrap();
            assert!(!service.settings.is_archived(first));
            drop(service);
            controller.shutdown().await.unwrap();

            let mut config = super::config(root.path());
            config.auth_disabled = true;
            let controller = super::Controller::start_for_test(config).await.unwrap();
            let service = controller.resources.workflows.as_ref().unwrap().run_service().unwrap();
            assert!(!service.settings.is_archived(first));
            assert!(!service.settings.is_archived(replaced));
            assert!(service.settings.is_archived(&run));
            drop(service);
            let registry = controller.chats().registry();
            assert!(registry.has_entry(&run));
            assert!(registry.has_chat(first));
            assert!(registry.has_chat(replaced));
            let address = SocketAddr::from(([127, 0, 0, 1], controller.address.port()));
            let (status, body) = exchange(address, "POST", "/runs/delete", Some(&deletion)).await;
            assert_eq!(status,409,"{body}");
            let mismatch=json!({"requestId":"wrong-set","runId":run,"expectedChildChatIds":[replaced]});
            assert_eq!(exchange(address,"POST","/runs/delete",Some(&mismatch)).await.0,409);
            assert!(registry.has_chat(first));
            let fresh=json!({"requestId":"fresh","runId":run,"expectedChildChatIds":[first]});
            for _ in 0..2 {
                let (status,body)=exchange(address,"POST","/runs/delete",Some(&fresh)).await;
                assert_eq!(status,200,"{body}");
            }
            assert!(!registry.has_entry(&run));
            assert!(!registry.has_chat(first));
            assert!(registry.has_chat(replaced));
            controller.shutdown().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn rename_route_updates_active_and_archived_runs_over_http() {
    LocalSet::new()
        .run_until(async {
            let (_root, _, controller) = start_with_http_chats(&[]).await;
            let address = SocketAddr::from(([127, 0, 0, 1], controller.address.port()));
            let (_, run) = owned_branch(&controller, &[]).await;
            let (status, reply) = exchange(
                address,
                "POST",
                "/runs/rename",
                Some(&json!({"requestId":"rename-active","runId":run,"name":"Renamed active"})),
            )
            .await;
            assert_eq!(status, 200, "{reply}");
            assert_eq!(reply["run"]["runId"], run);
            assert_eq!(reply["run"]["name"], "Renamed active");
            assert_eq!(reply["run"]["archived"], false);

            let (status, chats) =
                exchange_path(address, "GET", "/fixture/api/v1/chats", None).await;
            assert_eq!(status, 200, "{chats}");
            assert_eq!(chats["workflowRuns"][0]["name"], "Renamed active");
            let detail_path = format!("/runs/detail?runId={run}");
            let (status, detail) = exchange(address, "GET", &detail_path, None).await;
            assert_eq!(status, 200, "{detail}");
            assert_eq!(detail["run"]["name"], "Renamed active");

            for (path, body) in [
                (
                    "/runs/stop",
                    json!({"requestId":"stop-before-rename","runId":run}),
                ),
                (
                    "/runs/archive",
                    json!({"requestId":"archive-before-rename","runId":run}),
                ),
            ] {
                let (status, body) = exchange(address, "POST", path, Some(&body)).await;
                assert_eq!(status, 200, "{body}");
            }
            let (status, reply) = exchange(
                address,
                "POST",
                "/runs/rename",
                Some(&json!({"requestId":"rename-archived","runId":run,"name":"Renamed archived"})),
            )
            .await;
            assert_eq!(status, 200, "{reply}");
            assert_eq!(reply["run"]["name"], "Renamed archived");
            assert_eq!(reply["run"]["archived"], true);

            for body in [
                json!({"requestId":"bad-1","runId":run,"name":"   "}),
                json!({"requestId":"bad-2","runId":run,"name":"x".repeat(513)}),
                json!({"requestId":"bad-3","runId":run,"title":"other","name":"ok"}),
                json!({"runId":run,"name":"missing request"}),
            ] {
                let (status, body) = exchange(address, "POST", "/runs/rename", Some(&body)).await;
                assert_eq!(status, 400, "{body}");
                assert_eq!(body["errorCode"], "WORKFLOW_VALIDATION_FAILED");
            }
            let (status, body) = exchange(
                address,
                "POST",
                "/runs/rename",
                Some(
                    &json!({"requestId":"missing-run","runId":"1783725999999999","name":"Missing"}),
                ),
            )
            .await;
            assert_eq!(status, 404, "{body}");
            assert_eq!(body["errorCode"], "WORKFLOW_NOT_FOUND");
            controller.shutdown().await.unwrap();
        })
        .await;
}
