use std::{path::Path, rc::Rc};

use garcon_agent_claude::native_path::{
    ClaudeNativePathOptions, ClaudeNativePathSession, create_claude_native_path,
    is_transcript_location, prepare_claude_native_session_relocation, resolve_claude_native_path,
    sanitize_claude_project_path,
};
use garcon_cases::{CaseError, replay, text};
use garcon_interface::errors::{AgentIntegrationError, AgentIntegrationErrorCode};
use garcon_js::path::native as path;
use garcon_test_doubles::{LogLevel, RecordingLogger};
use serde_json::{Value, json};
use tokio::fs;

fn options(config: &str) -> ClaudeNativePathOptions<'_> {
    ClaudeNativePathOptions {
        home_dir: "unused",
        config_home_dir: Some(config),
        logger: None,
    }
}

fn assert_logged(calls: &[(String, Value)], text: &str, field: &str, value: Value) {
    let (_, fields) = calls
        .iter()
        .find(|(message, _)| message == text)
        .unwrap_or_else(|| panic!("missing log: {text}"));
    assert_eq!(fields["agentSessionId"], "session-1");
    assert_eq!(fields[field], value);
}

async fn write_transcript(path: impl AsRef<Path>) {
    let path = path.as_ref();
    fs::create_dir_all(path.parent().unwrap()).await.unwrap();
    fs::write(path, b"{}\n").await.unwrap();
}

#[test]
fn recorded_native_path_encoding_matches() {
    replay(
        concat!(env!("CARGO_MANIFEST_DIR"), "/tests/cases/native-path"),
        |function, args| {
            if function != "sanitizeClaudeProjectPath" {
                return Err(CaseError::unhandled(function));
            }
            let path = text(function, args.first())?.expect("recorded project path");
            Ok(Value::String(sanitize_claude_project_path(path)))
        },
    );
}

#[cfg(unix)]
#[tokio::test]
async fn canonicalizes_symlinks_and_uses_claude_project_encoding() {
    let fixture = tempfile::tempdir().unwrap();
    let config = fixture.path().join("config");
    let project = fixture
        .path()
        .join("repo")
        .join(".worktrees")
        .join("simplify");
    let alias = fixture.path().join("project-alias");
    fs::create_dir_all(&project).await.unwrap();
    fs::symlink(&project, &alias).await.unwrap();
    let project = fs::canonicalize(project).await.unwrap();
    let encoded = sanitize_claude_project_path(project.to_str().unwrap());
    let expected = config
        .join("projects")
        .join(encoded)
        .join("session-1.jsonl");
    assert_eq!(
        create_claude_native_path(
            alias.to_str().unwrap(),
            "session-1",
            &options(config.to_str().unwrap())
        )
        .await
        .as_deref(),
        expected.to_str()
    );
}

#[tokio::test]
async fn normalizes_the_canonical_project_path_to_nfc() {
    let fixture = tempfile::tempdir().unwrap();
    let config = fixture.path().join("config");
    let project = fixture.path().join("cafe\u{301}");
    fs::create_dir_all(&project).await.unwrap();
    let expected = create_claude_native_path(
        project.to_str().unwrap(),
        "session-1",
        &options(config.to_str().unwrap()),
    )
    .await
    .unwrap();
    assert!(expected.ends_with(&path::join(&["-caf-", "session-1.jsonl"])));
}

#[tokio::test]
async fn recovers_a_transcript_stored_under_claude_code_encoding() {
    let fixture = tempfile::tempdir().unwrap();
    let config = fixture.path().join("config");
    let project = fixture.path().join("repo/.worktrees/synthetic");
    fs::create_dir_all(&project).await.unwrap();
    let project = project.to_str().unwrap();
    let log = Rc::new(RecordingLogger::default());
    let options = ClaudeNativePathOptions {
        logger: Some(log.clone()),
        ..options(config.to_str().unwrap())
    };
    let expected = create_claude_native_path(project, "session-1", &options)
        .await
        .unwrap();
    let stored = config.join("projects/stale/session-1.jsonl");
    write_transcript(&expected).await;
    let resolved = resolve_claude_native_path(
        ClaudeNativePathSession {
            project_path: project,
            agent_session_id: Some("session-1"),
            native_path: stored.to_str(),
        },
        &options,
    )
    .await
    .unwrap();
    assert_eq!(resolved.as_deref(), Some(expected.as_str()));
    assert_logged(
        &log.warnings(),
        "Claude stored transcript path is unavailable; using derived path",
        "derivedPath",
        json!(expected),
    );
}

