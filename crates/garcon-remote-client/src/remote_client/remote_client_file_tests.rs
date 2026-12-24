use std::{cell::Cell, rc::Rc, time::Duration};

use garcon_contract::{
    error_codes::ErrorCode,
    file_contracts::{FileSaveConflictResolution, MAX_FILE_SAVE_BYTES, SaveTextRequest},
};
use garcon_interface::{
    domain_error::as_domain_error, errors::executor_disconnect::as_agent_call_error,
};
use garcon_interface::{
    errors::AgentDeliveryOutcome,
    files::{
        ExecutionDirectoryCreation, ExecutionDirectoryRequest, ExecutionFileListRequest,
        ExecutionFileSave, ExecutionFileTarget, ExecutionFilesService,
    },
    resources::{ExecutorCallOptions, ExecutorResult},
};
use garcon_link::rpc_lane::RpcLane;
use serde_json::json;
use tokio::{task::LocalSet, time};
use tokio_util::sync::CancellationToken;

use super::{
    remote_client_worker_fixture::{Answer, Worker, hold, reply},
    remote_files::RemoteFilesService,
};

fn files(worker: &Worker) -> RemoteFilesService {
    RemoteFilesService(worker.sessions.clone())
}

fn target() -> ExecutionFileTarget {
    ExecutionFileTarget {
        project_path: "/fixture".into(),
        file_path: "notes.txt".into(),
    }
}

fn save(content: String, expected_revision: &str) -> ExecutionFileSave {
    ExecutionFileSave {
        target: target(),
        request: SaveTextRequest {
            content,
            expected_revision: expected_revision.into(),
            conflict_resolution: FileSaveConflictResolution::Reject,
        },
    }
}

fn directory() -> ExecutionDirectoryCreation {
    ExecutionDirectoryCreation {
        parent_path: "/fixture".into(),
        name: "new".into(),
    }
}

fn domain_code<T>(result: ExecutorResult<T>) -> (ErrorCode, String, u16) {
    let error = result.err().expect("the call fails");
    let error =
        as_domain_error(error.as_ref()).unwrap_or_else(|| panic!("not a domain error: {error}"));
    (error.code, error.message.clone(), error.status)
}

fn assert_unknown<T>(result: ExecutorResult<T>) {
    let error = result.err().expect("the read fails");
    let error = as_agent_call_error(error.as_ref())
        .unwrap_or_else(|| panic!("not an agent call error: {error}"));
    assert_eq!(error.outcome, AgentDeliveryOutcome::Unknown);
}

fn unknown_save() -> (ErrorCode, String, u16) {
    (
        ErrorCode::FILE_SAVE_OUTCOME_UNKNOWN,
        "Save could not be confirmed. Reload the file before saving again.".into(),
        503,
    )
}

fn unknown_creation() -> (ErrorCode, String, u16) {
    (
        ErrorCode::FILE_CREATE_OUTCOME_UNKNOWN,
        "Directory creation could not be confirmed. Refresh the directory before trying again."
            .into(),
        503,
    )
}

#[tokio::test]
async fn listings_and_identities_use_their_own_methods_and_lanes() {
    LocalSet::new()
        .run_until(async {
            let worker = Worker::new(reply(json!(null)));
            let service = files(&worker);
            let directory = || ExecutionDirectoryRequest {
                directory_path: Some("/fixture/src".into()),
            };
            assert!(service.tree(directory(), None).await.is_err());
            assert!(service.browse(directory(), None).await.is_err());
            assert!(
                service
                    .list(
                        ExecutionFileListRequest {
                            project_path: "/fixture".into(),
                        },
                        None
                    )
                    .await
                    .is_err()
            );
            assert!(service.identity(target(), None).await.is_err());
            assert!(service.revision(target(), None).await.is_err());
            assert_eq!(
                worker.methods(),
                [
                    (RpcLane::Bulk, "files.tree".to_owned()),
                    (RpcLane::Bulk, "files.browse".to_owned()),
                    (RpcLane::Bulk, "files.list".to_owned()),
                    (RpcLane::Primary, "files.identity".to_owned()),
                    (RpcLane::Primary, "files.revision".to_owned()),
                ]
            );
            let calls = worker.calls.borrow();
            assert_eq!(calls[0].request, json!({"directoryPath": "/fixture/src"}));
            assert_eq!(calls[2].request, json!({"projectPath": "/fixture"}));
            assert_eq!(
                calls[3].request,
                json!({"projectPath": "/fixture", "filePath": "notes.txt"})
            );
        })
        .await;
}

#[tokio::test]
async fn smaller_read_limits_travel_with_the_target_and_bound_the_reply() {
    LocalSet::new()
        .run_until(async {
            let worker = Worker::new(reply(
                json!({"path":"/fixture/notes.txt","revision":"v1:example","data":"YWJj"}),
            ));
            let service = files(&worker);
            let read = |limit| {
                service.read_bounded(
                    garcon_interface::files::ExecutionFileReadRequest {
                        target: target(),
                        max_bytes: Some(limit),
                    },
                    None,
                )
            };
            assert_eq!(domain_code(read(2).await).0, ErrorCode::FILE_TOO_LARGE);
            assert_eq!(read(3).await.unwrap().bytes, b"abc");
            let call = &worker.calls.borrow()[0].request;
            garcon_link::file_protocol::validate_file_rpc_request("files.read", call).unwrap();
            let decoded: garcon_interface::files::ExecutionFileReadRequest =
                serde::Deserialize::deserialize(call).unwrap();
            assert_eq!(decoded.target, target());
            assert_eq!(decoded.max_bytes, Some(2));
        })
        .await;
}

