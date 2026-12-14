use std::rc::Rc;

use garcon_contract::{
    agent_turn_receipt::{
        AgentTurnOutput, AgentTurnOutputCompleteness, AgentTurnOutputUnavailable,
        AgentTurnOutputUnavailableReason, AgentTurnReceipt, CompletedAgentTurnReceipt,
    },
    error_codes::ErrorCode,
};
use garcon_execution::{
    agent_turn_receipt_projector::{AgentTurnReceiptProjection, project_agent_turn_receipt},
    command_ledger::CommandLedger,
};
use garcon_js::trim;
use garcon_link::{
    cli_protocol::{CLI_ENVELOPE_BYTES, cli_reply_bytes},
    rpc_lane::RpcLane,
};
use http::{HeaderValue, Method, StatusCode, header::CACHE_CONTROL};
use serde::Serialize;

use crate::{
    compose_routes::RouteMap,
    http_route_types::{Route, RouteResult},
    json_route::json_response,
    route_error::RouteError,
};

pub fn create_agent_turn_receipt_routes(ledger: Rc<CommandLedger>) -> RouteMap<Route> {
    let get = Route::shared(Default::default(), move |request, context| {
        let ledger = ledger.clone();
        async move {
            let mut chat_id = None;
            let mut turn_id = None;
            for (key, value) in request.query_pairs() {
                match key.as_ref() {
                    "chatId" if chat_id.is_none() => chat_id = Some(value),
                    "turnId" if turn_id.is_none() => turn_id = Some(value),
                    _ => {}
                }
            }
            let chat_id = trim(chat_id.as_deref().unwrap_or_default());
            let turn_id = trim(turn_id.as_deref().unwrap_or_default());
            let mut reply = receipt(
                &ledger,
                chat_id,
                turn_id,
                context.is_forwarded_cli(),
                context.chat_list_access().transcript_previews,
            )
            .await?;
            reply
                .headers_mut()
                .insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
            Ok(reply)
        }
    });
    RouteMap::from([(
        "/api/v1/chats/turn-receipt".into(),
        [(Method::GET, get)].into(),
    )])
}

async fn receipt(
    ledger: &CommandLedger,
    chat_id: &str,
    turn_id: &str,
    forwarded: bool,
    include_output: bool,
) -> RouteResult {
    let error = |message: &'static str, status, code: ErrorCode| {
        RouteError::envelope(status, code.as_str(), message, false).into_response()
    };
    if chat_id.is_empty() || turn_id.is_empty() {
        return error(
            "chatId and turnId are required",
            StatusCode::BAD_REQUEST,
            ErrorCode::VALIDATION_FAILED,
        );
    }
    let Some(record) = ledger.get_turn_record(chat_id, turn_id).await else {
        return error(
            "Turn receipt not found",
            StatusCode::NOT_FOUND,
            ErrorCode::TURN_RECEIPT_NOT_FOUND,
        );
    };
    match project_agent_turn_receipt(&record) {
        AgentTurnReceiptProjection::Expired => error(
            "Turn result expired",
            StatusCode::GONE,
            ErrorCode::TURN_RESULT_EXPIRED,
        ),
        AgentTurnReceiptProjection::Found { mut receipt } => {
            if forwarded {
                match &mut receipt {
                    AgentTurnReceipt::Completed(completed) if !include_output => {
                        completed.output =
                            AgentTurnOutput::Unavailable(AgentTurnOutputUnavailable::new(
                                AgentTurnOutputUnavailableReason::NoFinalResponse,
                            ));
                    }
                    AgentTurnReceipt::Completed(completed) => fit_forwarded_output(completed)?,
                    AgentTurnReceipt::Failed(failed) if !include_output => {
                        failed.error = "Agent turn failed".into();
                    }
                    _ => {}
                }
            }
            Ok(json_response(StatusCode::OK, &receipt)?)
        }
    }
}

const TRUNCATED: &str = "[CLI output truncated; full retained output is in the transcript]\n";

