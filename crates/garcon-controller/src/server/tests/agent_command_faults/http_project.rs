mod pending_handoff;
mod steering;

use super::{
    http_queue::{control, pause_with_queue},
    transcript_publication::Browser,
    *,
};

async fn with_project(supported: bool, check: impl AsyncFnOnce(&Fixture, &str, &str, Value)) {
    LocalSet::new()
        .run_until(async {
            let provider = Rc::new(Provider::default());
            provider.project_path_updates.set(supported);
            let f = Fixture::open_using(true, provider).await;
            let previous = f._root.path().to_str().unwrap();
            let next = f._root.path().join("new project");
            std::fs::create_dir(&next).unwrap();
            let next = next.to_str().unwrap();
            let input = json!({"chatId":CHAT,"projectPath":next,
                "expectedExecutorId":"local","expectedAgentOwnershipEpoch":"synthetic-epoch",
                "expectedProjectPath":previous,
            });
            check(&f, previous, next, input).await;
            f.close().await;
        })
        .await;
}

#[tokio::test]
async fn patch_project_path_validates_prepares_the_agent_and_patches_the_registry() {
    with_project(true, async |f, previous, next, input| {
        let (status, _, reply) = f.http("PATCH", "project-path", input).await;
        assert_eq!(status, 200, "{reply}");
        assert_eq!(
            reply,
            json!({"success":true,"chatId":CHAT,"projectPath":next,
                "effectiveProjectKey":next,"previousProjectPath":previous,
            })
        );
        let registry = f.controller.chats().registry();
        let disk = garcon_chats::store::ChatRegistry::open(registry.path().parent().unwrap())
            .await
            .unwrap();
        assert_eq!(disk.get_chat(CHAT).unwrap().project_path, next);
        let prepared = f.provider.prepared_project_paths.borrow();
        assert_eq!(prepared.len(), 1);
        assert_eq!(prepared[0].next_project_path, next);
        assert_eq!(prepared[0].chat.chat_id, CHAT);
        assert_eq!(prepared[0].chat.project_path, previous);
        assert_eq!(prepared[0].chat.native_session, session().native_session);
        assert_eq!(
            prepared[0].chat.agent_session_id.as_deref(),
            Some(session().agent_session_id.as_str())
        );
    })
    .await;
}

#[tokio::test]
async fn patch_project_path_in_manual_bypass_applies_directly_without_review() {
    use garcon_chats::store::ChatRegistryPatch;
    use garcon_contract::chat_modes::PermissionMode;

    with_project(true, async |f, previous, next, input| {
        let registry = f.controller.chats().registry();
        registry
            .update_chat(
                CHAT,
                ChatRegistryPatch {
                    permission_mode: Some(PermissionMode::ManualBypass),
                    ..Default::default()
                },
            )
            .unwrap()
            .unwrap();
        registry.flush().await.unwrap();

        let mut stale = input.clone();
        stale["expectedAgentOwnershipEpoch"] = json!("stale-epoch");
        let (status, _, reply) = f.http("PATCH", "project-path", stale).await;
        assert_eq!(status, 409, "{reply}");
        assert_eq!(reply["errorCode"], "STALE_CHAT_OWNERSHIP");
        assert_eq!(registry.get_chat(CHAT).unwrap().project_path, previous);
        assert!(f.provider.prepared_project_paths.borrow().is_empty());

        let (status, _, reply) = f.http("PATCH", "project-path", input).await;
        assert_eq!(status, 200, "{reply}");
        assert_eq!(
            reply,
            json!({"success":true,"chatId":CHAT,"projectPath":next,
                "effectiveProjectKey":next,"previousProjectPath":previous,
            })
        );
        let entry = registry.get_chat(CHAT).unwrap();
        assert_eq!(entry.project_path, next);
        assert_eq!(entry.permission_mode, PermissionMode::ManualBypass);
        assert_eq!(f.provider.prepared_project_paths.borrow().len(), 1);
    })
    .await;
}

#[tokio::test]
async fn patch_project_path_rejects_unsupported_agents() {
    with_project(false, async |f, previous, _, input| {
        let (status, _, reply) = f.http("PATCH", "project-path", input).await;
        assert_eq!(status, 422, "{reply}");
        assert_eq!(reply["errorCode"], "PROJECT_PATH_UPDATE_UNSUPPORTED");
        assert!(f.provider.prepared_project_paths.borrow().is_empty());
        assert_eq!(
            f.controller
                .chats()
                .registry()
                .get_chat(CHAT)
                .unwrap()
                .project_path,
            previous
        );
    })
    .await;
}

#[tokio::test]
async fn patch_project_path_returns_provider_destination_rejections() {
    with_project(true, async |f, previous, _, input| {
        let registry = f.controller.chats().registry();
        let before = std::fs::read(registry.path()).unwrap();
        f.provider.project_path_refusal.set(true);
        let (status, _, reply) = f.http("PATCH", "project-path", input).await;
        assert_eq!(status, 422, "{reply}");
        assert_eq!(
            reply,
            json!({"success":false,"errorCode":"PROJECT_PATH_DESTINATION_REJECTED",
                "error":"Destination directory belongs to another project","retryable":false,
            })
        );
        assert_eq!(f.provider.prepared_project_paths.borrow().len(), 1);
        assert_eq!(registry.get_chat(CHAT).unwrap().project_path, previous);
        assert_eq!(std::fs::read(registry.path()).unwrap(), before);
    })
    .await;
}

#[tokio::test]
async fn patch_project_path_clears_queued_messages_after_the_update_commits() {
    with_project(true, async |f, previous, next, input| {
        let (queued, _) = pause_with_queue(f).await;
        assert_eq!(control(f).await["queue"]["entries"][0]["id"], queued);
        let registry = f.controller.chats().registry();
        let durable_path = registry.path().to_owned();
        let saw_clear = Rc::new(Cell::new(false));
        let _listener = f.execution().on_execution_control_updated({
            let next = next.to_owned();
            let saw_clear = saw_clear.clone();
            move |id, control| {
                if id == CHAT && control.entries.is_empty() {
                    let raw = std::fs::read(&durable_path).unwrap();
                    let disk: Value = garcon_js::json::from_slice(&raw).unwrap();
                    assert_eq!(disk["sessions"][CHAT]["projectPath"], next);
                    saw_clear.set(true);
                }
                Ok(())
            }
        });
        timeout(WAIT, async {
            let mut browser = Browser::connect(&f.controller).await;
            browser
                .send(json!({"type":"ws-ping","clientRequestId":"project-observer","sentAt":0}))
                .await;
            browser.next_matching(&["ws-pong"]).await;
            let (status, _, reply) = f.http("PATCH", "project-path", input).await;
            assert_eq!(status, 200, "{reply}");
            assert!(saw_clear.get());
            let path = browser
                .next_matching(&[
                    "chat-project-path-updated",
                    "chat-execution-control-updated",
                ])
                .await;
            assert_eq!(
                path,
                json!({"type":"chat-project-path-updated","chatId":CHAT,
                    "projectPath":next,"effectiveProjectKey":next,"previousProjectPath":previous,
                })
            );
            let clear = browser
                .next_matching(&["chat-execution-control-updated"])
                .await;
            assert_eq!(clear["chatId"], CHAT);
            assert_eq!(clear["control"], control(f).await);
            assert_eq!(clear["control"]["queue"]["entries"], json!([]));
        })
        .await
        .unwrap();
        assert_eq!(f.provider.prepared_project_paths.borrow().len(), 1);
        assert_eq!(f.provider.resumed.borrow().len(), 1);
    })
    .await;
}
