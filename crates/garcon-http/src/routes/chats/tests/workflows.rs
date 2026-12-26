use std::{cell::RefCell, time::Duration};

use async_trait::async_trait;
use garcon_chats::{registry_contracts::WorkflowRunEntry, store::ChatRemovalReason};
use garcon_contract::{
    js_safe_u64::JsSafeU64,
    workflows::{
        WorkflowRunOrigin, WorkflowRunStatus, WorkflowSidebarAttention, WorkflowSidebarRun,
    },
};
use garcon_interface::domain_error::as_domain_error;
use tokio::sync::Notify;

use super::*;

const RUN_PINNED: &str = "1783725900000101";
const RUN_ORPHAN: &str = "1783725900000102";
const RUN_NORMAL: &str = "1783725900000103";
const RUN_ARCHIVED: &str = "1783725900000104";
const RUN_GONE: &str = "1783725900000105";

#[derive(Default)]
struct Summaries {
    calls: std::cell::Cell<usize>,
    batches: RefCell<Vec<Vec<WorkflowSidebarRun>>>,
    failures: RefCell<Vec<Option<(ErrorCode, u16)>>>,
    entered: Notify,
    gate: RefCell<Option<Rc<Notify>>>,
    registration: RefCell<Option<(Rc<ChatRegistry>, String)>>,
    chat_removal: RefCell<Option<(Rc<ChatRegistry>, String)>>,
}

#[async_trait(?Send)]
impl WorkflowSidebarSummaries for Summaries {
    async fn sidebar_summaries(
        &self,
        _signal: &CancellationToken,
    ) -> ExecutorResult<Vec<WorkflowSidebarRun>> {
        self.calls.set(self.calls.get() + 1);
        self.entered.notify_one();
        let registration = self.registration.borrow_mut().take();
        if let Some((registry, id)) = registration {
            register_registry(&registry, &id).await;
        }
        if self.calls.get() == 2 {
            let chat_removal = self.chat_removal.borrow_mut().take();
            if let Some((registry, id)) = chat_removal {
                registry
                    .remove_chat(&id, ChatRemovalReason::UserDeletion)
                    .unwrap();
            }
        }
        let gate = self.gate.borrow().clone();
        if let Some(gate) = gate {
            gate.notified().await;
        }
        let index = self.calls.get() - 1;
        if let Some(Some((code, status))) = self.failures.borrow().get(index) {
            return Err(DomainError::new(*code, "Synthetic summary failure", *status, true).into());
        }
        let batches = self.batches.borrow();
        Ok(batches
            .get(index)
            .or_else(|| batches.last())
            .cloned()
            .unwrap_or_default())
    }
}

fn summary(id: &str) -> WorkflowSidebarRun {
    WorkflowSidebarRun {
        run_id: id.into(),
        name: format!("Synthetic {id}"),
        status: WorkflowRunStatus::Running,
        origin: WorkflowRunOrigin::Manual,
        parent_chat_id: None,
        definition_id: Some("synthetic-definition".into()),
        updated_at: "2026-01-01T00:00:00.000Z".into(),
        journal_version: JsSafeU64::ONE,
        attention: WorkflowSidebarAttention {
            running: 0,
            awaiting_decision: 0,
            failed: 0,
            unknown: 0,
            budget_limited: 0,
        },
        has_unresolved_attempts: false,
        links: Vec::new(),
        links_truncated: false,
        child_chat_ids: Vec::new(),
        owned_chat_ids: Vec::new(),
        is_pinned: false,
        is_archived: false,
        executor_id: "local".into(),
        project_path: "/synthetic".into(),
    }
}

async fn register_registry(registry: &Rc<ChatRegistry>, id: &str) {
    registry
        .register_workflow_run(
            ChatId::parse_str(id).unwrap(),
            WorkflowRunEntry {
                parent_chat_id: None,
                definition_id: Some("synthetic-definition".into()),
                project_path: "/synthetic".into(),
                executor_id: "local".into(),
                title: format!("Synthetic {id}"),
            },
        )
        .await
        .unwrap();
}

async fn register(routes: &ChatListRoutes, id: &str) {
    register_registry(&routes.registry, id).await;
}

fn reader(routes: &ChatListRoutes, batches: Vec<Vec<WorkflowSidebarRun>>) -> Rc<Summaries> {
    let reader = Rc::new(Summaries {
        batches: RefCell::new(batches),
        ..Default::default()
    });
    routes.bind_workflow_summaries(reader.clone()).unwrap();
    reader
}