#[tokio::test]
async fn recovers_within_a_custom_config_home_inferred_from_the_stored_path() {
    let fixture = tempfile::tempdir().unwrap();
    let custom = fixture.path().join("custom");
    let default = fixture.path().join("default");
    let project = fixture.path().join("repo");
    fs::create_dir_all(&project).await.unwrap();
    let custom_home = options(custom.to_str().unwrap());
    let actual = create_claude_native_path(project.to_str().unwrap(), "session-1", &custom_home)
        .await
        .unwrap();
    fs::create_dir_all(path::dirname(&actual)).await.unwrap();
    fs::write(&actual, b"{}\n").await.unwrap();
    let stored = custom
        .join("projects")
        .join("stale")
        .join("session-1.jsonl");
    let log = Rc::new(RecordingLogger::default());
    let resolved = resolve_claude_native_path(
        ClaudeNativePathSession {
            project_path: project.to_str().unwrap(),
            agent_session_id: Some("session-1"),
            native_path: stored.to_str(),
        },
        &ClaudeNativePathOptions {
            logger: Some(log.clone()),
            ..options(default.to_str().unwrap())
        },
    )
    .await
    .unwrap();
    assert_eq!(resolved.as_deref(), Some(actual.as_str()));
    assert_logged(
        &log.warnings(),
        "Claude stored transcript path is unavailable; using derived path",
        "derivedPath",
        json!(actual),
    );
}

#[tokio::test]
async fn warns_and_searches_all_project_directories_when_derivation_misses() {
    let fixture = tempfile::tempdir().unwrap();
    let config = fixture.path().join("config");
    let project = fixture.path().join("repo");
    fs::create_dir_all(&project).await.unwrap();
    let first = config.join("projects/other-one/session-1.jsonl");
    let log = Rc::new(RecordingLogger::default());
    let options = ClaudeNativePathOptions {
        logger: Some(log.clone()),
        ..options(config.to_str().unwrap())
    };
    let find_session = || ClaudeNativePathSession {
        project_path: project.to_str().unwrap(),
        agent_session_id: Some("session-1"),
        native_path: None,
    };
    assert_eq!(
        resolve_claude_native_path(find_session(), &options)
            .await
            .unwrap(),
        None
    );
    log.clear(LogLevel::Warn);
    write_transcript(&first).await;
    assert_eq!(
        resolve_claude_native_path(find_session(), &options)
            .await
            .unwrap()
            .as_deref(),
        first.to_str()
    );
    let warnings = log.warnings();
    assert_eq!(warnings.len(), 2);
    assert_logged(
        &warnings[..1],
        "Claude expected transcript path is unavailable; searching projects",
        "searchDirectories",
        json!([config.join("projects")]),
    );
    assert_logged(
        &warnings[1..],
        "Claude transcript path recovered by session search",
        "nativePath",
        json!(first),
    );
}

#[tokio::test]
async fn refuses_to_choose_between_duplicate_session_files() {
    let fixture = tempfile::tempdir().unwrap();
    let config = fixture.path().join("config");
    let project = fixture.path().join("repo");
    fs::create_dir_all(&project).await.unwrap();
    let first = config.join("projects/first/session-1.jsonl");
    let second = config.join("projects/second/session-1.jsonl");
    write_transcript(&first).await;
    write_transcript(&second).await;
    let log = Rc::new(RecordingLogger::default());
    let options = ClaudeNativePathOptions {
        logger: Some(log.clone()),
        ..options(config.to_str().unwrap())
    };
    let error = resolve_claude_native_path(
        ClaudeNativePathSession {
            project_path: project.to_str().unwrap(),
            agent_session_id: Some("session-1"),
            native_path: None,
        },
        &options,
    )
    .await
    .unwrap_err();
    let error = error.downcast_ref::<AgentIntegrationError>().unwrap();
    assert_eq!(
        error.code,
        AgentIntegrationErrorCode::TRANSCRIPT_UNAVAILABLE
    );
    assert_eq!(
        error.message,
        "Multiple Claude native transcripts match the selected session"
    );
    assert_logged(
        &log.calls()
            .into_iter()
            .filter_map(|(level, message, fields)| {
                (level == LogLevel::Error).then_some((message, fields))
            })
            .collect::<Vec<_>>(),
        "Claude transcript search found multiple files and refused to choose",
        "matches",
        json!([first, second]),
    );
}