#[tokio::test]
async fn a_read_with_an_invalid_revision_is_refused() {
    LocalSet::new()
        .run_until(async {
            let worker = Worker::new(reply(json!({
                "path": "/fixture/notes.txt",
                "revision": "not-a-revision",
                "data": "",
            })));
            assert!(files(&worker).read(target(), None).await.is_err());
            assert_eq!(worker.methods(), [(RpcLane::Bulk, "files.read".to_owned())]);
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn transfers_get_thirty_seconds_unless_the_caller_sets_a_timeout() {
    LocalSet::new()
        .run_until(async {
            let cancelled = Rc::new(Cell::new(false));
            let worker = Worker::new(hold(cancelled.clone()));
            let started = time::Instant::now();
            assert_unknown(files(&worker).read(target(), None).await);
            let waited = started.elapsed();
            assert!(
                waited >= Duration::from_secs(30) && waited < Duration::from_secs(31),
                "{waited:?}"
            );
            time::sleep(Duration::from_millis(1)).await;
            assert!(
                cancelled.replace(false),
                "the expired read is cancelled on the worker"
            );

            let started = time::Instant::now();
            let options = Some(ExecutorCallOptions {
                timeout_ms: Some(2_000.0),
                ..Default::default()
            });
            assert_unknown(files(&worker).read(target(), options).await);
            let waited = started.elapsed();
            assert!(
                waited >= Duration::from_secs(2) && waited < Duration::from_secs(3),
                "{waited:?}"
            );
            time::sleep(Duration::from_millis(1)).await;
            assert!(
                cancelled.replace(false),
                "the expired read is cancelled on the worker"
            );
        })
        .await;
}

#[tokio::test]
async fn saves_that_cannot_be_valid_are_refused_before_dispatch() {
    LocalSet::new()
        .run_until(async {
            let worker = Worker::new(reply(json!(null)));
            assert_eq!(
                domain_code(
                    files(&worker)
                        .save(save("x".repeat(MAX_FILE_SAVE_BYTES + 1), "v1:old"), None)
                        .await
                ),
                (
                    ErrorCode::FILE_TOO_LARGE,
                    "File exceeds the 4 MiB text save limit".into(),
                    413
                )
            );
            assert_eq!(
                domain_code(files(&worker).save(save("x".into(), "old"), None).await).1,
                "Content, expectedRevision, and conflictResolution are required"
            );
            assert!(worker.calls.borrow().is_empty());
        })
        .await;
}

#[tokio::test]
async fn unconfirmed_saves_and_directory_creations_have_an_unknown_outcome() {
    LocalSet::new()
        .run_until(async {
            for answer in [reply(json!(null)), reply(json!({"success": "maybe"}))] {
                let worker = Worker::new(answer);
                assert_eq!(
                    domain_code(
                        files(&worker)
                            .save(save("text".into(), "v1:old"), None)
                            .await
                    ),
                    unknown_save()
                );
                assert_eq!(
                    domain_code(files(&worker).create_directory(directory(), None).await),
                    unknown_creation()
                );
                let calls = worker.calls.borrow();
                assert_eq!(
                    (calls[0].lane, calls[0].method.as_str()),
                    (RpcLane::Bulk, "files.save")
                );
                assert_eq!(
                    calls[0].request,
                    json!({
                        "expectedRevision": "v1:old",
                        "conflictResolution": "reject",
                        "projectPath": "/fixture",
                        "filePath": "notes.txt",
                        "data": "dGV4dA==",
                    })
                );
                assert_eq!(
                    (calls[1].lane, calls[1].method.as_str()),
                    (RpcLane::Bulk, "files.createDirectory")
                );
                assert_eq!(
                    calls[1].request,
                    json!({"parentPath": "/fixture", "name": "new"})
                );
            }
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn a_save_cancelled_after_dispatch_has_an_unknown_outcome() {
    LocalSet::new()
        .run_until(async {
            let cancelled = Rc::new(Cell::new(false));
            let answer: Answer = hold(cancelled.clone());
            let worker = Worker::new(answer);
            let signal = CancellationToken::new();
            let stop = signal.clone();
            let calls = worker.calls.clone();
            tokio::task::spawn_local(async move {
                while calls.borrow().is_empty() {
                    time::sleep(Duration::from_millis(1)).await;
                }
                stop.cancel();
            });
            let result = files(&worker)
                .save(
                    save("text".into(), "v1:old"),
                    Some(ExecutorCallOptions {
                        signal: Some(signal),
                        ..Default::default()
                    }),
                )
                .await;
            assert_eq!(domain_code(result), unknown_save());
            time::sleep(Duration::from_millis(1)).await;
            assert!(cancelled.get(), "the worker call is cancelled");
        })
        .await;
}