#[derive(Serialize)]
struct CliReply<'a> {
    status: u16,
    body: &'a CompletedAgentTurnReceipt,
}

fn fits(receipt: &CompletedAgentTurnReceipt) -> Result<bool, serde_json::Error> {
    Ok(serde_json::to_vec(&CliReply {
        status: 200,
        body: receipt,
    })?
    .len()
        + CLI_ENVELOPE_BYTES
        <= cli_reply_bytes(RpcLane::Primary))
}

fn fit_forwarded_output(receipt: &mut CompletedAgentTurnReceipt) -> Result<(), serde_json::Error> {
    if !matches!(receipt.output, AgentTurnOutput::Available(_)) || fits(receipt)? {
        return Ok(());
    }
    let AgentTurnOutput::Available(output) = &mut receipt.output else {
        return Ok(());
    };
    let text = std::mem::take(&mut output.text);
    let tail = |start: usize| {
        let start = text.ceil_char_boundary(start);
        format!("{TRUNCATED}{}", &text[start..])
    };
    let mut low = text.len().saturating_sub(cli_reply_bytes(RpcLane::Primary));
    let mut high = text.len();
    while low < high {
        let start = low + (high - low) / 2;
        receipt.output = AgentTurnOutput::Available(
            garcon_contract::agent_turn_receipt::AgentTurnOutputAvailable::new(
                AgentTurnOutputCompleteness::BestEffort,
                tail(start),
            ),
        );
        if fits(receipt)? {
            high = start;
        } else {
            low = start + 1;
        }
    }
    receipt.output = AgentTurnOutput::Available(
        garcon_contract::agent_turn_receipt::AgentTurnOutputAvailable::new(
            AgentTurnOutputCompleteness::BestEffort,
            tail(low),
        ),
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::http_route_types::ServerPrincipal;
    use garcon_contract::agent_turn_receipt::{AgentTurnOutputAvailable, AgentTurnReceiptBase};
    use garcon_execution::command_ledger::{
        CommandLedgerChange, CommandLedgerDetail, CommandLedgerOptions, CommandTerminalStatus,
        LedgerAcceptInput, LedgerAcceptResult,
    };
    use garcon_interface::producer::AgentFinalResponse;
    use garcon_js::{ManualClock, json::Opaque};
    use serde_json::{Value, json};

    const PATH: &str = "/api/v1/chats/turn-receipt";

    fn fixture(options: CommandLedgerOptions) -> Rc<CommandLedger> {
        Rc::new(CommandLedger::new(options, Rc::new(ManualClock::new(1_000))).unwrap())
    }

    async fn accept(ledger: &CommandLedger, chat: &str, turn: &str, request: &str) -> String {
        let input = LedgerAcceptInput {
            command_type: "agent-run".into(),
            chat_id: chat.into(),
            client_request_id: request.into(),
            payload: Opaque::from_value(json!({})),
            turn_id: Some(turn.into()),
            entry_id: None,
        };
        let LedgerAcceptResult::Accepted { record } = ledger.accept(&input).await.unwrap() else {
            unreachable!()
        };
        record.key.clone()
    }

    async fn exchange(
        routes: &RouteMap<Route>,
        chat: &str,
        turn: &str,
        principal: Option<ServerPrincipal>,
    ) -> (StatusCode, Vec<String>, String) {
        use crate::{
            http_route::invoke_raw_route,
            http_route_types::{HttpRouteContext, RouteBody},
            listener::RequestBody,
        };
        let url = url::Url::parse(&format!(
            "http://localhost{PATH}?chatId={chat}&turnId={turn}"
        ))
        .unwrap();
        let request = http::Request::get(url.as_str())
            .body(RequestBody::new(
                http_body_util::Full::new(Default::default()),
                Default::default(),
            ))
            .unwrap();
        let reply = invoke_raw_route(
            &routes[PATH][&Method::GET],
            request,
            url,
            HttpRouteContext::new(principal, ([127, 0, 0, 1], 0).into()),
        )
        .await
        .unwrap();
        let mut headers: Vec<String> = reply
            .headers()
            .iter()
            .map(|(name, value)| format!("{name}: {}", value.to_str().unwrap()))
            .collect();
        headers.sort();
        let RouteBody::Buffered(Some(body)) = reply.body() else {
            panic!("expected a JSON receipt");
        };
        let body = String::from_utf8(body.to_vec()).unwrap();
        (reply.status(), headers, body)
    }

    async fn get(routes: &RouteMap<Route>, chat: &str, turn: &str) -> (StatusCode, Value) {
        let (status, headers, body) = exchange(routes, chat, turn, None).await;
        assert!(
            headers.contains(&"cache-control: no-store".to_owned()),
            "{headers:?}"
        );
        (
            status,
            garcon_js::json::from_slice(body.as_bytes()).unwrap(),
        )
    }

    async fn exchange_forwarded(
        routes: &RouteMap<Route>,
        chat: &str,
        turn: &str,
        principal: Option<ServerPrincipal>,
    ) -> (StatusCode, String) {
        use crate::{
            http_route::invoke_shared_route,
            http_route_types::{ForwardedDispatch, HttpRouteContext},
            route_request::ForwardedCall,
        };
        let url = url::Url::parse(&format!(
            "http://localhost{PATH}?chatId={chat}&turnId={turn}"
        ))
        .unwrap();
        let call = ForwardedCall {
            path: PATH.into(),
            query: url
                .query_pairs()
                .map(|(key, value)| [key.into_owned(), value.into_owned()])
                .collect(),
            body: Opaque::from_value(Value::Null),
            signal: Default::default(),
        };
        let ForwardedDispatch::Shared(reply) = routes[PATH][&Method::GET].handle_forwarded(
            call,
            HttpRouteContext::new(principal, ([127, 0, 0, 1], 0).into()),
        ) else {
            panic!("the turn receipt route must be a shared route");
        };
        let reply = invoke_shared_route(reply).await.unwrap();
        let body = reply.body().as_deref().expect("expected a JSON receipt");
        (reply.status(), String::from_utf8(body.to_vec()).unwrap())
    }

    #[tokio::test]
    async fn returns_pending_and_terminal_receipts_with_no_store_caching() {
        let ledger = fixture(Default::default());
        let routes = create_agent_turn_receipt_routes(ledger.clone());
        let key = accept(&ledger, "chat", "turn", "request").await;
        ledger
            .settle_terminal(&key, CommandTerminalStatus::Finished, [])
            .await
            .unwrap();
        ledger
            .set_turn_result(
                "chat",
                "turn",
                Some(&AgentFinalResponse::Text {
                    text: "done".into(),
                }),
            )
            .await
            .unwrap();
        let (status, pending) = get(&routes, "chat", "turn").await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(pending["state"], "pending");
        assert_eq!(pending["clientRequestId"], "request");
        assert_eq!(pending["updatedAt"], "1970-01-01T00:00:01.000Z");
        assert!(pending.get("output").is_none());
        ledger
            .mark_public_terminal("chat", "turn", None)
            .await
            .unwrap();
        let (status, complete) = get(&routes, "chat", "turn").await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(complete["state"], "completed");
        assert_eq!(
            complete["output"],
            json!({"availability":"available","completeness":"complete","text":"done"})
        );
        let redacted = receipt(&ledger, "chat", "turn", true, false).await.unwrap();
        let body = redacted.body().as_ref().unwrap();
        let redacted: Value = garcon_js::json::from_slice(body).unwrap();
        assert_eq!(redacted["state"], "completed");
        assert_eq!(redacted["turnId"], "turn");
        assert_eq!(
            redacted["output"],
            json!({"availability":"unavailable","reason":"no-final-response"})
        );
    }

    #[tokio::test]
    async fn distinguishes_missing_and_expired_turn_results() {
        let ledger = fixture(CommandLedgerOptions {
            turn_result_byte_limit: Some(10.0),
            total_turn_result_byte_limit: Some(5.0),
            ..Default::default()
        });
        let routes = create_agent_turn_receipt_routes(ledger.clone());
        let (status, missing) = get(&routes, "chat", "missing").await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert_eq!(missing["errorCode"], "TURN_RECEIPT_NOT_FOUND");
        let key = accept(&ledger, "chat", "turn", "request").await;
        ledger
            .set_turn_result(
                "chat",
                "turn",
                Some(&AgentFinalResponse::Text {
                    text: "done".into(),
                }),
            )
            .await
            .unwrap();
        ledger
            .settle_terminal(&key, CommandTerminalStatus::Finished, [])
            .await
            .unwrap();
        ledger
            .mark_public_terminal("chat", "turn", None)
            .await
            .unwrap();
        assert_eq!(get(&routes, "chat", "turn").await.0, StatusCode::OK);
        accept(&ledger, "next-chat", "next-turn", "next-request").await;
        ledger
            .set_turn_result(
                "next-chat",
                "next-turn",
                Some(&AgentFinalResponse::Text {
                    text: "more".into(),
                }),
            )
            .await
            .unwrap();
        let (status, expired) = get(&routes, "chat", "turn").await;
        assert_eq!(status, StatusCode::GONE);
        assert_eq!(expired["errorCode"], "TURN_RESULT_EXPIRED");
    }

    #[tokio::test]
    async fn returns_the_structured_failure_code_in_a_failed_turn_receipt() {
        let ledger = fixture(Default::default());
        let routes = create_agent_turn_receipt_routes(ledger.clone());
        let key = accept(&ledger, "chat", "turn", "request").await;
        ledger
            .settle_terminal(
                &key,
                CommandTerminalStatus::Failed,
                [
                    CommandLedgerChange::Detail(CommandLedgerDetail::Error(Some(
                        "compaction failed".into(),
                    ))),
                    CommandLedgerChange::Detail(CommandLedgerDetail::ErrorCode(Some(
                        "CARRYOVER_COMPACTION_FAILED".into(),
                    ))),
                ],
            )
            .await
            .unwrap();
        ledger
            .mark_public_terminal("chat", "turn", None)
            .await
            .unwrap();
        let (status, failed) = get(&routes, "chat", "turn").await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(failed["state"], "failed");
        assert_eq!(failed["error"], "compaction failed");
        assert_eq!(failed["errorCode"], "CARRYOVER_COMPACTION_FAILED");
    }

    #[tokio::test]
    async fn turn_receipt_refusals_keep_their_reply_bytes_status_and_headers() {
        let ledger = fixture(CommandLedgerOptions {
            turn_result_byte_limit: Some(10.0),
            total_turn_result_byte_limit: Some(5.0),
            ..Default::default()
        });
        let routes = create_agent_turn_receipt_routes(ledger.clone());
        let key = accept(&ledger, "chat", "turn", "request").await;
        let text = |text: &str| AgentFinalResponse::Text { text: text.into() };
        ledger
            .set_turn_result("chat", "turn", Some(&text("done")))
            .await
            .unwrap();
        ledger
            .settle_terminal(&key, CommandTerminalStatus::Finished, [])
            .await
            .unwrap();
        ledger
            .mark_public_terminal("chat", "turn", None)
            .await
            .unwrap();
        accept(&ledger, "next-chat", "next-turn", "next-request").await;
        ledger
            .set_turn_result("next-chat", "next-turn", Some(&text("more")))
            .await
            .unwrap();
        let forwarded = || ServerPrincipal::Executor {
            key: "synthetic-origin".into(),
            executor_id: "11111111-1111-4111-8111-111111111111".into(),
        };
        for principal in [None, Some(forwarded())] {
            for (chat, turn, status, reply) in [
                (
                    "",
                    "turn",
                    StatusCode::BAD_REQUEST,
                    r#"{"success":false,"error":"chatId and turnId are required","errorCode":"VALIDATION_FAILED","retryable":false}"#,
                ),
                (
                    "chat",
                    "missing",
                    StatusCode::NOT_FOUND,
                    r#"{"success":false,"error":"Turn receipt not found","errorCode":"TURN_RECEIPT_NOT_FOUND","retryable":false}"#,
                ),
                (
                    "chat",
                    "turn",
                    StatusCode::GONE,
                    r#"{"success":false,"error":"Turn result expired","errorCode":"TURN_RESULT_EXPIRED","retryable":false}"#,
                ),
            ] {
                let (actual, headers, body) =
                    exchange(&routes, chat, turn, principal.clone()).await;
                assert_eq!(actual, status, "{body}");
                assert_eq!(
                    headers,
                    [
                        "cache-control: no-store",
                        "content-type: application/json;charset=utf-8"
                    ],
                    "{body}"
                );
                assert_eq!(body, reply);
            }
        }
    }

    #[test]
    fn forwarded_receipts_keep_the_longest_suffix_that_fits_the_encoded_reply() {
        let base = AgentTurnReceiptBase {
            chat_id: "chat".into(),
            turn_id: "turn".into(),
            client_request_id: "req".into(),
            accepted_at: "start".into(),
            updated_at: "end".into(),
        };
        let full = "\\\"\u{1f642}".repeat(20_000);
        let mut receipt = CompletedAgentTurnReceipt::new(
            base,
            "end".into(),
            AgentTurnOutput::Available(AgentTurnOutputAvailable::new(
                AgentTurnOutputCompleteness::Complete,
                full.clone(),
            )),
        );
        assert!(!fits(&receipt).unwrap());
        fit_forwarded_output(&mut receipt).unwrap();
        assert!(fits(&receipt).unwrap());
        let AgentTurnOutput::Available(output) = &mut receipt.output else {
            unreachable!()
        };
        assert_eq!(output.completeness, AgentTurnOutputCompleteness::BestEffort);
        let tail = output.text.strip_prefix(TRUNCATED).unwrap();
        assert!(full.ends_with(tail));
        let previous = full[..full.len() - tail.len()].chars().next_back().unwrap();
        output.text.insert(TRUNCATED.len(), previous);
        assert!(!fits(&receipt).unwrap());
    }

    #[tokio::test]
    async fn forwarded_receipts_answer_like_http_receipts() {
        let ledger = fixture(Default::default());
        let routes = create_agent_turn_receipt_routes(ledger.clone());
        let key = accept(&ledger, "chat", "turn", "request").await;
        ledger
            .settle_terminal(&key, CommandTerminalStatus::Finished, [])
            .await
            .unwrap();
        ledger
            .set_turn_result(
                "chat",
                "turn",
                Some(&AgentFinalResponse::Text {
                    text: "done".into(),
                }),
            )
            .await
            .unwrap();
        let executor = ServerPrincipal::Executor {
            key: "synthetic-origin".into(),
            executor_id: "11111111-1111-4111-8111-111111111111".into(),
        };
        for principal in [None, Some(executor)] {
            for (chat, turn, status) in [
                ("chat", "turn", StatusCode::OK),
                ("%20chat%20", "turn", StatusCode::OK),
                ("chat&chatId=other", "turn", StatusCode::OK),
                ("chat", "turn&turnId=other", StatusCode::OK),
                ("chat", "missing", StatusCode::NOT_FOUND),
                ("", "turn", StatusCode::BAD_REQUEST),
            ] {
                let (actual, _, body) = exchange(&routes, chat, turn, principal.clone()).await;
                assert_eq!(actual, status, "{chat} {turn} {body}");
                assert_eq!(
                    exchange_forwarded(&routes, chat, turn, principal.clone()).await,
                    (actual, body),
                    "{chat} {turn}"
                );
            }
        }
    }
}
