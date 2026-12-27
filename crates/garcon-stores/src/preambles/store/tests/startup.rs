use super::*;
use garcon_base::json_file_store::testing::fail_next_directory_sync;
use std::path::PathBuf;

struct Workspace(tempfile::TempDir);

impl Workspace {
    async fn create() -> Self {
        let root = Self(tempfile::tempdir().unwrap());
        root.open()
            .await
            .create(preamble(LOCAL), 0, no_references())
            .await
            .unwrap();
        root
    }
    fn dir(&self) -> PathBuf {
        self.0.path().join("preambles").join(LOCAL)
    }
    fn file(&self, name: &str) -> PathBuf {
        self.dir().join(name)
    }
    async fn open(&self) -> Rc<PreambleStore> {
        PreambleStore::open(self.0.path()).await.unwrap()
    }
    async fn edit(&self, definition: PreambleDefinition) -> Result<()> {
        let store = self.open().await;
        store
            .update(
                LOCAL.into(),
                definition,
                CatalogTimestamp::fixture(EPOCH),
                store.revision(),
                || Ok(()),
                no_references(),
            )
            .await
    }
}

#[tokio::test]
async fn restored_matching_text_cannot_break_the_whole_catalog() {
    LocalSet::new()
        .run_until(async {
            let root = Workspace::create().await;
            let mut large = preamble(LOCAL).definition;
            large.content = "a".repeat(32000);
            root.edit(large.clone()).await.unwrap();
            fs::remove_file(root.file("content.txt")).await.unwrap();
            let mut other = preamble(REMOTE);
            other.definition.content = "b".repeat(32000);
            root.open()
                .await
                .create(other, 2, no_references())
                .await
                .unwrap();
            fs::write(root.file("content.txt"), &large.content)
                .await
                .unwrap();
            for _ in 0..2 {
                let store = root.open().await;
                assert_eq!(store.snapshot().preambles[0].definition, large);
                assert!(store.snapshot().text_errors[REMOTE].contains("combined"));
                assert_eq!(
                    store.snapshot().preambles[1].definition.content,
                    "b".repeat(32000)
                );
            }
            let store = root.open().await;
            let mut definition = store.snapshot().preambles[1].definition.clone();
            definition.enabled = false;
            let _fault = fail_next_directory_sync(&root.0.path().join("preambles").join(REMOTE));
            store
                .update(
                    REMOTE.into(),
                    definition,
                    CatalogTimestamp::fixture(EPOCH),
                    store.revision(),
                    || Ok(()),
                    no_references(),
                )
                .await
                .unwrap();
            assert!(!root.open().await.snapshot().preambles[1].definition.enabled);
        })
        .await;
}

#[tokio::test]
async fn startup_flush_precedes_rename_and_deletion() {
    LocalSet::new()
        .run_until(async {
            let root = Workspace::create().await;
            let pending = root.file("content.txt.new");
            fs::rename(root.file("content.txt"), &pending)
                .await
                .unwrap();
            fs::write(root.file("content.txt"), "Old").await.unwrap();
            let failure = fail_next_directory_sync(root.0.path());
            let store = root.open().await;
            assert_eq!(store.snapshot().preambles[0].definition.content, "Content");
            assert_eq!(fs::read_to_string(&pending).await.unwrap(), "Content");
            let error = store
                .remove(LOCAL.into(), 0, no_references())
                .await
                .unwrap_err()
                .to_string();
            assert!(
                error.contains("flush") && error.contains("preambles.json"),
                "{error}"
            );
            drop(failure);
            root.open().await;
            assert!(!fs::try_exists(pending).await.unwrap());
        })
        .await;
}

#[tokio::test]
async fn unfinishable_committed_body_survives_a_failed_save() {
    LocalSet::new()
        .run_until(async {
            let root = Workspace::create().await;
            let pending = root.file("content.txt.new");
            fs::rename(root.file("content.txt"), &pending)
                .await
                .unwrap();
            fs::create_dir(root.file("content.txt")).await.unwrap();
            let store = root.open().await;
            assert_eq!(store.snapshot().preambles[0].definition.content, "Content");
            fs::remove_dir(root.file("content.txt")).await.unwrap();
            let mut edit = preamble(LOCAL).definition;
            edit.content = "Next".into();
            let failure = fail_next_directory_sync(&root.dir());
            assert!(
                store
                    .update(
                        LOCAL.into(),
                        edit,
                        CatalogTimestamp::fixture(EPOCH),
                        1,
                        || Ok(()),
                        no_references()
                    )
                    .await
                    .is_err()
            );
            drop(failure);
            assert_eq!(
                root.open().await.snapshot().preambles[0].definition.content,
                "Content"
            );
        })
        .await;
}

