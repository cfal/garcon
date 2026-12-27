use std::{cell::RefCell, os::unix::fs::PermissionsExt, path::Path, rc::Rc, time::Duration};

use garcon_cases::fixtures::write_executable;
use garcon_contract::{
    git::{
        GIT_REVIEW_DOCUMENT_LIMITS, GitLineSelection, GitMutationResult, GitReviewBodyPurpose,
        GitReviewBodyState, GitReviewDocumentFileBodiesResponse, GitReviewFilePatchBody,
        GitReviewLimitReason, GitReviewMode, GitStageMode, GitWorkbenchSnapshotOptions,
        GitWorkbenchSnapshotResponse, StageHunkOptions, StageSelectionOptions,
    },
    git_error::{GitServiceError, GitServiceErrorCode},
    git_execution::{
        ExecutionGitReviewDocumentFileBodiesOptions, ExecutionStageHunkOptions,
        ExecutionStageSelectionOptions, GitExecutorScope, GitReviewDocumentRef, GitSelectionProof,
    },
};
use garcon_interface::{
    git::ExecutionGitService,
    resources::{ExecutorCallOptions, ExecutorResult},
};
use garcon_js::OptionalNullable;
use sha2::{Digest, Sha256};
use tokio::{fs, task::LocalSet};
use tokio_util::sync::CancellationToken;

use crate::{
    ChildEnvironment,
    git::{
        git_fixture::GitFixture,
        review_document_registry::{GitReviewDocumentRegistry, GitReviewDocumentRegistryOptions},
        runtime::{GitRuntime, GitRuntimeOptions},
        tests::run::{RunnerEvent, next_event},
    },
};

struct Fixture {
    git: GitRuntime,
    repo: GitFixture,
}

impl Fixture {
    async fn new() -> Self {
        Self::configured(None, None).await
    }

    async fn configured(
        max_body_bytes: Option<f64>,
        child_environment: Option<ChildEnvironment>,
    ) -> Self {
        let repo = GitFixture::with_commit().await;
        let review_registry = max_body_bytes.map(|max_body_bytes| {
            Rc::new(GitReviewDocumentRegistry::new(
                GitReviewDocumentRegistryOptions {
                    max_body_bytes,
                    ..Default::default()
                },
            ))
        });
        let git = GitRuntime::new(GitRuntimeOptions {
            protected_roots: Default::default(),
            scope: GitExecutorScope {
                executor_id: "local".into(),
                instance_id: "untracked-normalization".into(),
            },
            project_base_path: repo.path().to_str().unwrap().into(),
            child_environment,
            review_registry,
            assert_available: None,
        });
        Self { git, repo }
    }

    fn project(&self) -> &str {
        self.repo.path().to_str().unwrap()
    }

    async fn put(&self, path: &str, content: impl AsRef<[u8]>) {
        fs::write(self.repo.path().join(path), content)
            .await
            .unwrap();
    }

    async fn review(&self, file: &str) -> (GitReviewDocumentRef, GitReviewFilePatchBody) {
        let snapshot = self
            .git
            .get_workbench_snapshot(
                GitWorkbenchSnapshotOptions {
                    project_path: self.project().into(),
                    mode: GitReviewMode::Working,
                    selected_file: OptionalNullable::ABSENT,
                    context: 2,
                    body_candidate_count: None,
                },
                None,
            )
            .await
            .unwrap();
        let GitWorkbenchSnapshotResponse::Ready(ready) = snapshot.result else {
            panic!("expected an existing repository: {:?}", snapshot.result);
        };
        let document = GitReviewDocumentRef {
            executor_id: snapshot.scope.executor_id,
            instance_id: snapshot.scope.instance_id,
            document_id: ready.review_summary.document_id,
        };
        let response = self
            .git
            .get_review_document_file_bodies(
                ExecutionGitReviewDocumentFileBodiesOptions {
                    project_path: self.project().into(),
                    files: vec![file.into()],
                    purpose: GitReviewBodyPurpose::Visible,
                    document: document.clone(),
                },
                None,
            )
            .await
            .unwrap();
        let GitReviewDocumentFileBodiesResponse::Ready {
            mut files,
            deferred_files,
            ..
        } = response.result
        else {
            panic!("expected ready file bodies: {:?}", response.result);
        };
        assert!(deferred_files.is_empty(), "{deferred_files:?}");
        (document, files.shift_remove(file).unwrap())
    }

