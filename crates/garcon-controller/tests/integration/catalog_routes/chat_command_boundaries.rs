use garcon_contract::chat_command_contracts::QUEUE_ENTRY_ID_MAX_BYTES;

use super::*;

const RUN: &str = "/api/v1/chats/run";
const MOVE: &str = "/api/v1/chats/queue/entries/move";
const STEER: &str = "/api/v1/chats/queue/entries/steer";
const UNKNOWN_CHAT: &str = "1000000000000002";
const VIEW: &str = "22222222-2222-4222-8222-222222222222";

async fn live(check: impl AsyncFnOnce(SocketAddr, &str)) {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let workspace = root.path().join("workspace");
            super::chat_deletion::seed(&workspace, None).await;
            TranscriptLedgerStore::seed_on_disk_for_test(
                workspace.join("transcript-ledgers").to_str().unwrap(),
                Default::default(),
                CHAT,
                InitializeViewInput {
                    view_id: Some(transcript_view_id(VIEW).unwrap()),
                    content_start_ordinal: 1,
                    rows: &[],
                },
            )
            .await
            .unwrap();
            let controller = controller(root.path()).await;
            timeout(
                Duration::from_secs(10),
                check(client_addr(&controller), &controller.instance_id),
            )
            .await
            .unwrap();
            controller.shutdown().await.unwrap();
        })
        .await;
}

async fn queue(address: SocketAddr) -> Value {
    let (status, body) = request(
        address,
        "GET",
        &format!("/api/v1/chats/queue?chatId={CHAT}"),
        Value::Null,
    )
    .await;
    assert_eq!(status, 200, "{body}");
    body["control"].clone()
}

fn run() -> Value {
    json!({"chatId": CHAT,"transcriptViewId":VIEW,"clientRequestId":"run-request","clientMessageId":"run-input","command":"Synthetic prompt"})
}

fn steer() -> Value {
    json!({"chatId":CHAT,"transcriptViewId":VIEW,"clientRequestId":"steer-request","clientMessageId":"steer-input",
        "entryId":"head","expectedRevision":1,"expectedReorderRevision":0})
}

#[tokio::test]
async fn does_not_expose_a_goal_control_endpoint() {
    live(async |address, _| {
        for method in ["GET", "POST", "PUT", "PATCH", "DELETE"] {
            assert_eq!(
                exchange_http(
                    address,
                    method,
                    "/api/v1/chats/goal-control",
                    Value::Null,
                    ""
                )
                .await
                .0,
                404
            );
        }
    })
    .await;
}

async fn validation(address: SocketAddr, method: &str, path: &str, input: Value) -> Value {
    let before = queue(address).await;
    let (status, body) = request(address, method, path, input).await;
    assert_eq!(status, 400, "{body}");
    assert_eq!(body["errorCode"], "VALIDATION_FAILED");
    assert_eq!(queue(address).await, before);
    body
}

#[tokio::test]
async fn post_run_rejects_blank_content_and_keeps_adoption_details_private() {
    live(async |address, _| {
        let mut empty = run();
        empty["command"] = json!("  ");
        let body = validation(address, "POST", RUN, empty).await;
        assert!(
            body["error"]
                .as_str()
                .unwrap()
                .contains("command or images")
        );
        let mut missing = run();
        missing["chatId"] = json!(UNKNOWN_CHAT);
        let (status, body) = request(address, "POST", RUN, missing).await;
        assert_eq!(status, 500, "{body}");
        assert_eq!(
            body,
            json!({"success":false,"error":"Internal server error","errorCode":"INTERNAL_ERROR","retryable":true})
        );
    })
    .await;
}

#[tokio::test]
async fn post_run_validates_attachments_at_the_request_boundary() {
    live(async |address, _| {
        let mut invalid = run();
        invalid["images"] = json!([{"data":"data:not a mime;base64,YmFk","name":"bad"}]);
        validation(address, "POST", RUN, invalid).await;
    })
    .await;
}

#[tokio::test]
async fn put_queue_entries_move_rejects_malformed_revisions_before_mutation() {
    live(async |address,_| {
        let body = validation(address,"PUT",MOVE,json!({"chatId":CHAT,"clientRequestId":"move-request",
            "entryId":"first","targetEntryId":"second","placement":"before","expectedReorderRevision":-1,
            "expectedSourceRevision":1,"expectedTargetRevision":4})).await;
        assert!(body["error"].as_str().unwrap().contains("expectedReorderRevision"));
    }).await;
}

