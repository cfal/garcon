use super::*;

#[tokio::test]
async fn missing_text_is_isolated_reserved_and_repairable() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let store = PreambleStore::open(root.path()).await.unwrap();
            let mut first = preamble(LOCAL);
            first.definition.snippet_short_name = Some("example".into());
            store
                .create(first.clone(), 0, no_references())
                .await
                .unwrap();
            store
                .create(preamble(REMOTE), 1, no_references())
                .await
                .unwrap();
            let path = root
                .path()
                .join("preambles")
                .join(LOCAL)
                .join("content.txt");
            fs::remove_file(&path).await.unwrap();
            let store = PreambleStore::open(root.path()).await.unwrap();
            let wire = json!(store.snapshot());
            assert!(wire["textErrors"][LOCAL].is_string());
            assert_eq!(
                garcon_contract::preambles::normalize_preambles_snapshot(&wire).unwrap(),
                store.snapshot()
            );
            assert_eq!(wire["preambles"][0]["enabled"], true);
            assert!(store.get_by_snippet_short_name("example").is_some());
            store
                .reorder(vec![REMOTE.into(), LOCAL.into()], 2, no_references())
                .await
                .unwrap();
            let store = PreambleStore::open(root.path()).await.unwrap();
            assert_eq!(store.snapshot().preambles[0], preamble(REMOTE));
            store
                .update(
                    LOCAL.into(),
                    first.definition,
                    CatalogTimestamp::fixture(EPOCH),
                    3,
                    || Ok(()),
                    no_references(),
                )
                .await
                .unwrap();
            let store = PreambleStore::open(root.path()).await.unwrap();
            assert!(json!(store.snapshot()).get("textErrors").is_none());
            assert_eq!(fs::read_to_string(path).await.unwrap(), "Content");
        })
        .await;
}

#[tokio::test]
async fn manual_edit_raises_revision_once() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let store = PreambleStore::open(root.path()).await.unwrap();
            store
                .create(preamble(LOCAL), 0, no_references())
                .await
                .unwrap();
            let path = root
                .path()
                .join("preambles")
                .join(LOCAL)
                .join("content.txt");
            fs::write(&path, "Changed").await.unwrap();
            for _ in 0..2 {
                let store = PreambleStore::open(root.path()).await.unwrap();
                assert_eq!(store.revision(), 2);
                assert_eq!(store.snapshot().preambles[0].definition.content, "Changed");
                assert_eq!(
                    code(
                        store
                            .remove(LOCAL.into(), 1, no_references())
                            .await
                            .unwrap_err()
                    ),
                    PreambleErrorCode::REVISION_CONFLICT
                );
            }
        })
        .await;
}

#[tokio::test]
async fn invalid_manual_edits_preserve_settings_and_advance_revision() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let store = PreambleStore::open(root.path()).await.unwrap();
            let mut first = preamble(LOCAL);
            first.definition.content = "a".repeat(32_000);
            store
                .create(first.clone(), 0, no_references())
                .await
                .unwrap();
            store
                .create(preamble(REMOTE), 1, no_references())
                .await
                .unwrap();
            let catalog = root.path().join("preambles.json");
            let mut revision = 2;
            let path = root
                .path()
                .join("preambles")
                .join(REMOTE)
                .join("content.txt");
            for body in [
                vec![],
                vec![0xff],
                vec![b'x'; 32001],
                vec![b'x'; 32000],
                vec![b'x'; 300000],
            ] {
                fs::write(&path, body).await.unwrap();
                let store = PreambleStore::open(root.path()).await.unwrap();
                assert_eq!(store.snapshot().preambles[0], first);
                assert!(store.snapshot().text_errors.contains_key(REMOTE));
                let list: Value = json::from_slice(&fs::read(&catalog).await.unwrap()).unwrap();
                assert_eq!(list["preambles"][1]["enabled"], true);
                assert!(store.revision() > revision);
                revision = store.revision();
                assert_eq!(
                    PreambleStore::open(root.path()).await.unwrap().revision(),
                    revision
                );
            }
        })
        .await;
}

#[tokio::test]
async fn recovery_uses_only_the_body_committed_by_the_list() {
    LocalSet::new()
        .run_until(async {
            for renamed in [false, true] {
                let root = tempfile::tempdir().unwrap();
                let store = PreambleStore::open(root.path()).await.unwrap();
                store
                    .create(preamble(LOCAL), 0, no_references())
                    .await
                    .unwrap();
                let dir = root.path().join("preambles").join(LOCAL);
                let pending = dir.join("content.txt.new");
                let writer = Rc::new(FaultWriter {
                    rename: renamed,
                    write_started: Notify::new(),
                    release_write: Notify::new(),
                });
                let store = PreambleStore::open_with_writer(root.path(), writer.clone())
                    .await
                    .unwrap();
                let mut edit = preamble(LOCAL).definition;
                edit.enabled = false;
                edit.content = "Private".into();
                writer.release_write.notify_one();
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
                assert_eq!(fs::try_exists(&pending).await.unwrap(), renamed);
                if !renamed {
                    fs::write(&pending, "Private").await.unwrap();
                }
                for _ in 0..2 {
                    let store = PreambleStore::open(root.path()).await.unwrap();
                    let row = &store.snapshot().preambles[0].definition;
                    assert_eq!(row.enabled, !renamed);
                    assert_eq!(row.content, if renamed { "Private" } else { "Content" });
                    assert!(!fs::try_exists(&pending).await.unwrap());
                }
            }
        })
        .await;
}

