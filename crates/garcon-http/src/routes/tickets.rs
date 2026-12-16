use std::error::Error;
use std::rc::Rc;

use garcon_base::errors::abort_error;
use garcon_contract::{
    chat_id::ChatId,
    error_codes::ErrorCode,
    request_json::RequestJson,
    ticket_commands::{
        HttpTicketMutationRequest, TicketMutationPayload, parse_ticket_mutation_payload,
    },
    ticket_query::ticket_query_pairs,
    ticket_validation::{TicketUuid, ticket_record},
};
use garcon_interface::ticket_error::validate_ticket_input;
use garcon_js::json::Opaque;
use garcon_stores::tickets::{
    Facet,
    contracts::{TicketPrincipal, derive_ticket_caller},
    errors::ticket_error,
    setup::TicketRuntime,
};
use http::{Method, StatusCode};
use serde::{
    Deserialize, Deserializer,
    de::{DeserializeOwned, Error as _},
};
use serde_json::Value;

use crate::{
    compose_routes::RouteMap,
    http_route_types::{HttpRouteContext, Route, RouteMetadata, RouteResult, ServerPrincipal},
    json_route::deserialize_request,
    route_request::RouteRequest,
    ticket_http::{read_ticket_body, require_ticket_principal, ticket_error_response, ticket_json},
};

#[derive(Clone, Copy)]
enum TicketRoute {
    Bootstrap,
    List,
    Counts,
    Detail,
    Comments,
    History,
    Facets,
    Mutate,
}

pub fn create_ticket_routes(tickets: &Rc<TicketRuntime>) -> RouteMap<Route> {
    let mut routes = RouteMap::new();
    for (path, method, action) in [
        (
            "/api/v1/tickets/bootstrap",
            Method::GET,
            TicketRoute::Bootstrap,
        ),
        ("/api/v1/tickets", Method::GET, TicketRoute::List),
        ("/api/v1/tickets/counts", Method::GET, TicketRoute::Counts),
        ("/api/v1/tickets/detail", Method::GET, TicketRoute::Detail),
        (
            "/api/v1/tickets/comments",
            Method::GET,
            TicketRoute::Comments,
        ),
        ("/api/v1/tickets/history", Method::GET, TicketRoute::History),
        ("/api/v1/tickets/facets", Method::GET, TicketRoute::Facets),
        ("/api/v1/tickets/mutate", Method::POST, TicketRoute::Mutate),
    ] {
        let tickets = tickets.clone();
        let route = Route::shared(
            RouteMetadata {
                no_store: true,
                ..Default::default()
            },
            move |request, context| {
                let tickets = tickets.clone();
                async move {
                    match handle(&tickets, action, request, &context).await {
                        Ok(reply) => Ok(reply),
                        Err(error) => ticket_error_response(error),
                    }
                }
            },
        );
        let route = if matches!(action, TicketRoute::Mutate) {
            route.workspace_mutation()
        } else {
            route
        };
        routes.entry(path.into()).or_default().insert(method, route);
    }
    routes
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct TicketMutationBody {
    request_id: TicketUuid,
    expected_store_id: TicketUuid,
    #[serde(default, deserialize_with = "present_chat_id")]
    from_chat_id: Option<ChatId>,
    #[serde(deserialize_with = "mutation_payload")]
    payload: TicketMutationPayload,
}

fn present_chat_id<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<ChatId>, D::Error> {
    ChatId::deserialize(deserializer).map(Some)
}

fn mutation_payload<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<TicketMutationPayload, D::Error> {
    let payload = RequestJson::deserialize(deserializer)?;
    parse_ticket_mutation_payload(payload.as_value()).map_err(D::Error::custom)
}

pub(super) fn ticket_request<T: DeserializeOwned>(raw: &Value) -> Result<T, Box<dyn Error>> {
    deserialize_request(raw, ErrorCode::TICKET_VALIDATION_FAILED.as_str()).map_err(|invalid| {
        if invalid.is_unsupported_shape() {
            invalid.into()
        } else {
            ticket_error(ErrorCode::TICKET_VALIDATION_FAILED, invalid.message()).into()
        }
    })
}

fn mutation_request(raw: &Value) -> Result<HttpTicketMutationRequest, Box<dyn Error>> {
    let body: TicketMutationBody = ticket_request(raw)?;
    Ok(HttpTicketMutationRequest {
        request_id: body.request_id.into_string(),
        expected_store_id: body.expected_store_id.into_string(),
        from_chat_id: body.from_chat_id.map(|id| id.as_str().to_owned()),
        payload: body.payload,
    })
}

fn ticket_principal(principal: &ServerPrincipal) -> TicketPrincipal<'_> {
    match principal {
        ServerPrincipal::Local => TicketPrincipal::Local,
        ServerPrincipal::Authenticated {
            owner_key,
            username,
            ..
        } => TicketPrincipal::Authenticated {
            key: owner_key,
            username,
        },
        ServerPrincipal::Executor { executor_id, .. } => TicketPrincipal::Executor { executor_id },
    }
}