    async fn stage(
        &self,
        file: &str,
        proof: GitSelectionProof,
        selection: Selection,
        options: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<GitMutationResult> {
        match selection {
            Selection::Hunk(hunk_index) => self
                .git
                .stage_hunk(
                    ExecutionStageHunkOptions {
                        hunk: StageHunkOptions {
                            project_path: self.project().into(),
                            file: file.into(),
                            mode: GitStageMode::Stage,
                            context_lines: Some(2),
                            hunk_index,
                        },
                        proof,
                    },
                    options,
                )
                .await
                .map(|response| response.result),
            Selection::Lines(line_indices) => self
                .git
                .stage_selection(
                    ExecutionStageSelectionOptions {
                        selection: StageSelectionOptions {
                            project_path: self.project().into(),
                            file: file.into(),
                            mode: GitStageMode::Stage,
                            context_lines: Some(2),
                            selection: GitLineSelection { line_indices },
                        },
                        proof,
                    },
                    options,
                )
                .await
                .map(|response| response.result),
        }
    }

    async fn index(&self) -> Vec<u8> {
        fs::read(self.repo.path().join(".git/index")).await.unwrap()
    }

    async fn assert_no_scratch_indexes(&self) {
        let mut entries = fs::read_dir(self.repo.path().join(".git")).await.unwrap();
        while let Some(entry) = entries.next_entry().await.unwrap() {
            assert!(
                !entry
                    .file_name()
                    .to_string_lossy()
                    .starts_with(".garcon-index-")
            );
        }
    }
}

enum Selection {
    Hunk(u32),
    Lines(Vec<u32>),
}

fn proof(document: GitReviewDocumentRef, body: &GitReviewFilePatchBody) -> GitSelectionProof {
    GitSelectionProof {
        document,
        body_fingerprint: body.body_fingerprint.clone(),
        patch_digest: body.patch_digest.clone().unwrap(),
    }
}

fn assert_error<T>(result: ExecutorResult<T>, code: GitServiceErrorCode) {
    let error = result.err().expect("expected an error");
    assert_eq!(
        error.downcast_ref::<GitServiceError>().unwrap().code,
        code,
        "{error}"
    );
}

type Copied = Box<dyn FnOnce(&str)>;

thread_local! {
    static INDEX_COPIED: RefCell<Option<Copied>> = const { RefCell::new(None) };
}

pub(in crate::git) fn notify_scratch_index_copied(path: &str) {
    if let Some(notify) = INDEX_COPIED.take() {
        notify(path);
    }
}

#[tokio::test]
async fn stage_hunk_and_stage_selection_use_native_clean_conversion() {
    LocalSet::new()
        .run_until(async {
            for attributes in [false, true] {
                let newline = if attributes { "\r\n" } else { "\n" };
                for (selection, expected) in [
                    (Selection::Hunk(0), format!("one{newline}two{newline}")),
                    (Selection::Lines(vec![1]), format!("two{newline}")),
                ] {
                    let fixture = Fixture::new().await;
                    fixture.repo.run(&["config", "core.autocrlf", "true"]).await;
                    if attributes {
                        fixture.put(".gitattributes", "*.txt -text\n").await;
                    }
                    let file = "new.txt";
                    let original = "one\r\ntwo\r\n";
                    fixture.put(file, original).await;
                    let before = fixture.index().await;
                    let (document, body) = fixture.review(file).await;
                    let patch = body.patch.as_ref().unwrap();
                    assert!(
                        patch.contains(&format!("+one{newline}+two{newline}")),
                        "{patch}"
                    );
                    assert_eq!(
                        body.patch_digest.as_deref(),
                        Some(format!("{:x}", Sha256::digest(patch)).as_str())
                    );
                    assert_eq!(fixture.index().await, before);
                    fixture.assert_no_scratch_indexes().await;
                    assert!(
                        fixture
                            .stage(file, proof(document, &body), selection, None)
                            .await
                            .unwrap()
                            .success
                    );
                    assert_eq!(
                        fixture.repo.run(&["show", ":new.txt"]).await.as_bytes(),
                        expected.as_bytes()
                    );
                    assert_eq!(
                        fs::read(fixture.repo.path().join(file)).await.unwrap(),
                        original.as_bytes()
                    );
                    fixture.assert_no_scratch_indexes().await;
                }
            }
        })
        .await;
}

#[tokio::test]
async fn stage_hunk_and_stage_selection_display_and_stage_filtered_rows_using_indexed_attributes() {
    LocalSet::new()
        .run_until(async {
            for (selection, expected) in [
                (Selection::Hunk(0), "ONE\nextra\nTWO\nextra\n"),
                (Selection::Lines(vec![1, 2]), "extra\nTWO\n"),
            ] {
                let fixture = Fixture::new().await;
                fixture
                    .put(".gitattributes", "new.txt filter=normalize\n")
                    .await;
                fixture.repo.run(&["add", ".gitattributes"]).await;
                fs::remove_file(fixture.repo.path().join(".gitattributes"))
                    .await
                    .unwrap();
                fixture
                    .repo
                    .run(&[
                        "config",
                        "filter.normalize.clean",
                        r#"awk '{print toupper($0); print "extra"}'"#,
                    ])
                    .await;
                fixture.put("new.txt", "one\ntwo\n").await;
                let before = fixture.index().await;
                let (document, body) = fixture.review("new.txt").await;
                assert!(
                    body.patch
                        .as_ref()
                        .unwrap()
                        .contains("+ONE\n+extra\n+TWO\n+extra\n")
                );
                assert_eq!(body.rendered_row_count.get(), 5);
                assert_eq!(fixture.index().await, before);
                fixture
                    .stage("new.txt", proof(document, &body), selection, None)
                    .await
                    .unwrap();
                assert_eq!(fixture.repo.run(&["show", ":new.txt"]).await, expected);
                fixture.assert_no_scratch_indexes().await;
            }
        })
        .await;
}

#[tokio::test]
async fn stage_hunk_and_stage_selection_preserve_bom_eof_and_executable_mode() {
    LocalSet::new()
        .run_until(async {
            for selection in [Selection::Hunk(0), Selection::Lines(vec![0])] {
                let fixture = Fixture::new().await;
                let text = "\u{feff}no newline";
                fixture.put("new.txt", text).await;
                fs::set_permissions(
                    fixture.repo.path().join("new.txt"),
                    std::fs::Permissions::from_mode(0o755),
                )
                .await
                .unwrap();
                let (document, body) = fixture.review("new.txt").await;
                assert!(
                    body.patch
                        .as_ref()
                        .unwrap()
                        .contains("\\ No newline at end of file")
                );
                fixture
                    .stage("new.txt", proof(document, &body), selection, None)
                    .await
                    .unwrap();
                assert_eq!(
                    fixture.repo.run(&["show", ":new.txt"]).await.as_bytes(),
                    text.as_bytes()
                );
                assert!(
                    fixture
                        .repo
                        .run(&["ls-files", "-s", "new.txt"])
                        .await
                        .starts_with("100755 ")
                );
            }
        })
        .await;
}

#[tokio::test]
async fn eviction_and_changed_clean_configuration_reject_the_old_proof_before_real_intent_to_add() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::configured(Some(0.0), None).await;
            fixture.put("new.txt", "one\r\ntwo\r\n").await;
            fixture
                .repo
                .run(&["config", "core.autocrlf", "false"])
                .await;
            let (document, body) = fixture.review("new.txt").await;
            fixture.repo.run(&["config", "core.autocrlf", "true"]).await;
            assert_error(
                fixture
                    .stage(
                        "new.txt",
                        proof(document.clone(), &body),
                        Selection::Hunk(0),
                        None,
                    )
                    .await,
                GitServiceErrorCode::GIT_STALE_DOCUMENT,
            );
            assert_eq!(fixture.repo.run(&["ls-files", "new.txt"]).await, "");
            fixture.assert_no_scratch_indexes().await;
            let (refreshed, body) = fixture.review("new.txt").await;
            assert_ne!(refreshed.document_id, document.document_id);
            assert!(body.patch.as_ref().unwrap().contains("+one\n+two\n"));
        })
        .await;
}

