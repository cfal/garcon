use std::{error::Error, rc::Rc};

use garcon_base::http_error::status_code;
use garcon_chats::store::ChatRegistry;
use garcon_contract::chat_command_contracts::{
    PartialChatRelationships, QueueEntrySteerCommandRequest, SteerCommandRequest,
};
use garcon_contract::{chat_id::ChatId, error_codes::ErrorCode};
use garcon_execution::{
    command_refusal::{CommandRefusal, command_refusal},
    control_state::to_client_chat_execution_control_state,
    steer_commands::{QueueEntrySteerResponse, QueuedSteerResponse, SteerCommands, SteerResponse},
    steering_errors::SteerDeliveryError,
    types::{ChatExecutionQueries, ExecutionOperationResult},
};
use http::{Method, StatusCode};
use serde::Serialize;

use crate::{
    compose_routes::RouteMap,
    http_route_types::{Route, RouteResult},
    json_route::{json_response, read_json_request},
    route_error::{Envelope, RouteError},
};

use super::{command_error, relationships};

#[derive(Serialize)]
struct QueuedSteer {
    #[serde(flatten)]
    response: QueuedSteerResponse,
    #[serde(flatten)]
    relationships: PartialChatRelationships,
}

pub fn create_chat_steer_routes(
    preambles: Rc<super::ChatPreambleSelectionService>,
    registry: Rc<ChatRegistry>,
    commands: Rc<SteerCommands>,
    queries: Rc<dyn ChatExecutionQueries>,
) -> RouteMap<Route> {
    let inline = commands.clone();
    let steer = Route::shared(Default::default(), move |mut request, context| {
        let registry = registry.clone();
        let commands = inline.clone();
        let preambles = preambles.clone();
        async move {
            let mut input: SteerCommandRequest = request
                .read_json_request(ErrorCode::VALIDATION_FAILED.as_str())
                .await?;
            let chat_id = input.chat_id.clone();
            let profile = match super::input_profile(
                context.browser_principal().is_some(),
                input.add_preamble_ids.is_some(),
            ) {
                Ok(profile) => profile,
                Err(error) => return command_error(error.into()),
            };
            if let Some(ids) = input.add_preamble_ids.take()
                && let Err(error) = preambles
                    .add(&input.chat_id, &input.transcript_view_id, ids, false)
                    .await
            {
                return command_error(error);
            }
            let response = match commands
                .submit_with_profile(input, context.executor_authority(), profile)
                .await
            {
                Ok(response) => response,
                Err(error) => return inline_steer_error(error),
            };
            let relationships = relationships(&registry, chat_id.as_str());
            Ok(match response {
                SteerResponse::Delivered(mut response) => {
                    response.relationships = relationships;
                    json_response(StatusCode::ACCEPTED, &response)?
                }
                SteerResponse::Queued(mut response) => {
                    if !context.chat_list_access().transcript_previews {
                        response.control.0.queue =
                            garcon_contract::queue_state::empty_chat_queue_state();
                    }
                    json_response(
                        StatusCode::ACCEPTED,
                        &QueuedSteer {
                            response,
                            relationships,
                        },
                    )?
                }
            })
        }
    })
    .workspace_mutation();
    let entry = queue_entry_steer_route(
        async move |input| commands.submit_queue_entry(input).await,
        async move |chat| {
            Ok(queries
                .read_chat_execution_control(&chat)
                .await?
                .server_instance_id)
        },
    );
    RouteMap::from([
        ("/api/v1/chats/steer".into(), [(Method::POST, steer)].into()),
        (
            "/api/v1/chats/queue/entries/steer".into(),
            [(Method::POST, entry)].into(),
        ),
    ])
}