fn reader_registering(
    routes: &ChatListRoutes,
    batches: Vec<Vec<WorkflowSidebarRun>>,
    id: &str,
) -> Rc<Summaries> {
    let reader = reader(routes, batches);
    *reader.registration.borrow_mut() = Some((routes.registry.clone(), id.into()));
    reader
}

fn storage_failure(code: ErrorCode) -> Option<(ErrorCode, u16)> {
    Some((code, 503))
}

fn reader_failing(
    routes: &ChatListRoutes,
    failures: Vec<Option<(ErrorCode, u16)>>,
) -> Rc<Summaries> {
    let reader = reader(routes, Vec::new());
    *reader.failures.borrow_mut() = failures;
    reader
}

async fn grouped_routes(dir: &std::path::Path) -> ChatListRoutes {
    let settings = Rc::new(Groups {
        reads: Default::default(),
        pinned: vec![A.into(), RUN_PINNED.into()],
        normal: vec![RUN_NORMAL.into(), B.into()],
        archived: vec![RUN_ARCHIVED.into(), C.into()],
    });
    configure(dir, settings, &[]).await
}

fn session_ids(reply: &Value) -> Vec<&str> {
    reply["sessions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|entry| entry["id"].as_str().unwrap())
        .collect()
}

#[tokio::test]
async fn combines_registered_runs_with_the_existing_chat_order() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let dir = tempfile::tempdir().unwrap();
            let settings = Rc::new(Groups {
                reads: Default::default(),
                pinned: vec![A.into(), RUN_PINNED.into()],
                normal: vec![RUN_NORMAL.into(), B.into()],
                archived: vec![RUN_ARCHIVED.into(), C.into()],
            });
            let routes = configure(dir.path(), settings, &[]).await;
            for id in [RUN_PINNED, RUN_ORPHAN, RUN_NORMAL, RUN_ARCHIVED] {
                register(&routes, id).await;
            }
            let mut pinned = summary(RUN_PINNED);
            pinned.is_pinned = true;
            let mut archived = summary(RUN_ARCHIVED);
            archived.is_archived = true;
            let summaries = reader(
                &routes,
                vec![vec![
                    pinned,
                    summary(RUN_ORPHAN),
                    summary(RUN_NORMAL),
                    archived,
                    summary(RUN_GONE),
                ]],
            );
            let reply = request(routes).await;
            assert_eq!(summaries.calls.get(), 1);
            assert_eq!(reply["total"], 3);
            assert_eq!(reply["workflowRunsAvailable"], true);
            assert_eq!(
                reply["sidebarOrder"],
                json!([A, RUN_PINNED, RUN_ORPHAN, RUN_NORMAL, B, RUN_ARCHIVED, C])
            );
            assert_eq!(
                reply["sessions"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|entry| entry["id"].as_str().unwrap())
                    .collect::<Vec<_>>(),
                [A, B, C]
            );
            assert_eq!(
                reply["workflowRuns"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|entry| entry["runId"].as_str().unwrap())
                    .collect::<Vec<_>>(),
                [RUN_PINNED, RUN_ORPHAN, RUN_NORMAL, RUN_ARCHIVED]
            );
            assert!(reply["workflowRuns"][0]["isPinned"].as_bool().unwrap());
            assert!(reply["workflowRuns"][3]["isArchived"].as_bool().unwrap());
            assert!(
                !reply["workflowRuns"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|run| run["runId"] == RUN_GONE)
            );
        })
        .await;
}

#[tokio::test]
async fn skips_the_summary_reader_when_no_runs_are_registered() {
    let dir = tempfile::tempdir().unwrap();
    let routes = test_routes(dir.path()).await;
    let summaries = reader_failing(
        &routes,
        vec![storage_failure(ErrorCode::WORKFLOW_STORAGE_UNAVAILABLE)],
    );
    let reply = request(routes).await;
    assert_eq!(summaries.calls.get(), 0);
    assert_eq!(reply["workflowRuns"], json!([]));
    assert_eq!(reply["sidebarOrder"], json!([A, B, C]));
    assert_eq!(reply["workflowRunsAvailable"], true);
}

async fn assert_chats_without_runs(
    failures: Vec<Option<(ErrorCode, u16)>>,
    registering: Option<&str>,
) {
    let dir = tempfile::tempdir().unwrap();
    let routes = grouped_routes(dir.path()).await;
    for id in [RUN_PINNED, RUN_ORPHAN, RUN_NORMAL, RUN_ARCHIVED] {
        register(&routes, id).await;
    }
    let summaries = reader_failing(&routes, failures);
    *summaries.registration.borrow_mut() =
        registering.map(|id| (routes.registry.clone(), id.to_owned()));
    let reply = request(routes).await;
    assert_eq!(
        summaries.calls.get(),
        if registering.is_some() { 2 } else { 1 }
    );
    assert_eq!(reply["workflowRunsAvailable"], false);
    assert_eq!(reply["workflowRuns"], json!([]));
    assert_eq!(reply["sidebarOrder"], json!([A, B, C]));
    assert_eq!(session_ids(&reply), [A, B, C]);
    assert_eq!(reply["total"], 3);
}