#[tokio::test]
async fn copies_all_session_artifacts_before_removing_the_source_on_commit() {
    let root = tempfile::tempdir().unwrap();
    let config = root.path().join("config");
    let previous = root.path().join("previous");
    let next = root.path().join("next");
    let options = options(config.to_str().unwrap());
    let previous = previous.to_str().unwrap();
    let next = next.to_str().unwrap();
    let source = create_claude_native_path(previous, "session-1", &options)
        .await
        .unwrap();
    let target = create_claude_native_path(next, "session-1", &options)
        .await
        .unwrap();
    let source_dir = std::path::Path::new(&source).parent().unwrap();
    let target_dir = std::path::Path::new(&target).parent().unwrap();
    fs::create_dir_all(source_dir.join("session-1").join("nested"))
        .await
        .unwrap();
    fs::write(&source, b"{}\n").await.unwrap();
    fs::write(source_dir.join("session-1.queue.json"), b"[]\n")
        .await
        .unwrap();
    fs::write(source_dir.join("session-1/nested/fixture"), b"fixture\n")
        .await
        .unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(
            source_dir.join("session-1/nested/fixture"),
            std::fs::Permissions::from_mode(0o444),
        )
        .await
        .unwrap();
    }
    let pending = prepare_claude_native_session_relocation(
        previous,
        next,
        "session-1",
        Some(&source),
        &options,
    )
    .await
    .unwrap();
    assert_eq!(pending.native_path, target);
    assert_eq!(fs::read(&source).await.unwrap(), b"{}\n");
    assert_eq!(fs::read(&target).await.unwrap(), b"{}\n");
    assert_eq!(
        fs::read(target_dir.join("session-1.queue.json"))
            .await
            .unwrap(),
        b"[]\n"
    );
    assert_eq!(
        fs::read(target_dir.join("session-1/nested/fixture"))
            .await
            .unwrap(),
        b"fixture\n"
    );
    pending.commit().await.unwrap();
    assert!(!fs::try_exists(&source).await.unwrap());
    assert!(
        !fs::try_exists(source_dir.join("session-1.queue.json"))
            .await
            .unwrap()
    );
    assert!(!fs::try_exists(source_dir.join("session-1")).await.unwrap());
    assert!(fs::try_exists(target_dir.join("session-1")).await.unwrap());

    let returning = prepare_claude_native_session_relocation(
        next,
        previous,
        "session-1",
        Some(&pending.native_path),
        &options,
    )
    .await
    .unwrap();
    assert_eq!(returning.native_path, source);
    returning.commit().await.unwrap();
    assert!(!fs::try_exists(&target).await.unwrap());
    assert!(
        !fs::try_exists(target_dir.join("session-1.queue.json"))
            .await
            .unwrap()
    );
    assert!(!fs::try_exists(target_dir.join("session-1")).await.unwrap());
    assert_eq!(fs::read(&source).await.unwrap(), b"{}\n");
    assert_eq!(
        fs::read(source_dir.join("session-1.queue.json"))
            .await
            .unwrap(),
        b"[]\n"
    );
    assert_eq!(
        fs::read(source_dir.join("session-1/nested/fixture"))
            .await
            .unwrap(),
        b"fixture\n"
    );
}