fn queue_entry_steer_route(
    submit: impl AsyncFn(
        QueueEntrySteerCommandRequest,
    ) -> ExecutionOperationResult<QueueEntrySteerResponse>
    + 'static,
    instance: impl AsyncFn(ChatId) -> ExecutionOperationResult<String> + 'static,
) -> Route {
    let submit = Rc::new(submit);
    let instance = Rc::new(instance);
    Route::new(Default::default(), move |request, _, _| {
        let submit = submit.clone();
        let instance = instance.clone();
        async move {
            let input: QueueEntrySteerCommandRequest =
                read_json_request(request, ErrorCode::VALIDATION_FAILED.as_str()).await?;
            let chat_id = input.chat_id.clone();
            match submit(input).await {
                Ok(response) => Ok(json_response(StatusCode::ACCEPTED, &response)?),
                Err(error) => {
                    let refusal = match command_refusal(error.as_ref()) {
                        Some(CommandRefusal::QueueEntrySteer(refusal)) => refusal,
                        Some(
                            CommandRefusal::Validation(_)
                            | CommandRefusal::StartProjectUnavailable(_)
                            | CommandRefusal::ExecutionControl(_)
                            | CommandRefusal::QueueEntryMutation(_)
                            | CommandRefusal::QueuePauseChanged(_)
                            | CommandRefusal::SteerDelivery(_),
                        )
                        | None => return command_error(error),
                    };
                    let server_instance_id = match &refusal.control {
                        Some(control) => control.server_instance_id.clone(),
                        None => instance(chat_id).await?,
                    };
                    let control = refusal
                        .control
                        .as_deref()
                        .map(to_client_chat_execution_control_state);
                    let envelope = Envelope::new(
                        StatusCode::from_u16(refusal.domain.status)?,
                        refusal.domain.code.as_str(),
                        refusal.domain.message.clone(),
                        refusal.domain.retryable,
                    )
                    .with_field("deliveryOutcome", Some(&refusal.delivery_outcome))?
                    .with_field("serverInstanceId", Some(&server_instance_id))?
                    .with_field("control", control.as_ref())?;
                    RouteError::from(envelope).into_response()
                }
            }
        }
    })
    .workspace_mutation()
}

fn inline_steer_error(error: Box<dyn Error>) -> RouteResult {
    match command_refusal(error.as_ref()) {
        Some(CommandRefusal::SteerDelivery(SteerDeliveryError { domain, .. })) => {
            RouteError::envelope(
                status_code(domain.status),
                domain.code.as_str(),
                domain.message.clone(),
                domain.retryable,
            )
            .into_response()
        }
        Some(
            CommandRefusal::Validation(_)
            | CommandRefusal::StartProjectUnavailable(_)
            | CommandRefusal::ExecutionControl(_)
            | CommandRefusal::QueueEntryMutation(_)
            | CommandRefusal::QueuePauseChanged(_)
            | CommandRefusal::QueueEntrySteer(_),
        )
        | None => command_error(error),
    }
}

#[cfg(test)]
mod tests {
    use garcon_contract::chat_command_contracts::SteerDeliveryOutcome;
    use garcon_execution::{
        control_projection::ClientChatExecutionControlState,
        queue_steer_error::QueueEntrySteerError,
        steering_errors::{
            STEER_NOT_DELIVERED_MESSAGE, STEER_OUTCOME_UNKNOWN_MESSAGE, SteerDeliveryFailureOutcome,
        },
    };
    use serde_json::{Value, json};

    use super::*;

