use garcon_contract::{
    ticket_commands::HttpTicketMutationRequest,
    ticket_query::ticket_search_params,
    ticket_validation::TicketValidationError,
    tickets::{
        TicketActivity, TicketBootstrap, TicketDetail, TicketHistoryQuery, TicketListQuery,
        TicketPage, TicketProjectDefault, TicketReadQuery, TicketSequencePage, TicketWriteResult,
    },
};
use garcon_js::json;
use http::Method;
use serde_json::Value;
use tokio_util::sync::CancellationToken;

use crate::errors::{CliError, CliErrorPhase, CliExitCode};

use super::{GarconClient, GarconClientError, REQUEST_TIMEOUT};

impl GarconClient {
    pub async fn get_ticket_bootstrap(
        &self,
        signal: Option<&CancellationToken>,
    ) -> Result<TicketBootstrap, GarconClientError> {
        self.request_json(
            invalid_ticket_response(),
            Method::GET,
            "/api/v1/tickets/bootstrap",
            None,
            signal,
            Some(REQUEST_TIMEOUT),
        )
        .await
    }

    pub async fn get_ticket_project_default(
        &self,
        directory: &str,
        signal: Option<&CancellationToken>,
    ) -> Result<TicketProjectDefault, GarconClientError> {
        let body = json::Opaque::from(serde_json::json!({
            "directory": directory, "executorId": self.default_executor_id
        }));
        self.request_json(
            invalid_ticket_response(),
            Method::POST,
            "/api/v1/tickets/project-default",
            Some(&body),
            signal,
            Some(REQUEST_TIMEOUT),
        )
        .await
    }

    pub async fn list_tickets(
        &self,
        query: &TicketListQuery,
        signal: Option<&CancellationToken>,
    ) -> Result<TicketPage, GarconClientError> {
        let query = ticket_search_params(query).map_err(ticket_response_error)?;
        self.ticket_response(
            Method::GET,
            &format!("?{query}"),
            None,
            TicketPage::decode,
            signal,
        )
        .await
    }

    pub async fn read_ticket(
        &self,
        query: &TicketReadQuery,
        signal: Option<&CancellationToken>,
    ) -> Result<TicketDetail, GarconClientError> {
        let params = ticket_search_params(query).map_err(ticket_response_error)?;
        self.ticket_response(
            Method::GET,
            &format!("/detail?{params}"),
            None,
            |value| query.decode_response(value),
            signal,
        )
        .await
    }

    pub async fn get_ticket_history(
        &self,
        query: &TicketHistoryQuery,
        signal: Option<&CancellationToken>,
    ) -> Result<TicketSequencePage<TicketActivity>, GarconClientError> {
        let params = ticket_search_params(query).map_err(ticket_response_error)?;
        self.ticket_response(
            Method::GET,
            &format!("/history?{params}"),
            None,
            |value| query.decode_response(value),
            signal,
        )
        .await
    }

    pub async fn mutate_ticket(
        &self,
        request: &HttpTicketMutationRequest,
        signal: Option<&CancellationToken>,
    ) -> Result<TicketWriteResult, GarconClientError> {
        let body = serde_json::to_value(request)
            .map(json::Opaque::from)
            .map_err(ticket_response_error)?;
        self.ticket_response(
            Method::POST,
            "/mutate",
            Some(&body),
            |value| request.decode_response(value),
            signal,
        )
        .await
    }

    async fn ticket_response<T>(
        &self,
        method: Method,
        suffix: &str,
        body: Option<&json::Opaque>,
        parse: impl FnOnce(&Value) -> Result<T, TicketValidationError>,
        signal: Option<&CancellationToken>,
    ) -> Result<T, GarconClientError> {
        let value = self
            .request(
                CliErrorPhase::Tickets,
                method,
                &format!("/api/v1/tickets{suffix}"),
                body,
                signal,
                Some(REQUEST_TIMEOUT),
            )
            .await?;
        Ok(parse(&value).map_err(ticket_response_error)?)
    }
}