#[tokio::test]
async fn removes_only_prepared_destination_artifacts_on_rollback() {
    let root = tempfile::tempdir().unwrap();
    let config = root.path().join("config");
    let previous = root.path().join("previous");
    let next = root.path().join("next");
    let options = options(config.to_str().unwrap());
    let previous = previous.to_str().unwrap();
    let next = next.to_str().unwrap();
    let source = create_claude_native_path(previous, "session-1", &options)
        .await
        .unwrap();
    write_transcript(&source).await;
    let source_dir = Path::new(&source).parent().unwrap();
    let queue = source_dir.join("session-1.queue.json");
    let support = source_dir.join("session-1");
    fs::write(&queue, b"[]\n").await.unwrap();
    fs::create_dir(&support).await.unwrap();
    fs::write(support.join("fixture"), b"fixture\n")
        .await
        .unwrap();
    let pending = prepare_claude_native_session_relocation(
        previous,
        next,
        "session-1",
        Some(&source),
        &options,
    )
    .await
    .unwrap();
    assert!(fs::try_exists(&pending.native_path).await.unwrap());
    let target_dir = Path::new(&pending.native_path).parent().unwrap().to_owned();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        for directory in [&target_dir, &target_dir.join("session-1")] {
            assert_eq!(
                fs::metadata(directory).await.unwrap().permissions().mode() & 0o777,
                0o700,
                "{directory:?}"
            );
        }
    }
    assert!(
        fs::try_exists(target_dir.join("session-1.queue.json"))
            .await
            .unwrap()
    );
    assert!(
        fs::try_exists(target_dir.join("session-1/fixture"))
            .await
            .unwrap()
    );
    pending.rollback().await.unwrap();
    assert!(!fs::try_exists(&pending.native_path).await.unwrap());
    assert!(
        !fs::try_exists(target_dir.join("session-1.queue.json"))
            .await
            .unwrap()
    );
    assert!(!fs::try_exists(target_dir.join("session-1")).await.unwrap());
    assert_eq!(fs::read(&source).await.unwrap(), b"{}\n");
    assert_eq!(fs::read(queue).await.unwrap(), b"[]\n");
    assert_eq!(
        fs::read(support.join("fixture")).await.unwrap(),
        b"fixture\n"
    );
}

#[tokio::test]
async fn keeps_the_destination_in_the_verbatim_source_config_home() {
    let root = tempfile::tempdir().unwrap();
    let source_config = root.path().join("cafe\u{301}");
    let current_config = root.path().join("current-config");
    let previous = root.path().join("previous");
    let next = root.path().join("next");
    fs::create_dir(&previous).await.unwrap();
    fs::create_dir(&next).await.unwrap();
    let source = source_config.join("projects/old/session-1.jsonl");
    let source = source.to_str().unwrap();
    write_transcript(&source).await;
    let source_dir = Path::new(&source).parent().unwrap();
    fs::write(source_dir.join("session-1.queue.json"), b"[]\n")
        .await
        .unwrap();
    fs::create_dir(source_dir.join("session-1")).await.unwrap();
    fs::write(source_dir.join("session-1/fixture"), b"fixture\n")
        .await
        .unwrap();
    let pending = prepare_claude_native_session_relocation(
        previous.to_str().unwrap(),
        next.to_str().unwrap(),
        "session-1",
        Some(source),
        &options(current_config.to_str().unwrap()),
    )
    .await
    .unwrap();
    assert!(Path::new(&pending.native_path).starts_with(source_config.join("projects")));
    assert!(!fs::try_exists(current_config).await.unwrap());
    assert_eq!(fs::read(&pending.native_path).await.unwrap(), b"{}\n");
    let target_dir = Path::new(&pending.native_path).parent().unwrap();
    assert_eq!(
        fs::read(target_dir.join("session-1.queue.json"))
            .await
            .unwrap(),
        b"[]\n"
    );
    assert_eq!(
        fs::read(target_dir.join("session-1/fixture"))
            .await
            .unwrap(),
        b"fixture\n"
    );
    pending.commit().await.unwrap();
    assert!(!fs::try_exists(&source).await.unwrap());
    assert_eq!(fs::read(&pending.native_path).await.unwrap(), b"{}\n");
    assert_eq!(
        fs::read(target_dir.join("session-1.queue.json"))
            .await
            .unwrap(),
        b"[]\n"
    );
    assert_eq!(
        fs::read(target_dir.join("session-1/fixture"))
            .await
            .unwrap(),
        b"fixture\n"
    );
}