#[cfg(unix)]
#[tokio::test]
async fn folder_links_are_never_read_or_cleaned_up() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let external = tempfile::tempdir().unwrap();
            let store = PreambleStore::open(root.path()).await.unwrap();
            store
                .create(preamble(LOCAL), 0, no_references())
                .await
                .unwrap();
            let dir = root.path().join("preambles").join(LOCAL);
            let target = external.path().join("folder");
            fs::rename(&dir, &target).await.unwrap();
            fs::symlink(&target, &dir).await.unwrap();
            let store = PreambleStore::open(root.path()).await.unwrap();
            assert!(store.snapshot().text_errors.contains_key(LOCAL));
            store
                .remove(LOCAL.into(), 1, no_references())
                .await
                .unwrap();
            PreambleStore::open(root.path()).await.unwrap();
            assert_eq!(
                fs::read_to_string(target.join("content.txt"))
                    .await
                    .unwrap(),
                "Content"
            );
        })
        .await;
}

#[tokio::test]
async fn competing_save_checks_revision_before_staging() {
    use garcon_base::json_file_store::testing::hold_rename;
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let store = PreambleStore::open(root.path()).await.unwrap();
            let gate = hold_rename(&root.path().join("preambles.json"), 0);
            let first = store.create(preamble(LOCAL), 0, no_references());
            let second = async {
                gate.entered.await.unwrap();
                let save = store.create(preamble(REMOTE), 0, no_references());
                tokio::pin!(save);
                assert!(futures::poll!(&mut save).is_pending());
                gate.release.send(Ok(())).unwrap();
                save.await
            };
            let (ok, stale) = tokio::join!(first, second);
            ok.unwrap();
            assert_eq!(
                code(stale.unwrap_err()),
                PreambleErrorCode::REVISION_CONFLICT
            );
            assert!(
                !fs::try_exists(root.path().join("preambles").join(REMOTE))
                    .await
                    .unwrap()
            );
        })
        .await;
}

#[tokio::test]
async fn failed_final_sync_fences_further_changes_until_restart() {
    use garcon_base::json_file_store::testing::{fail_next_directory_sync, hold_rename};
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let store = PreambleStore::open(root.path()).await.unwrap();
            let gate = hold_rename(&root.path().join("preambles.json"), 0);
            let save = store.create(preamble(LOCAL), 0, no_references());
            let fail = async {
                gate.entered.await.unwrap();
                let guard = fail_next_directory_sync(&root.path().join("preambles").join(LOCAL));
                gate.release.send(Ok(())).unwrap();
                guard
            };
            let (result, _guard) = tokio::join!(save, fail);
            assert!(result.is_err());
            assert_eq!(store.revision(), 1);
            assert_eq!(
                code(
                    store
                        .remove(LOCAL.into(), 1, no_references())
                        .await
                        .unwrap_err()
                ),
                PreambleErrorCode::CATALOG_SAVE_UNKNOWN
            );
            let reopened = PreambleStore::open(root.path()).await.unwrap();
            assert_eq!(reopened.snapshot(), store.snapshot());
        })
        .await;
}

#[tokio::test]
async fn missing_catalog_does_not_overwrite_a_bundled_folder() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let bundled = bundled::definitions().unwrap().remove(0);
            let folder = root.path().join("preambles").join(&bundled.id);
            fs::create_dir_all(&folder).await.unwrap();
            let path = folder.join("content.txt");
            fs::write(&path, "Keep me").await.unwrap();
            let store = initialize_preamble_store(root.path(), &ManualClock::new(0), None)
                .await
                .unwrap();
            assert!(
                !store
                    .snapshot()
                    .preambles
                    .iter()
                    .any(|p| p.id == bundled.id)
            );
            assert_eq!(fs::read_to_string(path).await.unwrap(), "Keep me");
        })
        .await;
}

#[tokio::test]
async fn deleting_a_preamble_leaves_unowned_files_in_place() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let store = PreambleStore::open(root.path()).await.unwrap();
            store
                .create(preamble(LOCAL), 0, no_references())
                .await
                .unwrap();
            let dir = root.path().join("preambles").join(LOCAL);
            fs::write(dir.join("notes"), "Keep me").await.unwrap();
            store
                .remove(LOCAL.into(), 1, no_references())
                .await
                .unwrap();
            PreambleStore::open(root.path()).await.unwrap();
            assert!(!fs::try_exists(dir.join("content.txt")).await.unwrap());
            assert_eq!(
                fs::read_to_string(dir.join("notes")).await.unwrap(),
                "Keep me"
            );
        })
        .await;
}