fn ticket_response_error(error: impl std::error::Error + 'static) -> CliError {
    invalid_ticket_response().with_cause(error)
}

fn invalid_ticket_response() -> CliError {
    CliError::new(
        CliErrorPhase::Tickets,
        "server returned an invalid ticket response",
        CliExitCode::ConnectionFailure,
    )
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::client::fake_runtime::{FakeRuntime, Reply, failure};

    #[tokio::test]
    async fn ticket_mutation_requires_the_requested_store_and_source_ticket() {
        use garcon_contract::{
            ticket_commands::{TicketLinkTarget, TicketMutationPayload, TicketMutationTarget},
            tickets::TicketLinkKind,
        };
        let mut runtime = FakeRuntime::start().await;
        let client = runtime.client().await;
        let store = "11111111-1111-4111-8111-111111111111";
        let reply = json!({
            "storeId": store, "collectionRevision": 1, "success":true,
            "ticket": {
                "id":"G-1", "number":1, "revision":1, "title":"Synthetic", "description":"",
                "project":"Synthetic project", "status":"open", "resolution":null,
                "priority":2, "labels":[], "assignee":null, "parentId":null,
                "createdAt":"2026-01-01T00:00:00.000Z", "updatedAt":"2026-01-01T00:00:00.000Z",
                "createdBy":{"kind":"user","username":"local","principalMode":"local","declaredChatId":null}
            },
        });
        let mut request = HttpTicketMutationRequest {
            request_id: "22222222-2222-4222-8222-222222222222".into(),
            expected_store_id: store.into(),
            from_chat_id: None,
            payload: TicketMutationPayload::Link(TicketLinkTarget {
                target: TicketMutationTarget {
                    ticket_id: "G-1".into(),
                    expected_revision: 1,
                },
                target_id: "G-2".into(),
                target_revision: 1,
                kind: TicketLinkKind::Related,
            }),
        };
        let (result, requests) = runtime
            .serve(
                [Reply::ok(reply.clone())],
                client.mutate_ticket(&request, None),
            )
            .await;
        assert_eq!(result.unwrap().ticket.id, "G-1");
        assert_eq!(requests[0].path(), "/api/v1/tickets/mutate");
        for (expected_store, id) in [
            (store, "G-2"),
            ("33333333-3333-4333-8333-333333333333", "G-1"),
        ] {
            request.expected_store_id = expected_store.into();
            request.payload = TicketMutationPayload::Comment {
                ticket_id: id.into(),
                body: "Synthetic comment".into(),
            };
            let (result, _) = runtime
                .serve(
                    [Reply::ok(reply.clone())],
                    client.mutate_ticket(&request, None),
                )
                .await;
            assert_eq!(
                failure(result),
                (
                    CliErrorPhase::Tickets,
                    "server returned an invalid ticket response".into(),
                    CliExitCode::ConnectionFailure
                )
            );
        }
    }

    #[tokio::test]
    async fn ticket_detail_matches_the_requested_id_even_without_a_description() {
        let mut runtime = FakeRuntime::start().await;
        let client = runtime.client().await;
        let mut query = TicketReadQuery {
            ticket_id: "G-1".into(),
            include_description: Some(false),
            comment_limit: Some(0),
            before_comment_sequence: None,
            expected_collection_revision: None,
        };
        let store = "11111111-1111-4111-8111-111111111111";
        let reply = json!({
            "storeId": store, "collectionRevision": 1, "links": [],
            "ticket": {
                "id":"G-1", "number":1, "revision":1, "title":"Synthetic", "description":null,
                "project":"Synthetic project", "status":"open", "resolution":null,
                "priority":2, "labels":[], "assignee":null, "parentId":null,
                "createdAt":"2026-01-01T00:00:00.000Z", "updatedAt":"2026-01-01T00:00:00.000Z",
                "createdBy":{"kind":"user","username":"local","principalMode":"local","declaredChatId":null}
            },
            "comments": {"storeId":store,"collectionRevision":1,"items":[],"nextBeforeSequence":null}
        });
        let (result, requests) = runtime
            .serve([Reply::ok(reply.clone())], client.read_ticket(&query, None))
            .await;
        assert!(result.unwrap().ticket.description.is_none());
        assert_eq!(requests[0].path(), "/api/v1/tickets/detail");
        assert_eq!(requests[0].param("ticketId").as_deref(), Some("G-1"));
        query.ticket_id = "G-2".into();
        let (result, _) = runtime
            .serve([Reply::ok(reply)], client.read_ticket(&query, None))
            .await;
        assert_eq!(
            failure(result),
            (
                CliErrorPhase::Tickets,
                "server returned an invalid ticket response".into(),
                CliExitCode::ConnectionFailure,
            )
        );
    }

    #[tokio::test]
    async fn ticket_history_rejects_another_tickets_valid_page() {
        let mut runtime = FakeRuntime::start().await;
        let client = runtime.client().await;
        let mut query = TicketHistoryQuery {
            ticket_id: "G-1".into(),
            limit: Some(1),
            before_sequence: Some(5),
        };
        let reply = json!({
            "storeId": "11111111-1111-4111-8111-111111111111", "collectionRevision": 3,
            "items": [{
                "sequence": 2, "ticketId": "G-1", "at": "2026-01-01T00:00:00.000Z",
                "actor": {"kind":"user", "username":"local", "principalMode":"local", "declaredChatId":null},
                "source": null, "action": "updated", "changes": [],
            }],
            "nextBeforeSequence": 2,
        });
        let (result, requests) = runtime
            .serve(
                [Reply::ok(reply.clone())],
                client.get_ticket_history(&query, None),
            )
            .await;
        assert_eq!(result.unwrap().next_before_sequence, Some(2));
        assert_eq!(requests[0].path(), "/api/v1/tickets/history");
        assert_eq!(requests[0].param("ticketId").as_deref(), Some("G-1"));
        assert_eq!(requests[0].param("beforeSequence").as_deref(), Some("5"));
        query.ticket_id = "G-2".into();
        let (result, _) = runtime
            .serve([Reply::ok(reply)], client.get_ticket_history(&query, None))
            .await;
        assert_eq!(
            failure(result),
            (
                CliErrorPhase::Tickets,
                "server returned an invalid ticket response".into(),
                CliExitCode::ConnectionFailure,
            )
        );
    }

    #[tokio::test]
    async fn ticket_list_distinguishes_an_empty_page_from_a_missing_cursor() {
        let mut runtime = FakeRuntime::start().await;
        let client = runtime.client().await;
        let query = TicketListQuery {
            limit: Some(1),
            ..Default::default()
        };
        let mut reply = json!({
            "storeId": "11111111-1111-4111-8111-111111111111",
            "collectionRevision": 0, "items": [], "nextBeforeNumber": null,
        });
        let (result, requests) = runtime
            .serve(
                [Reply::ok(reply.clone())],
                client.list_tickets(&query, None),
            )
            .await;
        let page = result.unwrap();
        assert!(page.items.is_empty());
        assert_eq!(page.next_before_number, None);
        assert_eq!(requests[0].path(), "/api/v1/tickets");
        assert_eq!(requests[0].param("limit").as_deref(), Some("1"));
        reply
            .as_object_mut()
            .unwrap()
            .shift_remove("nextBeforeNumber");
        let (result, _) = runtime
            .serve([Reply::ok(reply)], client.list_tickets(&query, None))
            .await;
        assert_eq!(
            failure(result),
            (
                CliErrorPhase::Tickets,
                "server returned an invalid ticket response".into(),
                CliExitCode::ConnectionFailure,
            )
        );
    }
}
