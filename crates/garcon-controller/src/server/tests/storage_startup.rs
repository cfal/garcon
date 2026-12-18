use garcon_base::{
    json_file_store::{ReadJsonStateError, testing::hold_rename},
    panic_containment::test_fault,
    path_boundary::realpath,
    workspace_lease::{AcquireWorkspaceLeaseError, WorkspaceLeaseOptions, acquire_workspace_lease},
};
use tokio::sync::oneshot;

use super::*;
use crate::fault_points::{
    BUILD_EXECUTION, START_FOUNDATION, STARTUP_METADATA_CLOSE, STARTUP_METADATA_CLOSED,
};

async fn refuses_bad_state_at_startup(file_name: &str, in_workspace: bool) {
    for is_directory in [false, true] {
        let root = tempfile::tempdir().unwrap();
        let config = config(root.path());
        let workspace = PathBuf::from(&config.workspace_dir);
        let config_dir = PathBuf::from(&config.config_dir);
        let directory = if in_workspace {
            fs::create_dir_all(&workspace).await.unwrap();
            open_workspace(&workspace).await.unwrap();
            &workspace
        } else {
            fs::create_dir_all(&config_dir).await.unwrap();
            &config_dir
        };
        let file = directory.join(file_name);
        if is_directory {
            fs::create_dir(&file).await.unwrap();
        } else {
            fs::write(&file, b"{synthetic-malformed").await.unwrap();
        }

        let error = match Controller::start_for_test(config).await {
            Ok(controller) => {
                controller.shutdown().await.unwrap();
                panic!("controller accepted an unreadable {file_name}");
            }
            Err(error) => error,
        };
        if is_directory {
            assert!(file.is_dir());
            assert!(
                matches!(error.downcast_ref(), Some(ReadJsonStateError::Io(_))),
                "{error}"
            );
        } else {
            assert!(
                matches!(error.downcast_ref(), Some(ReadJsonStateError::Corrupt(_))),
                "{error}"
            );
            assert!(error.to_string().contains(file_name), "{error}");
            assert!(error.to_string().contains("corrupt"), "{error}");
            assert!(!file.exists());
        }
        assert!(!workspace.join(WORKSPACE_LOCK_NAME).exists());
        assert!(!config_dir.join(WORKSPACE_LOCK_NAME).exists());
        assert!(!config_dir.join("runtime.json").exists());
    }
}

#[tokio::test]
async fn refuses_to_listen_with_corrupt_or_unreadable_auth_storage_at_startup() {
    LocalSet::new()
        .run_until(refuses_bad_state_at_startup("auth.json", false))
        .await;
}

#[tokio::test]
async fn refuses_to_listen_with_corrupt_or_unreadable_settings_at_startup() {
    LocalSet::new()
        .run_until(refuses_bad_state_at_startup("project-settings.json", true))
        .await;
}

#[tokio::test]
async fn startup_repair_gate_belongs_to_the_controller_being_started() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let other_root = tempfile::tempdir().unwrap();
            let mut repair = hold_metadata_repair(root.path()).await;

            let other = Controller::start_for_test(config(other_root.path()))
                .await
                .unwrap();
            tokio::time::timeout(Duration::from_secs(10), other.shutdown())
                .await
                .expect("the other controller took the repair gate")
                .unwrap();

            let controller = Controller::start_for_test(config(root.path()))
                .await
                .unwrap();
            tokio::time::timeout(Duration::from_secs(10), repair.entered())
                .await
                .expect("the started controller did not reach its repair gate");
            assert!(!controller.chats().startup_tasks().is_empty());
            repair.release();
            controller.shutdown().await.unwrap();
        })
        .await;
}

async fn assert_failed_start_drains_metadata(
    root: &Path,
    close: test_fault::Gate,
    mut closed: test_fault::Gate,
    break_boards: bool,
    expected: &str,
) {
    let (arm, armed) = oneshot::channel();
    let mut resources = ControllerResources::default();
    let outer_cleanup = resources.shutdown_phases.get_or_insert_default().clone();
    let mut startup = tokio::task::spawn_local(Controller::start_with_resources(
        config(root),
        async move |workspace| {
            let workspace = workspace.to_owned();
            if break_boards {
                fs::write(workspace.join("chat-boards.json"), b"{bad").await?;
            }
            let rename = hold_rename(&workspace.join("chat-metadata.json"), 0);
            assert!(arm.send((workspace, rename)).is_ok());
            Ok(None)
        },
        resources,
        Rc::new(create_logger("server")),
        async |_| panic!("listener bound after chat surface startup failed"),
    ));
    let (workspace, mut rename) = armed.await.unwrap();
    tokio::select! {
        biased;
        _ = &mut startup => panic!("failed startup returned before the metadata write"),
        result = tokio::time::timeout(Duration::from_secs(30), &mut rename.entered) =>
            result.expect("metadata debounce must reach its rename").unwrap(),
    }
    close.release();
    tokio::time::timeout(Duration::from_secs(30), closed.entered())
        .await
        .expect("startup metadata must close while its rename is held");
    assert!(
        outer_cleanup.borrow().is_empty(),
        "failed startup left chat cleanup with the metadata rename still held"
    );
    let options = || WorkspaceLeaseOptions {
        retries: Some(0),
        ..Default::default()
    };
    assert!(matches!(
        acquire_workspace_lease(&workspace, options()).await,
        Err(AcquireWorkspaceLeaseError::InUse(_))
    ));

    rename.release.send(Ok(())).unwrap();
    let error = startup.await.unwrap().err().expect("startup should fail");
    assert!(error.to_string().contains(expected), "{error}");
    assert!(workspace.join("chat-metadata.json").is_file());
    acquire_workspace_lease(&workspace, options())
        .await
        .unwrap()
        .release()
        .await
        .unwrap();
}