#[tokio::test]
async fn valid_manual_edit_beats_invalid_pending_and_preserves_other_kind() {
    LocalSet::new()
        .run_until(async {
            let root = Workspace::create().await;
            fs::write(root.file("content.txt"), "New").await.unwrap();
            fs::write(root.file("content.txt.new"), [0xff])
                .await
                .unwrap();
            fs::write(root.file("script.py"), "Foreign").await.unwrap();
            let store = root.open().await;
            assert_eq!(store.snapshot().preambles[0].definition.content, "New");
            assert_eq!(store.revision(), 2);
            assert!(!fs::try_exists(root.file("content.txt.new")).await.unwrap());
            assert_eq!(
                fs::read_to_string(root.file("script.py")).await.unwrap(),
                "Foreign"
            );
        })
        .await;
}

#[tokio::test]
async fn shipped_install_replaces_only_abandoned_writes() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let bundles = bundled::definitions().unwrap();
            for (i, name) in [
                "content.txt.new",
                ".script.py.new.123.11111111-1111-4111-8111-111111111111.tmp",
                "notes",
            ]
            .iter()
            .enumerate()
            {
                let dir = root.path().join("preambles").join(&bundles[i].id);
                fs::create_dir_all(&dir).await.unwrap();
                fs::write(dir.join(name), "Foreign").await.unwrap();
            }
            let store = initialize_preamble_store(root.path(), &ManualClock::new(0), None)
                .await
                .unwrap();
            assert_eq!(store.snapshot().preambles.len(), bundles.len() - 1);
            assert!(
                !store
                    .snapshot()
                    .preambles
                    .iter()
                    .any(|p| p.id == bundles[2].id)
            );
            assert!(
                !fs::try_exists(
                    root.path()
                        .join("preambles")
                        .join(&bundles[0].id)
                        .join("content.txt.new")
                )
                .await
                .unwrap()
            );
        })
        .await;
}

#[tokio::test]
async fn conversion_does_not_claim_old_retired_folders() {
    let root = Workspace(tempfile::tempdir().unwrap());
    fs::create_dir_all(root.dir()).await.unwrap();
    fs::write(root.file("content.txt"), "Foreign")
        .await
        .unwrap();
    let list = json!({"version":2,"revision":1,"preambles":[],"retiredPreambleIds":[LOCAL]});
    fs::write(
        root.0.path().join("preambles.json"),
        serde_json::to_vec(&list).unwrap(),
    )
    .await
    .unwrap();
    for _ in 0..2 {
        root.open().await;
        assert_eq!(
            fs::read_to_string(root.file("content.txt")).await.unwrap(),
            "Foreign"
        );
    }
}

#[tokio::test]
async fn committed_delete_cleans_each_owned_file_independently() {
    LocalSet::new()
        .run_until(async {
            let root = Workspace::create().await;
            let original = fs::read(root.0.path().join("preambles.json"))
                .await
                .unwrap();
            root.open()
                .await
                .remove(LOCAL.into(), 1, no_references())
                .await
                .unwrap();
            fs::create_dir_all(root.file("content.txt")).await.unwrap();
            let temp = ".content.txt.new.123.11111111-1111-4111-8111-111111111111.tmp";
            for name in [temp, "script.py", "notes"] {
                fs::write(root.file(name), "Keep").await.unwrap();
            }
            root.open().await;
            for name in [temp, "script.py"] {
                assert!(!fs::try_exists(root.file(name)).await.unwrap());
            }
            fs::write(root.0.path().join("preambles.json"), original)
                .await
                .unwrap();
            fs::write(root.file("script.py"), "Foreign").await.unwrap();
            root.open().await;
            assert_eq!(
                fs::read_to_string(root.file("script.py")).await.unwrap(),
                "Foreign"
            );
            assert!(fs::try_exists(root.file("notes")).await.unwrap());
        })
        .await;
}

#[cfg(unix)]
#[tokio::test]
async fn toggle_preserves_private_file_and_links_are_never_followed() {
    use std::os::unix::fs::MetadataExt;
    LocalSet::new()
        .run_until(async {
            let root = Workspace::create().await;
            let path = root.file("content.txt");
            let before = fs::metadata(&path).await.unwrap();
            assert_eq!(before.mode() & 0o777, 0o600);
            assert_eq!(
                fs::metadata(root.dir()).await.unwrap().mode() & 0o777,
                0o700
            );
            let mut toggle = preamble(LOCAL).definition;
            toggle.enabled = false;
            root.edit(toggle).await.unwrap();
            assert_eq!(fs::metadata(&path).await.unwrap().ino(), before.ino());
            fs::rename(&path, root.file("notes")).await.unwrap();
            fs::symlink(root.file("notes"), &path).await.unwrap();
            let store = root.open().await;
            assert!(store.snapshot().text_errors.contains_key(LOCAL));
            store
                .remove(LOCAL.into(), 2, no_references())
                .await
                .unwrap();
            assert_eq!(
                fs::read_to_string(root.file("notes")).await.unwrap(),
                "Content"
            );
        })
        .await;
}