    #[tokio::test]
    async fn post_queue_entries_steer_preserves_typed_finalization_failure_state() {
        use garcon_contract::{
            chat_command_contracts::CommandErrorCode,
            error_codes::ErrorCode,
            queue_state::{QueueEntryKind, QueuePause, QueuePauseKind},
        };
        use garcon_execution::control_state::{
            StoredQueueEntry, StoredQueueEntryStatus, empty_stored_chat_execution_control,
        };

        use crate::{
            http_route::invoke_raw_route,
            http_route_types::{HttpRouteContext, RouteBody},
            listener::RequestBody,
        };

        const CHAT: &str = "1000000000000001";
        const ENTRY: &str = "entry-head";
        const AT: &str = "2030-01-01T00:00:00.000Z";
        let route = queue_entry_steer_route(
            async |request| {
                assert_eq!(request.chat_id.as_str(), CHAT);
                assert_eq!(request.entry_id, ENTRY);
                assert_eq!(request.transcript_view_id, "view-current");
                assert_eq!(request.client_request_id, "request-finalization");
                assert_eq!(request.expected_revision, 3);
                assert_eq!(request.expected_reorder_revision, 7);
                let mut control = empty_stored_chat_execution_control("server-instance-test");
                control.version = 6;
                control.reorder_revision = 7;
                control.updated_at = Some(AT.into());
                control.entries.push(StoredQueueEntry {
                    owner: None,
                    id: ENTRY.into(),
                    content: "Synthetic authorized guidance".into(),
                    kind: QueueEntryKind::Turn,
                    images: vec![],
                    revision: 3,
                    status: StoredQueueEntryStatus::Queued,
                    created_at: AT.into(),
                    updated_at: AT.into(),
                    submission: None,
                });
                control.pause = Some(QueuePause {
                    id: "pause-review".into(),
                    kind: QueuePauseKind::CompletionUncertain {
                        entry_id: ENTRY.into(),
                        paused_at: AT.into(),
                    },
                });
                let code =
                    CommandErrorCode::try_from(ErrorCode::QUEUE_STEER_FINALIZATION_FAILED).unwrap();
                Err(QueueEntrySteerError::new(
                    code,
                    "finalization failed",
                    500,
                    SteerDeliveryOutcome::Accepted,
                    Some(&control),
                    None,
                )
                .into())
            },
            async |_| panic!("the captured failure state owns the instance identity"),
        );
        let url = url::Url::parse("http://local/api/v1/chats/queue/entries/steer").unwrap();
        let request = http::Request::post(url.as_str())
            .header(http::header::CONTENT_TYPE, "application/json")
            .body(RequestBody::new(
                http_body_util::Full::new(
                    serde_json::to_vec(&json!({"chatId":CHAT,"entryId":ENTRY,
                        "transcriptViewId":"view-current","clientRequestId":"request-finalization",
                        "expectedRevision":3,"expectedReorderRevision":7,
                    }))
                    .unwrap()
                    .into(),
                ),
                Default::default(),
            ))
            .unwrap();
        let response = invoke_raw_route(
            &route,
            request,
            url,
            HttpRouteContext::new(None, ([127, 0, 0, 1], 0).into()),
        )
        .await
        .unwrap();
        assert_eq!(response.status(), 500);
        let RouteBody::Buffered(Some(body)) = response.body() else {
            panic!("expected JSON");
        };
        let body: Value = garcon_js::json::from_slice(body).unwrap();
        assert_eq!(
            body,
            json!({"success":false,"error":"finalization failed",
                "errorCode":"QUEUE_STEER_FINALIZATION_FAILED","deliveryOutcome":"accepted",
                "retryable":false,"serverInstanceId":"server-instance-test","control":{
                    "serverInstanceId":"server-instance-test","version":6,"updatedAt":AT,"queue":{
                        "reorderRevision":7,"steeringEntryId":null,"recentlyDispatched":[],
                        "entries":[{"id":ENTRY,"content":"Synthetic authorized guidance","kind":"turn","attachments":[],
                            "revision":3,"createdAt":AT,"updatedAt":AT}],
                        "pause":{"id":"pause-review","kind":"completion-uncertain","entryId":ENTRY,"pausedAt":AT},
                    },
                },
            })
        );
    }