#[tokio::test]
async fn failed_chat_surface_start_drains_metadata_before_releasing_the_lease() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let scope = realpath(root.path()).await.unwrap();
            let close = test_fault::hold(STARTUP_METADATA_CLOSE, &scope);
            let closed = test_fault::pass(STARTUP_METADATA_CLOSED, &scope);

            let other_root = tempfile::tempdir().unwrap();
            let other = Controller::start_with_resources(
                config(other_root.path()),
                async |workspace| {
                    fs::write(workspace.join("chat-boards.json"), b"{bad").await?;
                    Ok(None)
                },
                ControllerResources::default(),
                Rc::new(create_logger("server")),
                async |_| panic!("listener bound after chat surface startup failed"),
            );
            let error = tokio::time::timeout(Duration::from_secs(10), other)
                .await
                .expect("the other controller took the metadata close gate")
                .err()
                .expect("malformed chat boards");
            assert!(error.to_string().contains("chat-boards.json"), "{error}");

            assert_failed_start_drains_metadata(
                root.path(),
                close,
                closed,
                true,
                "chat-boards.json",
            )
            .await;
        })
        .await;
}

#[tokio::test]
async fn failed_execution_build_drains_metadata_before_releasing_the_lease() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let scope = realpath(root.path()).await.unwrap();
            let close = test_fault::hold(STARTUP_METADATA_CLOSE, &scope);
            let closed = test_fault::pass(STARTUP_METADATA_CLOSED, &scope);
            let _build = test_fault::fail(BUILD_EXECUTION, &scope);
            assert_failed_start_drains_metadata(
                root.path(),
                close,
                closed,
                false,
                "Injected execution build failure",
            )
            .await;
        })
        .await;
}

#[tokio::test]
async fn failed_execution_foundation_start_releases_the_lease() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let scope = realpath(root.path()).await.unwrap();
            let _foundation = test_fault::fail(START_FOUNDATION, &scope);
            let config = config(root.path());
            let workspace = PathBuf::from(&config.workspace_dir);
            let error = Controller::start_for_test(config)
                .await
                .err()
                .expect("startup should fail");
            assert_eq!(error.to_string(), "Injected execution foundation failure");
            acquire_workspace_lease(
                &workspace,
                WorkspaceLeaseOptions {
                    retries: Some(0),
                    ..Default::default()
                },
            )
            .await
            .unwrap()
            .release()
            .await
            .unwrap();
        })
        .await;
}

#[tokio::test]
async fn dropped_or_failed_setup_never_reaches_either_startup_gate() {
    LocalSet::new()
        .run_until(async {
            for run_setup in [false, true] {
                let root = tempfile::tempdir().unwrap();
                let scope = realpath(root.path()).await.unwrap();
                let mut repair = hold_metadata_repair(root.path()).await;
                let mut close = test_fault::hold(STARTUP_METADATA_CLOSE, &scope);
                let setup = Controller::start_with_resources(
                    config(root.path()),
                    async |_| Err("Synthetic Local setup failure".into()),
                    ControllerResources::default(),
                    Rc::new(create_logger("server")),
                    async |_| panic!("listener bound after setup failed"),
                );
                if run_setup {
                    let error = setup.await.err().expect("setup should fail");
                    assert_eq!(error.to_string(), "Synthetic Local setup failure");
                } else {
                    drop(setup);
                }
                assert!(
                    tokio::time::timeout(Duration::ZERO, repair.entered())
                        .await
                        .is_err(),
                    "setup reached the repair gate"
                );
                assert!(
                    tokio::time::timeout(Duration::ZERO, close.entered())
                        .await
                        .is_err(),
                    "setup reached the close gate"
                );
            }
        })
        .await;
}
