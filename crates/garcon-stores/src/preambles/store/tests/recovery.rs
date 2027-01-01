use super::*;

#[tokio::test]
async fn missing_text_is_isolated_reserved_and_repairable() {
    run_local(async {
        let root = Workspace(tempfile::tempdir().unwrap());
        let store = root.open().await;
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
        let path = root.file("content.txt");
        fs::remove_file(&path).await.unwrap();
        let store = root.open().await;
        let wire = json!(store.snapshot());
        assert!(wire["textErrors"][LOCAL].is_string());
        assert_eq!(wire["preambles"][0]["enabled"], true);
        assert!(store.resolve_reference("example").is_some());
        store
            .reorder(vec![REMOTE.into(), LOCAL.into()], 2, no_references())
            .await
            .unwrap();
        let store = root.open().await;
        assert_eq!(store.snapshot().preambles[0], preamble(REMOTE));
        update(&store, LOCAL, first.definition, 3, no_references())
            .await
            .unwrap();
        let store = root.open().await;
        assert!(json!(store.snapshot()).get("textErrors").is_none());
        assert_eq!(fs::read_to_string(path).await.unwrap(), "Content");
    })
    .await;
}

#[tokio::test]
async fn invalid_manual_edits_preserve_settings_and_advance_revision() {
    run_local(async {
        let root = Workspace(tempfile::tempdir().unwrap());
        let store = root.open().await;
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
        let catalog = root.0.path().join("preambles.json");
        let mut revision = 2;
        let path = root
            .0
            .path()
            .join("preambles")
            .join(REMOTE)
            .join("content.txt");
        for body in [vec![], vec![0xff], vec![b'x'; 32001], vec![b'x'; 32000]] {
            fs::write(&path, body).await.unwrap();
            let store = root.open().await;
            assert_eq!(store.snapshot().preambles[0], first);
            assert!(store.snapshot().preambles[1].definition.unavailable());
            let list: Value = json::from_slice(&fs::read(&catalog).await.unwrap()).unwrap();
            assert_eq!(list["preambles"][1]["enabled"], true);
            assert!(store.revision() > revision);
            revision = store.revision();
            assert_eq!(root.open().await.revision(), revision);
        }
    })
    .await;
}

