use crate::settings::LocalSettingsStore;
use std::{cell::RefCell, path::Path, rc::Rc};

use garcon_base::subscription::Subscription;
use garcon_js::json::Opaque;
use serde_json::{Map, Value, json};
use tokio::task::LocalSet;

use crate::settings::{LocalSettingsStoreOptions, SettingsChange};

async fn open(root: &Path) -> Rc<LocalSettingsStore> {
    LocalSettingsStore::open(root.to_str().unwrap(), LocalSettingsStoreOptions::default())
        .await
        .unwrap()
}

// The original's `writeRaw`: a file written underneath the store, then an explicit reload.
fn write_raw(root: &Path, data: Value) {
    std::fs::write(
        root.join("project-settings.json"),
        serde_json::to_vec_pretty(&data).unwrap(),
    )
    .unwrap();
}

fn persisted(root: &Path) -> Value {
    garcon_js::json::from_slice(&std::fs::read(root.join("project-settings.json")).unwrap())
        .unwrap()
}

fn value(opaque: &Opaque) -> Value {
    serde_json::to_value(opaque).unwrap()
}

fn patch(value: Value) -> Map<String, Value> {
    value.as_object().unwrap().clone()
}

fn version(store: &LocalSettingsStore) -> u64 {
    store.snapshot().remote_settings_version
}

#[tokio::test]
async fn get_ui_settings_returns_empty_object_by_default() {
    let root = tempfile::tempdir().unwrap();
    let store = open(root.path()).await;
    assert_eq!(value(&store.ui_settings()), json!({}));
}

#[tokio::test]
async fn set_ui_settings_merges_a_patch() {
    let root = tempfile::tempdir().unwrap();
    LocalSet::new()
        .run_until(async {
            let store = open(root.path()).await;
            store
                .set_ui_settings(&patch(json!({"theme": "dark"})))
                .await
                .unwrap();
            store
                .set_ui_settings(&patch(json!({"fontSize": 14})))
                .await
                .unwrap();
            assert_eq!(
                value(&store.ui_settings()),
                json!({"theme": "dark", "fontSize": 14})
            );
        })
        .await;
}

#[tokio::test]
async fn normalizes_and_persists_hidden_bash_command_patterns() {
    let root = tempfile::tempdir().unwrap();
    LocalSet::new()
        .run_until(async {
            let store = open(root.path()).await;
            store
                .set_ui_settings(&patch(json!({"theme": "dark"})))
                .await
                .unwrap();
            store
                .set_ui_settings(&patch(json!({"hiddenBashCommandPatterns": [
                    {"pattern": "git *", "mode": "glob"},
                    {"pattern": "^cargo", "mode": "regex"},
                    {"pattern": "git *", "mode": "glob"},
                ]})))
                .await
                .unwrap();

            let expected = json!({"theme": "dark", "hiddenBashCommandPatterns": [
                {"pattern": "git *", "mode": "glob"},
                {"pattern": "^cargo", "mode": "regex"},
            ]});
            assert_eq!(value(&store.ui_settings()), expected);
            assert_eq!(version(&store), 2);
            assert_eq!(persisted(root.path())["ui"], expected);
        })
        .await;
}

#[tokio::test]
async fn drops_malformed_hidden_bash_command_patterns_from_loaded_settings() {
    let root = tempfile::tempdir().unwrap();
    write_raw(
        root.path(),
        json!({"ui": {"theme": "dark", "hiddenBashCommandPatterns": [
            {"pattern": "([unclosed", "mode": "regex"},
        ]}, "paths": {}, "chatNames": {}}),
    );
    let store = open(root.path()).await;
    assert_eq!(value(&store.ui_settings()), json!({"theme": "dark"}));
}

#[tokio::test]
async fn strips_commit_only_fields_from_title_settings_while_preserving_commit_settings() {
    let root = tempfile::tempdir().unwrap();
    LocalSet::new()
        .run_until(async {
            let store = open(root.path()).await;
            store
                .set_ui_settings(&patch(json!({
                    "chatTitle": {"enabled": true, "agentId": "codex", "model": "gpt-5.5",
                        "customPrompt": "Unsupported title prompt", "useCommonDirPrefix": true},
                    "commitMessage": {"enabled": false, "agentId": "codex", "model": "gpt-5.5",
                        "customPrompt": "Summarize the diff", "useCommonDirPrefix": true},
                })))
                .await
                .unwrap();

            let ui = value(&store.ui_settings());
            assert_eq!(
                ui["chatTitle"],
                json!({"enabled": true, "agentId": "codex", "model": "gpt-5.5"})
            );
            assert_eq!(
                ui["commitMessage"],
                json!({"agentId": "codex", "model": "gpt-5.5",
                    "customPrompt": "Summarize the diff", "useCommonDirPrefix": true})
            );
            assert_eq!(persisted(root.path())["ui"], ui);
        })
        .await;
}

#[tokio::test]
async fn trims_and_persists_app_identity_title_settings() {
    let root = tempfile::tempdir().unwrap();
    LocalSet::new()
        .run_until(async {
            let store = open(root.path()).await;
            store
                .set_ui_settings(&patch(json!({"appIdentity": {"title": " Garcon - Work "}})))
                .await
                .unwrap();
            assert_eq!(
                value(&store.ui_settings())["appIdentity"],
                json!({"title": "Garcon - Work"})
            );
        })
        .await;
}

#[tokio::test]
async fn clears_app_identity_title_settings_with_an_empty_object() {
    let root = tempfile::tempdir().unwrap();
    LocalSet::new()
        .run_until(async {
            let store = open(root.path()).await;
            store
                .set_ui_settings(&patch(json!({"appIdentity": {"title": "Garcon - Work"}})))
                .await
                .unwrap();
            store
                .set_ui_settings(&patch(json!({"appIdentity": {}})))
                .await
                .unwrap();
            assert!(value(&store.ui_settings()).get("appIdentity").is_none());
        })
        .await;
}

