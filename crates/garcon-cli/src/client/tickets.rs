use garcon_contract::{
    ticket_commands::HttpTicketMutationRequest,
    ticket_query::ticket_search_params,
    ticket_records::parse_ticket_write_result,
    ticket_responses::{parse_ticket_detail, parse_ticket_history_page},
    ticket_validation::{TicketValidationError, ticket_invalid},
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
            |value| {
                let detail = parse_ticket_detail(value)?;
                if detail.ticket.id != query.ticket_id {
                    return ticket_invalid("Ticket ID disagrees with the request");
                }
                Ok(detail)
            },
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
            |value| {
                let page = parse_ticket_history_page(value)?;
                if page
                    .items
                    .iter()
                    .any(|item| item.base.ticket_id != query.ticket_id)
                {
                    return ticket_invalid("History belongs to another ticket");
                }
                Ok(page)
            },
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
            |value| {
                let result = parse_ticket_write_result(value)?;
                if result.version.store_id != request.expected_store_id
                    || body
                        .get("payload")
                        .and_then(|payload| payload.get("ticketId"))
                        .and_then(Value::as_str)
                        .is_some_and(|id| result.ticket.id != id)
                {
                    return ticket_invalid("Mutation result does not match the request");
                }
                Ok(result)
            },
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
