use crate::snippets::{
    setup::initialize_snippet_and_preamble_stores,
    short_name_coordinator::SnippetShortNameCoordinator,
};

use super::*;

const AMP: &str = "93741e2a-fc84-47c3-a3d6-7cb9851919ad";
const TASK: &str = "e553cc77-d8e1-4694-be4a-79b9eacb688e";

fn entry(store: &PreambleStore, id: &str) -> Preamble {
    store
        .snapshot()
        .preambles
        .into_iter()
        .find(|entry| entry.id == id)
        .unwrap()
}

async fn write_snippets(root: &Path, names: &[&str]) {
    let rows = names
        .iter()
        .map(|name| {
            json!({
                "id": format!("own-{name}"),
                "shortName": name,
                "template": "Synthetic snippet",
                "defaultArguments": "",
                "createdAt": EPOCH,
                "updatedAt": EPOCH,
            })
        })
        .collect::<Vec<_>>();
    fs::write(
        root.join("snippets.json"),
        serde_json::to_vec(&json!({"version":2,"revision":1,"snippets":rows})).unwrap(),
    )
    .await
    .unwrap();
}

async fn raw_entry(root: &Path, id: &str) -> Value {
    let bytes = fs::read(root.join("preambles.json")).await.unwrap();
    let value: Value = json::from_slice(&bytes).unwrap();
    value["preambles"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["id"] == id)
        .unwrap()
        .clone()
}

async fn set_name(store: &Rc<PreambleStore>, name: Option<&str>) {
    let mut definition = entry(store, AMP).definition;
    definition.snippet_short_name = name.map(str::to_owned);
    update(store, AMP, definition, store.revision(), no_references())
        .await
        .unwrap();
}

async fn as_version_three(path: &Path) {
    let mut old: Value = json::from_slice(&fs::read(path).await.unwrap()).unwrap();
    old["version"] = json!(3);
    for row in old["preambles"].as_array_mut().unwrap() {
        if row["kind"] == "built-in" {
            row.as_object_mut()
                .unwrap()
                .shift_remove("snippetShortName");
        }
    }
    fs::write(path, serde_json::to_vec(&old).unwrap())
        .await
        .unwrap();
}

#[tokio::test]
async fn full_catalog_reserves_even_disabled_and_broken_names_only_when_writable() {
    use garcon_base::json_file_store::testing::fail_next_directory_sync;
    run_local(async {
        let root = tempfile::tempdir().unwrap();
        let clock = ManualClock::new(0);
        let path = root.path().join("preambles.json");
        let mut rows: Vec<_> = (0..PREAMBLE_MAX_COUNT - bundled::definitions().len())
            .map(|index| preamble(&format!("00000000-0000-4000-8000-{index:012}")))
            .collect();
        rows[0].definition.enabled = false;
        rows[0].definition.snippet_short_name = Some("amp".into());
        rows[1].definition.snippet_short_name = Some("task".into());
        fs::write(
            &path,
            serde_json::to_vec(
                &json!({"version":2,"revision":1,"preambles":rows,"retiredPreambleIds":[]}),
            )
            .unwrap(),
        )
        .await
        .unwrap();
        let open = || initialize_preamble_store(root.path(), &clock, None, Default::default());
        open().await.unwrap();
        as_version_three(&path).await;
        fs::remove_file(
            root.path()
                .join("preambles")
                .join(&rows[1].id)
                .join("content.txt"),
        )
        .await
        .unwrap();
        let before = fs::read(&path).await.unwrap();
        let failure = fail_next_directory_sync(root.path());
        let frozen = open().await.unwrap();
        assert!(frozen.read_only_reason().is_some());
        assert_eq!(fs::read(&path).await.unwrap(), before);
        drop(failure);
        let store = open().await.unwrap();
        assert_eq!(store.snapshot().preambles.len(), PREAMBLE_MAX_COUNT);
        assert!(entry(&store, &rows[1].id).definition.unavailable());
        for (name, id) in [("amp", AMP), ("task", TASK)] {
            assert_eq!(entry(&store, id).definition.snippet_short_name, None);
            assert!(!store.get_by_snippet_short_name(name).unwrap().built_in);
        }
        assert!(store.get_by_snippet_short_name("agent").unwrap().built_in);
    })
    .await;
}