#[tokio::test]
async fn bounds_filtered_output_and_cleans_scratch_indexes() {
    LocalSet::new()
        .run_until(async {
            for (command, state, limit) in [
                (
                    format!(
                        r"head -c {} /dev/zero | tr '\0' x",
                        GIT_REVIEW_DOCUMENT_LIMITS.max_file_patch_bytes + 1_000_000
                    ),
                    GitReviewBodyState::TooLarge,
                    Some(GitReviewLimitReason::FileTooManyBytes),
                ),
                (
                    r"printf '\0binary'".into(),
                    GitReviewBodyState::Binary,
                    Some(GitReviewLimitReason::Binary),
                ),
                ("exit 1".into(), GitReviewBodyState::Error, None),
            ] {
                let fixture = Fixture::new().await;
                fixture
                    .put(".gitattributes", "new.txt filter=normalize\n")
                    .await;
                fixture
                    .repo
                    .run(&["config", "filter.normalize.clean", &command])
                    .await;
                fixture
                    .repo
                    .run(&["config", "filter.normalize.required", "true"])
                    .await;
                fixture.put("new.txt", "small\n").await;
                let before = fixture.index().await;
                let (_, body) = fixture.review("new.txt").await;
                assert_eq!(body.body_state, state, "{body:?}");
                if limit.is_some() {
                    assert_eq!(body.limit_reason, limit);
                }
                assert_eq!(fixture.index().await, before);
                fixture.assert_no_scratch_indexes().await;
            }
        })
        .await;
}

