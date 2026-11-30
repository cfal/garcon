use super::*;
use garcon_execution::{
    generation_config_source::GenerationContext,
    generation_effective::resolve_effective_generation_config,
};

const REMOTE: &str = "22222222-2222-4222-8222-222222222222";
const PINNED: &str = "1767225600000000";
const TITLE: &str = "Synthetic workspace";

#[tokio::test]
async fn unavailable_stored_generation_selection_stays_readable_without_local_fallback() {
    LocalSet::new()
        .run_until(async {
            for selection in [
                json!({"executorId":"not-a-executor","agentId":"test","model":"synthetic-model"}),
                json!({"executorId":42,"agentId":"test","model":"synthetic-model"}),
                json!({"executorId":""}),
                json!({"executorId":REMOTE}),
                json!({"executorId":REMOTE,"agentId":"test"}),
                json!({"executorId":REMOTE,"model":"synthetic-model"}),
            ] {
                let mut ui =
                    serde_json::Map::from_iter([("appIdentity".into(), json!({"title":TITLE}))]);
                ui.extend(
                    GENERATION_UI_SETTING_KEYS
                        .into_iter()
                        .map(|key| (key.into(), selection.clone())),
                );
                let f = Workspace::seeded_with_chats(
                    json!({"ui":ui,"pinnedChatIds":[PINNED]}),
                    &[PINNED],
                )
                .await;
                let updated = f
                    .success(json!({"ui":{"pinnedInsertPosition":"bottom"}}))
                    .await;
                let mut expected = selection.clone();
                if !expected["executorId"].is_string() {
                    expected["executorId"] = json!("");
                }
                assert_unavailable(&updated, &expected);

                f.server.shutdown().await.unwrap();
                let server = controller(f.root.path()).await;
                let restarted = Workspace {
                    root: f.root,
                    server,
                };
                assert_unavailable(&restarted.get().await, &expected);
                let mut files = fs::read_dir(restarted.settings_file().parent().unwrap())
                    .await
                    .unwrap();
                while let Some(file) = files.next_entry().await.unwrap() {
                    assert!(!file.file_name().to_string_lossy().contains(".corrupt"));
                }
                restarted.server.shutdown().await.unwrap();
            }
        })
        .await;
}

fn assert_unavailable(settings: &Value, expected: &Value) {
    assert_eq!(settings["pinnedChatIds"], json!([PINNED]));
    assert_eq!(settings["ui"]["appIdentity"], json!({"title":TITLE}));
    assert_eq!(settings["ui"]["pinnedInsertPosition"], "bottom");
    for target in GENERATION_UI_SETTING_KEYS {
        assert_eq!(&settings["ui"][target], expected, "{target}");
        assert!(settings["uiEffective"].get(target).is_none(), "{target}");
        assert!(
            resolve_effective_generation_config(
                &settings["ui"][target],
                &GenerationContext::default()
            )
            .is_err(),
            "{target}"
        );
    }
}