#[tokio::test]
async fn lists_chats_without_runs_when_workflow_storage_cannot_be_read() {
    tokio::task::LocalSet::new()
        .run_until(async {
            for code in [
                ErrorCode::WORKFLOW_STORAGE_UNAVAILABLE,
                ErrorCode::WORKFLOW_SCHEMA_INCOMPATIBLE,
            ] {
                assert_chats_without_runs(vec![storage_failure(code)], None).await;
            }
        })
        .await;
}

#[tokio::test]
async fn lists_chats_without_runs_when_storage_fails_during_the_recheck() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let unavailable = storage_failure(ErrorCode::WORKFLOW_STORAGE_UNAVAILABLE);
            let failed_recheck = vec![None, unavailable];
            assert_chats_without_runs(failed_recheck, Some(RUN_GONE)).await;
        })
        .await;
}

#[tokio::test]
async fn refreshes_the_chat_registry_when_storage_fails_during_the_recheck() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let dir = tempfile::tempdir().unwrap();
            let routes = test_routes(dir.path()).await;
            register(&routes, RUN_PINNED).await;
            let summaries = reader(&routes, vec![vec![summary(RUN_PINNED)]]);
            *summaries.failures.borrow_mut() = vec![
                None,
                storage_failure(ErrorCode::WORKFLOW_STORAGE_UNAVAILABLE),
            ];
            *summaries.registration.borrow_mut() =
                Some((routes.registry.clone(), RUN_NORMAL.into()));
            *summaries.chat_removal.borrow_mut() = Some((routes.registry.clone(), B.into()));
            let reply = request(routes).await;
            assert_eq!(summaries.calls.get(), 2);
            assert_eq!(reply["workflowRunsAvailable"], false);
            assert_eq!(reply["workflowRuns"], json!([]));
            assert_eq!(reply["sidebarOrder"], json!([A, C]));
            assert_eq!(session_ids(&reply), [A, C]);
            assert_eq!(reply["total"], 2);
        })
        .await;
}

#[tokio::test]
async fn recovers_availability_when_the_registration_recheck_succeeds() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let dir = tempfile::tempdir().unwrap();
            let routes = test_routes(dir.path()).await;
            register(&routes, RUN_PINNED).await;
            let summaries = reader(
                &routes,
                vec![vec![], vec![summary(RUN_PINNED), summary(RUN_NORMAL)]],
            );
            *summaries.failures.borrow_mut() = vec![
                storage_failure(ErrorCode::WORKFLOW_STORAGE_UNAVAILABLE),
                None,
            ];
            *summaries.registration.borrow_mut() =
                Some((routes.registry.clone(), RUN_NORMAL.into()));
            let reply = request(routes).await;
            assert_eq!(summaries.calls.get(), 2);
            assert_eq!(reply["workflowRunsAvailable"], true);
            assert_eq!(
                reply["workflowRuns"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|run| run["runId"].as_str().unwrap())
                    .collect::<Vec<_>>(),
                [RUN_PINNED, RUN_NORMAL]
            );
        })
        .await;
}

#[tokio::test]
async fn other_summary_failures_still_fail_the_chat_list() {
    tokio::task::LocalSet::new()
        .run_until(async {
            for (code, status) in [
                (ErrorCode::INTERNAL_ERROR, 500),
                (ErrorCode::WORKFLOW_NOT_FOUND, 404),
                (ErrorCode::WORKFLOW_CONFLICT, 409),
            ] {
                let dir = tempfile::tempdir().unwrap();
                let routes = test_routes(dir.path()).await;
                register(&routes, RUN_PINNED).await;
                reader_failing(&routes, vec![Some((code, status))]);
                let Err(error) = routes.list(&CancellationToken::new()).await else {
                    panic!("{code:?} must fail the chat list");
                };
                let error = as_domain_error(error.as_ref()).unwrap();
                assert_eq!((error.code, error.status), (code, status));
                assert!(error.retryable);
            }
        })
        .await;
}