#[cfg(unix)]
#[tokio::test]
async fn treats_equal_project_names_in_an_aliased_config_home_as_a_no_op() {
    let root = tempfile::tempdir().unwrap();
    let source_config = root.path().join("source-config");
    let current_config = root.path().join("current-config");
    let previous = root.path().join("project.one");
    let next = root.path().join("project-one");
    fs::create_dir(&previous).await.unwrap();
    fs::create_dir(&next).await.unwrap();
    let source_options = options(source_config.to_str().unwrap());
    let source =
        create_claude_native_path(previous.to_str().unwrap(), "session-1", &source_options)
            .await
            .unwrap();
    let target = create_claude_native_path(next.to_str().unwrap(), "session-1", &source_options)
        .await
        .unwrap();
    assert_eq!(source, target);
    write_transcript(&source).await;
    let source_dir = Path::new(&source).parent().unwrap();
    fs::write(source_dir.join("session-1.queue.json"), b"[]\n")
        .await
        .unwrap();
    fs::create_dir(source_dir.join("session-1")).await.unwrap();
    fs::write(source_dir.join("session-1/fixture"), b"fixture\n")
        .await
        .unwrap();
    fs::symlink(&source_config, &current_config).await.unwrap();
    let pending = prepare_claude_native_session_relocation(
        previous.to_str().unwrap(),
        next.to_str().unwrap(),
        "session-1",
        Some(&source),
        &options(current_config.to_str().unwrap()),
    )
    .await
    .unwrap();
    assert_eq!(pending.native_path, source);
    pending.commit().await.unwrap();
    pending.rollback().await.unwrap();
    assert_eq!(fs::read(&source).await.unwrap(), b"{}\n");
    assert_eq!(
        fs::read(source_dir.join("session-1.queue.json"))
            .await
            .unwrap(),
        b"[]\n"
    );
    assert_eq!(
        fs::read(source_dir.join("session-1/fixture"))
            .await
            .unwrap(),
        b"fixture\n"
    );
}

#[cfg(unix)]
#[tokio::test]
async fn refuses_an_aliased_destination_without_removing_the_source() {
    for linked_source in [false, true] {
        let root = tempfile::tempdir().unwrap();
        let source_config = root.path().join("source-config");
        let current_config = root.path().join("current-config");
        let previous = root.path().join("previous");
        let next = root.path().join("next");
        fs::create_dir(&previous).await.unwrap();
        fs::create_dir(&next).await.unwrap();
        let source_options = options(source_config.to_str().unwrap());
        let source =
            create_claude_native_path(previous.to_str().unwrap(), "session-1", &source_options)
                .await
                .unwrap();
        let target =
            create_claude_native_path(next.to_str().unwrap(), "session-1", &source_options)
                .await
                .unwrap();
        let source_dir = Path::new(&source).parent().unwrap();
        let target_dir = Path::new(&target).parent().unwrap();
        fs::create_dir(&source_config).await.unwrap();
        fs::create_dir_all(current_config.join("projects"))
            .await
            .unwrap();
        fs::symlink(
            current_config.join("projects"),
            source_config.join("projects"),
        )
        .await
        .unwrap();
        if linked_source {
            fs::create_dir_all(source_dir).await.unwrap();
            let actual = root.path().join("actual.jsonl");
            fs::write(&actual, b"{}\n").await.unwrap();
            fs::symlink(actual, &source).await.unwrap();
        } else {
            write_transcript(&source).await;
        }
        fs::symlink(source_dir, target_dir).await.unwrap();
        fs::write(source_dir.join("session-1.queue.json"), b"[]\n")
            .await
            .unwrap();
        fs::create_dir(source_dir.join("session-1")).await.unwrap();
        fs::write(source_dir.join("session-1/fixture"), b"fixture\n")
            .await
            .unwrap();
        let error = prepare_claude_native_session_relocation(
            previous.to_str().unwrap(),
            next.to_str().unwrap(),
            "session-1",
            Some(&source),
            &options(current_config.to_str().unwrap()),
        )
        .await
        .err()
        .unwrap();
        assert_eq!(
            error.downcast_ref::<AgentIntegrationError>().unwrap().code,
            AgentIntegrationErrorCode::TRANSCRIPT_UNAVAILABLE
        );
        assert_eq!(fs::read(&source).await.unwrap(), b"{}\n");
        assert_eq!(
            fs::read(source_dir.join("session-1.queue.json"))
                .await
                .unwrap(),
            b"[]\n"
        );
        assert_eq!(
            fs::read(source_dir.join("session-1/fixture"))
                .await
                .unwrap(),
            b"fixture\n"
        );
    }
}

