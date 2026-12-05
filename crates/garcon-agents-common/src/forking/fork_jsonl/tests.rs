use super::*;

use garcon_js::{ManualClock, json::as_number};
use serde_json::json;
use std::{
    cell::Cell,
    path::{Path, PathBuf},
};

fn request(source: &Path, cutoff_line: Option<f64>) -> ForkJsonlRequest {
    ForkJsonlRequest {
        source_path: source.to_str().unwrap().to_owned(),
        source_agent_session_id: "synthetic-source".to_owned(),
        cutoff_line,
        allow_unmaterialized_whole_session: false,
        leading_line_count: None,
        retained_message_counts: IndexMap::new(),
        rewrite_entry: None,
        transform_entries: None,
        create_target_path: None,
    }
}

async fn fork(request: ForkJsonlRequest) -> ExecutorResult<ForkJsonlOutcome> {
    fork_jsonl_transcript_with(request, &ManualClock::new(1_000), || {
        "synthetic-target".to_owned()
    })
    .await
}

fn materialized(outcome: ForkJsonlOutcome) -> (String, Option<String>) {
    match outcome {
        ForkJsonlOutcome::Materialized {
            agent_session_id,
            native_path,
            expected_semantic_digest,
        } => {
            assert_eq!(agent_session_id, "synthetic-target");
            (native_path, expected_semantic_digest)
        }
        outcome => panic!("expected materialized fork, got {outcome:?}"),
    }
}

async fn filenames(dir: &Path) -> Vec<String> {
    let mut listing = fs::read_dir(dir).await.unwrap();
    let mut names = Vec::new();
    while let Some(entry) = listing.next_entry().await.unwrap() {
        names.push(entry.file_name().into_string().unwrap());
    }
    names.sort();
    names
}

fn mutate_after_reading_first_entry(
    source: PathBuf,
    edit: impl Fn(&Path) -> io::Result<()> + 'static,
) -> Rc<RewriteEntry> {
    let edited = Cell::new(false);
    Rc::new(move |_, _| {
        if !edited.replace(true) {
            edit(&source)?;
        }
        Ok(ForkEntryRewrite::Unchanged)
    })
}

#[cfg(unix)]
async fn assert_private(path: &str) {
    use std::os::unix::fs::PermissionsExt;
    let mode = fs::metadata(path).await.unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o600);
}

#[tokio::test]
async fn transforms_a_selected_snapshot_with_access_to_the_immutable_full_source() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("source.jsonl");
    fs::write(&source, b"{\"id\":1,\"scaled\":0.0000001,\"large\":9007199254740993}\n\n{\"id\":2}\n{\"id\":3}\n{\"tail\":")
        .await
        .unwrap();
    let mut request = request(&source, Some(3.0));
    request.retained_message_counts.insert(3, 2);
    request.rewrite_entry = Some(Rc::new(|entry, context| {
        assert_eq!(context.source_agent_session_id, "synthetic-source");
        if as_number(&entry["id"]) == Some(2.0) {
            assert_eq!(context.retained_message_count, Some(2));
            Ok(ForkEntryRewrite::Replace(json!({ "id": 20 }).into()))
        } else {
            assert_eq!(context.retained_message_count, None);
            Ok(ForkEntryRewrite::Unchanged)
        }
    }));
    request.transform_entries = Some(Rc::new(|input| {
        Box::pin(async move {
            let ids = |entries: &[Opaque]| {
                entries
                    .iter()
                    .map(|entry| as_number(&entry["id"]).unwrap())
                    .collect::<Vec<_>>()
            };
            assert_eq!(ids(&input.source_entries), [1.0, 2.0, 3.0]);
            assert_eq!(ids(&input.selected_entries), [1.0, 20.0]);
            Ok(ForkTranscriptTransformResult {
                entries: input.selected_entries,
                expected_semantic_digest: Some("synthetic-digest".to_owned()),
            })
        })
    }));
    let (target, digest) = materialized(fork(request).await.unwrap());
    assert_eq!(digest.as_deref(), Some("synthetic-digest"));
    #[cfg(unix)]
    assert_private(&target).await;
    let output = fs::read(&target).await.unwrap();
    assert_eq!(
        output,
        b"{\"id\":1,\"scaled\":1e-7,\"large\":9007199254740992}\n{\"id\":20}\n"
    );
    assert_eq!(
        output,
        original_fork(&source, &dir.path().join("original.jsonl"), "point").await
    );
}

