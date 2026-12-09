//! Tests remote Files reads, saves, and directory creation, including lost
//! replies.

use crate::{remote_fault_test, support::remote_faults};

use std::time::Duration;

use futures::poll;
use garcon_base::{domain_error::as_domain_error, executor_disconnect::as_agent_call_error};
use garcon_contract::{
    error_codes::ErrorCode,
    file_contracts::{
        FileRevisionResponse, FileSaveConflictResolution, MAX_FILE_REVISION_LENGTH,
        MAX_FILE_VIEW_BYTES, SaveTextRequest,
    },
};
use garcon_interface::{
    errors::AgentDeliveryOutcome,
    execution_runtime::ExecutorAvailability,
    files::{ExecutionFileSave, ExecutionFileTarget},
    resources::ExecutorCallOptions,
};
use garcon_link::rpc_lane::RpcLane;
use remote_faults::{FrozenTime, in_both_directions};
use tokio::{fs, time::advance};

fn save(
    target: &ExecutionFileTarget,
    content: &str,
    revision: &str,
    conflict_resolution: FileSaveConflictResolution,
) -> ExecutionFileSave {
    ExecutionFileSave {
        target: target.clone(),
        request: SaveTextRequest {
            content: content.into(),
            expected_revision: revision.into(),
            conflict_resolution,
        },
    }
}

