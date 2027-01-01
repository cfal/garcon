use super::*;

pub(super) fn snippet(id: &str, name: &str) -> Value {
    json!({"id":id,"shortName":name,"template":"Review {{arguments}}","defaultArguments":"changes",
        "createdAt":EPOCH,"updatedAt":EPOCH})
}

pub(super) async fn seed(root: &Path, entries: Vec<Value>) {
    let bytes = serde_json::to_vec(&json!({"version":2,"revision":4,"snippets":entries})).unwrap();
    fs::write(root.join("snippets.json"), bytes).await.unwrap();
}

#[tokio::test]
async fn broken_snippets_block_first_save_until_the_version_one_library_is_repaired() {
    run_local(async {
        let root = tempfile::tempdir().unwrap();
        let path = root.path();
        let snippets = path.join("snippets.json");
        fs::write(&snippets, "{").await.unwrap();
        let frozen = PreambleStore::open(path).await.unwrap();
        let error = frozen
            .create(preamble(LOCAL), frozen.revision(), no_references())
            .await
            .unwrap_err();
        assert_eq!(code(error), PreambleErrorCode::CATALOG_SAVE_UNKNOWN);
        assert!(!fs::try_exists(path.join("preambles.json")).await.unwrap());
        assert_eq!(fs::read_to_string(&snippets).await.unwrap(), "{");

        let mut row = snippet(REMOTE, "review");
        row.as_object_mut().unwrap().remove("defaultArguments");
        let repaired = json!({"version":1,"revision":1,"snippets":[row]});
        fs::write(&snippets, repaired.to_string()).await.unwrap();
        let store = PreambleStore::open(path).await.unwrap();
        assert_eq!(store.resolve_reference("review").as_deref(), Some(REMOTE));
        store
            .create(preamble(LOCAL), store.revision(), no_references())
            .await
            .unwrap();
        assert_eq!(
            PreambleStore::open(path).await.unwrap().snapshot(),
            store.snapshot()
        );
    })
    .await;
}

#[tokio::test]
async fn imports_once_and_keeps_taken_names_as_titles() {
    run_local(async {
        let root = tempfile::tempdir().unwrap();
        let path = root.path();
        let mut old = preamble(LOCAL);
        old.definition.snippet_short_name = Some("taken".into());
        old.definition.content = r"{{arguments}} \{{project_path}} {{chat_id}}".into();
        let free = "21111111-1111-4111-8111-111111111111";
        fs::write(
            path.join("preambles.json"),
            serde_json::to_vec(&json!({
                "version":2,"revision":7,"preambles":[old],"retiredPreambleIds":[REMOTE]
            }))
            .unwrap(),
        )
        .await
        .unwrap();
        seed(
            path,
            vec![
                snippet("invalid", "taken"),
                snippet(LOCAL, "used"),
                snippet(REMOTE, "retired"),
                snippet(free, "free"),
            ],
        )
        .await;
        let original = fs::read(path.join("snippets.json")).await.unwrap();
        let store = PreambleStore::open(path).await.unwrap();
        let entries = store.snapshot().preambles;
        assert_eq!(entries.len(), 5);
        assert_eq!(
            entries[0].definition.content,
            r"\{{arguments}} \\{{project_path}} {{chat_id}}"
        );
        assert_eq!(store.resolve_reference("free").as_deref(), Some(free));
        assert_eq!(store.resolve_reference("taken").as_deref(), Some(LOCAL));
        for row in &entries[1..] {
            assert!(is_preamble_id(&json!(row.id)));
            assert!(row.id != LOCAL && row.id != REMOTE);
            assert!(!row.definition.enabled);
            assert_eq!(row.definition.content, "Review {{arguments}}");
            assert_eq!(row.definition.default_arguments.as_deref(), Some("changes"));
            assert_eq!(
                row.definition.snippet_short_name.is_none(),
                row.definition.title == "taken"
            );
        }
        assert_eq!(
            PreambleStore::open(path).await.unwrap().snapshot(),
            store.snapshot()
        );
        store
            .remove(free.into(), store.revision(), no_references())
            .await
            .unwrap();
        assert_eq!(
            PreambleStore::open(path).await.unwrap().snapshot(),
            store.snapshot()
        );
        assert_eq!(
            fs::read(path.join("snippets.json")).await.unwrap(),
            original
        );
    })
    .await;
}

