use super::*;

const TARGET: &str = "1111111111111112";
const ABSENT: &str = "1111111111111113";

async fn with_source(check: impl AsyncFnOnce(&Fixture)) {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::open(false).await;
            check(&f).await;
            f.close().await;
        })
        .await;
}

fn assert_not_created(f: &Fixture) {
    assert!(!f.controller.chats().registry().has_chat(TARGET));
    assert!(f.store.existing_current_view(TARGET).unwrap().is_none());
    assert_eq!(f.provider.start_count.get(), 0);
}

async fn validates(input: Value, expected: &str) {
    with_source(async |f| {
        let (status, _, body) = f.http("POST", "fork", input).await;
        assert_eq!(status, 400, "{body}");
        assert_eq!(body["success"], false);
        assert_eq!(body["errorCode"], "VALIDATION_FAILED");
        assert_eq!(body["error"], expected);
        assert_not_created(f);
    })
    .await;
}

#[tokio::test]
async fn returns_400_for_missing_source_chat_id() {
    validates(json!({"chatId":TARGET}), "sourceChatId is required").await;
}

#[tokio::test]
async fn returns_400_for_non_numeric_source_chat_id() {
    validates(
        json!({"sourceChatId":"abc","chatId":TARGET}),
        "sourceChatId must be a valid 16-digit Unix-microsecond timestamp",
    )
    .await;
}

#[tokio::test]
async fn returns_400_for_missing_chat_id() {
    validates(json!({"sourceChatId":CHAT}), "chatId is required").await;
}

#[tokio::test]
async fn returns_400_when_source_chat_id_equals_chat_id() {
    validates(
        json!({"sourceChatId":CHAT,"chatId":CHAT}),
        "sourceChatId and chatId must differ",
    )
    .await;
}

#[tokio::test]
async fn returns_400_for_malformed_json() {
    with_source(async |f| {
        let (status, _, body) = http_runs::request_raw(&f.controller, "POST", "fork", "{").await;
        assert_eq!(status, 400, "{body}");
        assert_eq!(body["error"], "Malformed JSON");
        assert_not_created(f);
    })
    .await;
}

#[tokio::test]
async fn returns_404_when_source_chat_not_found() {
    with_source(async |f| {
        let (status, _, body) = f
            .http(
                "POST",
                "fork",
                json!({"sourceChatId":ABSENT,"chatId":TARGET}),
            )
            .await;
        assert_eq!(status, 404, "{body}");
        assert_eq!(body["success"], false);
        assert_eq!(body["errorCode"], "SESSION_NOT_FOUND");
        assert!(body["error"].as_str().unwrap().contains("not found"));
        assert_not_created(f);
    })
    .await;
}

async fn add_chat(f: &Fixture, id: &str, agent: &str) {
    let mut entry = NewChatRegistryEntry::new(
        ChatId::parse_str(id).unwrap(),
        agent.into(),
        MODEL.into(),
        f._root.path().to_str().unwrap().into(),
        ChatPreambleSelection {
            revision: 0,
            ordered_preamble_ids: vec![],
        },
    );
    let mut envelope = settings();
    envelope.owner_id = agent.into();
    entry
        .entry
        .agent_settings_by_id
        .insert(agent.into(), envelope);
    let registry = f.controller.chats().registry();
    assert!(registry.add_chat(entry).unwrap());
    registry.flush().await.unwrap();
}

#[tokio::test]
async fn returns_422_for_unsupported_agent() {
    with_source(async |f| {
        add_chat(f, ABSENT, "unsupported-agent").await;
        let (status, _, body) = f
            .http(
                "POST",
                "fork",
                json!({"sourceChatId":ABSENT,"chatId":TARGET}),
            )
            .await;
        assert_eq!(status, 422, "{body}");
        assert_eq!(body["success"], false);
        assert_eq!(body["errorCode"], "UNSUPPORTED_AGENT");
        assert_eq!(
            body["error"],
            "Fork unsupported for agent: unsupported-agent"
        );
        assert_not_created(f);
    })
    .await;
}

#[tokio::test]
async fn returns_409_when_target_chat_already_exists() {
    with_source(async |f| {
        add_chat(f, TARGET, AGENT).await;
        let (status, _, body) = f
            .http("POST", "fork", json!({"sourceChatId":CHAT,"chatId":TARGET}))
            .await;
        assert_eq!(status, 409, "{body}");
        assert_eq!(body["success"], false);
        assert_eq!(body["errorCode"], "CHAT_ID_COLLISION");
        assert_eq!(body["error"], format!("Session already exists: {TARGET}"));
        assert!(f.store.existing_current_view(TARGET).unwrap().is_none());
    })
    .await;
}

#[tokio::test]
async fn returns_200_on_successful_fork() {
    with_source(async |f| {
        f.publish("Synthetic fork source row");
        let source = f.store.high_watermark(CHAT).unwrap();
        assert_eq!(source.ordinal, 1);
        let (status, _, body) = f
            .http("POST", "fork", json!({"sourceChatId":CHAT,"chatId":TARGET}))
            .await;
        assert_eq!(status, 200, "{body}");
        assert_eq!(body["success"], true);
        assert_eq!(body["chat"]["id"], TARGET);
        assert_eq!(body["chat"]["agentId"], AGENT);
        assert_eq!(body["chat"]["projectPath"], json!(f._root.path()));
        assert_eq!(body["chat"]["orderGroup"], "normal");
        assert_eq!(
            body["chat"]["lineage"],
            json!({"kind":"fork","sourceChatId":CHAT,
            "transcriptViewId":source.view_id,"ordinal":source.ordinal})
        );
        let target = f.store.existing_current_view(TARGET).unwrap().unwrap();
        assert_eq!(target.content_start_ordinal, 2);
        assert_eq!(f.store.high_watermark(TARGET).unwrap().ordinal, 1);
        assert_eq!(f.provider.start_count.get(), 0);
    })
    .await;
}

#[tokio::test]
async fn returns_a_structured_422_when_the_selected_transcript_is_unavailable() {
    with_source(async |f| {
        let (status, _, body) = f
            .http(
                "POST",
                "fork",
                json!({"sourceChatId":CHAT,"chatId":TARGET,
                    "transcriptViewId":f.view.as_str(),"upToOrdinal":20,
                }),
            )
            .await;
        assert_eq!(status, 422, "{body}");
        assert_eq!(
            body,
            json!({"success":false,"errorCode":"TRANSCRIPT_UNAVAILABLE",
            "error":"Fork message is outside the source transcript","retryable":false})
        );
        assert_not_created(f);
    })
    .await;
}

#[tokio::test]
async fn returns_500_for_unexpected_errors() {
    with_source(async |f| {
        let blocked = f.db.parent().unwrap().parent().unwrap().join(TARGET);
        std::fs::write(&blocked, "Synthetic path collision").unwrap();
        let (status, _, body) = f
            .http("POST", "fork", json!({"sourceChatId":CHAT,"chatId":TARGET}))
            .await;
        assert_eq!(status, 500, "{body}");
        assert_eq!(body["success"], false);
        assert_eq!(body["error"], "Internal server error");
        assert!(blocked.is_file());
        assert!(!f.controller.chats().registry().has_chat(TARGET));
    })
    .await;
}