#[tokio::test]
async fn version_four_names_only_new_bundles() {
    run_local(async {
        let root = tempfile::tempdir().unwrap();
        let store = PreambleStore::open(root.path()).await.unwrap();
        let bundle = bundled::shipped_definition(AMP).unwrap();
        store
            .install_bundled(std::slice::from_ref(bundle), 0, None, Default::default())
            .await
            .unwrap();
        set_name(&store, None).await;
        drop(store);
        let store =
            initialize_preamble_store(root.path(), &ManualClock::new(0), None, Default::default())
                .await
                .unwrap();
        assert_eq!(entry(&store, AMP).definition.snippet_short_name, None);
        assert_eq!(
            entry(&store, TASK).definition.snippet_short_name.as_deref(),
            Some("task")
        );
    })
    .await;
}

#[tokio::test]
async fn old_catalog_assigns_free_names_once() {
    run_local(async {
        let root = tempfile::tempdir().unwrap();
        let clock = ManualClock::new(0);
        let store = initialize_preamble_store(root.path(), &clock, None, Default::default())
            .await
            .unwrap();
        drop(store);
        let path = root.path().join("preambles.json");
        as_version_three(&path).await;
        write_snippets(root.path(), &["task"]).await;
        let ready = initialize_snippet_and_preamble_stores(root.path(), &clock, None)
            .await
            .unwrap();
        assert_eq!(
            entry(&ready.preambles, TASK).definition.snippet_short_name,
            None
        );
        assert_eq!(
            ready.snippets.get_by_short_name("task").unwrap().id,
            "own-task"
        );
        for bundle in bundled::definitions()
            .iter()
            .filter(|entry| entry.definition.script.is_some() && entry.id != TASK)
        {
            assert_eq!(
                entry(&ready.preambles, &bundle.id)
                    .definition
                    .snippet_short_name
                    .as_deref(),
                bundle.definition.snippet_short_name.as_deref()
            );
        }
        let after = fs::read(&path).await.unwrap();
        assert_eq!(ready.preambles.revision(), 2);
        assert_eq!(json::from_slice::<Value>(&after).unwrap()["version"], 4);
        drop(ready);
        initialize_snippet_and_preamble_stores(root.path(), &clock, None)
            .await
            .unwrap();
        assert_eq!(after, fs::read(path).await.unwrap());
    })
    .await;
}

#[tokio::test]
async fn built_in_name_rename_clear_and_shipped_name_survive_restarts_and_updates() {
    run_local(async {
        let root = tempfile::tempdir().unwrap();
        let clock = ManualClock::new(0);
        let mut ready = initialize_snippet_and_preamble_stores(root.path(), &clock, None)
            .await
            .unwrap();
        assert_eq!(raw_entry(root.path(), AMP).await["snippetShortName"], "amp");
        for name in [Some("custom"), None, Some("amp")] {
            set_name(&ready.preambles, name).await;
            let saved = entry(&ready.preambles, AMP);
            assert!(saved.built_in);
            assert_eq!(saved.definition.snippet_short_name.as_deref(), name);
            let row = raw_entry(root.path(), AMP).await;
            assert_eq!(row.get("snippetShortName"), name.map(Value::from).as_ref());
            let mut previous = saved.clone();
            previous.definition.script = entry(&ready.preambles, TASK).definition.script;
            assert!(bundled::mark_built_in(&mut previous));
            assert_eq!(previous, saved);
            drop(ready);
            ready = initialize_snippet_and_preamble_stores(root.path(), &clock, None)
                .await
                .unwrap();
            assert_eq!(entry(&ready.preambles, AMP), saved);
        }
    })
    .await;
}