#[tokio::test]
async fn uses_a_provider_supplied_target_path_without_changing_the_default_session_id() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("source.jsonl");
    let target = dir.path().join("custom-synthetic-target.jsonl");
    let contents = b"{\"type\":\"message\",\"value\":\"source\"}\n";
    fs::write(&source, contents).await.unwrap();
    let mut request = request(&source, None);
    request.create_target_path = Some(Rc::new({
        let source = source.clone();
        let target = target.clone();
        move |input| {
            assert_eq!(Path::new(&input.source_path), source);
            assert_eq!(input.target_agent_session_id, "synthetic-target");
            assert_eq!(input.created_at_ms, 1_000);
            Ok(target.to_str().unwrap().to_owned())
        }
    }));
    let (actual, digest) = materialized(fork(request).await.unwrap());
    assert_eq!(Path::new(&actual), target);
    assert_eq!(digest, None);
    assert_eq!(fs::read(&actual).await.unwrap(), contents);
    #[cfg(unix)]
    assert_private(&actual).await;
    assert_eq!(
        filenames(dir.path()).await,
        ["custom-synthetic-target.jsonl", "source.jsonl"]
    );
}

#[tokio::test]
async fn rejects_a_whole_source_mutation_during_transformation_and_removes_the_target() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("source.jsonl");
    let target = dir.path().join("custom.jsonl");
    fs::write(&source, b"{\"id\":1}\n").await.unwrap();
    let mut request = request(&source, None);
    let expected_target = target.to_str().unwrap().to_owned();
    request.create_target_path = Some(Rc::new(move |input| {
        assert_eq!(input.target_agent_session_id, "synthetic-target");
        assert_eq!(input.created_at_ms, 1_000);
        Ok(expected_target.clone())
    }));
    request.transform_entries = Some(Rc::new(move |input| {
        let source = source.clone();
        Box::pin(async move {
            fs::write(source, b"{\"id\":2}\n").await?;
            Ok(ForkTranscriptTransformResult {
                entries: input.selected_entries,
                expected_semantic_digest: None,
            })
        })
    }));
    assert!(
        fork(request)
            .await
            .unwrap_err()
            .is::<JsonlSourcePrefixChangedError>()
    );
    assert_eq!(filenames(dir.path()).await, ["source.jsonl"]);
}

#[tokio::test]
async fn allows_an_unterminated_retained_line_to_gain_an_append_only_separator() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("source.jsonl");
    fs::write(&source, b"{\"id\":1}").await.unwrap();
    let mut request = request(&source, Some(1.0));
    request.rewrite_entry = Some(mutate_after_reading_first_entry(source, |path| {
        std::fs::write(path, b"{\"id\":1}\n{\"id\":2}\n")
    }));
    let (target, _) = materialized(fork(request).await.unwrap());
    assert_eq!(fs::read(target).await.unwrap(), b"{\"id\":1}\n");
}

#[tokio::test]
async fn rejects_extending_an_unterminated_retained_line_before_its_separator() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("source.jsonl");
    fs::write(&source, b"{\"id\":1}").await.unwrap();
    let mut request = request(&source, Some(1.0));
    request.rewrite_entry = Some(mutate_after_reading_first_entry(source, |path| {
        std::fs::write(path, b"{\"id\":1} ")
    }));
    assert!(
        fork(request)
            .await
            .unwrap_err()
            .is::<JsonlSourcePrefixChangedError>()
    );
    assert_eq!(filenames(dir.path()).await, ["source.jsonl"]);
}

#[tokio::test]
async fn leaves_a_missing_whole_session_source_unmaterialized_without_creating_a_target() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("project").join("source.jsonl");
    let mut request = request(&source, None);
    request.allow_unmaterialized_whole_session = true;
    request.create_target_path = Some(Rc::new(|_| panic!("no target for an absent transcript")));
    request.transform_entries = Some(Rc::new(|input| {
        Box::pin(async move {
            assert!(input.source_entries.is_empty());
            Ok(ForkTranscriptTransformResult {
                entries: input.selected_entries,
                expected_semantic_digest: None,
            })
        })
    }));
    assert_eq!(
        fork(request).await.unwrap(),
        ForkJsonlOutcome::Unmaterialized
    );
    assert!(filenames(dir.path()).await.is_empty());
    assert_eq!(
        fs::metadata(source).await.unwrap_err().kind(),
        io::ErrorKind::NotFound
    );
}

