use garcon_agent_pi::pi_session_paths::native_pi_windows_path;

#[test]
fn normalizes_windows_shell_drive_prefixes_without_changing_unc_or_native_paths() {
    for root in ["/c", "/mnt/c", "/cygdrive/c"] {
        assert_eq!(
            native_pi_windows_path(&format!("{root}/project")),
            "C:\\project"
        );
    }
    for native in ["//server/share", "D:\\project", "/ordinary/path"] {
        assert_eq!(native_pi_windows_path(native), native);
    }
}

#[cfg(unix)]
mod unix {
    use std::{
        path::{Path, PathBuf},
        rc::Rc,
    };

    use garcon_agent_pi::{
        config::{PiConfig, create_pi_config},
        pi_session_paths::find_pi_session_file_by_session_id,
    };
    use garcon_interface::{host::AgentEnvironmentReader, resources::ExecutorResult};
    use serde_json::{Value, json};
    use tokio::fs;

    struct Environment {
        home: PathBuf,
        override_dir: Option<String>,
    }

    impl AgentEnvironmentReader for Environment {
        fn get(&self, name: &str) -> ExecutorResult<Option<String>> {
            Ok(match name {
                "HOME" => Some(self.home.to_str().unwrap().into()),
                "PI_CODING_AGENT_DIR" => Some("~/agent".into()),
                "PI_CODING_AGENT_SESSION_DIR" => self.override_dir.clone(),
                _ => None,
            })
        }
    }

    fn config(home: &Path, override_dir: Option<String>) -> PiConfig {
        create_pi_config(Rc::new(Environment {
            home: home.to_path_buf(),
            override_dir,
        }))
    }

    async fn put(file: PathBuf, data: Value) -> String {
        fs::create_dir_all(file.parent().unwrap()).await.unwrap();
        fs::write(&file, data.to_string()).await.unwrap();
        file.to_str().unwrap().into()
    }

    async fn lookup(project: &Path, config: &PiConfig) -> ExecutorResult<Option<String>> {
        find_pi_session_file_by_session_id("test", project.to_str().unwrap(), config).await
    }

    #[tokio::test]
    async fn resolves_env_project_and_global_session_directories_in_order_including_renamed_files()
    {
        let directory = tempfile::tempdir().unwrap();
        let home = fs::canonicalize(directory.path()).await.unwrap();
        let project = home.join("project");
        let header = json!({"type":"session", "id":"test", "cwd":project});
        let global = put(home.join("global/renamed.jsonl"), header.clone()).await;
        fs::create_dir_all(home.join("agent")).await.unwrap();
        fs::write(
            home.join("agent/settings.json"),
            "\u{feff}{\"sessionDir\":\"~/global\"}",
        )
        .await
        .unwrap();
        let settings = config(&home, None);
        assert_eq!(lookup(&project, &settings).await.unwrap(), Some(global));

        let local = put(project.join("local/date_test.jsonl"), header.clone()).await;
        put(
            project.join(".pi/settings.json"),
            json!({"sessionDir":"local"}),
        )
        .await;
        assert_eq!(lookup(&project, &settings).await.unwrap(), Some(local));

        let explicit = home.join("explicit sessions");
        let url = url::Url::from_file_path(&explicit).unwrap();
        let settings = config(&home, Some(url.to_string()));
        assert_eq!(lookup(&project, &settings).await.unwrap(), None);
        put(
            explicit.join("2026-01-01T00-00-00-000Z_other_test.jsonl"),
            json!({"type":"session", "id":"other_test", "cwd":project}),
        )
        .await;
        let archived = put(
            explicit.join("2026-01-01T00-00-00-000Z_archived.jsonl"),
            header.clone(),
        )
        .await;
        assert_eq!(lookup(&project, &settings).await.unwrap(), Some(archived));
        put(explicit.join("2026-01-01T00-00-00-000Z_test.jsonl"), header).await;
        assert!(
            lookup(&project, &settings)
                .await
                .unwrap_err()
                .to_string()
                .contains("duplicate")
        );
    }