#[tokio::test]
async fn kind_change_cleans_only_at_commit() {
    LocalSet::new()
        .run_until(async {
            let root = Workspace::create().await;
            let mut script = preamble(LOCAL).definition;
            script.content.clear();
            script.script = Some(
                "preamble(name='Example', groups={'default': {'guidance': 'Hi'}})"
                    .parse()
                    .unwrap(),
            );
            root.edit(script.clone()).await.unwrap();
            assert!(!fs::try_exists(root.file("content.txt")).await.unwrap());
            assert_eq!(root.open().await.snapshot().preambles[0].definition, script);
            fs::write(root.file("content.txt"), "Old").await.unwrap();
            fs::rename(root.file("script.py"), root.file("script.py.new"))
                .await
                .unwrap();
            assert_eq!(root.open().await.snapshot().preambles[0].definition, script);
            assert_eq!(
                fs::read_to_string(root.file("content.txt")).await.unwrap(),
                "Old"
            );
        })
        .await;
}

#[tokio::test]
async fn failed_new_folder_flush_never_publishes_a_body() {
    LocalSet::new()
        .run_until(async {
            let root = Workspace(tempfile::tempdir().unwrap());
            let store = root.open().await;
            let failure = fail_next_directory_sync(&root.0.path().join("preambles"));
            assert!(
                store
                    .create(preamble(LOCAL), 0, no_references())
                    .await
                    .is_err()
            );
            drop(failure);
            assert_eq!(root.open().await.revision(), 0);
            assert!(!fs::try_exists(root.file("content.txt.new")).await.unwrap());
        })
        .await;
}

#[tokio::test]
async fn failed_bundled_write_skips_only_that_entry() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let bundles = bundled::definitions().unwrap();
            let dir = root.path().join("preambles").join(&bundles[1].id);
            let _failure = garcon_base::json_file_store::testing::fail_directory_sync(&dir);
            let store = initialize_preamble_store(root.path(), &ManualClock::new(0), None)
                .await
                .unwrap();
            assert_eq!(store.snapshot().preambles.len(), bundles.len() - 1);
            assert!(
                !store
                    .snapshot()
                    .preambles
                    .iter()
                    .any(|entry| entry.id == bundles[1].id)
            );
        })
        .await;
}

#[tokio::test]
async fn unreadable_pending_blocks_hand_edit_and_repair() {
    LocalSet::new()
        .run_until(async {
            let root = Workspace::create().await;
            fs::write(root.file("content.txt"), "Edited").await.unwrap();
            fs::create_dir(root.file("content.txt.new")).await.unwrap();
            let store = root.open().await;
            assert!(store.snapshot().text_errors.contains_key(LOCAL));
            assert_eq!(store.revision(), 1);
            assert!(root.edit(preamble(LOCAL).definition).await.is_err());
            assert_eq!(
                fs::read_to_string(root.file("content.txt")).await.unwrap(),
                "Edited"
            );
            assert!(fs::try_exists(root.file("content.txt.new")).await.unwrap());
        })
        .await;
}

#[tokio::test]
async fn repair_replaces_uncommitted_pending_without_publishing_empty_text() {
    LocalSet::new()
        .run_until(async {
            let root = Workspace::create().await;
            fs::remove_file(root.file("content.txt")).await.unwrap();
            fs::write(root.file("content.txt.new"), "").await.unwrap();
            let failure = fail_next_directory_sync(&root.dir());
            assert!(root.edit(preamble(LOCAL).definition).await.is_err());
            drop(failure);
            assert!(!fs::try_exists(root.file("content.txt")).await.unwrap());
            fs::write(root.file("content.txt.new"), "Discard")
                .await
                .unwrap();
            root.edit(preamble(LOCAL).definition).await.unwrap();
            assert_eq!(
                fs::read_to_string(root.file("content.txt")).await.unwrap(),
                "Content"
            );
        })
        .await;
}

