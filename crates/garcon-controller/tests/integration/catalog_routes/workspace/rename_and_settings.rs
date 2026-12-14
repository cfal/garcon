use super::*;

async fn rename(f: &Workspace, chat_id: &str, title: &str) -> (u16, Value) {
    request(
        client_addr(&f.server),
        "PUT",
        "/api/v1/app/session-name",
        json!({
            "chatId":chat_id,"title":title,
        }),
    )
    .await
}

#[tokio::test]
async fn sets_a_session_name_with_valid_payload() {
    LocalSet::new()
        .run_until(async {
            let f = Workspace::seeded_with_chats(json!({}), &[CHAT]).await;
            assert_eq!(
                rename(&f, CHAT, "My Chat").await,
                (
                    200,
                    json!({
                        "success":true,"chatId":CHAT,"title":"My Chat","changed":true,
                    })
                )
            );
            assert_eq!(
                read_json(&f.settings_file()).await["chatNames"][CHAT],
                "My Chat"
            );
            f.server.shutdown().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn returns_400_when_title_is_whitespace_only() {
    LocalSet::new()
        .run_until(async {
            let f = Workspace::seeded_with_chats(json!({}), &[CHAT]).await;
            let (status, body) = rename(&f, CHAT, "   ").await;
            assert_eq!(status, 400);
            assert_eq!(body["errorCode"], "VALIDATION_FAILED");
            assert_eq!(body["retryable"], false);
            f.server.shutdown().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn trims_the_title_before_saving() {
    LocalSet::new()
        .run_until(async {
            let f = Workspace::seeded_with_chats(json!({}), &[CHAT]).await;
            let (status, body) = rename(&f, CHAT, "  Trimmed  ").await;
            assert_eq!(status, 200);
            assert_eq!(body["title"], "Trimmed");
            assert_eq!(
                read_json(&f.settings_file()).await["chatNames"][CHAT],
                "Trimmed"
            );
            f.server.shutdown().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn returns_404_when_the_registry_backed_chat_does_not_exist() {
    LocalSet::new()
        .run_until(async {
            let f = Workspace::start().await;
            let (status, body) = rename(&f, "missing", "Missing").await;
            assert_eq!(status, 404);
            assert_eq!(body["errorCode"], "SESSION_NOT_FOUND");
            assert!(!f.settings_file().exists());
            f.server.shutdown().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn returns_persisted_app_identity_title_in_the_settings_snapshot() {
    LocalSet::new()
        .run_until(async {
            let title = json!({"title":"Garcon - Work"});
            let f = Workspace::seeded(json!({"ui":{"appIdentity":title}})).await;
            assert_eq!(f.get().await["ui"]["appIdentity"], title);
            f.server.shutdown().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn patches_ui_settings() {
    LocalSet::new()
        .run_until(async {
            let f = Workspace::start().await;
            f.assert_ui("fontSize", json!(14), &json!(14)).await;
            f.server.shutdown().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn canonicalizes_hidden_bash_command_patterns_before_persistence() {
    LocalSet::new()
        .run_until(async {
            let f = Workspace::start().await;
            let git = json!({"pattern":"git *","mode":"glob"});
            let cargo = json!({"pattern":"^cargo","mode":"regex"});
            f.assert_ui(
                "hiddenBashCommandPatterns",
                json!([git, cargo, git]),
                &json!([git, cargo]),
            )
            .await;
            f.server.shutdown().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn patches_paths_settings() {
    LocalSet::new()
        .run_until(async {
            let f = Workspace::start().await;
            f.success(json!({"paths":{"lastDir":"/synthetic"}})).await;
            assert_eq!(
                read_json(&f.settings_file()).await["paths"]["lastDir"],
                "/synthetic"
            );
            f.server.shutdown().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn patches_transcript_search_only_with_a_boolean_setting() {
    LocalSet::new()
        .run_until(async {
            let f = Workspace::start().await;
            let settings = f
                .success(json!({"features":{"transcriptSearch":{"enabled":true}}}))
                .await;
            assert_eq!(settings["features"]["transcriptSearch"]["enabled"], true);
            assert_eq!(
                read_json(&f.settings_file()).await["features"]["transcriptSearch"]["enabled"],
                true
            );
            f.server.shutdown().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn merges_a_partial_agent_command_patch_without_losing_sibling_settings() {
    LocalSet::new()
        .run_until(async {
            let f = Workspace::seeded(json!({"features":{"agentCommands":{"sendMessage":false}}}))
                .await;
            let settings = f
                .success(json!({"features":{"agentCommands":{"chatIdDiscovery":false}}}))
                .await;
            let expected = json!({"enabled":true,"chatIdDiscovery":false,"sendMessage":false,
                "startAgent":true,"resumeAgent":true,"schedule":true,"tickets":true});
            assert_eq!(settings["features"]["agentCommands"], expected);
            assert_eq!(
                read_json(&f.settings_file()).await["features"]["agentCommands"],
                expected
            );
            f.server.shutdown().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn persists_both_feature_toggles_in_one_mutation() {
    LocalSet::new()
        .run_until(async {
            let f = Workspace::start().await;
            let before = f.get().await["version"].as_u64().unwrap();
            let settings = f
                .success(json!({"features":{
                    "transcriptSearch":{"enabled":true},"agentCommands":{"enabled":false},
                }}))
                .await;
            assert_eq!(settings["version"], before + 1);
            let features = &read_json(&f.settings_file()).await["features"];
            assert_eq!(features["transcriptSearch"]["enabled"], true);
            assert_eq!(
                features["agentCommands"],
                json!({"enabled":false,"chatIdDiscovery":true,
                    "sendMessage":true,"startAgent":true,"resumeAgent":true,"schedule":true,"tickets":true})
            );
            f.server.shutdown().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn preserves_commit_prompt_settings_while_stripping_title_only_enabled_state() {
    LocalSet::new()
        .run_until(async {
            let f = Workspace::start().await;
            let expected = json!({"agentId":"codex","model":"synthetic-model",
            "customPrompt":"Summarize the diff","useCommonDirPrefix":true});
            let mut input = expected.clone();
            input["enabled"] = json!(false);
            f.assert_ui("commitMessage", input, &expected).await;
            f.server.shutdown().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn preserves_prompt_refinement_settings_while_stripping_unrelated_fields() {
    LocalSet::new().run_until(async {
        let f = Workspace::start().await;
        let expected = json!({"agentId":"codex","model":"synthetic-model","customPrompt":"Refine {{USER_PROMPT}}"});
        let mut input = expected.clone();
        input["enabled"] = json!(false);
        input["useCommonDirPrefix"] = json!(true);
        f.assert_ui("promptRefinement", input, &expected).await;
        f.server.shutdown().await.unwrap();
    }).await;
}

#[tokio::test]
async fn patches_and_trims_ui_app_identity_title_settings() {
    LocalSet::new()
        .run_until(async {
            let f = Workspace::start().await;
            f.assert_ui(
                "appIdentity",
                json!({"title":" Garcon - Work "}),
                &json!({"title":"Garcon - Work"}),
            )
            .await;
            f.server.shutdown().await.unwrap();
        })
        .await;
}