fn domain(error: &(dyn std::error::Error + 'static), code: ErrorCode, status: u16) {
    let error = as_domain_error(error).unwrap();
    assert_eq!(error.code, code);
    assert_eq!(error.status, status);
}

remote_fault_test! {
async fn an_oversized_save_revision_fails_before_accessing_the_session() {
    in_both_directions(async |fixture| {
        let files = fixture.client.get_files_service(None).await.unwrap();
        let target = ExecutionFileTarget {
            project_path: fixture.project.clone(),
            file_path: "example.txt".into(),
        };
        let mut requests = fixture.from_controller.observe("request", "files.save");
        fixture.client.dispose().await.unwrap();
        for length in [MAX_FILE_REVISION_LENGTH + 1, 17 * 1024 * 1024] {
            let revision = format!("v1:{}", "a".repeat(length - 3));
            for mode in [
                FileSaveConflictResolution::Reject,
                FileSaveConflictResolution::Overwrite,
            ] {
                let error = files
                    .save(save(&target, "x", &revision, mode), None)
                    .await
                    .unwrap_err();
                domain(error.as_ref(), ErrorCode::VALIDATION_FAILED, 400);
            }
        }
        assert!(requests.try_recv().is_err());
    })
    .await;
}
}

remote_fault_test! {
async fn only_the_original_worker_reconciles_a_parked_save() {
    remote_faults::in_both_directions_with_restarts(|_, _| (), async |fixture, ()| {
        let files = fixture.client.get_files_service(None).await.unwrap();
        let target = ExecutionFileTarget {
            project_path: fixture.project.clone(),
            file_path: "save.txt".into(),
        };
        let path = std::path::Path::new(&fixture.project).join(&target.file_path);
        let primary = fixture.controller.current().unwrap();
        let instance = fixture.integration().await.producers.scope().unwrap().instance_id;
        fs::write(&path, "original").await.unwrap();
        let initial = files.read(target.clone(), None).await.unwrap();
        let mut requests = fixture.from_controller.observe("request", "files.save");
        let mut replies = fixture.from_worker.hold_bulk("result", "files.save");
        let mut reconciliations = fixture.from_controller.observe("request", "calls.reconcile");

        let mut same = Box::pin(files.save(
            save(&target, "same worker", &initial.revision, FileSaveConflictResolution::Reject),
            None,
        ));
        let reply = tokio::select! {
            result = &mut same => panic!("first save settled before its held reply: {result:?}"),
            reply = replies.recv() => reply.unwrap(),
        };
        let same_id = requests.recv().await.unwrap().body["id"].clone();
        assert_eq!(reply.body["id"], same_id);
        assert_eq!(fs::read_to_string(&path).await.unwrap(), "same worker");
        reply.session.close(None);
        let recovered = reconciliations.recv().await.unwrap();
        assert_eq!(recovered.session.lane, RpcLane::Bulk);
        assert_ne!(recovered.session.id, reply.session.id);
        assert_eq!(recovered.body["request"]["calls"][0]["id"], same_id);
        let saved = same.await.unwrap();
        assert_eq!(saved.revision, reply.body["value"]["revision"].as_str().unwrap());
        assert_eq!(fixture.controller.current().unwrap().id, primary.id);
        assert!(requests.try_recv().is_err(), "save must not execute twice");

        let mut parked = Box::pin(files.save(
            save(&target, "old worker", &saved.revision, FileSaveConflictResolution::Reject),
            None,
        ));
        let reply = tokio::select! {
            result = &mut parked => panic!("second save settled before its held reply: {result:?}"),
            reply = replies.recv() => reply.unwrap(),
        };
        let parked_id = requests.recv().await.unwrap().body["id"].clone();
        assert_eq!(reply.body["id"], parked_id);
        assert_eq!(fs::read_to_string(&path).await.unwrap(), "old worker");

        fixture.stop_worker_for_restart().await;
        let worker = fixture.start_replacement_worker(|_, _| {}).await;
        fixture.ready_after(Some(&primary.id)).await;
        assert_ne!(fixture.integration().await.producers.scope().unwrap().instance_id, instance);
        let error = parked.await.unwrap_err();
        domain(error.as_ref(), ErrorCode::FILE_SAVE_OUTCOME_UNKNOWN, 503);

        let mut replacement_reconciliations = 0;
        while let Ok(frame) = reconciliations.try_recv() {
            replacement_reconciliations += 1;
            assert!(frame.body["request"]["calls"].as_array().unwrap().iter()
                .all(|call| call["id"] != parked_id));
        }
        assert!(replacement_reconciliations > 0, "must observe replacement reconciliation");

        let reopened = files.read(target.clone(), None).await.unwrap();
        assert_eq!(reopened.bytes, b"old worker");
        let fresh = files.save(
            save(&target, "new worker", &reopened.revision, FileSaveConflictResolution::Reject),
            None,
        ).await.unwrap();
        let fresh_request = requests.recv().await.unwrap();
        assert_ne!(fresh_request.body["id"], parked_id);
        assert_ne!(fresh_request.body["id"], same_id);
        assert!(requests.try_recv().is_err());
        assert_ne!(fresh.revision, reopened.revision);
        assert_eq!(fs::read_to_string(&path).await.unwrap(), "new worker");
        worker.dispose().await;
    }).await;
}
}

remote_fault_test! {
async fn bounded_inline_reads_and_saves_preserve_content_and_revisions_on_the_bulk_lane() {
    in_both_directions(async |fixture| {
        let files = fixture.client.get_files_service(None).await.unwrap();
        let target = ExecutionFileTarget {
            project_path: fixture.project.clone(),
            file_path: "example.txt".into(),
        };
        let path = std::path::Path::new(&fixture.project).join(&target.file_path);
        let bulk = fixture.controller.bulk().unwrap();
        let mut read_requests = fixture.from_controller.observe("request", "files.read");
        let mut save_requests = fixture.from_controller.observe("request", "files.save");
        let text = "\u{001f}".repeat(MAX_FILE_VIEW_BYTES);
        fs::write(&path, &text).await.unwrap();
        let before = files.read(target.clone(), None).await.unwrap();
        assert_eq!(before.bytes, text.as_bytes());
        let request = read_requests.recv().await.unwrap();
        assert_eq!(
            (request.session.id.as_str(), request.session.lane),
            (bulk.id.as_str(), RpcLane::Bulk)
        );
        let saved = files
            .save(
                save(
                    &target,
                    &text,
                    &before.revision,
                    FileSaveConflictResolution::Reject,
                ),
                None,
            )
            .await
            .unwrap();
        let request = save_requests.recv().await.unwrap();
        assert_eq!(
            (request.session.id.as_str(), request.session.lane),
            (bulk.id.as_str(), RpcLane::Bulk)
        );
        assert_eq!(
            files.revision(target.clone(), None).await.unwrap(),
            FileRevisionResponse::Ready {
                revision: saved.revision.clone()
            }
        );
        let error = files
            .save(
                save(
                    &target,
                    "wrong",
                    &before.revision,
                    FileSaveConflictResolution::Reject,
                ),
                None,
            )
            .await
            .unwrap_err();
        domain(error.as_ref(), ErrorCode::FILE_REVISION_CONFLICT, 409);
        let error = files
            .read(
                ExecutionFileTarget {
                    file_path: "missing".into(),
                    ..target.clone()
                },
                None,
            )
            .await
            .unwrap_err();
        domain(error.as_ref(), ErrorCode::FILE_NOT_FOUND, 404);
        assert_eq!(fs::read_to_string(&path).await.unwrap(), text);
        let oversized = text + "x";
        let error = files
            .save(
                save(
                    &target,
                    &oversized,
                    &saved.revision,
                    FileSaveConflictResolution::Overwrite,
                ),
                None,
            )
            .await
            .unwrap_err();
        domain(error.as_ref(), ErrorCode::FILE_TOO_LARGE, 413);
        fs::write(&path, &oversized).await.unwrap();
        let error = files.read(target.clone(), None).await.unwrap_err();
        domain(error.as_ref(), ErrorCode::FILE_TOO_LARGE, 413);
        for text in ["", "synthetic \u{1f642}", "\u{feff}synthetic BOM"] {
            let updated = files
                .save(
                    save(
                        &target,
                        text,
                        &saved.revision,
                        FileSaveConflictResolution::Overwrite,
                    ),
                    None,
                )
                .await
                .unwrap();
            assert_eq!(
                files.read(target.clone(), None).await.unwrap().bytes,
                text.as_bytes()
            );
            assert_eq!(
                files.revision(target.clone(), None).await.unwrap(),
                FileRevisionResponse::Ready {
                    revision: updated.revision
                }
            );
        }
        assert_eq!(
            files.identity(target, None).await.unwrap().executor_id,
            fixture.client.id()
        );
        assert_eq!(fixture.client.availability(), ExecutorAvailability::Ready);
    })
    .await;
}
}

remote_fault_test! {
async fn file_save_is_definite_before_dispatch_and_unknown_after_a_lost_commit_reply() {
    for committed in [false, true] {
        in_both_directions(async |fixture| {
            let files = fixture.client.get_files_service(None).await.unwrap();
            let target = ExecutionFileTarget {
                project_path: fixture.project.clone(),
                file_path: "file.txt".into(),
            };
            let path = std::path::Path::new(&fixture.project).join(&target.file_path);
            fs::write(&path, "original").await.unwrap();
            let revision = files.read(target.clone(), None).await.unwrap().revision;
            let mut sent = fixture.from_controller.observe("request", "files.save");
            let mut replies = fixture.from_worker.hold("result", "files.save");
            if !committed {
                fixture.controller.dispose().await;
            }
            let _time = FrozenTime::new();
            let mut saving = Box::pin(files.save(
                save(
                    &target,
                    "replacement",
                    &revision,
                    FileSaveConflictResolution::Reject,
                ),
                Some(ExecutorCallOptions {
                    timeout_ms: Some(1_000.0),
                    ..Default::default()
                }),
            ));
            if committed {
                assert!(poll!(&mut saving).is_pending());
                let reply = replies.recv().await.unwrap();
                assert_eq!(sent.recv().await.unwrap().session.id, reply.session.id);
                assert_eq!(fs::read_to_string(&path).await.unwrap(), "replacement");
                fixture.controller.dispose().await;
            }
            let (result, ()) = tokio::join!(biased;
                saving,
                advance(Duration::from_millis(1_001)),
            );
            let error = result.unwrap_err();
            if committed {
                assert_eq!(
                    as_domain_error(error.as_ref()).unwrap().code,
                    ErrorCode::FILE_SAVE_OUTCOME_UNKNOWN
                );
            } else {
                assert_eq!(
                    as_agent_call_error(error.as_ref()).unwrap().outcome,
                    AgentDeliveryOutcome::NotDispatched
                );
            }
            assert!(sent.try_recv().is_err());
            assert_eq!(
                fs::read_to_string(&path).await.unwrap(),
                if committed { "replacement" } else { "original" }
            );
        })
        .await;
    }
}
}

#[cfg(target_os = "linux")]
remote_fault_test! {
async fn directory_creation_is_definite_before_dispatch_and_unknown_after_a_lost_reply() {
    use garcon_interface::files::{ExecutionDirectoryCreation, ExecutionDirectoryRequest};

    for created in [false, true] {
        in_both_directions(async |fixture| {
            let files = fixture.client.get_files_service(None).await.unwrap();
            let parent = std::path::Path::new(&fixture.project).join("parent");
            fs::create_dir(&parent).await.unwrap();
            let parent_path = parent.to_str().unwrap().to_owned();
            let directory = ExecutionDirectoryRequest {
                directory_path: Some(parent_path.clone()),
            };
            assert!(files.browse(directory, None).await.unwrap().is_empty());
            let mut requests = fixture
                .from_controller
                .observe("request", "files.createDirectory");
            let mut replies = fixture.from_worker.hold("result", "files.createDirectory");
            if !created {
                fixture.controller.dispose().await;
            }
            let _time = FrozenTime::new();
            let mut creating = Box::pin(files.create_directory(
                ExecutionDirectoryCreation {
                    parent_path,
                    name: "created".into(),
                },
                Some(ExecutorCallOptions {
                    timeout_ms: Some(1_000.0),
                    ..Default::default()
                }),
            ));
            if created {
                assert!(poll!(&mut creating).is_pending());
                let reply = replies.recv().await.unwrap();
                assert_eq!(requests.recv().await.unwrap().session.id, reply.session.id);
                fixture.controller.dispose().await;
            }
            let (result, ()) = tokio::join!(biased;
                creating,
                advance(Duration::from_millis(1_001)),
            );
            let error = result.unwrap_err();
            if created {
                domain(error.as_ref(), ErrorCode::FILE_CREATE_OUTCOME_UNKNOWN, 503);
            } else {
                assert_eq!(
                    as_agent_call_error(error.as_ref()).unwrap().outcome,
                    AgentDeliveryOutcome::NotDispatched
                );
            }
            assert!(requests.try_recv().is_err());
            let mut list = fs::read_dir(parent).await.unwrap();
            if created {
                assert_eq!(
                    list.next_entry().await.unwrap().unwrap().file_name(),
                    "created"
                );
            }
            assert!(list.next_entry().await.unwrap().is_none());
        })
        .await;
    }
}
}