#[tokio::test]
async fn cancelled_scratch_index_preparation_cleans_files_without_marking_a_real_mutation() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::configured(Some(0.0), None).await;
            fixture.put("new.txt", "one\n").await;
            let (document, body) = fixture.review("new.txt").await;
            let signal = CancellationToken::new();
            let reason = signal.clone();
            let before = fixture.index().await;
            let expected = before.clone();
            assert!(
                INDEX_COPIED
                    .replace(Some(Box::new(move |path| {
                        assert_eq!(std::fs::read(path).unwrap(), expected);
                        reason.cancel();
                    })))
                    .is_none()
            );
            assert_error(
                fixture
                    .stage(
                        "new.txt",
                        proof(document, &body),
                        Selection::Hunk(0),
                        Some(ExecutorCallOptions {
                            signal: Some(signal.clone()),
                            ..Default::default()
                        }),
                    )
                    .await,
                GitServiceErrorCode::GIT_TIMEOUT,
            );
            assert!(signal.is_cancelled(), "the copy barrier was not reached");
            assert_eq!(fixture.index().await, before);
            fixture.assert_no_scratch_indexes().await;
            assert_eq!(fixture.repo.run(&["ls-files", "new.txt"]).await, "");
        })
        .await;
}

fn writer_environment(tools: &Path, trace: &Path) -> (std::path::PathBuf, ChildEnvironment) {
    let path = std::env::var_os("PATH").unwrap_or_default();
    let git = std::env::split_paths(&path)
        .map(|dir| dir.join("git"))
        .find(|binary| binary.is_file())
        .unwrap()
        .canonicalize()
        .unwrap();
    write_executable(
        &tools.join("git"),
        r#"#!/bin/sh
if [ -z "${GIT_INDEX_FILE-}" ]; then
    printf '%s\n' "$1" >> "$GARCON_WRITER_TRACE"
    if [ "$1" = apply ] && [ -f .git/index.lock ]; then
        "$GARCON_REAL_GIT" "$@"
        result=$?
        if [ "$result" -ne 0 ]; then
            /bin/mv .git/index.lock .git/index
        fi
        exit "$result"
    fi
fi
exec "$GARCON_REAL_GIT" "$@"
"#,
        0o755,
    )
    .unwrap();
    let env = std::env::vars_os()
        .filter(|(key, _)| key != "PATH" && key != "GIT_INDEX_FILE")
        .chain([
            ("PATH".into(), tools.as_os_str().into()),
            ("GARCON_REAL_GIT".into(), git.as_os_str().into()),
            ("GARCON_WRITER_TRACE".into(), trace.as_os_str().into()),
        ])
        .collect::<Vec<_>>()
        .into();
    (git, env)
}