#[cfg(unix)]
#[tokio::test]
async fn refuses_existing_target_artifacts_without_changing_source_or_target() {
    for artifact in 0..3 {
        let root = tempfile::tempdir().unwrap();
        let config = root.path().join("config");
        let previous = root.path().join("previous");
        let next = root.path().join("next");
        fs::create_dir(&previous).await.unwrap();
        fs::create_dir(&next).await.unwrap();
        let options = options(config.to_str().unwrap());
        let source = create_claude_native_path(previous.to_str().unwrap(), "session-1", &options)
            .await
            .unwrap();
        let target = create_claude_native_path(next.to_str().unwrap(), "session-1", &options)
            .await
            .unwrap();
        write_transcript(&source).await;
        let source_dir = Path::new(&source).parent().unwrap();
        let source_queue = source_dir.join("session-1.queue.json");
        if artifact != 1 {
            fs::write(&source_queue, b"[]\n").await.unwrap();
        }
        let target_dir = Path::new(&target).parent().unwrap();
        fs::create_dir_all(target_dir).await.unwrap();
        let target_artifacts = [
            target.clone(),
            target_dir
                .join("session-1.queue.json")
                .to_string_lossy()
                .into_owned(),
            target_dir.join("session-1").to_string_lossy().into_owned(),
        ];
        let existing = &target_artifacts[artifact];
        match artifact {
            0 => fs::write(existing, b"foreign transcript\n").await.unwrap(),
            1 => fs::symlink(root.path().join("absent"), existing)
                .await
                .unwrap(),
            _ => {
                fs::create_dir(existing).await.unwrap();
                fs::write(Path::new(existing).join("fixture"), b"foreign support\n")
                    .await
                    .unwrap();
            }
        }
        let error = prepare_claude_native_session_relocation(
            previous.to_str().unwrap(),
            next.to_str().unwrap(),
            "session-1",
            Some(&source),
            &options,
        )
        .await
        .err()
        .unwrap();
        assert!(error.to_string().contains(existing));
        assert!(error.to_string().contains("stale copy"));
        assert_eq!(fs::read(&source).await.unwrap(), b"{}\n");
        if artifact != 1 {
            assert_eq!(fs::read(&source_queue).await.unwrap(), b"[]\n");
        }
        if artifact > 0 {
            assert!(!fs::try_exists(&target).await.unwrap());
        }
        if artifact == 2 {
            assert!(!fs::try_exists(&target_artifacts[1]).await.unwrap());
        }
        match artifact {
            0 => assert_eq!(fs::read(existing).await.unwrap(), b"foreign transcript\n"),
            1 => assert_eq!(
                fs::read_link(existing).await.unwrap(),
                root.path().join("absent")
            ),
            _ => assert_eq!(
                fs::read(Path::new(existing).join("fixture")).await.unwrap(),
                b"foreign support\n"
            ),
        }
    }
}