#[tokio::test]
async fn restore_leaves_a_taken_name_unassigned_even_after_it_is_freed() {
    run_local(async {
        let root = tempfile::tempdir().unwrap();
        let clock = ManualClock::new(0);
        let ready = initialize_snippet_and_preamble_stores(root.path(), &clock, None)
            .await
            .unwrap();
        ready
            .preambles
            .remove(AMP.into(), ready.preambles.revision(), no_references())
            .await
            .unwrap();
        drop(ready);
        write_snippets(root.path(), &["amp"]).await;
        let ready = initialize_snippet_and_preamble_stores(root.path(), &clock, None)
            .await
            .unwrap();
        ready
            .preambles
            .restore_bundled(
                vec![AMP.into()],
                0,
                ready.preambles.revision(),
                no_references(),
                ready.snippets.short_names(),
            )
            .await
            .unwrap();
        assert_eq!(
            entry(&ready.preambles, AMP).definition.snippet_short_name,
            None
        );
        assert!(
            raw_entry(root.path(), AMP)
                .await
                .get("snippetShortName")
                .is_none()
        );
        let revision = ready.snippets.snapshot().revision;
        ready
            .snippets
            .remove("own-amp".into(), revision)
            .await
            .unwrap();
        drop(ready);
        let ready = initialize_snippet_and_preamble_stores(root.path(), &clock, None)
            .await
            .unwrap();
        assert_eq!(
            entry(&ready.preambles, AMP).definition.snippet_short_name,
            None
        );
    })
    .await;
}

#[tokio::test]
async fn own_script_name_survives_restart_and_explicit_clashes_are_refused() {
    run_local(async {
        let root = tempfile::tempdir().unwrap();
        let clock = ManualClock::new(0);
        let store = initialize_preamble_store(root.path(), &clock, None, Default::default())
            .await
            .unwrap();
        let mut own = preamble(LOCAL);
        own.definition.title = "Own script".into();
        own.definition.content.clear();
        own.definition.script = Some(
            "preamble(name='Own', groups={'default': {'guidance': 'Own'}})"
                .parse()
                .unwrap(),
        );
        own.definition.snippet_short_name = Some("mine".into());
        store
            .create(own, store.revision(), no_references())
            .await
            .unwrap();
        drop(store);
        let store = initialize_preamble_store(root.path(), &clock, None, Default::default())
            .await
            .unwrap();
        assert_eq!(
            entry(&store, LOCAL)
                .definition
                .snippet_short_name
                .as_deref(),
            Some("mine")
        );
        assert!(!entry(&store, LOCAL).built_in);

        let mut clash = preamble(REMOTE);
        clash.definition.snippet_short_name = Some("mine".into());
        let error = store
            .create(clash, store.revision(), no_references())
            .await
            .unwrap_err();
        assert_eq!(code(error), PreambleErrorCode::SNIPPET_NAME_CONFLICT);

        let snippets = crate::snippets::store::SnippetStore::open(root.path())
            .await
            .unwrap();
        let names = SnippetShortNameCoordinator::new(snippets, store.clone());
        assert!(
            names
                .conflict_message("mine", None)
                .unwrap()
                .contains("Own script")
        );
        assert!(
            names
                .conflict_message("amp", None)
                .unwrap()
                .contains("Script: garcon-amp")
        );
    })
    .await;
}

#[tokio::test]
async fn all_calls_loses_its_name_on_update_and_restore() {
    run_local(async {
        let root = tempfile::tempdir().unwrap();
        let store =
            initialize_preamble_store(root.path(), &ManualClock::new(0), None, Default::default())
                .await
                .unwrap();
        let id = bundled::SCRIPT_PREAMBLE_ID;
        let mut definition = entry(&store, id).definition;
        definition.snippet_short_name = Some("calls".into());
        update(&store, id, definition.clone(), 1, no_references())
            .await
            .unwrap();
        assert_eq!(entry(&store, id).definition.snippet_short_name, None);
        definition.title = "Custom title".into();
        update(&store, id, definition.clone(), 2, no_references())
            .await
            .unwrap();
        assert_eq!(entry(&store, id).definition.snippet_short_name, None);
        assert!(store.expandable_snippet("calls").is_none());
        definition.content = "Custom".into();
        update(&store, id, definition, 3, no_references())
            .await
            .unwrap();
        assert_eq!(
            entry(&store, id).definition.snippet_short_name.as_deref(),
            Some("calls")
        );
        assert!(store.expandable_snippet("calls").is_some());
        restore(&store, vec![id.into()], 4).await.unwrap();
        assert_eq!(entry(&store, id).definition.snippet_short_name, None);
    })
    .await;
}
