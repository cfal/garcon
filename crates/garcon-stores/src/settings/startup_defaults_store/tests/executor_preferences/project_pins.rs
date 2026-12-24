use garcon_contract::project_path_preferences::RemoveProjectPathRequest;

use super::*;

fn write_paths(root: &Path, paths: &Value) {
    let raw = json!({ "paths": paths }).to_string();
    std::fs::write(root.join("project-settings.json"), raw).unwrap();
}

fn stored_paths(root: &Path) -> Value {
    let raw = std::fs::read(root.join("project-settings.json")).unwrap();
    garcon_js::json::from_slice::<Value>(&raw).unwrap()["paths"].take()
}

async fn save_paths(store: &SettingsStore, paths: Value) {
    store
        .set_path_settings(paths.as_object().unwrap())
        .await
        .unwrap();
}

async fn record(store: &SettingsStore, executor: &str, path: &str) {
    store
        .record_chat_startup(&json!({
            "executorId":executor,"agentId":"test","model":"synthetic","projectPath":path,
        }))
        .await;
}

fn removal(executor: &str, path: &str) -> RemoveProjectPathRequest {
    RemoveProjectPathRequest {
        executor_id: executor.into(),
        project_path: path.into(),
    }
}

#[tokio::test]
async fn pin_replacement_keeps_five_pins_per_owner_and_every_saved_project_through_restart() {
    let root = tempfile::tempdir().unwrap();
    let store = open(root.path()).await;
    let pins = json!(["/z", "/b", "/c", "/d", "/a"]);
    save_paths(
        &store,
        json!({"pinnedProjectPaths":pins,"byExecutor":{(EXECUTOR):{"pinnedPaths":pins}}}),
    )
    .await;
    for index in 0..14 {
        for executor in ["local", EXECUTOR] {
            record(&store, executor, &format!("/recent-{index}")).await;
        }
    }
    save_paths(
        &store,
        json!({"pinnedProjectPaths":["/a", "/b", "/c", "/d", "/z", "/new"]}),
    )
    .await;
    let store = open(root.path()).await;
    let paths = store.snapshot().paths.clone();
    assert_eq!(
        paths["pinnedProjectPaths"],
        json!(["/b", "/c", "/d", "/a", "/new"])
    );
    assert_eq!(paths["byExecutor"][EXECUTOR]["pinnedPaths"], pins);

    save_paths(
        &store,
        json!({
            "pinnedProjectPaths":["/a", "/b", "/c", "/d", "/new", "/next"],
            "byExecutor":{(EXECUTOR):{"pinnedPaths":["/z", "/b", "/c", "/d", "/a", "/remote-new"]}},
        }),
    )
    .await;
    let recents = (0..14).rev().map(|index| format!("/recent-{index}"));
    let displaced = |paths: &[&str]| -> Vec<String> {
        paths
            .iter()
            .map(|path| (*path).to_owned())
            .chain(recents.clone())
            .collect()
    };
    let paths = store.snapshot().paths.clone();
    assert_eq!(
        paths["pinnedProjectPaths"],
        json!(["/c", "/d", "/a", "/new", "/next"])
    );
    assert_eq!(paths["recentProjectPaths"], json!(displaced(&["/b", "/z"])));
    assert_eq!(
        paths["byExecutor"][EXECUTOR],
        json!({
            "pinnedPaths":["/b", "/c", "/d", "/a", "/remote-new"],
            "recentPaths":displaced(&["/z"]),
        })
    );
    assert_eq!(open(root.path()).await.snapshot().paths, paths);
}

#[tokio::test]
async fn legacy_overflow_becomes_unpinned_without_losing_any_owners_paths() {
    let root = tempfile::tempdir().unwrap();
    let saved: Vec<_> = (0..12).map(|index| format!("/saved-{index}")).collect();
    let recents: Vec<_> = (0..14).map(|index| format!("/recent-{index}")).collect();
    let pins = [
        vec!["D:\\one".to_owned(), "D:/one".to_owned()],
        saved.clone(),
    ]
    .concat();
    write_paths(
        root.path(),
        &json!({
            "pinnedProjectPaths":pins,"recentProjectPaths":recents,
            "byExecutor":{(EXECUTOR):{"pinnedPaths":pins,"recentPaths":recents}},
        }),
    );
    let expected_recents = [vec!["D:\\one".to_owned()], saved[..7].to_vec(), recents].concat();
    let paths = open(root.path()).await.snapshot().paths.clone();
    assert_eq!(paths["pinnedProjectPaths"], json!(saved[7..]));
    assert_eq!(paths["recentProjectPaths"], json!(expected_recents));
    assert_eq!(
        paths["byExecutor"][EXECUTOR],
        json!({"pinnedPaths":saved[7..],"recentPaths":expected_recents})
    );
    assert_eq!(stored_paths(root.path()), *paths.as_value());
    assert_eq!(open(root.path()).await.snapshot().paths, paths);
}

