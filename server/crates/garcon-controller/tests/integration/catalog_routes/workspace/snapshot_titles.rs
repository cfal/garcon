use super::*;

#[tokio::test]
async fn returns_ui_paths_pinned_chat_ids_and_recent_startup_settings() {
    LocalSet::new()
        .run_until(async {
            let ids = ["1767225600000000", "1767225600000001"];
            let paths = json!({
                "pinnedProjectPaths": ["/home"],
                "browseStartPath": "/workspace",
                "recentProjectPaths": ["/workspace/project"],
            });
            let recents = json!([{
                "agentId": "codex", "model": "synthetic-model", "apiProviderId": null,
                "modelEndpointId": null, "modelProtocol": null,
            }]);
            let defaults = json!({
                "global": {"permissionMode":"default", "thinkingMode":"none", "agentSettingsById":{}},
                "byAgent": {"codex": {"permissionMode":"acceptEdits", "thinkingMode":"medium",
                    "agentSettingsById":{"codex":{"ownerId":"codex","schemaVersion":1,"values":{}}}}},
            });
            let ui = json!({"theme":"dark"});
            let f = Workspace::seeded_with_chats(json!({
                "ui":ui, "paths":paths, "pinnedChatIds":ids,
                "recentAgentSettings":recents, "executionDefaults":defaults, "remoteSettingsVersion":7,
            }), &ids).await;
            let snapshot = f.get().await;
            assert_eq!(snapshot["version"], 7);
            assert_eq!(snapshot["pinnedChatIds"], json!(ids));
            assert_eq!(snapshot["recentAgentSettings"], recents);
            assert_eq!(snapshot["executionDefaults"], defaults);
            assert_eq!(snapshot["ui"], ui);
            for (key, expected) in paths.as_object().unwrap() {
                assert_eq!(&snapshot["paths"][key], expected, "{key}");
            }
            for removed in ["lastAgentId", "lastProjectPath", "lastModel", "lastPermissionMode", "chatSortOrder"] {
                assert!(snapshot.get(removed).is_none(), "{removed}");
            }
            f.server.shutdown().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn rejects_malformed_json_at_s_before_calling_domain_services() {
    LocalSet::new()
        .run_until(async {
            let f = Workspace::start().await;
            let before = f.get().await;
            for (route, method) in [
                ("/api/v1/app/session-name", "PUT"),
                ("/api/v1/app/settings", "PUT"),
                ("/api/v1/app/generation/test", "POST"),
                ("/api/v1/app/telegram/token", "PUT"),
                ("/api/v1/app/folders", "POST"),
                ("/api/v1/app/saved-searches", "POST"),
            ] {
                let raw = timeout(Duration::from_secs(5), async {
                    let mut socket = TcpStream::connect(client_addr(&f.server)).await.unwrap();
                    socket.write_all(format!(
                        "{method} {route} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\nContent-Type: application/json\r\nContent-Length: 1\r\n\r\n{{"
                    ).as_bytes()).await.unwrap();
                    let mut raw = String::new();
                    socket.read_to_string(&mut raw).await.unwrap();
                    raw
                }).await.unwrap();
                let (head, body) = raw.split_once("\r\n\r\n").unwrap();
                assert_eq!(head.split_ascii_whitespace().nth(1), Some("400"), "{route}: {raw}");
                let body: Value = garcon_js::json::from_str(body).unwrap();
                assert_eq!(body["success"], false, "{route}");
                assert_eq!(body["error"], "Malformed JSON", "{route}");
            }
            assert_eq!(f.get().await, before);
            f.server.shutdown().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn preserves_complete_saved_generation_selections_without_catalog_reconciliation() {
    LocalSet::new()
        .run_until(async {
            let ui = json!({
                "chatTitle": {"enabled":true,"agentId":"direct-openai-compatible","model":"removed-from-catalog",
                    "apiProviderId":"custom-provider","modelEndpointId":"custom-endpoint",
                    "modelProtocol":"openai-compatible","thinkingMode":"max"},
                "commitMessage": {"agentId":"direct-anthropic-compatible","model":"another-saved-model",
                    "apiProviderId":"custom-provider","modelEndpointId":"anthropic-endpoint",
                    "modelProtocol":"anthropic-messages","thinkingMode":"high"},
                "agentSwitchCompaction": {"enabled":true,"agentId":"direct-openai-compatible","model":"compaction-model",
                    "apiProviderId":"custom-provider","modelEndpointId":"custom-endpoint",
                    "modelProtocol":"openai-compatible","thinkingMode":"low","contextWindowTokens":200000.0},
                "promptRefinement": {"agentId":"direct-openai-compatible","model":"refinement-model",
                    "apiProviderId":"custom-provider","modelEndpointId":"custom-endpoint",
                    "modelProtocol":"openai-compatible","thinkingMode":"medium"},
            });
            let f = Workspace::seeded(json!({"ui":ui})).await;
            let settings = f.get().await;
            for (target, selection) in ui.as_object().unwrap() {
                assert_eq!(Opaque::from_ref(&settings["ui"][target]), Opaque::from_ref(selection), "{target}");
                let effective = &settings["uiEffective"][target];
                assert_eq!(effective["source"], "manual", "{target}");
                for (field, expected) in selection.as_object().unwrap() {
                    assert_eq!(Opaque::from_ref(&effective[field]), Opaque::from_ref(expected), "{target}:{field}");
                }
            }
            f.server.shutdown().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn allows_non_selection_edits_to_a_kept_unavailable_s_target() {
    LocalSet::new()
        .run_until(async {
            let selection = json!({
                "executorId":"22222222-2222-4222-8222-222222222222",
                "agentId":"codex","model":"synthetic-model","thinkingMode":"none",
            });
            let stored = serde_json::Map::from_iter(
                GENERATION_UI_SETTING_KEYS
                    .into_iter()
                    .map(|key| (key.into(), selection.clone())),
            );
            let f = Workspace::seeded(json!({"ui":stored})).await;
            for target in GENERATION_UI_SETTING_KEYS {
                let mut update = selection.clone();
                let (field, value) = match target {
                    "chatTitle" => ("enabled", json!(false)),
                    "agentSwitchCompaction" => ("contextWindowTokens", json!(200000.0)),
                    "commitMessage" => ("useCommonDirPrefix", json!(true)),
                    "promptRefinement" => ("customPrompt", json!("Refine {{USER_PROMPT}}")),
                    _ => unreachable!("all generation targets"),
                };
                update[field] = value;
                f.assert_ui(target, update.clone(), &update).await;
            }
            f.server.shutdown().await.unwrap();
        })
        .await;
}