#[cfg(unix)]
#[tokio::test]
async fn refuses_a_reported_link_whose_target_support_folder_contains_the_source() {
    let root = tempfile::tempdir().unwrap();
    let config = root.path().join("config");
    let previous = root.path().join("previous");
    let next = root.path().join("next");
    fs::create_dir(&previous).await.unwrap();
    fs::create_dir(&next).await.unwrap();
    let options = options(config.to_str().unwrap());
    let source = create_claude_native_path(previous.to_str().unwrap(), "session-1", &options)
        .await
        .unwrap();
    let target = create_claude_native_path(next.to_str().unwrap(), "session-1", &options)
        .await
        .unwrap();
    let target_dir = Path::new(&target).parent().unwrap();
    let history = target_dir.join("session-1/history.jsonl");
    fs::create_dir_all(history.parent().unwrap()).await.unwrap();
    fs::write(&history, b"native history\n").await.unwrap();
    fs::create_dir_all(Path::new(&source).parent().unwrap())
        .await
        .unwrap();
    fs::symlink(&history, &source).await.unwrap();
    let error = prepare_claude_native_session_relocation(
        previous.to_str().unwrap(),
        next.to_str().unwrap(),
        "session-1",
        Some(&source),
        &options,
    )
    .await
    .err()
    .unwrap();
    assert!(
        error
            .to_string()
            .contains(target_dir.join("session-1").to_str().unwrap())
    );
    assert_eq!(fs::read(&source).await.unwrap(), b"native history\n");
    assert_eq!(fs::read(&history).await.unwrap(), b"native history\n");
    assert!(!fs::try_exists(&target).await.unwrap());
}

#[tokio::test]
async fn commit_refuses_to_remove_a_source_that_changed_after_preparation() {
    let root = tempfile::tempdir().unwrap();
    let config = root.path().join("config");
    let previous = root.path().join("previous");
    let next = root.path().join("next");
    fs::create_dir(&previous).await.unwrap();
    fs::create_dir(&next).await.unwrap();
    let options = options(config.to_str().unwrap());
    let source = create_claude_native_path(previous.to_str().unwrap(), "session-1", &options)
        .await
        .unwrap();
    write_transcript(&source).await;
    let pending = prepare_claude_native_session_relocation(
        previous.to_str().unwrap(),
        next.to_str().unwrap(),
        "session-1",
        Some(&source),
        &options,
    )
    .await
    .unwrap();
    fs::write(&source, b"changed after copy\n").await.unwrap();
    pending.commit().await.unwrap_err();
    assert_eq!(fs::read(&source).await.unwrap(), b"changed after copy\n");
    assert_eq!(fs::read(&pending.native_path).await.unwrap(), b"{}\n");
    pending.rollback().await.unwrap();
    assert_eq!(fs::read(&source).await.unwrap(), b"changed after copy\n");
}

#[tokio::test]
async fn commit_removes_only_source_artifacts_copied_during_preparation() {
    let root = tempfile::tempdir().unwrap();
    let config = root.path().join("config");
    let previous = root.path().join("previous");
    let next = root.path().join("next");
    fs::create_dir(&previous).await.unwrap();
    fs::create_dir(&next).await.unwrap();
    let options = options(config.to_str().unwrap());
    let source = create_claude_native_path(previous.to_str().unwrap(), "session-1", &options)
        .await
        .unwrap();
    write_transcript(&source).await;
    let pending = prepare_claude_native_session_relocation(
        previous.to_str().unwrap(),
        next.to_str().unwrap(),
        "session-1",
        Some(&source),
        &options,
    )
    .await
    .unwrap();
    let source_dir = Path::new(&source).parent().unwrap();
    let queue = source_dir.join("session-1.queue.json");
    let support = source_dir.join("session-1");
    fs::write(&queue, b"created after preparation\n")
        .await
        .unwrap();
    fs::create_dir(&support).await.unwrap();
    fs::write(support.join("fixture"), b"created after preparation\n")
        .await
        .unwrap();
    pending.commit().await.unwrap();
    assert!(!fs::try_exists(&source).await.unwrap());
    assert_eq!(
        fs::read(&queue).await.unwrap(),
        b"created after preparation\n"
    );
    assert_eq!(
        fs::read(support.join("fixture")).await.unwrap(),
        b"created after preparation\n"
    );
    assert_eq!(fs::read(&pending.native_path).await.unwrap(), b"{}\n");
}

