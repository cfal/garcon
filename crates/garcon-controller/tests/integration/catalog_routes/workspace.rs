use garcon_contract::settings::GENERATION_UI_SETTING_KEYS;
use garcon_controller::workspace_version::open_workspace;
use garcon_js::json::Opaque;

use super::*;

#[path = "workspace/executor_preferences.rs"]
mod executor_preferences;
#[path = "workspace/route_titles.rs"]
mod route_titles;
#[path = "workspace/snapshot_titles.rs"]
mod snapshot_titles;

const SETTINGS: &str = "/api/v1/app/settings";

struct Workspace {
    root: tempfile::TempDir,
    server: Controller,
}

impl Workspace {
    async fn start() -> Self {
        let root = tempfile::tempdir().unwrap();
        let server = controller(root.path()).await;
        Self { root, server }
    }

    async fn seeded(settings: Value) -> Self {
        Self::seeded_with_chats(settings, &[]).await
    }

    async fn seeded_with_chats(settings: Value, chat_ids: &[&str]) -> Self {
        let root = tempfile::tempdir().unwrap();
        let workspace = root.path().join("workspace");
        fs::create_dir_all(&workspace).await.unwrap();
        open_workspace(&workspace).await.unwrap();
        if !chat_ids.is_empty() {
            let registry = garcon_chats::store::ChatRegistry::open(&workspace)
                .await
                .unwrap();
            for id in chat_ids {
                registry
                    .add_chat(garcon_chats::store::NewChatRegistryEntry::new(
                        garcon_contract::chat_id::ChatId::parse_str(id).unwrap(),
                        "codex".into(),
                        "synthetic-model".into(),
                        root.path().to_str().unwrap().into(),
                        garcon_contract::preambles::ChatPreambleSelection {
                            revision: 0,
                            ordered_preamble_ids: vec![],
                        },
                    ))
                    .unwrap();
            }
            registry.flush().await.unwrap();
        }
        fs::write(
            workspace.join("project-settings.json"),
            settings.to_string(),
        )
        .await
        .unwrap();
        let server = controller(root.path()).await;
        Self { root, server }
    }

    async fn get(&self) -> Value {
        let (status, result) = timeout(
            Duration::from_secs(4),
            request(client_addr(&self.server), "GET", SETTINGS, Value::Null),
        )
        .await
        .expect("app settings response");
        assert_eq!(status, 200, "{result}");
        result
    }

    async fn put(&self, patch: Value) -> (u16, Value) {
        timeout(
            Duration::from_secs(4),
            request(client_addr(&self.server), "PUT", SETTINGS, patch),
        )
        .await
        .expect("app settings response")
    }

    async fn success(&self, patch: Value) -> Value {
        let (status, result) = self.put(patch).await;
        assert_eq!(status, 200, "{result}");
        assert_eq!(result["success"], true);
        result["settings"].clone()
    }

    fn settings_file(&self) -> std::path::PathBuf {
        self.root.path().join("workspace/project-settings.json")
    }

    async fn assert_ui(&self, key: &str, patch: Value, expected: &Value) {
        let result = self.success(json!({"ui":{(key):patch}})).await;
        let expected = Opaque::from_ref(expected);
        assert_eq!(Opaque::from_ref(&result["ui"][key]), expected);
        assert_eq!(
            Opaque::from_ref(&read_json(&self.settings_file()).await["ui"][key]),
            expected
        );
    }
}

