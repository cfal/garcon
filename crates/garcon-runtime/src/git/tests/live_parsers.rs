//! Tests the Git parsers and ref checks on output from real repositories.

use serde_json::{Value, json, to_value};
use tokio::task::LocalSet;

use crate::git::diff_file_list::{parse_name_status_z, parse_numstat_z};
use crate::git::git_fixture::GitFixture;
use crate::git::ref_validation::{assert_existing_commit_ref, assert_safe_branch_name};
use crate::git::worktree_layout::probe_worktree_layout;
use crate::git::worktree_porcelain::read_porcelain_worktree_records;
use crate::git::worktree_record::WorktreeRecord;

#[tokio::test]
async fn ref_checks_and_worktree_reads_use_live_git() {
    LocalSet::new()
        .run_until(async {
            let repo = GitFixture::with_commit().await;
            let path = repo.path().canonicalize().unwrap();
            let path = path.to_str().unwrap();
            assert!(
                assert_existing_commit_ref(path, "HEAD", "base", None)
                    .await
                    .is_ok()
            );
            let error = assert_existing_commit_ref(path, "no-such-branch", "base", None)
                .await
                .unwrap_err();
            assert_eq!(
                (error.code.as_str(), error.message.as_str()),
                ("INVALID_INPUT", "Invalid base ref.")
            );
            assert!(
                assert_safe_branch_name(path, "topic/branch", None, None)
                    .await
                    .is_ok()
            );
            let error = assert_safe_branch_name(path, "bad~name", None, None)
                .await
                .unwrap_err();
            assert_eq!(
                (error.code.as_str(), error.message.as_str()),
                ("INVALID_INPUT", "Invalid branch name.")
            );

            let layout = probe_worktree_layout(path, None).await.unwrap();
            assert_eq!(layout.worktree_root, path);
            assert_eq!(
                layout.common_dir,
                repo.path()
                    .canonicalize()
                    .unwrap()
                    .join(".git")
                    .to_str()
                    .unwrap()
            );
            let records = read_porcelain_worktree_records(path, None).await.unwrap();
            assert_eq!(
                records,
                [WorktreeRecord {
                    path: path.into(),
                    branch: "main".into(),
                    name: "main".into(),
                    is_main: true
                }]
            );
        })
        .await;
}

#[tokio::test]
async fn real_numstat_keeps_a_legal_proto_path_as_an_own_key() {
    let repo = GitFixture::with_commit().await;
    tokio::fs::write(repo.path().join("__proto__"), "one\ntwo\n")
        .await
        .unwrap();
    tokio::fs::write(repo.path().join("constructor"), "other\n")
        .await
        .unwrap();
    repo.run(&["add", "--", "__proto__", "constructor"]).await;
    let numstat = repo.run(&["diff", "--cached", "--numstat", "-z"]).await;
    let name_status = repo.run(&["diff", "--cached", "--name-status", "-z"]).await;
    let stats = parse_numstat_z(&numstat);
    let expected: Value = garcon_js::json::from_str(r#"{"stats":{"constructor":{"additions":1,"deletions":0}},"files":[{"path":"__proto__","status":"A","additions":2,"deletions":0},{"path":"constructor","status":"A","additions":1,"deletions":0}]}"#).unwrap();

    let mut stats_as_json = to_value(&stats).unwrap();
    let owned_entry = stats_as_json
        .as_object_mut()
        .unwrap()
        .shift_remove("__proto__");
    assert_eq!(owned_entry, Some(json!({"additions": 2, "deletions": 0})));
    assert_eq!(stats_as_json, expected["stats"]);
    assert_eq!(
        to_value(parse_name_status_z(&name_status, &stats)).unwrap(),
        expected["files"]
    );
}
