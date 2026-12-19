use std::cell::RefCell;

use garcon_contract::error_codes::ErrorCode;
use garcon_interface::domain_error::DomainError;

use super::*;

async fn reject_patch(f: &Fixture, patch: Value, code: &str) {
    let host = Rc::new(Host::default());
    let routes = create_app_settings_routes(f.store.clone(), host.clone());
    let (status, body) = call(
        &routes,
        Method::PUT,
        "/api/v1/app/settings",
        patch.to_string().into(),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body["success"], false);
    assert_eq!(body["errorCode"], code);
    assert_eq!(host.validation_calls.get(), 0);
    assert!(!f.root.path().join("project-settings.json").exists());
}

#[tokio::test]
async fn rejects_malformed_hidden_bash_command_patterns_before_persistence() {
    let f = Fixture::new().await;
    let over_count = vec![json!({"pattern":"git *","mode":"glob"}); 201];
    for invalid in [
        json!("git *"),
        json!([{"pattern":"git *","mode":"shell"}]),
        json!([{"pattern":"","mode":"glob"}]),
        json!([{"pattern":"([unclosed","mode":"regex"}]),
        json!(over_count),
        json!([{"pattern":"x".repeat(1001),"mode":"glob"}]),
    ] {
        reject_patch(
            &f,
            json!({"ui":{"hiddenBashCommandPatterns":invalid}}),
            "INVALID_REMOTE_SETTINGS",
        )
        .await;
    }
}

#[tokio::test]
async fn rejects_malformed_transcript_search_settings() {
    let f = Fixture::new().await;
    reject_patch(
        &f,
        json!({"features":{"transcriptSearch":{"enabled":"yes"}}}),
        "INVALID_REMOTE_SETTINGS",
    )
    .await;
}

#[tokio::test]
async fn rejects_malformed_agent_command_settings_without_mutation() {
    let f = Fixture::new().await;
    for commands in [
        json!(false),
        json!({"enabled":"no"}),
        json!({"sendMessage":0}),
    ] {
        reject_patch(
            &f,
            json!({"features":{"agentCommands":commands}}),
            "INVALID_REMOTE_SETTINGS",
        )
        .await;
    }
}

#[tokio::test]
async fn rejects_invalid_generation_prompt_patches_before_persistence() {
    let f = Fixture::new().await;
    for ui in [
        json!({"commitMessage":{"customPrompt":42}}),
        json!({"commitMessage":{"customPrompt":"x".repeat(32001)}}),
        json!({"promptRefinement":{"customPrompt":"Missing the required token"}}),
        json!({"promptRefinement":{"customPrompt":"x".repeat(32001)}}),
        json!({"ticketChat":{"customPrompt":7}}),
        json!({"ticketChat":{"customPrompt":"Missing the ticket token"}}),
        json!({"ticketChat":{"customPrompt":"{{ticket_id}} {{ticket}}"}}),
        json!({"ticketChat":{"customPrompt":"{{ticket_id}} {{ticket_unknown}}"}}),
        json!({"ticketChat":{"customPrompt":format!("{{{{ticket_id}}}}{}", "x".repeat(32000))}}),
    ] {
        reject_patch(&f, json!({"ui":ui}), "INVALID_REMOTE_SETTINGS").await;
    }
}

#[tokio::test]
async fn rejects_blank_ui_app_identity_title_settings() {
    let f = Fixture::new().await;
    reject_patch(
        &f,
        json!({"ui":{"appIdentity":{"title":"   "}}}),
        "title_required",
    )
    .await;
}

#[tokio::test]
async fn rejects_non_string_ui_app_identity_title_settings() {
    let f = Fixture::new().await;
    reject_patch(
        &f,
        json!({"ui":{"appIdentity":{"title":42}}}),
        "title_invalid",
    )
    .await;
}

#[tokio::test]
async fn rejects_overlong_ui_app_identity_title_settings() {
    let f = Fixture::new().await;
    reject_patch(
        &f,
        json!({"ui":{"appIdentity":{"title":"x".repeat(121)}}}),
        "title_too_long",
    )
    .await;
}

#[derive(Default)]
struct SelectionHost(RefCell<Vec<Map<String, Value>>>);

#[async_trait(?Send)]
impl RemoteSettingsSource for SelectionHost {
    async fn remote_settings_snapshot(&self) -> ExecutorResult<AppSettingsSnapshot> {
        panic!("validation must reject before snapshot publication")
    }
}

#[async_trait(?Send)]
impl AppSettingsHost for SelectionHost {
    async fn effective_generation_settings(
        &self,
    ) -> ExecutorResult<EffectiveGenerationSettingsWireResponse> {
        panic!("validation does not read the generation resource")
    }

    async fn assert_generation_selections_supported(
        &self,
        patch: &Map<String, Value>,
    ) -> ExecutorResult<()> {
        self.0.borrow_mut().push(patch.clone());
        Err(DomainError::new(
            ErrorCode::VALIDATION_FAILED,
            "Unsupported selection",
            422,
            false,
        )
        .into())
    }

    async fn set_search_enabled(
        &self,
        _: bool,
        _: SettingsFeaturePatch,
    ) -> Result<(), SearchSettingsError> {
        panic!("the settings patch does not request maintenance")
    }
}