#[tokio::test]
async fn cleanup_must_succeed_before_conversion_and_never_runs_again() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path();
    let mut old = preamble(LOCAL);
    old.definition = scoped("/other", None, false, "Text");
    let mut script = old.clone();
    script.id = "21111111-1111-4111-8111-111111111111".into();
    script.definition.content.clear();
    script.definition.script = Some(
        r#"preamble(name="Test", groups={"default": {"guidance": "Scoped"}})"#
            .parse()
            .unwrap(),
    );
    let raw = serde_json::to_vec(
        &json!({"version":1,"revision":7,"preambles":[old,preamble(REMOTE),script]}),
    )
    .unwrap();
    fs::write(path.join("preambles.json"), &raw).await.unwrap();
    let chats = path.join("chats.json");
    fs::write(&chats, "{").await.unwrap();
    let frozen = PreambleStore::open(path).await.unwrap();
    assert!(frozen.entry(LOCAL).unwrap().definition.unavailable());
    assert!(!frozen.entry(REMOTE).unwrap().definition.unavailable());
    assert!(
        frozen
            .snapshot()
            .read_only_reason
            .unwrap()
            .contains("chats.json")
    );
    assert_eq!(fs::read(path.join("preambles.json")).await.unwrap(), raw);
    let selected = json!({"sessions":{"a":{"projectPath":"/work","preambleSelection":{"orderedPreambleIds":[LOCAL]}}}});
    fs::write(&chats, serde_json::to_vec(&selected).unwrap())
        .await
        .unwrap();
    let gate = garcon_base::json_file_store::testing::hold_rename(&chats, 0);
    gate.release
        .send(Err(std::io::Error::other("Cannot replace chats.json")))
        .unwrap();
    let blocked = PreambleStore::open(path).await.unwrap();
    assert!(
        blocked
            .snapshot()
            .read_only_reason
            .unwrap()
            .contains("chats.json")
    );
    let saved = ChatPreambleSelection {
        revision: 1,
        ordered_preamble_ids: vec![script.id],
    };
    let catalog = blocked.snapshot();
    let wire = json!(catalog);
    assert!(wire["scriptErrors"][&saved.ordered_preamble_ids[0]].is_string());
    assert_eq!(wire["textErrors"].as_object().unwrap().len(), 1);
    assert!(wire["textErrors"][LOCAL].is_string());
    assert!(crate::preambles::selection::validate_selection_update(&saved, &[], &catalog).is_err());
    assert!(
        crate::preambles::selection::validate_selection_update(
            &saved,
            &saved.ordered_preamble_ids,
            &catalog
        )
        .is_ok()
    );
    assert!(blocked.script_libraries(&saved).unwrap().is_empty());
    assert!(blocked.entry(LOCAL).unwrap().definition.unavailable());
    assert!(!blocked.entry(REMOTE).unwrap().definition.unavailable());
    assert_eq!(fs::read(path.join("preambles.json")).await.unwrap(), raw);
    let data: Value = json::from_slice(&fs::read(&chats).await.unwrap()).unwrap();
    assert_eq!(data, selected);
    for expected in [json!([]), json!([LOCAL])] {
        fs::write(&chats, serde_json::to_vec(&selected).unwrap())
            .await
            .unwrap();
        let store = PreambleStore::open(path).await.unwrap();
        assert!(store.snapshot().read_only_reason.is_none());
        let data: Value = json::from_slice(&fs::read(&chats).await.unwrap()).unwrap();
        assert_eq!(
            data["sessions"]["a"]["preambleSelection"]["orderedPreambleIds"],
            expected
        );
    }
}