#[tokio::test]
async fn malformed_owners_stay_recoverable_while_valid_owners_migrate_and_update() {
    let root = tempfile::tempdir().unwrap();
    let malformed = json!({
        "pinnedPaths":["/recover", false],"recentPaths":["/recover-recent"],"defaultPath":"/recover-default",
    });
    let invalid_owner = json!(["preserve", "/raw-path"]);
    let pins: Vec<_> = (0..7).map(|index| format!("/remote-{index}")).collect();
    write_paths(
        root.path(),
        &json!({"byExecutor":{
            (EXECUTOR):{"pinnedPaths":pins,"recentPaths":["/recent"]},
            (OTHER):malformed,
            "invalid-owner":invalid_owner,
        }}),
    );
    let store = open(root.path()).await;
    assert_eq!(
        store.snapshot().paths["byExecutor"][EXECUTOR],
        json!({"pinnedPaths":pins[2..],"recentPaths":["/remote-0", "/remote-1", "/recent"]})
    );
    let requested = [pins[2..].to_vec(), vec!["/new".to_owned()]].concat();
    save_paths(
        &store,
        json!({"browseStartPath":"/local","byExecutor":{(EXECUTOR):{"pinnedPaths":requested}}}),
    )
    .await;
    record(&store, EXECUTOR, "/new-recent").await;
    store
        .remove_project_path(&removal(EXECUTOR, "/remote-3"))
        .await
        .unwrap();
    let version = store.snapshot().remote_settings_version;
    let overwrite = json!({"byExecutor":{(OTHER):{"defaultPath":"/overwrite"}}});
    let error = store
        .set_path_settings(overwrite.as_object().unwrap())
        .await
        .unwrap_err();
    assert_eq!(error.to_string(), "Invalid executor project preferences");
    store
        .remove_project_path(&removal(OTHER, "/recover"))
        .await
        .unwrap();
    assert_eq!(store.snapshot().remote_settings_version, version);

    let paths = open(root.path()).await.snapshot().paths.clone();
    assert_eq!(
        paths["byExecutor"],
        json!({
            (EXECUTOR):{
                "pinnedPaths":["/remote-4", "/remote-5", "/remote-6", "/new"],
                "recentPaths":["/new-recent", "/remote-2", "/remote-0", "/remote-1", "/recent"],
            },
            (OTHER):malformed,
            "invalid-owner":invalid_owner,
        })
    );
    assert_eq!(stored_paths(root.path()), *paths.as_value());
}

#[tokio::test]
async fn removal_serializes_with_newer_pins_and_recents_and_changes_one_owner() {
    for executor in ["local", EXECUTOR] {
        let root = tempfile::tempdir().unwrap();
        let store = open(root.path()).await;
        let is_local = executor == "local";
        let pins = json!(["D:\\projects\\atlas", "/keep"]);
        let mut owners = json!({
            (OTHER):{"defaultPath":"/other/default","pinnedPaths":["D:/projects/atlas"]},
        });
        if !is_local {
            owners[executor] = json!({"defaultPath":"/remote/default","pinnedPaths":pins});
        }
        save_paths(
            &store,
            json!({
                "pinnedProjectPaths":if is_local { pins } else { json!(["/local/pin"]) },
                "recentProjectPaths":["/local/recent"],
                "browseStartPath":"/local/default",
                "byExecutor":owners,
            }),
        )
        .await;
        record(&store, executor, "D:/projects/atlas").await;
        let newer = json!(["D:\\projects\\atlas", "/keep", "/new-pin"]);
        let newer = if is_local {
            json!({"pinnedProjectPaths":newer})
        } else {
            json!({"byExecutor":{(executor):{"pinnedPaths":newer}}})
        };
        let request = removal(executor, "D:/projects/atlas");
        let (pinned, (), removed) = tokio::join!(
            store.set_path_settings(newer.as_object().unwrap()),
            record(&store, executor, "/new-recent"),
            store.remove_project_path(&request),
        );
        pinned.unwrap();
        removed.unwrap();
        let snapshot = store.snapshot();
        let paths = snapshot.paths.as_value();
        let other = json!({
            "defaultPath":"/other/default","pinnedPaths":["D:/projects/atlas"],"recentPaths":[],
        });
        let expected = if is_local {
            json!({
                "pinnedProjectPaths":["/keep", "/new-pin"],
                "recentProjectPaths":["/new-recent", "/local/recent"],
                "browseStartPath":"/local/default",
                "byExecutor":{(OTHER):other},
            })
        } else {
            json!({
                "pinnedProjectPaths":["/local/pin"],
                "recentProjectPaths":["/local/recent"],
                "browseStartPath":"/local/default",
                "byExecutor":{
                    (OTHER):other,
                    (executor):{
                        "defaultPath":"/remote/default",
                        "pinnedPaths":["/keep", "/new-pin"],
                        "recentPaths":["/new-recent"],
                    },
                },
            })
        };
        assert_eq!(paths, &expected, "{executor}");
        store
            .remove_project_path(&removal(executor, "D:\\projects\\atlas"))
            .await
            .unwrap();
        assert_eq!(
            store.snapshot().remote_settings_version,
            snapshot.remote_settings_version,
            "{executor}"
        );
        assert_eq!(open(root.path()).await.snapshot().paths, snapshot.paths);
    }
}