#[tokio::test]
async fn post_queue_entries_steer_rejects_malformed_revisions_before_command_delivery() {
    live(async |address, _| {
        let mut invalid = steer();
        invalid["expectedRevision"] = json!(-1);
        let body = validation(address, "POST", STEER, invalid).await;
        assert!(body["error"].as_str().unwrap().contains("expectedRevision"));
    })
    .await;
}

#[tokio::test]
async fn post_queue_entries_steer_rejects_oversized_source_identities_before_command_delivery() {
    live(async |address, _| {
        for oversized in [
            "x".repeat(QUEUE_ENTRY_ID_MAX_BYTES + 1),
            "\u{00e9}".repeat(QUEUE_ENTRY_ID_MAX_BYTES / 2 + 1),
        ] {
            let mut invalid = steer();
            invalid["entryId"] = json!(oversized);
            let response = validation(address, "POST", STEER, invalid).await;
            assert!(response["error"].as_str().unwrap().contains("entryId"));
        }
    })
    .await;
}

#[tokio::test]
async fn post_queue_entries_steer_identifies_control_free_errors_by_server_instance() {
    live(async |address, instance| {
        let mut absent = steer();
        absent["chatId"] = json!(UNKNOWN_CHAT);
        let (status, response) = request(address, "POST", STEER, absent).await;
        assert_eq!(status, 404, "{response}");
        assert_eq!(response["errorCode"], "SESSION_NOT_FOUND");
        assert_eq!(response["deliveryOutcome"], "not-sent");
        assert_eq!(response["serverInstanceId"], instance);
        assert!(response.get("control").is_none());
    })
    .await;
}

fn header_names(header: &str) -> Vec<String> {
    let mut names: Vec<String> = header
        .lines()
        .skip(1)
        .map(|line| line.split_once(':').unwrap().0.to_ascii_lowercase())
        .collect();
    names.sort();
    names
}

fn content_type(header: &str) -> Option<&str> {
    header.lines().skip(1).find_map(|line| {
        let (name, value) = line.split_once(':')?;
        name.eq_ignore_ascii_case("content-type")
            .then_some(value.trim())
    })
}

#[tokio::test]
async fn chat_command_refusals_keep_their_wire_bytes_status_and_headers() {
    live(async |address, _| {
        let queue_path = format!("/api/v1/chats/queue?chatId={CHAT}");
        let (status, reference, _) =
            exchange_http(address, "GET", &queue_path, Value::Null, "").await;
        assert_eq!(status, 200, "{reference}");
        let refusal = |message: &str, code: &str| {
            format!(
                r#"{{"success":false,"error":"{message}","errorCode":"{code}","retryable":false}}"#
            )
        };
        let settings = "/api/v1/chats/execution-settings";
        for (method, path, payload, status, body) in [
            (
                "GET",
                "/api/v1/chats/queue".to_owned(),
                Value::Null,
                400,
                refusal("chatId query parameter is required", "VALIDATION_FAILED"),
            ),
            (
                "GET",
                format!("/api/v1/chats/queue?chatId={UNKNOWN_CHAT}"),
                Value::Null,
                404,
                refusal("Session not found", "SESSION_NOT_FOUND"),
            ),
            (
                "DELETE",
                "/api/v1/chats".to_owned(),
                json!({}),
                400,
                refusal("chatId is required", "VALIDATION_FAILED"),
            ),
            (
                "PATCH",
                settings.to_owned(),
                json!({"chatId": UNKNOWN_CHAT}),
                404,
                refusal("Session not found", "SESSION_NOT_FOUND"),
            ),
            (
                "PATCH",
                settings.to_owned(),
                json!({"chatId": CHAT, "agentSettingsPatch": 5}),
                400,
                refusal("agentSettingsPatch must be an object", "VALIDATION_FAILED"),
            ),
        ] {
            let (actual, header, reply) = exchange_http(address, method, &path, payload, "").await;
            assert_eq!(actual, status, "{method} {path}: {reply}");
            assert_eq!(
                content_type(&header),
                Some("application/json;charset=utf-8"),
                "{header}"
            );
            assert_eq!(header_names(&header), header_names(&reference), "{header}");
            assert_eq!(reply, body);
        }
        queue(address).await;
    })
    .await;
}