#[tokio::test]
async fn rejects_session_ids_that_could_escape_recursive_artifact_cleanup() {
    let err =
        prepare_claude_native_session_relocation("old", "new", "../escape", None, &options("fake"))
            .await
            .err()
            .expect("must reject before accessing disk");
    let err = err.downcast_ref::<AgentIntegrationError>().unwrap();
    assert_eq!(err.code, AgentIntegrationErrorCode::TRANSCRIPT_UNAVAILABLE);
    assert_eq!(
        err.message,
        "Claude session transcript is outside the expected project-state directory"
    );
}

#[tokio::test]
async fn returns_a_no_op_relocation_for_the_same_canonical_project() {
    let root = tempfile::tempdir().unwrap();
    let config = root.path().join("config");
    let project = root.path().join("repo");
    fs::create_dir_all(&project).await.unwrap();
    let options = options(config.to_str().unwrap());
    let project = project.to_str().unwrap();
    let source = create_claude_native_path(project, "session-1", &options)
        .await
        .unwrap();
    fs::create_dir_all(path::dirname(&source)).await.unwrap();
    fs::write(&source, b"{}\n").await.unwrap();
    let equivalent_project = format!("{project}/.");
    let pending = prepare_claude_native_session_relocation(
        project,
        &equivalent_project,
        "session-1",
        Some(&source),
        &options,
    )
    .await
    .unwrap();
    assert_eq!(pending.native_path, source);
    pending.rollback().await.unwrap();
    pending.commit().await.unwrap();
    assert_eq!(fs::read(&source).await.unwrap(), b"{}\n");
}

#[tokio::test]
async fn rejects_missing_and_structurally_unsafe_source_transcripts() {
    let root = tempfile::tempdir().unwrap();
    let config = root.path().join("config");
    let options = options(config.to_str().unwrap());
    let error =
        prepare_claude_native_session_relocation("previous", "next", "session-1", None, &options)
            .await
            .err()
            .unwrap();
    assert_eq!(
        error.to_string(),
        "Claude session transcript could not be resolved for project-path update"
    );
    let unsafe_source = root.path().join("session-1.jsonl");
    fs::write(&unsafe_source, b"{}\n").await.unwrap();
    let error = prepare_claude_native_session_relocation(
        "previous",
        "next",
        "session-1",
        unsafe_source.to_str(),
        &options,
    )
    .await
    .err()
    .unwrap();
    assert_eq!(
        error.to_string(),
        "Claude session transcript is outside the expected project-state directory"
    );
    assert_eq!(fs::read(unsafe_source).await.unwrap(), b"{}\n");
}

#[tokio::test]
async fn accepts_an_absent_or_regular_transcript_location_and_refuses_everything_else() {
    let root = tempfile::tempdir().unwrap();
    let regular = root.path().join("regular.jsonl");
    fs::write(&regular, "").await.unwrap();
    let directory = root.path().join("directory.jsonl");
    fs::create_dir(&directory).await.unwrap();
    #[cfg(unix)]
    let (linked_file, linked_directory, dangling) = {
        let linked_file = root.path().join("linked-file.jsonl");
        let linked_directory = root.path().join("linked-directory.jsonl");
        let dangling = root.path().join("dangling.jsonl");
        std::os::unix::fs::symlink(&regular, &linked_file).unwrap();
        std::os::unix::fs::symlink(&directory, &linked_directory).unwrap();
        std::os::unix::fs::symlink(root.path().join("absent"), &dangling).unwrap();
        (linked_file, linked_directory, dangling)
    };
    let not_written_yet = root.path().join("absent").join("later.jsonl");

    for accepted in [&regular, &not_written_yet] {
        assert!(
            is_transcript_location(accepted.to_str().unwrap()).await,
            "{}",
            accepted.display()
        );
    }
    assert!(!is_transcript_location(directory.to_str().unwrap()).await);
    #[cfg(unix)]
    for (refused, label) in [
        (&linked_directory, "a link to a directory"),
        (&dangling, "a dangling link"),
    ] {
        assert!(
            !is_transcript_location(refused.to_str().unwrap()).await,
            "{label}"
        );
    }
    #[cfg(unix)]
    assert!(is_transcript_location(linked_file.to_str().unwrap()).await);
}