    #[tokio::test]
    async fn a_queue_entry_steer_failure_renders_the_bytes_of_the_typed_body_it_replaces() {
        use garcon_contract::chat_command_contracts::CommandErrorCode;
        use garcon_execution::control_state::empty_stored_chat_execution_control;

        use crate::{
            http_route::invoke_raw_route,
            http_route_types::{HttpRouteContext, RouteBody},
            listener::RequestBody,
        };

        #[derive(Serialize)]
        #[serde(rename_all = "camelCase")]
        struct TypedSteerError {
            success: bool,
            error: &'static str,
            error_code: &'static str,
            retryable: bool,
            delivery_outcome: SteerDeliveryOutcome,
            server_instance_id: String,
            #[serde(skip_serializing_if = "Option::is_none")]
            control: Option<ClientChatExecutionControlState>,
        }
        const CHAT: &str = "1000000000000001";
        for control in [
            None,
            Some(empty_stored_chat_execution_control("server-instance-test")),
        ] {
            let expected_instance = match &control {
                Some(control) => control.server_instance_id.clone(),
                None => "server-instance-looked-up".to_owned(),
            };
            let typed_control = control.as_ref().map(to_client_chat_execution_control_state);
            let route = queue_entry_steer_route(
                async move |_| {
                    let code =
                        CommandErrorCode::try_from(ErrorCode::QUEUE_STEER_FINALIZATION_FAILED)
                            .unwrap();
                    Err(QueueEntrySteerError::new(
                        code,
                        "finalization failed",
                        500,
                        SteerDeliveryOutcome::Accepted,
                        control.as_ref(),
                        None,
                    )
                    .into())
                },
                async move |chat| {
                    assert_eq!(chat.as_str(), CHAT);
                    Ok("server-instance-looked-up".to_owned())
                },
            );
            let url = url::Url::parse("http://local/api/v1/chats/queue/entries/steer").unwrap();
            let request = http::Request::post(url.as_str())
                .header(http::header::CONTENT_TYPE, "application/json")
                .body(RequestBody::new(http_body_util::Full::new(
                    serde_json::to_vec(&json!({"chatId":CHAT,"entryId":"entry-head",
                        "transcriptViewId":"view-current","clientRequestId":"request-finalization",
                        "expectedRevision":3,"expectedReorderRevision":7,
                    }))
                    .unwrap()
                    .into()),
                    Default::default(),
                ))
                .unwrap();
            let actual = invoke_raw_route(
                &route,
                request,
                url,
                HttpRouteContext::new(None, ([127, 0, 0, 1], 0).into()),
            )
            .await
            .unwrap();
            let typed = json_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                &TypedSteerError {
                    success: false,
                    error: "finalization failed",
                    error_code: "QUEUE_STEER_FINALIZATION_FAILED",
                    retryable: false,
                    delivery_outcome: SteerDeliveryOutcome::Accepted,
                    server_instance_id: expected_instance,
                    control: typed_control,
                },
            )
            .unwrap();
            assert_eq!(actual.status(), typed.status());
            assert_eq!(actual.headers(), typed.headers());
            let RouteBody::Buffered(Some(actual_body)) = actual.body() else {
                panic!("expected JSON");
            };
            assert_eq!(actual_body, typed.body().as_ref().unwrap());
        }
    }

    #[tokio::test]
    async fn post_queue_entries_steer_refuses_invalid_bodies_before_submitting() {
        use crate::{
            http_route::invoke_raw_route,
            http_route_types::{HttpRouteContext, RouteBody},
            listener::RequestBody,
        };

        let route = queue_entry_steer_route(
            async |_| panic!("an invalid body reached the queue"),
            async |_| panic!("an invalid body needs no instance identity"),
        );
        let valid = json!({"chatId":"1000000000000001","entryId":"entry","transcriptViewId":"view",
            "clientRequestId":"request","expectedRevision":1,"expectedReorderRevision":0});
        for (field, value) in [
            ("expectedRevision", json!(0)),
            ("expectedReorderRevision", json!(-1)),
            ("questionReply", json!({})),
            ("entryId", json!(" ")),
            ("transcriptViewId", Value::Null),
        ] {
            let mut body = valid.clone();
            body[field] = value;
            let url = url::Url::parse("http://local/api/v1/chats/queue/entries/steer").unwrap();
            let request = http::Request::post(url.as_str())
                .header(http::header::CONTENT_TYPE, "application/json")
                .body(RequestBody::new(
                    http_body_util::Full::new(serde_json::to_vec(&body).unwrap().into()),
                    Default::default(),
                ))
                .unwrap();
            let response = invoke_raw_route(
                &route,
                request,
                url,
                HttpRouteContext::new(None, ([127, 0, 0, 1], 0).into()),
            )
            .await
            .unwrap();
            assert_eq!(response.status(), 400, "{field}");
            let RouteBody::Buffered(Some(body)) = response.body() else {
                panic!("expected JSON");
            };
            let body: Value = garcon_js::json::from_slice(body).unwrap();
            assert_eq!(body["errorCode"], "VALIDATION_FAILED", "{field}");
        }
    }

    #[test]
    fn sanitizes_strict_steering_delivery_failures_without_making_them_retryable() {
        for (outcome, cause, code, public_message) in [
            (
                SteerDeliveryFailureOutcome::NotSent,
                "/synthetic/private/pre-send failure",
                "STEER_NOT_DELIVERED",
                STEER_NOT_DELIVERED_MESSAGE,
            ),
            (
                SteerDeliveryFailureOutcome::Unknown,
                "turn/steer transport closed",
                "STEER_OUTCOME_UNKNOWN",
                STEER_OUTCOME_UNKNOWN_MESSAGE,
            ),
        ] {
            let error = SteerDeliveryError::new(std::io::Error::other(cause).into(), outcome);
            let response = inline_steer_error(Box::new(error)).unwrap();
            assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
            assert_eq!(response.headers().len(), 1, "{code}");
            assert_eq!(
                response.headers()[http::header::CONTENT_TYPE],
                "application/json;charset=utf-8",
                "{code}"
            );
            assert_eq!(
                std::str::from_utf8(response.body().as_deref().unwrap()).unwrap(),
                format!(
                    r#"{{"success":false,"error":"{public_message}","errorCode":"{code}","retryable":false}}"#
                ),
                "{code}"
            );
        }
    }
}