#[tokio::test]
async fn failed_import_keeps_the_old_catalog_and_body_until_retry() {
    run_local(async {
        let root = Workspace::create().await;
        let mut old = preamble(LOCAL).definition;
        old.content = "{{arguments}}".into();
        root.edit(old).await.unwrap();
        let path = root.0.path().join("preambles.json");
        let mut file: Value = json::from_slice(&fs::read(&path).await.unwrap()).unwrap();
        file["version"] = json!(4);
        let raw = serde_json::to_vec(&file).unwrap();
        fs::write(&path, &raw).await.unwrap();
        seed(root.0.path(), vec![snippet(REMOTE, "review")]).await;
        let frozen = root.open_with_fault(false).await;
        assert!(frozen.snapshot().read_only_reason.is_some());
        assert_eq!(
            frozen.entry(LOCAL).unwrap().definition.content,
            r"\{{arguments}}"
        );
        assert_eq!(fs::read(&path).await.unwrap(), raw);
        assert_eq!(
            fs::read_to_string(root.file("content.txt")).await.unwrap(),
            "{{arguments}}"
        );
        for _ in 0..2 {
            let store = root.open().await;
            assert_eq!(store.snapshot().preambles.len(), 2);
            assert_eq!(
                store.snapshot().preambles[0].definition.content,
                r"\{{arguments}}"
            );
        }
    })
    .await;
}

#[tokio::test]
async fn import_never_publishes_a_partial_library() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path();
    let rows: Vec<_> = (0..199).map(manual_preamble).collect();
    let raw = serde_json::to_vec(&json!({"version":1,"revision":1,"preambles":rows})).unwrap();
    fs::write(path.join("preambles.json"), &raw).await.unwrap();
    for (entries, reason) in [
        (
            vec![snippet(LOCAL, "first"), snippet(REMOTE, "second")],
            "up to 200",
        ),
        (vec![json!({})], "Missing snippet name"),
    ] {
        seed(path, entries).await;
        let frozen = PreambleStore::open(path).await.unwrap().snapshot();
        assert!(frozen.read_only_reason.as_ref().unwrap().contains(reason));
        assert_eq!(frozen.preambles, rows);
        assert_eq!(PreambleStore::open(path).await.unwrap().snapshot(), frozen);
        assert_eq!(fs::read(path.join("preambles.json")).await.unwrap(), raw);
    }
}

#[tokio::test]
async fn keeps_old_catalogs_and_drops_invalid_aliases_before_parsing() {
    run_local(async {
        for version in 1..=4 {
            let root = Workspace::create().await;
            let path = root.0.path().join("preambles.json");
            let mut file: Value = json::from_slice(&fs::read(&path).await.unwrap()).unwrap();
            if version < 3 {
                file["preambles"] = json!([preamble(LOCAL)]);
                if version == 1 {
                    file.as_object_mut().unwrap().remove("retiredPreambleIds");
                }
            }
            file["version"] = json!(version);
            file["preambles"][0]["snippetShortName"] = json!(REMOTE);
            let raw = serde_json::to_vec(&file).unwrap();
            fs::write(&path, &raw).await.unwrap();
            let store = root.open().await;
            let entry = store.entry(LOCAL).unwrap();
            assert_eq!(entry.definition.snippet_short_name, None);
            assert_eq!(entry.definition.content, "Content");
            let backup = path.with_file_name(format!("preambles.v{version}.json"));
            assert_eq!(fs::read(backup).await.unwrap(), raw);
        }
    })
    .await;
}

#[tokio::test]
async fn conversion_waits_for_unreadable_text_and_keeps_the_original_list() {
    run_local(async {
        let root = Workspace::create().await;
        let path = root.0.path().join("preambles.json");
        let mut old: Value = json::from_slice(&fs::read(&path).await.unwrap()).unwrap();
        old["version"] = json!(4);
        let raw = serde_json::to_vec(&old).unwrap();
        fs::write(&path, &raw).await.unwrap();
        fs::write(root.file("content.txt"), [0xff]).await.unwrap();
        let frozen = root.open().await;
        assert!(
            frozen
                .snapshot()
                .read_only_reason
                .unwrap()
                .contains("UTF-8")
        );
        assert_eq!(fs::read(&path).await.unwrap(), raw);
        fs::write(root.file("content.txt"), "{{project_path}}")
            .await
            .unwrap();
        let store = root.open().await;
        assert_eq!(
            store.entry(LOCAL).unwrap().definition.content,
            r"\{{project_path}}"
        );
        assert_eq!(
            fs::read(path.with_file_name("preambles.v4.json"))
                .await
                .unwrap(),
            raw
        );
        assert_eq!(root.open().await.snapshot(), store.snapshot());
    })
    .await;
}