#[tokio::test]
async fn stage_hunk_and_stage_selection_preserve_an_external_writers_staging() {
    LocalSet::new().run_until(async {
        for cancelled in [false, true] {
            for selection in [Selection::Hunk(0), Selection::Lines(vec![0])] {
                let tools = tempfile::tempdir().unwrap();
                let trace = tools.path().join("commands.log");
                let (git, env) = writer_environment(tools.path(), &trace);
                let fixture = Fixture::configured(None, Some(env)).await;
                let index = fixture.repo.path().join(".git/index");
                let external_index = fixture.repo.path().join(".git/external-index");
                fs::copy(&index, &external_index).await.unwrap();
                fixture.put("new.txt", "externally staged-only content\n").await;
                let output = tokio::process::Command::new(&git)
                    .current_dir(fixture.repo.path())
                    .env("GIT_INDEX_FILE", &external_index)
                    .args(["add", "new.txt"])
                    .output().await.unwrap();
                assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
                let expected = fs::read(&external_index).await.unwrap();
                fixture.put("new.txt", "displayed content\n").await;
                let (document, body) = fixture.review("new.txt").await;
                fs::copy(&external_index, fixture.repo.path().join(".git/index.lock")).await.unwrap();
                fs::write(&trace, "").await.unwrap();
                let signal = CancellationToken::new();
                let pending = fixture.stage(
                    "new.txt", proof(document, &body), selection,
                    Some(ExecutorCallOptions { signal: Some(signal.clone()), ..Default::default() }),
                );
                tokio::pin!(pending);
                if cancelled {
                    let blocked = next_event(RunnerEvent::Retry);
                    tokio::select! {
                        event = blocked => event.unwrap(),
                        result = &mut pending => panic!("stage returned before the lock conflict: {result:?}"),
                    }
                    signal.cancel();
                    assert_eq!(fixture.index().await, expected);
                }
                assert!(tokio::time::timeout(Duration::from_secs(5), pending).await.unwrap().is_err());
                assert_eq!(fixture.index().await, expected);
                assert_eq!(fixture.repo.run(&["show", ":new.txt"]).await, "externally staged-only content\n");
                let trace = fs::read_to_string(trace).await.unwrap();
                assert!(trace.lines().any(|line| line == "apply"), "{trace}");
                assert!(!trace.lines().any(|line| matches!(line, "add" | "reset")), "{trace}");
                fixture.assert_no_scratch_indexes().await;
            }
        }
    }).await;
}

#[tokio::test]
async fn stage_hunk_and_stage_selection_preserve_creation_headers_despite_prefix_configuration() {
    LocalSet::new()
        .run_until(async {
            for intent in [false, true] {
                for (selection, expected) in [
                    (Selection::Hunk(0), "++content\nsecond\n"),
                    (Selection::Lines(vec![0]), "++content\n"),
                ] {
                    let fixture = Fixture::new().await;
                    let file = "nested/new file.txt";
                    fs::create_dir(fixture.repo.path().join("nested"))
                        .await
                        .unwrap();
                    fixture.put(file, "++content\nsecond\n").await;
                    if intent {
                        fixture.repo.run(&["add", "-N", "--", file]).await;
                    }
                    fixture.repo.run(&["config", "diff.noprefix", "true"]).await;
                    let (document, body) = fixture.review(file).await;
                    fixture
                        .stage(file, proof(document, &body), selection, None)
                        .await
                        .unwrap();
                    assert_eq!(
                        fixture.repo.run(&["show", ":nested/new file.txt"]).await,
                        expected
                    );
                    assert_eq!(
                        fixture.repo.run(&["ls-files", "--", "new file.txt"]).await,
                        ""
                    );
                }
            }
        })
        .await;
}

#[tokio::test]
async fn an_empty_numeric_selection_cannot_stage_a_header_only_empty_file() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new().await;
            fixture.put("new.txt", "one\n").await;
            let (document, body) = fixture.review("new.txt").await;
            assert_error(
                fixture
                    .stage(
                        "new.txt",
                        proof(document, &body),
                        Selection::Lines(vec![50]),
                        None,
                    )
                    .await,
                GitServiceErrorCode::GIT_INVALID_INPUT,
            );
            assert_eq!(fixture.repo.run(&["ls-files", "new.txt"]).await, "");
        })
        .await;
}

#[tokio::test]
async fn a_failed_selection_never_removes_pre_existing_intent_to_add() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new().await;
            fixture.put("new.txt", "one\n").await;
            fixture.repo.run(&["add", "-N", "new.txt"]).await;
            let (document, body) = fixture.review("new.txt").await;
            let before = fixture.repo.run(&["ls-files", "--debug", "new.txt"]).await;
            assert!(!before.is_empty());
            assert!(
                fixture
                    .stage("new.txt", proof(document, &body), Selection::Hunk(50), None)
                    .await
                    .is_err()
            );
            assert_eq!(
                fixture.repo.run(&["ls-files", "--debug", "new.txt"]).await,
                before
            );
        })
        .await;
}
