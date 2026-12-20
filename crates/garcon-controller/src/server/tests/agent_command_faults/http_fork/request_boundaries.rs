use garcon_execution::command_ledger::command_ledger_key;
use sha2::{Digest, Sha256};

use super::*;

const IMAGE: &str = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+/f1sAAAAASUVORK5CYII=";

fn assert_validation(status: u16, body: &Value, reason: &str) {
    assert_eq!(status, 400, "{body}");
    assert_eq!(body["success"], false);
    assert_eq!(body["errorCode"], "VALIDATION_FAILED");
    assert_eq!(body["retryable"], false);
    assert!(body["error"].as_str().unwrap().contains(reason), "{body}");
}

#[tokio::test]
async fn numeric_command_with_a_valid_image_is_refused_before_admission() {
    LocalSet::new()
        .run_until(async {
            for route in ["fork-run", "handoff-run"] {
                let provider = Rc::new(Provider::default());
                provider.forking_enabled.set(true);
                provider.supports_images.set(true);
                let f = Fixture::open_using(route == "fork-run", provider).await;
                let mut input = if route == "fork-run" {
                    browser_fork_run_body(&f)
                } else {
                    fork_run_body()
                };
                input["command"] = json!(5);
                input["images"] =
                    json!([{"data":IMAGE,"name":"fixture.png","mimeType":"image/png"}]);
                input["allowHandoffFork"] = json!(true);
                let ledger = &f.controller.chats().execution.runtime.command_ledger;
                let key = command_ledger_key("fork-run", TARGET, "fork-run-request");

                let (status, _, refusal) = f.http("POST", route, input.clone()).await;
                assert_validation(status, &refusal, "command");
                assert_not_created(&f);
                assert!(f.provider.forks.borrow().is_empty());
                assert!(ledger.get_record(&key).await.is_none());

                input.as_object_mut().unwrap().remove("command");
                let (status, _, accepted) = f.http("POST", route, input).await;
                assert_eq!(status, 202, "{route}: {accepted}");
                assert_eq!(accepted["chat"]["id"], TARGET, "{route}");
                let record = ledger.get_record(&key).await.unwrap();
                let payload = record.payload.as_value();
                assert_eq!(payload["command"], "", "{route}");
                let image = &payload["images"][0];
                assert!(image.get("data").is_none(), "{route}");
                assert_eq!(
                    image["dataSha256"],
                    format!("{:x}", Sha256::digest(IMAGE)),
                    "{route}"
                );
                assert_eq!(
                    image["dataLength"].as_f64(),
                    Some(garcon_js::utf16::len(IMAGE) as f64),
                    "{route}"
                );
                f.close().await;
            }
        })
        .await;
}

#[tokio::test]
async fn delete_selects_the_body_id_before_the_query_and_refuses_a_numeric_body_id() {
    LocalSet::new()
        .run_until(async {
            let path = "/fixture/api/v1/chats";
            let query = format!("{path}?chatId={CHAT}");
            for (name, path, body, removed, error) in [
                ("no body", query.as_str(), String::new(), Some(CHAT), None),
                (
                    "null body",
                    query.as_str(),
                    "null".to_owned(),
                    Some(CHAT),
                    None,
                ),
                (
                    "missing body ID",
                    query.as_str(),
                    "{}".to_owned(),
                    Some(CHAT),
                    None,
                ),
                (
                    "null body ID",
                    query.as_str(),
                    json!({"chatId":null}).to_string(),
                    Some(CHAT),
                    None,
                ),
                (
                    "blank body ID",
                    query.as_str(),
                    json!({"chatId":" "}).to_string(),
                    Some(CHAT),
                    None,
                ),
                (
                    "conflicting IDs",
                    query.as_str(),
                    json!({"chatId":format!(" {TARGET} ")}).to_string(),
                    Some(TARGET),
                    None,
                ),
                (
                    "invalid string body ID",
                    query.as_str(),
                    json!({"chatId":"not-an-id"}).to_string(),
                    None,
                    Some("16-digit"),
                ),
                (
                    "body only",
                    path,
                    json!({"chatId":TARGET}).to_string(),
                    Some(TARGET),
                    None,
                ),
                (
                    "missing both IDs",
                    path,
                    "{}".to_owned(),
                    None,
                    Some("chatId is required"),
                ),
                (
                    "numeric body ID",
                    query.as_str(),
                    json!({"chatId":5}).to_string(),
                    None,
                    Some("chatId"),
                ),
            ] {
                let f = Fixture::open(false).await;
                add_chat(&f, TARGET, AGENT).await;
                let (status, _, reply) =
                    http_runs::request_response_at(&f.controller, "DELETE", path, &body).await;
                let reply: Value = garcon_js::json::from_str(&reply).unwrap();
                match error {
                    Some(reason) => assert_validation(status, &reply, reason),
                    None => {
                        assert_eq!(status, 200, "{name}: {reply}");
                        assert_eq!(reply, json!({"success":true}), "{name}");
                    }
                }
                let registry = f.controller.chats().registry();
                for id in [CHAT, TARGET] {
                    assert_eq!(registry.has_chat(id), removed != Some(id), "{name}: {id}");
                }
                f.close().await;
            }
        })
        .await;
}