#[tokio::test]
async fn rejects_a_missing_whole_session_source_when_unmaterialized_forks_are_not_allowed() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("absent.jsonl");
    let failure = fork(request(&source, None)).await.unwrap_err();
    assert!(has_node_error_code(
        ErrorInput::Error(failure.as_ref()),
        "ENOENT"
    ));
    assert!(filenames(dir.path()).await.is_empty());
}

#[tokio::test]
async fn leaves_an_empty_whole_session_source_unmaterialized_without_creating_a_target() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("source.jsonl");
    for contents in [b"".as_slice(), b"\n\n"] {
        fs::write(&source, contents).await.unwrap();
        let mut request = request(&source, None);
        request.allow_unmaterialized_whole_session = true;
        assert_eq!(
            fork(request).await.unwrap(),
            ForkJsonlOutcome::Unmaterialized
        );
        assert_eq!(filenames(dir.path()).await, ["source.jsonl"]);
    }
}

#[tokio::test]
async fn leaves_a_fully_filtered_whole_session_unmaterialized_without_creating_a_target() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("source.jsonl");
    fs::write(&source, b"{\"id\":1}\n").await.unwrap();
    let mut request = request(&source, None);
    request.allow_unmaterialized_whole_session = true;
    request.create_target_path = Some(Rc::new(|_| panic!("unexpected target")));
    request.transform_entries = Some(Rc::new(|input| {
        Box::pin(async move {
            assert_eq!(input.selected_entries.len(), 1);
            Ok(ForkTranscriptTransformResult {
                entries: Vec::new(),
                expected_semantic_digest: None,
            })
        })
    }));
    assert_eq!(
        fork(request).await.unwrap(),
        ForkJsonlOutcome::Unmaterialized
    );
    assert_eq!(filenames(dir.path()).await, ["source.jsonl"]);
}

#[tokio::test]
async fn maps_a_truncated_deleted_or_invalid_source_to_a_revision_change_and_cleans_the_target() {
    for changed in [Some(b"".as_slice()), None, Some(b"{invalid}\n")] {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("source.jsonl");
        fs::write(&source, b"{\"type\":\"message\"}\n")
            .await
            .unwrap();
        let mut request = request(&source, Some(1.0));
        request.rewrite_entry =
            Some(mutate_after_reading_first_entry(
                source,
                move |path| match changed {
                    Some(bytes) => std::fs::write(path, bytes),
                    None => std::fs::remove_file(path),
                },
            ));
        assert!(
            fork(request)
                .await
                .unwrap_err()
                .is::<JsonlSourcePrefixChangedError>()
        );
        let expected: &[&str] = if changed.is_some() {
            &["source.jsonl"]
        } else {
            &[]
        };
        assert_eq!(filenames(dir.path()).await, expected);
    }
}

#[tokio::test]
async fn streaming_whole_fork_matches_the_original_on_the_same_source_bytes() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("source.jsonl");
    let original = dir.path().join("original.jsonl");
    let mut contents = b" {\"id\": 1}\r\n\r\n".to_vec();
    for id in 1..3000 {
        contents.extend(format!("{{\"id\":{id},\"text\":\"{}\"}}\n", "x".repeat(500)).as_bytes());
    }
    contents.extend_from_slice(b"{\"partial\":");
    fs::write(&source, contents).await.unwrap();
    let (rust, _) = materialized(fork(request(&source, None)).await.unwrap());
    assert_eq!(
        fs::read(rust).await.unwrap(),
        original_fork(&source, &original, "whole").await
    );
}

async fn original_fork(source: &Path, target: &Path, mode: &str) -> Vec<u8> {
    let oracle = tokio::process::Command::new("bun")
        .arg(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/oracles/fork-jsonl.ts"
        ))
        .arg(source)
        .arg(target)
        .arg(mode)
        .output()
        .await
        .unwrap();
    assert!(
        oracle.status.success(),
        "{}",
        String::from_utf8_lossy(&oracle.stderr)
    );
    fs::read(target).await.unwrap()
}