    #[tokio::test]
    async fn matches_the_physical_cwd_pi_records_for_a_symlinked_project_in_a_shared_session_directory()
     {
        let directory = tempfile::tempdir().unwrap();
        let home = fs::canonicalize(directory.path()).await.unwrap();
        let project = home.join("project");
        let physical = home.join("targets/physical");
        fs::create_dir_all(&physical).await.unwrap();
        fs::symlink(&physical, &project).await.unwrap();
        let shared = home.join("targets/shared");
        let settings = config(&home, Some("../shared".into()));
        let file = shared.join("physical.jsonl");
        put(
            shared.join("unrelated.jsonl"),
            json!({"type":"session", "id":"test", "cwd":home}),
        )
        .await;
        for cwd in [&physical, &project] {
            let expected = put(
                file.clone(),
                json!({"type":"session", "id":"test", "cwd":cwd}),
            )
            .await;
            assert_eq!(lookup(&project, &settings).await.unwrap(), Some(expected));
        }
    }

    #[tokio::test]
    async fn ignores_invalid_project_settings_and_never_imports_another_project_from_a_shared_directory()
     {
        let directory = tempfile::tempdir().unwrap();
        let home = fs::canonicalize(directory.path()).await.unwrap();
        let project = home.join("project");
        let shared = home.join("shared");
        let settings = config(&home, None);
        put(
            home.join("agent/settings.json"),
            json!({"sessionDir":shared}),
        )
        .await;
        let project_settings = put(project.join(".pi/settings.json"), json!({})).await;
        put(
            shared.join("other_test.jsonl"),
            json!({"type":"session", "id":"test", "cwd":home.join("other")}),
        )
        .await;
        fs::write(shared.join("unrelated.jsonl"), "x".repeat(1024 * 1024 + 1))
            .await
            .unwrap();
        assert_eq!(lookup(&project, &settings).await.unwrap(), None);
        let owned = put(
            shared.join("project_test.jsonl"),
            json!({"type":"session", "id":"test", "cwd":project}),
        )
        .await;
        for invalid in ["", "{broken"] {
            fs::write(&project_settings, invalid).await.unwrap();
            assert_eq!(
                lookup(&project, &settings).await.unwrap().as_deref(),
                Some(owned.as_str())
            );
        }
        fs::write(project_settings, "{\"sessionDir\":null}")
            .await
            .unwrap();
        assert_eq!(lookup(&project, &settings).await.unwrap(), None);
    }

    #[tokio::test]
    async fn finds_relocated_project_session_directories_without_mistaking_two_paths_to_one_file_for_duplicates()
     {
        let directory = tempfile::tempdir().unwrap();
        let home = fs::canonicalize(directory.path()).await.unwrap();
        let project = home.join("project");
        let root = home.join("agent/sessions");
        fs::create_dir_all(&root).await.unwrap();
        let archive = home.join("archive");
        let header = json!({"type":"session", "id":"test"});
        let file = put(archive.join("session.jsonl"), header.clone()).await;
        fs::symlink(&file, root.join("not-a-directory"))
            .await
            .unwrap();
        fs::symlink(&archive, root.join("--old-project--"))
            .await
            .unwrap();
        fs::symlink(&archive, root.join("--other-alias--"))
            .await
            .unwrap();
        let settings = config(&home, None);
        let found = lookup(&project, &settings).await.unwrap().unwrap();
        assert_eq!(
            fs::canonicalize(found).await.unwrap(),
            fs::canonicalize(file).await.unwrap()
        );
        put(root.join("--distinct--/session.jsonl"), header).await;
        assert!(
            lookup(&project, &settings)
                .await
                .unwrap_err()
                .to_string()
                .contains("duplicate")
        );
    }

