use garcon_base::{
    json_file_store::{ReadJsonStateError, testing::hold_rename},
    workspace_lease::{AcquireWorkspaceLeaseError, WorkspaceLeaseOptions, acquire_workspace_lease},
};
use tokio::sync::oneshot;

use super::*;
use crate::chat_surface::{StartupMetadataCloseGate, StartupObserver};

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

        let error = match Controller::start_without_local(config).await {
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
            let (release, hold) = oneshot::channel();
            let resources = ControllerResources {
                startup_observer: StartupObserver {
                    repair: Some(hold),
                    ..Default::default()
                },
                ..Default::default()
            };

            let other = Controller::start_without_local(config(other_root.path()))
                .await
                .unwrap();
            tokio::time::timeout(Duration::from_secs(10), other.shutdown())
                .await
                .expect("the other controller took the repair gate")
                .unwrap();

            let controller = Controller::start_with_resources(
                config(root.path()),
                async |_| Ok(None),
                resources,
                Rc::new(create_logger("server")),
                bind_listener,
            )
            .await
            .unwrap();
            assert!(!controller.chats().startup_tasks().is_empty());
            release.send(()).unwrap();
            controller.shutdown().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn failed_chat_surface_start_drains_metadata_before_releasing_the_lease() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let (arm, armed) = oneshot::channel();
            let (resume, wait) = oneshot::channel();
            let (closed, reached) = oneshot::channel();
            let resources = ControllerResources {
                startup_observer: StartupObserver {
                    metadata_close: Some(StartupMetadataCloseGate {
                        resume: wait,
                        closed,
                    }),
                    ..Default::default()
                },
                ..Default::default()
            };
            let outer_cleanup = resources.closed.clone();

            let other_root = tempfile::tempdir().unwrap();
            let other = Controller::start_with_resources(
                config(other_root.path()),
                async |context| {
                    fs::write(context.workspace_dir.join("chat-boards.json"), b"{bad").await?;
                    Ok(None)
                },
                ControllerResources::default(),
                Rc::new(create_logger("server")),
                async |_, _, _| panic!("listener bound after chat surface startup failed"),
            );
            let error = tokio::time::timeout(Duration::from_secs(10), other)
                .await
                .expect("the other controller took the metadata close gate")
                .err()
                .expect("malformed chat boards");
            assert!(error.to_string().contains("chat-boards.json"), "{error}");

            let mut startup = tokio::task::spawn_local(Controller::start_with_resources(
                config(root.path()),
                async move |context| {
                    let workspace = context.workspace_dir.to_owned();
                    fs::write(workspace.join("chat-boards.json"), b"{bad").await?;
                    let rename = hold_rename(&workspace.join("chat-metadata.json"), 0);
                    assert!(arm.send((workspace, rename)).is_ok());
                    Ok(None)
                },
                resources,
                Rc::new(create_logger("server")),
                async |_, _, _| panic!("listener bound after chat surface startup failed"),
            ));
            let (workspace, mut rename) = armed.await.unwrap();
            tokio::select! {
                biased;
                _ = &mut startup => panic!("failed startup returned before the metadata write"),
                result = tokio::time::timeout(Duration::from_secs(30), &mut rename.entered) =>
                    result.expect("metadata debounce must reach its rename").unwrap(),
            }
            resume.send(()).unwrap();
            reached.await.unwrap();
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
            let error = startup.await.unwrap().err().expect("malformed chat boards");
            assert!(error.to_string().contains("chat-boards.json"), "{error}");
            assert!(workspace.join("chat-metadata.json").is_file());
            acquire_workspace_lease(&workspace, options())
                .await
                .unwrap()
                .release()
                .await
                .unwrap();
        })
        .await;
}

#[tokio::test]
async fn dropped_or_failed_setup_drops_both_startup_gates() {
    LocalSet::new()
        .run_until(async {
            for run_setup in [false, true] {
                let root = tempfile::tempdir().unwrap();
                let (release, repair) = oneshot::channel();
                let (resume, wait) = oneshot::channel();
                let (closed, mut reached) = oneshot::channel();
                let resources = ControllerResources {
                    startup_observer: StartupObserver {
                        repair: Some(repair),
                        metadata_close: Some(StartupMetadataCloseGate {
                            resume: wait,
                            closed,
                        }),
                    },
                    ..Default::default()
                };
                let setup = Controller::start_with_resources(
                    config(root.path()),
                    async |_| Err("Synthetic Local setup failure".into()),
                    resources,
                    Rc::new(create_logger("server")),
                    async |_, _, _| panic!("listener bound after setup failed"),
                );
                if run_setup {
                    let error = setup.await.err().expect("setup should fail");
                    assert_eq!(error.to_string(), "Synthetic Local setup failure");
                } else {
                    drop(setup);
                }
                assert!(release.is_closed(), "setup left the repair gate armed");
                assert!(resume.is_closed(), "setup left the close gate armed");
                assert_eq!(
                    reached.try_recv(),
                    Err(oneshot::error::TryRecvError::Closed)
                );
            }
        })
        .await;
}