#[tokio::test]
async fn a_failing_target_path_is_lazy_and_preserves_the_original_error_and_files() {
    use std::cell::RefCell;

    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("source.jsonl");
    let sibling = dir.path().join("existing.jsonl");
    let body = b"{\"type\":\"synthetic\"}\n";
    fs::write(&sibling, body).await.unwrap();
    for (source_contents, mode) in [
        (body.as_slice(), "target-path-failure"),
        (b"", "unused-target-path"),
    ] {
        fs::write(&source, source_contents).await.unwrap();
        let events = Rc::new(RefCell::new(Vec::new()));
        let mut request = request(&source, None);
        request.allow_unmaterialized_whole_session = true;
        request.create_target_path = Some(Rc::new({
            let events = events.clone();
            move |_| {
                events.borrow_mut().push("target");
                Err(NamedError {
                    name: "TypeError".into(),
                    message: "Synthetic target path failure".into(),
                    code: None,
                }
                .into())
            }
        }));
        request.transform_entries = Some(Rc::new({
            let events = events.clone();
            move |input| {
                events.borrow_mut().push("transform");
                Box::pin(async move {
                    Ok(ForkTranscriptTransformResult {
                        entries: input.selected_entries,
                        expected_semantic_digest: None,
                    })
                })
            }
        }));
        let outcome = fork(request).await;
        let outcome = match outcome {
            Err(error) => {
                let error = error
                    .downcast_ref::<NamedError>()
                    .expect("original target path error");
                json!({"error":{"name":error.name,"message":error.message}})
            }
            Ok(ForkJsonlOutcome::Unmaterialized) => json!({"kind":"unmaterialized"}),
            outcome => panic!("unexpected fork outcome: {outcome:?}"),
        };
        let oracle = tokio::process::Command::new("bun")
            .arg(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/tests/oracles/fork-jsonl.ts"
            ))
            .arg(&source)
            .arg(&sibling)
            .arg(mode)
            .output()
            .await
            .unwrap();
        assert!(
            oracle.status.success(),
            "{}",
            String::from_utf8_lossy(&oracle.stderr)
        );
        let actual = json!({"events":*events.borrow(),"outcome":outcome});
        assert_eq!(
            serde_json::to_vec(&actual).unwrap(),
            oracle.stdout,
            "{mode}"
        );
        assert_eq!(fs::read(&source).await.unwrap(), source_contents);
        assert_eq!(fs::read(&sibling).await.unwrap(), body);
        let mut files = fs::read_dir(dir.path()).await.unwrap();
        assert!(files.next_entry().await.unwrap().is_some());
        assert!(files.next_entry().await.unwrap().is_some());
        assert!(files.next_entry().await.unwrap().is_none());
    }
}

#[tokio::test]
async fn copies_a_whole_source_that_grows_during_transformation() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("source.jsonl");
    fs::write(&source, b"{\"id\":1}\n").await.unwrap();
    let mut request = request(&source, None);
    let append_path = source.clone();
    request.transform_entries = Some(Rc::new(move |input| {
        let append_path = append_path.clone();
        Box::pin(async move {
            let mut file = fs::OpenOptions::new()
                .append(true)
                .open(append_path)
                .await?;
            file.write_all(b"{\"id\":2}\n").await?;
            file.flush().await?;
            Ok(ForkTranscriptTransformResult {
                entries: input.selected_entries,
                expected_semantic_digest: None,
            })
        })
    }));
    let (path, _) = materialized(fork(request).await.unwrap());
    assert_eq!(fs::read(path).await.unwrap(), b"{\"id\":1}\n");
    assert_eq!(fs::read(source).await.unwrap(), b"{\"id\":1}\n{\"id\":2}\n");
}

#[tokio::test]
async fn preserves_physical_line_positions_and_passes_per_entry_retained_counts() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("source.jsonl");
    let body = b"{\"type\":\"session\",\"sessionId\":\"synthetic-source\"}\n\n{\"type\":\"message\",\"content\":\"later physical entry\"}\n{\"type\":\"message\",\"content\":\"selected entry\"}\n";
    fs::write(&source, body).await.unwrap();
    let seen = Rc::new(std::cell::RefCell::new(Vec::new()));
    let mut request = request(&source, Some(4.0));
    request.retained_message_counts.insert(4, 1);
    request.rewrite_entry = Some(Rc::new({
        let seen = seen.clone();
        move |entry, context| {
            let kind = entry["type"].as_str().unwrap();
            seen.borrow_mut()
                .push((kind.to_owned(), context.retained_message_count));
            if kind == "session" {
                Ok(ForkEntryRewrite::Replace(
                    json!({
                        "type": "session", "sessionId": context.target_agent_session_id,
                    })
                    .into(),
                ))
            } else {
                Ok(ForkEntryRewrite::Unchanged)
            }
        }
    }));
    let (target, _) = materialized(fork(request).await.unwrap());
    assert_eq!(
        fs::read_to_string(target).await.unwrap(),
        std::str::from_utf8(body)
            .unwrap()
            .replacen("synthetic-source", "synthetic-target", 1)
    );
    assert_eq!(
        *seen.borrow(),
        [
            ("session".into(), None),
            ("message".into(), None),
            ("message".into(), Some(1)),
        ]
    );
}