    #[tokio::test]
    async fn an_unreadable_sibling_cannot_hide_a_verified_session_or_prove_a_missing_one() {
        use std::{io::ErrorKind, os::unix::fs::PermissionsExt};

        let uid = tokio::process::Command::new("id")
            .arg("-u")
            .output()
            .await
            .unwrap();
        assert!(uid.status.success());
        if uid.stdout == b"0\n" {
            return;
        }
        let directory = tempfile::tempdir().unwrap();
        let home = fs::canonicalize(directory.path()).await.unwrap();
        let project = home.join("project");
        let root = home.join("agent/sessions");
        let locked = root.join("--locked--");
        fs::create_dir_all(&locked).await.unwrap();
        let writable = fs::metadata(&locked).await.unwrap().permissions();
        fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o000))
            .await
            .unwrap();
        let result = async {
            let settings = config(&home, None);
            let missing = lookup(&project, &settings).await;
            let file = put(
                root.join("--other--/session.jsonl"),
                json!({"type":"session","id":"test"}),
            )
            .await;
            let verified = lookup(&project, &settings).await;
            let explicit = lookup(
                &project,
                &config(&home, Some(locked.to_str().unwrap().into())),
            )
            .await;
            (missing, file, verified, explicit)
        }
        .await;
        fs::set_permissions(&locked, writable).await.unwrap();

        let (missing, file, verified, explicit) = result;
        for result in [missing, explicit] {
            let error = result.unwrap_err();
            assert_eq!(
                error.downcast_ref::<std::io::Error>().unwrap().kind(),
                ErrorKind::PermissionDenied
            );
        }
        assert_eq!(verified.unwrap(), Some(file));
    }

    #[tokio::test]
    async fn bounds_the_whole_header_scan_not_just_individual_lines_or_the_size_of_the_file() {
        let directory = tempfile::tempdir().unwrap();
        let home = fs::canonicalize(directory.path()).await.unwrap();
        let project = home.join("project");
        let shared = home.join("shared");
        let settings = config(&home, Some(shared.to_str().unwrap().into()));
        let header = json!({"type":"session", "id":"test", "cwd":project});
        let file = put(shared.join("renamed.jsonl"), header.clone()).await;
        let blank_lines = format!("{}\n", " ".repeat(1023)).repeat(1024);
        fs::write(&file, format!("{blank_lines}{header}"))
            .await
            .unwrap();
        assert_eq!(lookup(&project, &settings).await.unwrap(), None);
        fs::write(&file, format!("{header}\n{blank_lines}"))
            .await
            .unwrap();
        assert_eq!(
            lookup(&project, &settings).await.unwrap().as_deref(),
            Some(file.as_str())
        );
        let mut padded = header.to_string().into_bytes();
        padded.resize(blank_lines.len(), b' ');
        fs::write(&file, padded).await.unwrap();
        assert_eq!(lookup(&project, &settings).await.unwrap(), Some(file));
    }

    #[tokio::test]
    async fn skips_malformed_prefix_lines_but_never_searches_past_a_parsed_entry_for_a_matching_header()
     {
        let directory = tempfile::tempdir().unwrap();
        let home = fs::canonicalize(directory.path()).await.unwrap();
        let project = home.join("project");
        let shared = home.join("shared");
        let settings = config(&home, Some(shared.to_str().unwrap().into()));
        let header = json!({"type":"session", "id":"test", "cwd":project});
        let file = put(shared.join("renamed.jsonl"), header.clone()).await;
        fs::write(&file, format!("{{broken\nnull\n{header}\n"))
            .await
            .unwrap();
        assert_eq!(
            lookup(&project, &settings).await.unwrap().as_deref(),
            Some(file.as_str())
        );
        fs::write(&file, format!("{{\"type\":\"message\"}}\n{header}\n"))
            .await
            .unwrap();
        assert_eq!(lookup(&project, &settings).await.unwrap(), None);
        fs::write(shared.join("date_test.jsonl"), "{broken\n")
            .await
            .unwrap();
        assert!(
            lookup(&project, &settings)
                .await
                .unwrap_err()
                .to_string()
                .contains("header could not be read")
        );
    }

    #[tokio::test]
    async fn looks_in_the_default_session_root_and_refuses_ambiguous_or_unproved_identity() {
        let directory = tempfile::tempdir().unwrap();
        let home = fs::canonicalize(directory.path()).await.unwrap();
        let project = home.join("project");
        let root = home.join("agent/sessions");
        let settings = config(&home, None);
        let header = json!({"type":"session", "id":"test"});
        let first = put(root.join("--other--/renamed.jsonl"), header.clone()).await;
        assert_eq!(
            lookup(&project, &settings).await.unwrap().as_deref(),
            Some(first.as_str())
        );
        let second = put(root.join("--sibling--/date_test.jsonl"), header).await;
        assert!(
            lookup(&project, &settings)
                .await
                .unwrap_err()
                .to_string()
                .contains("duplicate")
        );
        put(
            second.clone().into(),
            json!({"type":"session", "id":"wrong"}),
        )
        .await;
        assert!(
            lookup(&project, &settings)
                .await
                .unwrap_err()
                .to_string()
                .contains("header")
        );
        fs::remove_file(&second).await.unwrap();
        fs::symlink(first, second).await.unwrap();
        assert!(
            lookup(&project, &settings)
                .await
                .unwrap_err()
                .to_string()
                .contains("regular file")
        );
    }
}