#[tokio::test]
async fn recovery_uses_only_the_body_committed_by_the_list() {
    run_local(async {
        for renamed in [false, true] {
            let root = Workspace::create().await;
            let dir = root.dir();
            let pending = dir.join("content.txt.new");
            let store = root.open_with_fault(renamed).await;
            let mut edit = preamble(LOCAL).definition;
            edit.enabled = false;
            edit.content = "Private".into();
            assert!(
                update(&store, LOCAL, edit, 1, no_references())
                    .await
                    .is_err()
            );
            assert_eq!(fs::try_exists(&pending).await.unwrap(), renamed);
            if !renamed {
                fs::write(&pending, "Private").await.unwrap();
            }
            for _ in 0..2 {
                let store = root.open().await;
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
    run_local(async {
        let root = Workspace(tempfile::tempdir().unwrap());
        let external = tempfile::tempdir().unwrap();
        let store = root.open().await;
        store
            .create(preamble(LOCAL), 0, no_references())
            .await
            .unwrap();
        let dir = root.dir();
        let target = external.path().join("folder");
        fs::rename(&dir, &target).await.unwrap();
        fs::symlink(&target, &dir).await.unwrap();
        let store = root.open().await;
        assert!(store.snapshot().preambles[0].definition.unavailable());
        store
            .remove(LOCAL.into(), 1, no_references())
            .await
            .unwrap();
        root.open().await;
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
    run_local(async {
        let root = Workspace(tempfile::tempdir().unwrap());
        let store = root.open().await;
        let gate = hold_rename(&root.0.path().join("preambles.json"), 0);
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
            !fs::try_exists(root.0.path().join("preambles").join(REMOTE))
                .await
                .unwrap()
        );
    })
    .await;
}

#[tokio::test]
async fn failed_final_sync_fences_further_changes_until_restart() {
    use garcon_base::json_file_store::testing::{fail_next_directory_sync, hold_rename};
    run_local(async {
        let root = Workspace(tempfile::tempdir().unwrap());
        let store = root.open().await;
        let gate = hold_rename(&root.0.path().join("preambles.json"), 0);
        let save = store.create(preamble(LOCAL), 0, no_references());
        let fail = async {
            gate.entered.await.unwrap();
            let guard = fail_next_directory_sync(&root.dir());
            gate.release.send(Ok(())).unwrap();
            guard
        };
        let (result, _guard) = tokio::join!(save, fail);
        let error: Box<dyn std::error::Error> = result.unwrap_err().into();
        assert!(error.is::<PreambleCatalogCommittedUnknownError>());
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
        let reopened = root.open().await;
        assert_eq!(reopened.snapshot(), store.snapshot());
    })
    .await;
}

#[tokio::test]
async fn manual_edits_while_stopped_advance_updated_at_once_for_text_and_script() {
    run_local(async {
        let root = Workspace(tempfile::tempdir().unwrap());
        let store = root.open().await;
        store
            .create(preamble(LOCAL), 0, no_references())
            .await
            .unwrap();
        let mut script_entry = preamble(REMOTE);
        script_entry.definition.content.clear();
        script_entry.definition.title = "Script fixture".into();
        script_entry.definition.script = Some(garcon_contract::preambles::ScriptSource::stored(
            "preamble(name='Preview', groups={'default': {'guidance': 'Hello'}})\n",
        ));
        store
            .create(script_entry, 1, no_references())
            .await
            .unwrap();
        drop(store);

        let text_path = root
            .0
            .path()
            .join("preambles")
            .join(LOCAL)
            .join("content.txt");
        let script_path = root
            .0
            .path()
            .join("preambles")
            .join(REMOTE)
            .join("script.py");

        let initial = root.open().await;
        let text_t0 = initial
            .snapshot()
            .preambles
            .iter()
            .find(|p| p.id == LOCAL)
            .unwrap()
            .updated_at
            .clone();
        let script_t0 = initial
            .snapshot()
            .preambles
            .iter()
            .find(|p| p.id == REMOTE)
            .unwrap()
            .updated_at
            .clone();
        drop(initial);

        fs::write(&text_path, b"Edited by hand while stopped")
            .await
            .unwrap();
        let store = root.open().await;
        let text_t1 = store
            .snapshot()
            .preambles
            .iter()
            .find(|p| p.id == LOCAL)
            .unwrap()
            .updated_at
            .clone();
        assert_ne!(text_t1, text_t0);
        let revision_after_text = store.revision();
        drop(store);

        let reopened = root.open().await;
        assert_eq!(
            reopened
                .snapshot()
                .preambles
                .iter()
                .find(|p| p.id == LOCAL)
                .unwrap()
                .updated_at,
            text_t1
        );
        assert_eq!(reopened.revision(), revision_after_text);
        drop(reopened);

        fs::write(
            &script_path,
            b"preamble(name='Preview', groups={'default': {'guidance': 'Hello edited by hand'}})\n",
        )
        .await
        .unwrap();
        let store = root.open().await;
        let script_t1 = store
            .snapshot()
            .preambles
            .iter()
            .find(|p| p.id == REMOTE)
            .unwrap()
            .updated_at
            .clone();
        assert_ne!(script_t1, script_t0);
        let revision_after_script = store.revision();
        drop(store);

        let reopened = root.open().await;
        assert_eq!(
            reopened
                .snapshot()
                .preambles
                .iter()
                .find(|p| p.id == REMOTE)
                .unwrap()
                .updated_at,
            script_t1
        );
        assert_eq!(reopened.revision(), revision_after_script);
    })
    .await;
}