#[tokio::test]
async fn normalizes_invalid_app_identity_settings_out_of_loaded_files() {
    let root = tempfile::tempdir().unwrap();
    write_raw(
        root.path(),
        json!({"ui": {"theme": "dark", "appIdentity": {"title": "   "}}, "paths": {},
            "chatNames": {}, "pinnedChatIds": [], "normalChatIds": [], "archivedChatIds": []}),
    );
    let store = open(root.path()).await;
    let ui = value(&store.ui_settings());
    assert_eq!(ui["theme"], "dark");
    assert!(ui.get("appIdentity").is_none());
}

#[tokio::test]
async fn normalizes_pinned_insert_position_values() {
    let root = tempfile::tempdir().unwrap();
    write_raw(
        root.path(),
        json!({"ui": {"pinnedInsertPosition": "sideways"}, "paths": {}, "chatNames": {},
            "pinnedChatIds": [], "normalChatIds": [], "archivedChatIds": []}),
    );
    LocalSet::new()
        .run_until(async {
            let store = open(root.path()).await;
            assert_eq!(value(&store.ui_settings())["pinnedInsertPosition"], "top");
            store
                .set_ui_settings(&patch(json!({"pinnedInsertPosition": "bottom"})))
                .await
                .unwrap();
            assert_eq!(
                value(&store.ui_settings())["pinnedInsertPosition"],
                "bottom"
            );
        })
        .await;
}

#[tokio::test]
async fn get_path_settings_returns_empty_object_by_default() {
    let root = tempfile::tempdir().unwrap();
    let store = open(root.path()).await;
    assert_eq!(value(&store.path_settings()), json!({}));
}

#[tokio::test]
async fn set_path_settings_merges_a_patch() {
    let root = tempfile::tempdir().unwrap();
    LocalSet::new()
        .run_until(async {
            let store = open(root.path()).await;
            store
                .set_path_settings(&patch(json!({"lastDir": "/home"})))
                .await
                .unwrap();
            store
                .set_path_settings(&patch(json!({"recentDirs": ["/a"]})))
                .await
                .unwrap();
            let paths = store.path_settings();
            assert_eq!(paths["lastDir"], "/home");
            assert_eq!(paths["recentDirs"], json!(["/a"]));
        })
        .await;
}

#[tokio::test]
async fn sorts_pinned_project_paths_alphabetically_when_path_settings_change() {
    let root = tempfile::tempdir().unwrap();
    LocalSet::new()
        .run_until(async {
            let store = open(root.path()).await;
            store
                .set_path_settings(&patch(json!({"pinnedProjectPaths": [
                    "/workspace/zeta", " /workspace/alpha ", "/workspace/beta", "/workspace/alpha",
                ]})))
                .await
                .unwrap();

            let paths = value(&store.path_settings());
            assert_eq!(
                paths["pinnedProjectPaths"],
                json!([
                    " /workspace/alpha ",
                    "/workspace/alpha",
                    "/workspace/beta",
                    "/workspace/zeta"
                ])
            );
            assert_eq!(
                persisted(root.path())["paths"]["pinnedProjectPaths"],
                paths["pinnedProjectPaths"]
            );
        })
        .await;
}

#[tokio::test]
async fn normalizes_persisted_pinned_project_paths_on_load() {
    let root = tempfile::tempdir().unwrap();
    write_raw(
        root.path(),
        json!({"ui": {}, "paths": {"pinnedProjectPaths": [
            "/workspace/zeta", " /workspace/alpha ", 42, "/workspace/beta", "/workspace/alpha",
        ]}, "chatNames": {}}),
    );
    let store = open(root.path()).await;
    assert_eq!(
        value(&store.path_settings())["pinnedProjectPaths"],
        json!([
            " /workspace/alpha ",
            "/workspace/alpha",
            "/workspace/beta",
            "/workspace/zeta"
        ])
    );
}

#[tokio::test]
async fn increments_remote_settings_version_and_emits_changes_for_ui_path_updates() {
    let root = tempfile::tempdir().unwrap();
    LocalSet::new()
        .run_until(async {
            let store = open(root.path()).await;
            let events = Rc::new(RefCell::new(Vec::new()));
            let _stop: Subscription = store.on_change({
                let events = events.clone();
                Rc::new(move |change| {
                    events.borrow_mut().push(change.clone());
                    Ok(())
                })
            });
            assert_eq!(version(&store), 0);

            store
                .set_ui_settings(&patch(json!({"theme": "dark"})))
                .await
                .unwrap();
            assert_eq!(version(&store), 1);

            store
                .set_path_settings(&patch(json!({"lastDir": "/home"})))
                .await
                .unwrap();
            assert_eq!(version(&store), 2);
            assert_eq!(
                &*events.borrow(),
                &[
                    SettingsChange::RemoteSettings,
                    SettingsChange::RemoteSettings
                ]
            );
        })
        .await;
}

#[tokio::test]
async fn serves_getter_reads_from_cache_until_an_explicit_reload() {
    let root = tempfile::tempdir().unwrap();
    LocalSet::new()
        .run_until(async {
            let store = open(root.path()).await;
            store
                .set_ui_settings(&patch(json!({"theme": "dark"})))
                .await
                .unwrap();
            write_raw(
                root.path(),
                json!({"ui": {"theme": "light"}, "paths": {}, "chatNames": {}}),
            );
            assert_eq!(value(&store.ui_settings()), json!({"theme": "dark"}));

            store.reload().await.unwrap();

            assert_eq!(value(&store.ui_settings()), json!({"theme": "light"}));
        })
        .await;
}
