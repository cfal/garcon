use garcon_base::json_file_store::ReadJsonStateError;

use super::*;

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

        let error = match Controller::start(config, Rc::new(UnavailableLocalExecutor)).await {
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