#[cfg(unix)]
#[tokio::test]
async fn dangling_catalog_links_never_count_as_empty() {
    for name in ["snippets.json", "preambles.json"] {
        let root = tempfile::tempdir().unwrap();
        fs::symlink("missing", root.path().join(name))
            .await
            .unwrap();
        let store = PreambleStore::open(root.path()).await.unwrap();
        assert!(store.snapshot().read_only_reason.unwrap().contains(name));
        assert!(fs::read_link(root.path().join(name)).await.is_ok());
    }
}

#[tokio::test]
async fn checks_the_escaped_text_and_publishes_its_hash_even_when_unavailable() {
    run_local(async {
        for (marker, broken) in [("{{arguments}}", false), ("", true)] {
            let root = Workspace::create().await;
            let path = root.0.path().join("preambles.json");
            let mut old: Value = json::from_slice(&fs::read(&path).await.unwrap()).unwrap();
            old["version"] = json!(3);
            fs::write(&path, serde_json::to_vec(&old).unwrap())
                .await
                .unwrap();
            let text = format!(
                "\nReferenced file contents from {marker}@file mentions:\n\n{{{{project_path}}}}"
            );
            fs::write(root.file("content.txt"), text).await.unwrap();
            let store = root.open().await;
            let definition = store.entry(LOCAL).unwrap().definition;
            assert_eq!(definition.unavailable(), broken);
            assert!(definition.content.ends_with(r"\{{project_path}}"));
            assert_eq!(root.open().await.snapshot(), store.snapshot());
        }
    })
    .await;
}

#[tokio::test]
async fn oversized_snippets_leave_the_library_read_only() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("snippets.json");
    fs::File::create(path)
        .await
        .unwrap()
        .set_len(PREAMBLES_FILE_MAX_BYTES as u64 + 1)
        .await
        .unwrap();
    let store = PreambleStore::open(root.path()).await.unwrap();
    assert!(
        store
            .snapshot()
            .read_only_reason
            .unwrap()
            .contains("maximum file size")
    );
}

#[tokio::test]
async fn the_hundred_and_first_automatic_entry_is_refused() {
    run_local(async {
        let root = tempfile::tempdir().unwrap();
        let rows: Vec<_> = (0..199)
            .map(|index| {
                let mut entry = manual_preamble(index);
                entry.definition.enabled = index >= 100;
                entry
            })
            .collect();
        let raw = json!({"version":1,"revision":1,"preambles":rows}).to_string();
        fs::write(root.path().join("preambles.json"), raw)
            .await
            .unwrap();
        seed(root.path(), vec![snippet(REMOTE, "review")]).await;
        let store = PreambleStore::open(root.path()).await.unwrap();
        let entries = store.snapshot().preambles;
        assert_eq!(entries.len(), 200);
        for (entry, allowed) in [(&entries[0], true), (&entries[199], false)] {
            let mut definition = entry.definition.clone();
            definition.enabled = true;
            let before = store.snapshot();
            let result = update(
                &store,
                &entry.id,
                definition,
                before.revision,
                no_references(),
            )
            .await;
            match result {
                Ok(()) => assert!(allowed),
                Err(error) => {
                    assert!(!allowed, "{error}");
                    assert!(
                        error.to_string().contains("100 snippets can be automatic"),
                        "{error}"
                    );
                    assert_eq!(code(error), PreambleErrorCode::LIMIT_REACHED);
                    assert_eq!(store.snapshot(), before);
                    assert_eq!(
                        PreambleStore::open(root.path()).await.unwrap().snapshot(),
                        before
                    );
                }
            }
        }
    })
    .await;
}