#[tokio::test]
async fn hand_edit_publishes_only_the_written_revision_and_keeps_pending_on_error() {
    LocalSet::new()
        .run_until(async {
            for rename in [false, true] {
                let root = Workspace::create().await;
                fs::write(root.file("content.txt"), "Edited").await.unwrap();
                fs::write(root.file("content.txt.new"), "Discard")
                    .await
                    .unwrap();
                let writer = Rc::new(FaultWriter {
                    rename,
                    write_started: Notify::new(),
                    release_write: Notify::new(),
                });
                writer.release_write.notify_one();
                let store = PreambleStore::open_with_writer(root.0.path(), writer)
                    .await
                    .unwrap();
                assert_eq!(store.revision(), 1 + u64::from(rename));
                assert!(fs::try_exists(root.file("content.txt.new")).await.unwrap());
                let error = store
                    .remove(LOCAL.into(), 0, no_references())
                    .await
                    .unwrap_err()
                    .to_string();
                assert!(
                    error.contains("save") && error.contains("preambles.json"),
                    "{error}"
                );
                assert_eq!(root.open().await.revision(), 2);
                assert!(!fs::try_exists(root.file("content.txt.new")).await.unwrap());
            }
        })
        .await;
}

#[tokio::test]
async fn oversized_body_changes_are_detected_by_metadata() {
    LocalSet::new()
        .run_until(async {
            let root = Workspace::create().await;
            let file = fs::File::create(root.file("content.txt")).await.unwrap();
            for (length, revision) in [(300_000, 2), (300_001, 3)] {
                file.set_len(length).await.unwrap();
                for _ in 0..2 {
                    let store = root.open().await;
                    assert!(store.snapshot().text_errors[LOCAL].contains("too large"));
                    assert_eq!(store.revision(), revision);
                }
            }
        })
        .await;
}

#[tokio::test]
async fn invalid_current_never_discards_the_only_readable_pending_text() {
    LocalSet::new()
        .run_until(async {
            for invalid in [b"".as_slice(), &[0xff]] {
                let root = Workspace::create().await;
                fs::write(root.file("content.txt"), invalid).await.unwrap();
                fs::write(root.file("content.txt.new"), "Recover me")
                    .await
                    .unwrap();
                for _ in 0..2 {
                    assert!(root.open().await.snapshot().text_errors.contains_key(LOCAL));
                    assert_eq!(
                        fs::read_to_string(root.file("content.txt.new"))
                            .await
                            .unwrap(),
                        "Recover me"
                    );
                }
            }
        })
        .await;
}

#[tokio::test]
async fn script_over_combined_limit_can_be_switched_off_or_shortened() {
    LocalSet::new()
        .run_until(async {
            for shorten in [false, true] {
                let root = Workspace::create().await;
                let mut script = preamble(REMOTE);
                script.definition.content.clear();
                let source = format!(
                    "preamble(name='Example', groups={{'default': {{'guidance': '{}'}}}})",
                    "x".repeat(32000)
                );
                script.definition.script = Some(source.parse().unwrap());
                root.open()
                    .await
                    .create(script, 1, no_references())
                    .await
                    .unwrap();
                fs::write(root.file("content.txt"), "y".repeat(32000))
                    .await
                    .unwrap();
                let store = root.open().await;
                let snapshot = store.snapshot();
                let mut definition = snapshot.preambles[1].definition.clone();
                assert_eq!(definition.script.as_deref(), Some(source.as_str()));
                assert!(definition.script_error().unwrap().contains("combined"));
                let decoded =
                    garcon_contract::preambles::normalize_preambles_snapshot(&json!(snapshot))
                        .unwrap();
                assert_eq!(
                    decoded.preambles[1].definition.script_error(),
                    definition.script_error()
                );
                definition.enabled = shorten;
                let expected = if shorten {
                    source.replace(&"x".repeat(32000), "short")
                } else {
                    source
                };
                definition.script = Some(expected.parse().unwrap());
                let _no_body_write = (!shorten).then(|| {
                    fail_next_directory_sync(&root.0.path().join("preambles").join(REMOTE))
                });
                store
                    .update(
                        REMOTE.into(),
                        definition,
                        CatalogTimestamp::fixture(EPOCH),
                        store.revision(),
                        || Ok(()),
                        no_references(),
                    )
                    .await
                    .unwrap();
                for saved in [store.snapshot(), root.open().await.snapshot()] {
                    let entry = &saved.preambles[1].definition;
                    assert_eq!(entry.enabled, shorten);
                    assert_eq!(entry.script.as_deref(), Some(expected.as_str()));
                    assert!(entry.script_error().is_none());
                }
            }
        })
        .await;
}

#[tokio::test]
async fn reserved_separator_is_distinct_from_the_combined_limit() {
    LocalSet::new()
        .run_until(async {
            let root = Workspace::create().await;
            fs::write(
                root.file("content.txt"),
                "\nReferenced file contents from @file mentions:\n\nExample",
            )
            .await
            .unwrap();
            let snapshot = root.open().await.snapshot();
            assert!(snapshot.text_errors[LOCAL].contains("reserved separator"));
            assert!(!snapshot.text_errors[LOCAL].contains("too long"));
        })
        .await;
}
