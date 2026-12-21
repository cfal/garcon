use std::{cell::Cell, rc::Rc, time::Duration};

use garcon_contract::{
    git::{ProjectOptions, PushOptions},
    git_error::{GitServiceError, GitServiceErrorCode},
    git_execution::GIT_OPERATION_TIMEOUT_MS,
};
use garcon_interface::errors::executor_disconnect::as_agent_call_error;
use garcon_interface::{
    errors::{AgentDeliveryOutcome, AgentIntegrationErrorCode},
    execution_runtime::ExecutorServices,
    git::{ExecutionGhService, ExecutionGitService},
    resources::{ExecutorCallOptions, ExecutorResult},
};
use garcon_link::rpc_lane::RpcLane;
use serde_json::{Value, json};
use tokio::{task::LocalSet, time};
use tokio_util::sync::CancellationToken;

use super::{
    remote_client_worker_fixture::{Worker, hold, reply, scoped},
    remote_git::RemoteGitServices,
};

fn git(worker: &Worker) -> RemoteGitServices {
    RemoteGitServices(worker.sessions.clone())
}

fn status() -> Value {
    scoped(json!({
        "branch": "main",
        "hasCommits": true,
        "modified": [],
        "added": [],
        "deleted": [],
        "untracked": [],
    }))
}

fn project() -> ProjectOptions {
    ProjectOptions {
        project_path: "/fixture/repo".into(),
    }
}

fn timeout(timeout_ms: f64) -> Option<ExecutorCallOptions> {
    Some(ExecutorCallOptions {
        timeout_ms: Some(timeout_ms),
        ..Default::default()
    })
}

fn git_code<T>(result: ExecutorResult<T>) -> (GitServiceErrorCode, String) {
    let error = result.err().expect("the call fails");
    let error = error
        .downcast_ref::<GitServiceError>()
        .unwrap_or_else(|| panic!("not a Git service error: {error}"));
    (error.code, error.message.clone())
}

#[tokio::test]
async fn git_reads_go_to_the_bulk_lane_with_their_input_and_a_bounded_budget() {
    LocalSet::new()
        .run_until(async {
            let worker = Worker::new(reply(status()));
            let result =
                ExecutionGitService::get_status(&git(&worker), project(), timeout(5_000.0))
                    .await
                    .unwrap();
            assert_eq!(result.result.branch, "main");
            assert_eq!(result.scope.instance_id, "worker");
            let calls = worker.calls.borrow();
            let [call] = &calls[..] else {
                panic!("one call reaches the worker");
            };
            assert_eq!(
                (call.lane, call.method.as_str()),
                (RpcLane::Bulk, "git.getStatus")
            );
            assert_eq!(
                call.request["input"],
                json!({"projectPath": "/fixture/repo"})
            );
            let budget = call.request["budgetMs"].as_f64().unwrap();
            assert!(budget > 0.0 && budget <= 5_000.0, "{budget}");
        })
        .await;
}

#[tokio::test]
async fn the_quick_summary_stays_on_the_primary_lane_and_budgets_are_capped() {
    LocalSet::new()
        .run_until(async {
            let worker = Worker::new(reply(scoped(json!({
                "project": "/fixture/repo",
                "status": "unknown",
                "message": "Not ready",
            }))));
            git(&worker)
                .get_quick_summary(project(), timeout(1e12))
                .await
                .unwrap();
            assert_eq!(
                worker.methods(),
                [(RpcLane::Primary, "git.getQuickSummary".to_owned())]
            );
            let budget = worker.calls.borrow()[0].request["budgetMs"]
                .as_f64()
                .unwrap();
            assert!(budget <= GIT_OPERATION_TIMEOUT_MS as f64, "{budget}");
        })
        .await;
}

#[tokio::test]
async fn an_executor_without_git_or_gh_refuses_before_dispatch() {
    LocalSet::new()
        .run_until(async {
            let worker = Worker::with_services(
                ExecutorServices {
                    files: true,
                    git: false,
                    gh: false,
                    terminals: true,
                    directory_creation: true,
                    browser: false,
                    script_evaluation: true,
                },
                reply(status()),
            );
            let git_result = ExecutionGitService::get_status(&git(&worker), project(), None).await;
            let gh_result = ExecutionGhService::get_status(&git(&worker), None).await;
            for (result, message) in [
                (
                    git_result.map(|_| ()),
                    "Git is unavailable on this executor",
                ),
                (
                    gh_result.map(|_| ()),
                    "GitHub CLI is unavailable on this executor",
                ),
            ] {
                let error = result.err().unwrap();
                let error = as_agent_call_error(error.as_ref()).unwrap();
                assert_eq!(error.outcome, AgentDeliveryOutcome::NotDispatched);
                assert_eq!(error.code, AgentIntegrationErrorCode::OPERATION_UNSUPPORTED);
                assert_eq!(error.message, message);
            }
            assert!(worker.calls.borrow().is_empty());
        })
        .await;
}