const RETAINED: &[u8] = b"{\"type\":\"message\",\"content\":\"selected\"}\n";

#[tokio::test]
async fn allows_source_appends_after_the_retained_physical_prefix() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("source.jsonl");
    fs::write(&source, RETAINED).await.unwrap();
    let mut request = request(&source, Some(1.0));
    request.rewrite_entry = Some(mutate_after_reading_first_entry(source.clone(), |path| {
        use std::io::Write;
        std::fs::OpenOptions::new()
            .append(true)
            .open(path)?
            .write_all(b"{\"type\":\"message\",\"content\":\"later\"}\n")
    }));
    let (target, _) = materialized(fork(request).await.unwrap());
    assert_eq!(fs::read(target).await.unwrap(), RETAINED);
    assert!(fs::read(&source).await.unwrap().ends_with(b"\"later\"}\n"));
}

#[tokio::test]
async fn ignores_malformed_or_incomplete_output_beyond_the_retained_prefix() {
    for suffix in [b"{not-json}\n".as_slice(), b"{\"type\":\"message\""] {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("source.jsonl");
        fs::write(&source, [RETAINED, suffix].concat())
            .await
            .unwrap();
        let (target, _) = materialized(fork(request(&source, Some(1.0))).await.unwrap());
        assert_eq!(fs::read(target).await.unwrap(), RETAINED);
    }
}

#[tokio::test]
async fn gives_a_transform_later_entries_and_tolerates_only_a_final_incomplete_one() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("source.jsonl");
    let later = b"{\"type\":\"metadata\",\"value\":\"later\"}\n";
    let incomplete = b"{\"type\":\"partial\"\n";
    fs::write(&source, [RETAINED, later, incomplete, b"\n"].concat())
        .await
        .unwrap();
    let transform: Rc<TransformEntries> = Rc::new(|input| {
        Box::pin(async move {
            assert_eq!(input.selected_entries.len(), 1);
            assert_eq!(input.selected_entries[0]["content"], "selected");
            assert_eq!(input.source_entries.len(), 2);
            assert_eq!(input.source_entries[0]["content"], "selected");
            assert_eq!(input.source_entries[1]["value"], "later");
            Ok(ForkTranscriptTransformResult {
                entries: input.selected_entries,
                expected_semantic_digest: None,
            })
        })
    });
    let mut selected = request(&source, Some(1.0));
    selected.transform_entries = Some(transform.clone());
    let (target, _) = materialized(fork(selected).await.unwrap());
    assert_eq!(fs::read(&target).await.unwrap(), RETAINED);
    fs::remove_file(&target).await.unwrap();
    fs::write(&source, [RETAINED, incomplete, later].concat())
        .await
        .unwrap();
    let mut selected = request(&source, Some(1.0));
    selected.transform_entries = Some(transform);
    assert_eq!(
        fork(selected).await.unwrap_err().to_string(),
        format!("Invalid JSONL at {}:2", source.display())
    );
    assert!(!fs::try_exists(target).await.unwrap());
}

#[tokio::test]
async fn rejects_removal_of_the_retained_line_terminator() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("source.jsonl");
    fs::write(&source, b"{\"id\":1}\n").await.unwrap();
    let mut request = request(&source, Some(1.0));
    request.rewrite_entry = Some(mutate_after_reading_first_entry(source, |path| {
        std::fs::write(path, b"{\"id\":1}")
    }));
    assert!(
        fork(request)
            .await
            .unwrap_err()
            .is::<JsonlSourcePrefixChangedError>()
    );
    assert!(
        !fs::try_exists(dir.path().join("synthetic-target.jsonl"))
            .await
            .unwrap()
    );
}

#[tokio::test]
async fn preserves_an_initial_source_read_failure() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("source.jsonl");
    let error = fork(request(&source, Some(1.0))).await.unwrap_err();
    assert_eq!(
        error.downcast_ref::<io::Error>().unwrap().kind(),
        io::ErrorKind::NotFound
    );
    assert!(has_node_error_code(
        ErrorInput::Error(error.as_ref()),
        "ENOENT"
    ));
    assert!(filenames(dir.path()).await.is_empty());
}