#[tokio::test]
async fn validates_a_changed_generation_selection_j() {
    let f = Fixture::new().await;
    let saved = json!({"executorId":"22222222-2222-4222-8222-222222222222", "agentId":"codex",
        "model":"synthetic-model", "thinkingMode":"none"});
    f.store
        .set_ui_settings(json!({"chatTitle":saved}).as_object().unwrap())
        .await
        .unwrap();
    let file = f.root.path().join("project-settings.json");
    let before = tokio::fs::read(&file).await.unwrap();
    let host = Rc::new(SelectionHost::default());
    let routes = create_app_settings_routes(f.store.clone(), host.clone());
    for (field, value) in [
        ("executorId", "local"),
        ("agentId", "claude"),
        ("thinkingMode", "high"),
    ] {
        let mut changed = saved.clone();
        changed[field] = json!(value);
        let (status, body) = call(
            &routes,
            Method::PUT,
            "/api/v1/app/settings",
            json!({"ui":{"chatTitle":changed}}).to_string().into(),
        )
        .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{field}: {body}");
        assert_eq!(body["error"], "Unsupported selection");
        let validated = host.0.take();
        assert_eq!(validated.len(), 1, "{field}");
        assert_eq!(validated[0]["chatTitle"][field], changed[field]);
        assert_eq!(tokio::fs::read(&file).await.unwrap(), before);
        assert_eq!(f.store.ui_settings()["chatTitle"], saved);
    }
}

#[tokio::test]
async fn rejects_unsupported_generation_efforts_before_mutating_settings() {
    let f = Fixture::new().await;
    let host = Rc::new(SelectionHost::default());
    let routes = create_app_settings_routes(f.store.clone(), host.clone());
    let selection = json!({"agentId":"amp","model":"medium","thinkingMode":"high"});
    for target in garcon_contract::settings::GENERATION_UI_SETTING_KEYS {
        let input = json!({"ui":{(target):selection},
            "paths":{"lastDir":"/must-not-write"}, "features":{"agentCommands":{"enabled":false}}});
        let (status, body) = call(
            &routes,
            Method::PUT,
            "/api/v1/app/settings",
            input.to_string().into(),
        )
        .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{target}: {body}");
        assert_eq!(body["errorCode"], "VALIDATION_FAILED");
        let validated = host.0.take();
        assert_eq!(validated.len(), 1);
        assert_eq!(validated[0][target], selection);
        assert!(!f.root.path().join("project-settings.json").exists());
    }
}

struct SearchHost {
    settings: Rc<SettingsStore>,
    idle_disabled: Cell<bool>,
    updates: Cell<usize>,
}

#[async_trait(?Send)]
impl RemoteSettingsSource for SearchHost {
    async fn remote_settings_snapshot(&self) -> ExecutorResult<AppSettingsSnapshot> {
        let saved = self.settings.snapshot();
        Ok(AppSettingsSnapshot {
            version: saved.remote_settings_version,
            features: saved.features,
            ui: Default::default(),
            ui_effective: Default::default(),
            paths: RemotePathSettings {
                pinned_project_paths: Vec::new(),
                browse_start_path: String::new(),
                recent_project_paths: Vec::new(),
                by_executor: None,
            },
            pinned_chat_ids: Vec::new(),
            recent_agent_settings: Vec::new(),
            execution_defaults: saved.execution_defaults.clone(),
            project_base_path: "/synthetic".into(),
            telegram: RemoteTelegramStatus {
                bot_token_available: false,
                bot_username: None,
                bot_first_name: None,
                recipient_username: None,
                recipient_display_name: None,
                recipient_linked: false,
                pending_link: false,
                link_url: None,
            },
        })
    }
}

#[async_trait(?Send)]
impl AppSettingsHost for SearchHost {
    async fn effective_generation_settings(
        &self,
    ) -> ExecutorResult<EffectiveGenerationSettingsWireResponse> {
        panic!("a search patch does not resolve a generation projection")
    }

    async fn assert_generation_selections_supported(
        &self,
        _: &Map<String, Value>,
    ) -> ExecutorResult<()> {
        panic!("the feature patch does not change a generation selection")
    }

    async fn set_search_enabled(
        &self,
        enabled: bool,
        patch: SettingsFeaturePatch,
    ) -> Result<(), SearchSettingsError> {
        assert!(self.idle_disabled.get());
        assert!(enabled);
        assert!(patch.transcript_search.is_none());
        assert_eq!(
            json!(patch.agent_commands.unwrap()),
            json!({
                "enabled":true, "chatIdDiscovery":true, "sendMessage":false,
                "startAgent":true, "resumeAgent":true, "schedule":true, "tickets":true,
            })
        );
        self.updates.set(self.updates.get() + 1);
        Ok(())
    }
}

#[tokio::test]
async fn forwards_the_complete_agent_command_object_through_unbounded_transcript_search_maintenance()
 {
    let f = Fixture::new().await;
    let before = f.store.feature_settings();
    let host = Rc::new(SearchHost {
        settings: f.store.clone(),
        idle_disabled: Cell::new(false),
        updates: Cell::new(0),
    });
    let response = patch::apply(
        f.store.clone(),
        host.clone(),
        json!({"features":{
            "transcriptSearch":{"enabled":true}, "agentCommands":{"sendMessage":false},
        }}),
        || host.idle_disabled.set(true),
        &HttpRouteContext::new(Some(ServerPrincipal::Local), ([127, 0, 0, 1], 12345).into()),
    )
    .await
    .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(host.updates.get(), 1);
    assert_eq!(f.store.feature_settings(), before);
    assert!(!f.root.path().join("project-settings.json").exists());
}