#[tokio::test]
async fn serves_versioned_generation_projection_without_querying_the_saved_remote() {
    LocalSet::new()
        .run_until(async {
            let remote = "22222222-2222-4222-8222-222222222222";
            let saved = json!({"executorId":remote,"agentId":"codex","model":"remote-model"});
            let f = Workspace::seeded(json!({"remoteSettingsVersion":9,"ui":{
                "commitMessage":saved,
                "promptRefinement":{"executorId":"malformed","agentId":"codex","model":"model"},
            }}))
            .await;
            let (status, headers, response) = timeout(
                Duration::from_secs(4),
                request_with_headers(
                    client_addr(&f.server),
                    "GET",
                    "/api/v1/app/generation/effective",
                    Value::Null,
                    "",
                ),
            )
            .await
            .unwrap();
            assert_eq!(status, 200, "{response}");
            assert!(
                headers
                    .to_ascii_lowercase()
                    .contains("cache-control: no-store")
            );
            assert_eq!(response["settingsVersion"], 9);
            assert_eq!(response["effective"]["chatTitle"]["executorId"], "local");
            for (key, value) in saved.as_object().unwrap() {
                assert_eq!(&response["effective"]["commitMessage"][key], value, "{key}");
            }
            assert!(response["effective"].get("promptRefinement").is_none());
            f.server.shutdown().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn preserves_persisted_commit_message_extra_fields_in_ui_effective() {
    LocalSet::new()
        .run_until(async {
            let saved = json!({"agentId":"codex","model":"gpt-5.5","thinkingMode":"max",
                "customPrompt":"Write a short message","useCommonDirPrefix":true});
            let f =
                Workspace::seeded(json!({"remoteSettingsVersion":3,"ui":{"commitMessage":saved}}))
                    .await;
            let settings = f.get().await;
            assert_eq!(settings["version"], 3);
            let effective = &settings["uiEffective"]["commitMessage"];
            for (key, value) in saved.as_object().unwrap() {
                assert_eq!(&effective[key], value, "{key}");
            }
            assert!(effective.get("enabled").is_none());
            f.server.shutdown().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn preserves_persisted_prompt_refinement_prompt_fields_in_ui_effective() {
    LocalSet::new()
        .run_until(async {
            let f = Workspace::seeded(json!({"ui":{"promptRefinement":{
                "agentId":"codex","model":"gpt-5.5","thinkingMode":"high",
                "customPrompt":"Refine {{USER_PROMPT}}",
            }}})).await;
            assert_eq!(f.get().await["uiEffective"]["promptRefinement"], json!({
                "executorId":"local","agentId":"codex","model":"gpt-5.5","thinkingMode":"high",
                "customPrompt":"Refine {{USER_PROMPT}}","apiProviderId":null,"modelEndpointId":null,
                "modelProtocol":null,"source":"manual",
            }));
            f.server.shutdown().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn removes_commit_only_fields_from_persisted_and_effective_title_settings() {
    LocalSet::new()
        .run_until(async {
            let f = Workspace::seeded(json!({"ui":{"chatTitle":{
                "enabled":true,"agentId":"codex","model":"gpt-5.5","thinkingMode":"medium",
                "customPrompt":"Unsupported title prompt","useCommonDirPrefix":true,
            }}}))
            .await;
            let settings = f.get().await;
            for projection in ["ui", "uiEffective"] {
                let title = &settings[projection]["chatTitle"];
                assert_eq!(title["agentId"], "codex");
                assert_eq!(title["model"], "gpt-5.5");
                assert!(title.get("customPrompt").is_none());
                assert!(title.get("useCommonDirPrefix").is_none());
            }
            f.server.shutdown().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn clears_hidden_bash_command_patterns_with_an_empty_list() {
    LocalSet::new()
        .run_until(async {
            let f = Workspace::start().await;
            let patterns = json!([{"pattern":"git *","mode":"glob"}]);
            f.assert_ui("hiddenBashCommandPatterns", patterns.clone(), &patterns)
                .await;
            f.assert_ui("hiddenBashCommandPatterns", json!([]), &json!([]))
                .await;
            f.server.shutdown().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn patches_ui_chat_title_settings() {
    LocalSet::new()
        .run_until(async {
            let f = Workspace::start().await;
            f.assert_ui(
                "chatTitle",
                json!({"enabled":true,"agentId":"opencode","model":"synthetic-model",
                    "customPrompt":"Unsupported title prompt","useCommonDirPrefix":true}),
                &json!({"enabled":true,"agentId":"opencode","model":"synthetic-model"}),
            )
            .await;
            f.server.shutdown().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn persists_supported_compaction_context_windows_and_drops_invalid_values() {
    LocalSet::new()
        .run_until(async {
            let f = Workspace::start().await;
            let written = f
                .success(json!({"ui":{"agentSwitchCompaction":{
                    "enabled":true,"contextWindowTokens":200_000,
                }}}))
                .await;
            let disk = read_json(&f.settings_file()).await;
            for record in [written, disk] {
                let compaction = &record["ui"]["agentSwitchCompaction"];
                assert_eq!(compaction["enabled"], true);
                assert_eq!(compaction["contextWindowTokens"].as_f64(), Some(200_000.0));
            }
            f.assert_ui(
                "agentSwitchCompaction",
                json!({"enabled":true,"contextWindowTokens":250_000}),
                &json!({"enabled":true}),
            )
            .await;
            f.server.shutdown().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn ignores_a_title_settings_patch_containing_only_unsupported_fields() {
    LocalSet::new()
        .run_until(async {
            let f = Workspace::start().await;
            let title = json!({"enabled":true,"agentId":"opencode","model":"synthetic-model"});
            f.assert_ui("chatTitle", title.clone(), &title).await;
            let before = fs::read(f.settings_file()).await.unwrap();
            let result = f
                .success(json!({"ui":{"chatTitle":{
                    "customPrompt":"Unsupported title prompt","useCommonDirPrefix":true
                }}}))
                .await;
            assert_eq!(result["ui"]["chatTitle"], title);
            assert_eq!(fs::read(f.settings_file()).await.unwrap(), before);
            f.server.shutdown().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn preserves_the_ticket_chat_prompt_while_stripping_execution_settings() {
    LocalSet::new()
        .run_until(async {
            let f = Workspace::start().await;
            let prompt =
                "{{ticket_id}}: {{ticket_title}}\n{{ticket_project}}\n{{ticket_description}}";
            f.assert_ui(
                "ticketChat",
                json!({"enabled":true,"agentId":"codex","model":"gpt-5.5","thinkingMode":"high",
                    "executorId":"remote","customPrompt":prompt,"useCommonDirPrefix":true}),
                &json!({"customPrompt":prompt}),
            )
            .await;
            f.server.shutdown().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn accepts_an_empty_ticket_chat_prompt_as_the_default_prompt() {
    LocalSet::new()
        .run_until(async {
            let f = Workspace::start().await;
            let initial = json!({"customPrompt":"Read {{ticket_id}}"});
            f.assert_ui("ticketChat", initial.clone(), &initial).await;
            let reset = json!({"customPrompt":""});
            f.assert_ui("ticketChat", reset.clone(), &reset).await;
            f.server.shutdown().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn rejects_invalid_remote_agent_ids_for_each_generation_target_before_persistence() {
    LocalSet::new()
        .run_until(async {
            let f = Workspace::start().await;
            let initial = json!({"title":"Synthetic"});
            f.assert_ui("appIdentity", initial.clone(), &initial).await;
            let before = fs::read(f.settings_file()).await.unwrap();
            for target in GENERATION_UI_SETTING_KEYS {
                let (status, result) = f
                    .put(json!({"ui":{(target):{
                        "executorId":"22222222-2222-4222-8222-222222222222",
                        "agentId":"!","model":"synthetic-model"
                    }}}))
                    .await;
                assert_eq!(status, 400, "{target}: {result}");
                assert_eq!(result["errorCode"], "INVALID_REMOTE_SETTINGS", "{target}");
                assert_eq!(
                    fs::read(f.settings_file()).await.unwrap(),
                    before,
                    "{target}"
                );
            }
            f.server.shutdown().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn ignores_malformed_generation_targets_rather_than_resetting_to_auto() {
    LocalSet::new()
        .run_until(async {
            let f = Workspace::start().await;
            let saved = json!({"agentId":"codex","model":"synthetic-model"});
            for target in GENERATION_UI_SETTING_KEYS {
                f.assert_ui(target, saved.clone(), &saved).await;
                let before = fs::read(f.settings_file()).await.unwrap();
                for invalid in [Value::Null, json!([]), json!(""), json!(0), json!(false)] {
                    let settings = f.success(json!({"ui":{(target):invalid}})).await;
                    assert_eq!(settings["ui"][target], saved, "{target}");
                    assert_eq!(
                        fs::read(f.settings_file()).await.unwrap(),
                        before,
                        "{target}"
                    );
                }
            }
            f.server.shutdown().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn accepts_an_explicit_empty_object_to_reset_each_generation_target_to_auto() {
    LocalSet::new()
        .run_until(async {
            let f = Workspace::start().await;
            let saved = json!({"agentId":"codex","model":"synthetic-model"});
            for target in GENERATION_UI_SETTING_KEYS {
                f.assert_ui(target, saved.clone(), &saved).await;
                f.assert_ui(target, json!({}), &Value::Null).await;
                let settings = f.get().await;
                assert_eq!(
                    settings["uiEffective"][target]["source"], "auto",
                    "{target}"
                );
            }
            f.server.shutdown().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn clears_ui_app_identity_title_settings_with_an_empty_object() {
    LocalSet::new()
        .run_until(async {
            let f = Workspace::start().await;
            let title = json!({"title":"Synthetic"});
            f.assert_ui("appIdentity", title.clone(), &title).await;
            f.assert_ui("appIdentity", json!({}), &Value::Null).await;
            f.server.shutdown().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn does_not_patch_startup_defaults_through_app_settings() {
    LocalSet::new()
        .run_until(async {
            let f = Workspace::start().await;
            let title = json!({"title":"Synthetic"});
            f.assert_ui("appIdentity", title.clone(), &title).await;
            let before = fs::read(f.settings_file()).await.unwrap();
            let settings = f
                .success(json!({
                    "recentAgentSettings":[{
                        "agentId":"codex","model":"gpt-5.4","apiProviderId":null,
                        "modelEndpointId":null,"modelProtocol":null,
                    }],
                    "executionDefaults":{"byAgent":{"codex":{"permissionMode":"acceptEdits"}}},
                }))
                .await;
            assert_eq!(settings["recentAgentSettings"], json!([]));
            assert_eq!(settings["executionDefaults"]["byAgent"], json!({}));
            assert_eq!(fs::read(f.settings_file()).await.unwrap(), before);
            f.server.shutdown().await.unwrap();
        })
        .await;
}