#[tokio::test]
async fn gh_calls_send_an_empty_status_request_on_the_bulk_lane() {
    LocalSet::new()
        .run_until(async {
            let worker = Worker::new(reply(json!(null)));
            let error = ExecutionGhService::get_status(&git(&worker), None)
                .await
                .err()
                .unwrap();
            assert!(error.downcast_ref::<GitServiceError>().is_some(), "{error}");
            let calls = worker.calls.borrow();
            assert_eq!(
                (calls[0].lane, calls[0].method.as_str()),
                (RpcLane::Bulk, "gh.getStatus")
            );
            assert_eq!(calls[0].request["input"], json!({}));
        })
        .await;
}

#[tokio::test]
async fn an_invalid_or_foreign_read_result_is_refused() {
    LocalSet::new()
        .run_until(async {
            let mut foreign = status();
            foreign["instanceId"] = json!("another-worker");
            for result in [json!({"branch": "main"}), foreign] {
                let worker = Worker::new(reply(result));
                assert_eq!(
                    git_code(ExecutionGitService::get_status(&git(&worker), project(), None).await),
                    (
                        GitServiceErrorCode::GIT_INVALID_RESULT,
                        "Invalid Git getStatus response".to_owned()
                    )
                );
            }
        })
        .await;
}

#[tokio::test]
async fn an_unconfirmed_mutation_reports_an_unknown_outcome() {
    LocalSet::new()
        .run_until(async {
            let worker = Worker::new(reply(scoped(json!({"success": false}))));
            let push = git(&worker)
                .push(
                    PushOptions {
                        project_path: "/fixture/repo".into(),
                        remote: None,
                        remote_branch: None,
                    },
                    None,
                )
                .await;
            assert_eq!(
                git_code(push),
                (
                    GitServiceErrorCode::GIT_MUTATION_OUTCOME_UNKNOWN,
                    "Push could not be confirmed. Inspect the remote before pushing again."
                        .to_owned()
                )
            );
            let fetch = git(&worker).fetch(project(), None).await;
            assert_eq!(
                git_code(fetch),
                (
                    GitServiceErrorCode::GIT_MUTATION_OUTCOME_UNKNOWN,
                    "Git mutation could not be confirmed. Inspect the repository before trying again."
                        .to_owned()
                )
            );
            assert_eq!(
                worker.methods(),
                [
                    (RpcLane::Bulk, "git.push".to_owned()),
                    (RpcLane::Bulk, "git.fetch".to_owned()),
                ]
            );
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn an_expired_read_cancels_the_worker_call_and_reports_a_timeout() {
    LocalSet::new()
        .run_until(async {
            let cancelled = Rc::new(Cell::new(false));
            let worker = Worker::new(hold(cancelled.clone()));
            let result =
                ExecutionGitService::get_status(&git(&worker), project(), timeout(50.0)).await;
            assert_eq!(
                git_code(result),
                (
                    GitServiceErrorCode::GIT_TIMEOUT,
                    "Git operation expired or was cancelled".to_owned()
                )
            );
            time::sleep(Duration::from_millis(1)).await;
            assert!(cancelled.get(), "the worker call is cancelled");
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn a_cancelled_mutation_is_not_reported_as_failed() {
    LocalSet::new()
        .run_until(async {
            let cancelled = Rc::new(Cell::new(false));
            let worker = Worker::new(hold(cancelled.clone()));
            let signal = CancellationToken::new();
            let stop = signal.clone();
            let calls = worker.calls.clone();
            tokio::task::spawn_local(async move {
                while calls.borrow().is_empty() {
                    time::sleep(Duration::from_millis(1)).await;
                }
                stop.cancel();
            });
            let result = git(&worker)
                .fetch(
                    project(),
                    Some(ExecutorCallOptions {
                        signal: Some(signal),
                        ..Default::default()
                    }),
                )
                .await;
            assert_eq!(
                git_code(result).0,
                GitServiceErrorCode::GIT_MUTATION_OUTCOME_UNKNOWN
            );
            time::sleep(Duration::from_millis(1)).await;
            assert!(cancelled.get(), "the worker call is cancelled");
        })
        .await;
}