#[tokio::test]
async fn rechecks_once_when_a_run_is_registered_during_the_summary_read() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let dir = tempfile::tempdir().unwrap();
            let routes = test_routes(dir.path()).await;
            register(&routes, RUN_PINNED).await;
            let summaries = reader_registering(
                &routes,
                vec![
                    vec![summary(RUN_PINNED)],
                    vec![summary(RUN_PINNED), summary(RUN_NORMAL)],
                ],
                RUN_NORMAL,
            );
            let reply = request(routes).await;
            assert_eq!(summaries.calls.get(), 2);
            assert_eq!(reply["workflowRunsAvailable"], true);
            assert_eq!(reply["workflowRuns"].as_array().unwrap().len(), 2);
            assert!(
                reply["sidebarOrder"]
                    .as_array()
                    .unwrap()
                    .contains(&json!(RUN_NORMAL))
            );
        })
        .await;
}

#[tokio::test]
async fn omits_a_preexisting_run_missing_from_the_summary_without_retrying() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let dir = tempfile::tempdir().unwrap();
            let routes = test_routes(dir.path()).await;
            register(&routes, RUN_NORMAL).await;
            let summaries = reader(&routes, vec![vec![]]);
            let reply = request(routes).await;
            assert_eq!(summaries.calls.get(), 1);
            assert_eq!(reply["workflowRuns"], json!([]));
            assert_eq!(reply["sessions"].as_array().unwrap().len(), 3);
            assert!(
                !reply["sidebarOrder"]
                    .as_array()
                    .unwrap()
                    .contains(&json!(RUN_NORMAL))
            );
        })
        .await;
}

#[tokio::test]
async fn rejects_a_new_run_still_missing_after_the_recheck() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let dir = tempfile::tempdir().unwrap();
            let routes = test_routes(dir.path()).await;
            register(&routes, RUN_PINNED).await;
            let summaries = reader_registering(
                &routes,
                vec![vec![summary(RUN_PINNED)], vec![summary(RUN_PINNED)]],
                RUN_NORMAL,
            );
            let Err(error) = routes.list(&CancellationToken::new()).await else {
                panic!("a new run missing after recheck must fail");
            };
            let error = as_domain_error(error.as_ref()).unwrap();
            assert_eq!(error.code, ErrorCode::WORKFLOW_CONFLICT);
            assert_eq!(error.status, 409);
            assert!(error.retryable);
            assert_eq!(summaries.calls.get(), 2);
        })
        .await;
}

#[tokio::test]
async fn rechecks_route_authority_after_the_summary_read() {
    use crate::{
        http_route::invoke_raw_route, http_route_types::HttpRouteContext, listener::RequestBody,
    };

    tokio::task::LocalSet::new()
        .run_until(async {
            let dir = tempfile::tempdir().unwrap();
            let routes = test_routes(dir.path()).await;
            register(&routes, RUN_NORMAL).await;
            let summaries = reader(&routes, vec![vec![summary(RUN_NORMAL)]]);
            let gate = Rc::new(Notify::new());
            *summaries.gate.borrow_mut() = Some(gate.clone());
            let current = Rc::new(std::cell::Cell::new(true));
            let context = HttpRouteContext::delegated("executor-a".into(), {
                let current = current.clone();
                move || {
                    if current.get() {
                        Ok(())
                    } else {
                        Err(DomainError::new(
                            ErrorCode::EXECUTOR_UNAVAILABLE,
                            "Synthetic stale executor authority",
                            503,
                            true,
                        ))
                    }
                }
            });
            let routes = create_chat_list_routes(&Rc::new(routes));
            let url = url::Url::parse("http://localhost/api/v1/chats").unwrap();
            let request = http::Request::get(url.as_str())
                .body(RequestBody::new(
                    http_body_util::Full::new(Default::default()),
                    Default::default(),
                ))
                .unwrap();
            let mut pending = Box::pin(invoke_raw_route(
                &routes["/api/v1/chats"][&Method::GET],
                request,
                url,
                context,
            ));
            tokio::time::timeout(Duration::from_secs(10), async {
                tokio::select! {
                    biased;
                    () = summaries.entered.notified() => {}
                    _reply = &mut pending => panic!("list finished before the authority change"),
                }
            })
            .await
            .unwrap();
            current.set(false);
            gate.notify_one();
            let Err(error) = tokio::time::timeout(Duration::from_secs(10), pending)
                .await
                .unwrap()
            else {
                panic!("stale route authority must fail");
            };
            let error = as_domain_error(error.as_ref()).unwrap();
            assert_eq!(error.code, ErrorCode::EXECUTOR_UNAVAILABLE);
            assert_eq!(error.status, 503);
            assert_eq!(error.message, "Synthetic stale executor authority");
            assert!(error.retryable);
        })
        .await;
}
