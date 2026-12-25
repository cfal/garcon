use garcon_contract::settings::{
    GENERATION_UI_SETTING_KEYS, generation_selection_executor_error,
    parse_executor_project_preferences,
};

use super::*;

mod project_pins;

const EXECUTOR: &str = "22222222-2222-4222-8222-222222222222";
const OTHER: &str = "33333333-3333-4333-8333-333333333333";

#[tokio::test]
async fn executor_specific_paths_and_recents_survive_restart_without_contaminating_local() {
    let root = tempfile::tempdir().unwrap();
    let store = open(root.path()).await;
    store
        .record_chat_startup(&json!({
            "agentId":"test","model":"synthetic-model","projectPath":"/local ",
        }))
        .await;
    store.record_chat_startup(&json!({
        "agentId":"test","model":"synthetic-model","executorId":EXECUTOR,"projectPath":"/remote ",
    })).await;
    let expected_remote = json!({(EXECUTOR):{"recentPaths":["/remote "],"pinnedPaths":[]}});
    assert_eq!(
        store.snapshot().paths["recentProjectPaths"],
        json!(["/local "])
    );
    assert_eq!(store.snapshot().paths["byExecutor"], expected_remote);
    assert_eq!(store.snapshot().recent_agent_settings.len(), 2);
    let restarted = open(root.path()).await;
    assert_eq!(
        restarted.snapshot().paths["recentProjectPaths"],
        json!(["/local "])
    );
    assert_eq!(restarted.snapshot().paths["byExecutor"], expected_remote);
    assert_eq!(
        restarted
            .snapshot()
            .recent_agent_settings
            .iter()
            .map(|recent| recent.executor_id.as_deref())
            .collect::<Vec<_>>(),
        [Some(EXECUTOR), None]
    );
    restarted.forget_executor(EXECUTOR).await.unwrap();
    assert_eq!(restarted.snapshot().paths["byExecutor"], json!({}));
    assert_eq!(
        restarted.snapshot().paths["recentProjectPaths"],
        json!(["/local "])
    );
    assert_eq!(restarted.snapshot().recent_agent_settings.len(), 1);
    assert!(
        restarted.snapshot().recent_agent_settings[0]
            .executor_id
            .is_absent()
    );
}

#[tokio::test]
async fn busy_executor_histories_cannot_evict_other_executors_across_recording_restart_and_deletion()
 {
    let root = tempfile::tempdir().unwrap();
    let store = open(root.path()).await;
    for index in 0..25 {
        for executor in ["local", EXECUTOR] {
            store
                .record_chat_startup(&json!({
                    "executorId":executor,"agentId":"claude","model":format!("synthetic-{index}"),
                }))
                .await;
        }
    }
    store
        .record_chat_startup(&json!({"agentId":"claude","model":"synthetic-10"}))
        .await;
    let before = store.snapshot();
    assert_eq!(before.recent_agent_settings.len(), 40);
    assert_eq!(before.recent_agent_settings[0].model, "synthetic-10");
    assert!(before.recent_agent_settings[0].executor_id.is_absent());
    let local: Vec<_> = before
        .recent_agent_settings
        .iter()
        .filter(|recent| recent.executor_id.is_absent())
        .cloned()
        .collect();
    assert_eq!(local.len(), 20);
    let restarted = open(root.path()).await;
    assert_eq!(
        restarted.snapshot().recent_agent_settings,
        before.recent_agent_settings
    );
    restarted.forget_executor(EXECUTOR).await.unwrap();
    assert_eq!(restarted.snapshot().recent_agent_settings, local);
    assert_eq!(
        open(root.path()).await.snapshot().recent_agent_settings,
        local
    );
}

#[tokio::test]
async fn all_generation_selections_persist_their_explicit_target_and_reject_invalid_identities() {
    let root = tempfile::tempdir().unwrap();
    let store = open(root.path()).await;
    let selected = json!({"executorId":EXECUTOR,"agentId":"test","model":"synthetic-model"});
    let patch = GENERATION_UI_SETTING_KEYS
        .into_iter()
        .map(|key| (key.into(), selected.clone()))
        .collect();
    store.set_ui_settings(&patch).await.unwrap();
    let restarted = open(root.path()).await;
    let before = restarted.snapshot();
    let mut malformed = selected.clone();
    malformed["executorId"] = json!("invalid");
    let invalid = json!({"chatTitle":malformed});
    let err = store
        .set_ui_settings(invalid.as_object().unwrap())
        .await
        .unwrap_err();
    assert_eq!(err.to_string(), "Invalid executor ID");
    for key in GENERATION_UI_SETTING_KEYS {
        assert_eq!(before.ui[key], selected, "{key}");
        let incomplete = json!({"executorId":EXECUTOR});
        assert_eq!(
            generation_selection_executor_error(&incomplete),
            Some("An explicit executor requires an agent and model")
        );
        let patch = json!({(key):incomplete});
        let err = store
            .set_ui_settings(patch.as_object().unwrap())
            .await
            .unwrap_err();
        assert!(
            err.to_string().contains("requires an agent and model"),
            "{key}: {err}"
        );
    }
    assert!(
        parse_executor_project_preferences(&json!({"local":{"recentPaths":[],"pinnedPaths":[]}}))
            .is_none()
    );
    assert!(
        parse_executor_project_preferences(
            &json!({(EXECUTOR):{"recentPaths":["/remote"],"pinnedPaths":[]}})
        )
        .is_some()
    );
    assert_eq!(open(root.path()).await.snapshot(), before);
}

#[tokio::test]
async fn executor_path_patches_preserve_concurrent_recents_and_other_executors_through_restart() {
    let root = tempfile::tempdir().unwrap();
    let store = open(root.path()).await;
    let old = json!({"executorId":EXECUTOR,"agentId":"test","model":"synthetic","projectPath":"/remote/old"});
    store.record_chat_startup(&old).await;
    let initial = json!({"byExecutor":{(EXECUTOR):{"defaultPath":"/remote/default"}}});
    store
        .set_path_settings(initial.as_object().unwrap())
        .await
        .unwrap();
    let mut new = old;
    new["projectPath"] = json!("/remote/new");
    let other = json!({"byExecutor":{(OTHER):{"pinnedPaths":["/other/pin"]}}});
    let pinned = json!({"byExecutor":{(EXECUTOR):{"pinnedPaths":["/remote/pin"]}}});
    let ((), first, second) = tokio::join!(
        store.record_chat_startup(&new),
        store.set_path_settings(other.as_object().unwrap()),
        store.set_path_settings(pinned.as_object().unwrap()),
    );
    first.unwrap();
    second.unwrap();
    let expected = json!({
        (EXECUTOR):{"defaultPath":"/remote/default","recentPaths":["/remote/new","/remote/old"],"pinnedPaths":["/remote/pin"]},
        (OTHER):{"recentPaths":[],"pinnedPaths":["/other/pin"]},
    });
    assert_eq!(store.snapshot().paths["byExecutor"], expected);
    let invalid = json!({"byExecutor":{(EXECUTOR):{"recentPaths":[]}}});
    let err = store
        .set_path_settings(invalid.as_object().unwrap())
        .await
        .unwrap_err();
    assert_eq!(err.to_string(), "Invalid executor project preferences");
    assert_eq!(
        open(root.path()).await.snapshot().paths["byExecutor"],
        expected
    );
}