#[tokio::test]
async fn rejects_the_unmaterialized_option_for_message_point_forks() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("source.jsonl");
    fs::write(&source, []).await.unwrap();
    let mut request = request(&source, Some(0.0));
    request.allow_unmaterialized_whole_session = true;
    assert_eq!(
        fork(request).await.unwrap_err().to_string(),
        "Only whole-session JSONL forks can remain unmaterialized"
    );
    assert_eq!(filenames(dir.path()).await, ["source.jsonl"]);
}

#[tokio::test]
async fn rejects_a_rendered_entry_mutation_inside_the_retained_physical_prefix() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("source.jsonl");
    fs::write(&source, RETAINED).await.unwrap();
    let mut request = request(&source, Some(1.0));
    request.rewrite_entry = Some(mutate_after_reading_first_entry(source, |path| {
        std::fs::write(path, b"{\"type\":\"message\",\"content\":\"changed\"}\n")
    }));
    assert!(
        fork(request)
            .await
            .unwrap_err()
            .is::<JsonlSourcePrefixChangedError>()
    );
    assert_eq!(filenames(dir.path()).await, ["source.jsonl"]);
}

#[tokio::test]
async fn rejects_a_non_rendered_native_entry_mutation_inside_the_retained_physical_prefix() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("source.jsonl");
    fs::write(
        &source,
        [
            b"{\"type\":\"session_meta\",\"cwd\":\"/before\"}\n".as_slice(),
            RETAINED,
        ]
        .concat(),
    )
    .await
    .unwrap();
    let mut request = request(&source, Some(2.0));
    request.rewrite_entry = Some(mutate_after_reading_first_entry(source, |path| {
        std::fs::write(
            path,
            [
                b"{\"type\":\"session_meta\",\"cwd\":\"/after\"}\n".as_slice(),
                RETAINED,
            ]
            .concat(),
        )
    }));
    assert!(
        fork(request)
            .await
            .unwrap_err()
            .is::<JsonlSourcePrefixChangedError>()
    );
    assert_eq!(filenames(dir.path()).await, ["source.jsonl"]);
}

#[tokio::test]
async fn streams_a_long_whole_session_fork_byte_for_byte_while_yielding_to_the_event_loop() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let dir = tempfile::tempdir().unwrap();
            let source = dir.path().join("source.jsonl");
            let mut bytes = Vec::new();
            let content = format!("synthetic {}", "generic ".repeat(20));
            for index in 0..20_000 {
                if index == 10 {
                    bytes.push(b'\n');
                }
                serde_json::to_writer(
                    &mut bytes,
                    &json!({
                        "type": "message", "index": index, "content": content,
                    }),
                )
                .unwrap();
                bytes.push(b'\n');
            }
            fs::write(&source, &bytes).await.unwrap();
            let turns = Rc::new(Cell::new(0));
            let probe = tokio::task::spawn_local({
                let turns = turns.clone();
                async move {
                    loop {
                        garcon_base::event_loop::yield_to_event_loop().await;
                        turns.set(turns.get() + 1);
                    }
                }
            });
            let mut request = request(&source, None);
            request.rewrite_entry = Some(Rc::new(|_, _| Ok(ForkEntryRewrite::Unchanged)));
            let result = fork(request).await;
            probe.abort();
            assert!(probe.await.unwrap_err().is_cancelled());
            let (target, _) = materialized(result.unwrap());
            assert_eq!(fs::read(target).await.unwrap(), bytes);
            assert!(turns.get() > 10, "only {} event-loop turns", turns.get());
        })
        .await;
}

#[tokio::test]
async fn an_existing_exclusive_target_survives_the_create_failure() {
    use garcon_base::errors::{ErrorInput, has_node_error_code};

    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("source.jsonl");
    let target = dir.path().join("synthetic-target.jsonl");
    fs::write(&source, b"{\"id\":1}\n").await.unwrap();
    fs::write(&target, b"{\"existing\":true}\n").await.unwrap();
    let error = fork(request(&source, None)).await.unwrap_err();
    assert!(has_node_error_code(
        ErrorInput::Error(error.as_ref()),
        "EEXIST"
    ));
    assert_eq!(
        error.to_string(),
        format!("EEXIST: file already exists, open '{}'", target.display())
    );
    assert_eq!(fs::read(target).await.unwrap(), b"{\"existing\":true}\n");
}