fn query(request: &RouteRequest) -> Result<Opaque, Box<dyn Error>> {
    validate_ticket_input(|| ticket_query_pairs(request.query_pairs()))
}

#[derive(Deserialize)]
struct FacetQuery {
    field: FacetField,
    #[serde(default)]
    prefix: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum FacetField {
    Project,
    Label,
}

fn facet_query(query: &Value) -> Result<(Facet, String), Box<dyn Error>> {
    validate_ticket_input(|| ticket_record(query, &["field", "prefix"]))?;
    let input =
        deserialize_request::<FacetQuery>(query, ErrorCode::TICKET_VALIDATION_FAILED.as_str())
            .map_err(|_| {
                ticket_error(
                    ErrorCode::TICKET_VALIDATION_FAILED,
                    "Facet field must be project or label.",
                )
            })?;
    let facet = match input.field {
        FacetField::Project => Facet::Project,
        FacetField::Label => Facet::Label,
    };
    Ok((facet, input.prefix))
}

async fn handle(
    tickets: &TicketRuntime,
    action: TicketRoute,
    mut request: RouteRequest,
    context: &HttpRouteContext,
) -> RouteResult {
    let principal = require_ticket_principal(context)?;
    let signal = request.cancellation().clone();
    if signal.is_cancelled() {
        return Err(abort_error());
    }
    let ok = StatusCode::OK;
    let reader = async || {
        tickets
            .service()?
            .reader(&signal, || Ok(context.assert_current()?))
            .await
    };
    match action {
        TicketRoute::Bootstrap => {
            let query = query(&request)?;
            validate_ticket_input(|| ticket_record(&query, &[]))?;
            ticket_json(
                &reader()
                    .await?
                    .bootstrap(&derive_ticket_caller(ticket_principal(principal), None)?.authority)
                    .await?,
                ok,
            )
        }
        TicketRoute::List => ticket_json(
            &reader().await?.list(query(&request)?.as_value()).await?,
            ok,
        ),
        TicketRoute::Counts => ticket_json(
            &reader().await?.counts(query(&request)?.as_value()).await?,
            ok,
        ),
        TicketRoute::Detail => {
            let reader = reader().await?;
            let query = query(&request)?;
            ticket_json(
                &reader
                    .read(
                        &query,
                        &derive_ticket_caller(ticket_principal(principal), None)?.authority,
                    )
                    .await?,
                ok,
            )
        }
        TicketRoute::Comments => {
            let reader = reader().await?;
            let query = query(&request)?;
            ticket_json(
                &reader
                    .comments(
                        &query,
                        &derive_ticket_caller(ticket_principal(principal), None)?.authority,
                    )
                    .await?,
                ok,
            )
        }
        TicketRoute::History => ticket_json(
            &reader().await?.history(query(&request)?.as_value()).await?,
            ok,
        ),
        TicketRoute::Facets => {
            let query = query(&request)?;
            let (facet, prefix) = facet_query(&query)?;
            ticket_json(&reader().await?.facets(facet, &prefix).await?, ok)
        }
        TicketRoute::Mutate => {
            let envelope = {
                let raw = read_ticket_body(&mut request).await?;
                mutation_request(&raw)?
            };
            context.assert_workspace_write()?;
            let caller = derive_ticket_caller(
                ticket_principal(principal),
                envelope.from_chat_id.as_deref(),
            )?;
            let status = if matches!(envelope.payload, TicketMutationPayload::Create { .. }) {
                StatusCode::CREATED
            } else {
                ok
            };
            ticket_json(
                &tickets
                    .service()?
                    .execute_http(envelope, caller, &signal, || {
                        context.assert_current()?;
                        Ok(context.track_workspace_write()?)
                    })
                    .await?,
                status,
            )
        }
    }
}

#[cfg(test)]
mod tests;
