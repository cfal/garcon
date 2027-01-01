use std::{collections::BTreeMap, error::Error, rc::Rc};

use garcon_contract::{
    js_safe_u64::JsSafeU64,
    preamble_data::{ClearPreambleDataRequest, ReadPreambleDataRequest, SetPreambleDataRequest},
    preambles::{PreambleErrorCode, PreambleUuid, PreamblesMutationResponse, PreamblesSnapshot},
    request_json::RequestJson,
    script_library::{Library, MAX_LIBRARY_BYTES},
};
use garcon_stores::preambles::{
    errors::{PreambleDomainError, preamble_refusal},
    preview_library,
    service::PreambleService,
    store::{
        PreambleStore,
        data::{DataChange, changed, parse_value, write_uncertain},
        find_reference,
    },
};
use http::{Method, StatusCode};
use http_body_util::{LengthLimitError, Limited};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{
    compose_routes::RouteMap,
    http_route_types::{Route, RouteMetadata, RouteResult},
    json_route::{json_response, read_json_request},
    listener::HttpRequest,
    route_error::RouteError,
};

fn library_row(entry: &garcon_contract::preambles::Preamble, list: bool) -> Value {
    let field = |text: &str| {
        if list {
            text.chars().take(200).collect::<String>()
        } else {
            text.to_owned()
        }
    };
    let def = &entry.definition;
    let mut row = json!({
        "id":entry.id,"title":def.title,"alias":def.snippet_short_name,
        "automatic":def.enabled,"scope":def.scope,"agentIds":def.agent_ids,
        "tagFilter":def.tag_filter,"builtIn":entry.built_in
    });
    if let Some(error) = def.script_error().or(def.text_error.as_deref()) {
        row["error"] = json!(error);
    }
    if entry.is_script() {
        let library = def.script.as_ref().and_then(|source| source.library().ok());
        row["groups"] = json!(
            library
                .into_iter()
                .flat_map(|lib| lib.groups.keys())
                .collect::<Vec<_>>()
        );
        row["about"] = json!(field(
            library
                .and_then(|lib| lib.description.as_deref())
                .unwrap_or_default()
        ));
    } else {
        row["defaultArguments"] = json!(def.default_arguments.as_deref().map(field));
        row["about"] = json!(field(
            def.content.trim_start().lines().next().unwrap_or_default()
        ));
    }
    row
}

pub fn create_preamble_routes(store: &Rc<PreambleStore>) -> RouteMap<Route> {
    let store = store.clone();
    let get = Route::shared(RouteMetadata::default(), move |request, _| {
        let store = store.clone();
        async move {
            let catalog = store.snapshot();
            let Some((key, name)) = request.query_pairs().next() else {
                if let Some(reason) = store.read_only_reason() {
                    let mut value = json!(catalog);
                    value["readOnlyReason"] = reason.into();
                    return Ok(json_response(StatusCode::OK, &value)?);
                }
                return Ok(json_response(StatusCode::OK, &catalog)?);
            };
            let value = match (key.as_ref(), name.as_ref()) {
                ("view", resource @ ("scripts" | "prompts")) => {
                    let mut items = catalog
                        .preambles
                        .iter()
                        .filter(|entry| entry.is_script() == (resource == "scripts"))
                        .collect::<Vec<_>>();
                    items.sort_by_key(|entry| entry.built_in);
                    let rows = items
                        .into_iter()
                        .map(|entry| library_row(entry, true))
                        .collect::<Vec<_>>();
                    json!({"revision":catalog.revision,(resource):rows})
                }
                ("id", name) => {
                    let Some(entry) = find_reference(&catalog.preambles, name) else {
                        return route_failure(PreambleDomainError::unknown_reference(name).into())
                            .into_response();
                    };
                    let mut row = library_row(entry, false);
                    row["revision"] = json!(catalog.revision);
                    row["createdAt"] = json!(entry.created_at);
                    row["updatedAt"] = json!(entry.updated_at);
                    row["content"] = json!(entry.definition.content);
                    if let Some(script) = &entry.definition.script {
                        row["script"] = json!(script);
                    }
                    row
                }
                _ => return Ok(json_response(StatusCode::OK, &catalog)?),
            };
            Ok(json_response(StatusCode::OK, &value)?)
        }
    });
    let preview = Route::new(
        RouteMetadata {
            no_store: true,
            ..Default::default()
        },
        |request, _, _| preview(request),
    );
    RouteMap::from([
        ("/api/v1/preambles".into(), [(Method::GET, get)].into()),
        (
            "/api/v1/preambles/preview".into(),
            [(Method::POST, preview)].into(),
        ),
    ])
}

pub fn create_preamble_expansion_routes(
    service: &Rc<PreambleService>,
    get_chat: impl Fn(&str) -> Option<(String, garcon_js::OptionalNullable<String>)> + 'static,
) -> RouteMap<Route> {
    let service = service.clone();
    let get_chat = Rc::new(get_chat);
    let expand = Route::shared(
        RouteMetadata {
            no_store: true,
            ..Default::default()
        },
        move |mut request, context| {
            let service = service.clone();
            let get_chat = get_chat.clone();
            async move {
                let input = request.read_json_body().await?;
                match service
                    .expand(input, context.forwarded_cli_origin(), get_chat.as_ref())
                    .await
                {
                    Ok(response) => Ok(json_response(StatusCode::OK, &response)?),
                    Err(error) => route_failure(error.into()).into_response(),
                }
            }
        },
    );
    RouteMap::from([(
        "/api/v1/preambles/expand".into(),
        [(Method::POST, expand)].into(),
    )])
}

const PREVIEW_BODY_MAX_BYTES: usize = 6 * MAX_LIBRARY_BYTES + 1024;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct PreviewRequest {
    script: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct PreviewResponse<'a> {
    name: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    description: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    version: Option<&'a str>,
    groups: BTreeMap<&'a str, PreviewGroup<'a>>,
}

#[derive(Serialize)]
struct PreviewGroup<'a> {
    guidance: &'a str,
    signatures: &'a [String],
    exports: &'a [String],
}

impl<'a> From<&'a Library> for PreviewResponse<'a> {
    fn from(library: &'a Library) -> Self {
        Self {
            name: &library.name,
            description: library.description.as_deref(),
            version: library.version.as_deref(),
            groups: library
                .groups
                .iter()
                .map(|(id, group)| {
                    (
                        id.as_str(),
                        PreviewGroup {
                            guidance: &group.guidance,
                            signatures: &group.signatures,
                            exports: &group.exports,
                        },
                    )
                })
                .collect(),
        }
    }
}

async fn preview(request: HttpRequest) -> RouteResult {
    let code = PreambleErrorCode::VALIDATION_FAILED.as_str();
    let request = request.map(|body| Limited::new(body, PREVIEW_BODY_MAX_BYTES));
    let input: PreviewRequest = match read_json_request(request, code).await {
        Ok(input) => input,
        Err(error) if error.is::<LengthLimitError>() => {
            return RouteError::envelope(
                StatusCode::PAYLOAD_TOO_LARGE,
                code,
                "Preamble preview request too large",
                false,
            )
            .into_response();
        }
        Err(error) => return Err(error),
    };
    let library = match preview_library(&input.script) {
        Ok(library) => library,
        Err(error) => return route_failure(error.into()).into_response(),
    };
    Ok(json_response(
        StatusCode::OK,
        &PreviewResponse::from(&library),
    )?)
}

fn data_route<T: serde::de::DeserializeOwned + 'static>(
    service: &PreambleService,
    action: fn(T) -> garcon_stores::error::StoreResult<(String, DataChange)>,
) -> Route {
    let store = service.store.clone();
    Route::new(Default::default(), move |request, _, _| {
        let store = store.clone();
        async move {
            let code = PreambleErrorCode::VALIDATION_FAILED.as_str();
            let input = read_json_request(request, code).await?;
            let (id, change) = match action(input) {
                Ok(request) => request,
                Err(error) => return route_failure(error.into()).into_response(),
            };
            match store.preamble_data(id, change).await {
                Ok(response) => Ok(json_response(StatusCode::OK, &response)?),
                Err(error) if write_uncertain(&error) => {
                    route_failure(changed("The data may have been saved. Read it again.").into())
                        .into_response()
                }
                Err(error) => route_failure(error.into()).into_response(),
            }
        }
    })
}

fn mutation_route<T: serde::de::DeserializeOwned + 'static>(
    preambles: &Rc<PreambleService>,
    status: StatusCode,
    action: impl AsyncFn(
        &Rc<PreambleService>,
        T,
    ) -> garcon_stores::error::StoreResult<PreamblesSnapshot>
    + Copy
    + 'static,
) -> Route {
    let preambles = preambles.clone();
    Route::new(Default::default(), move |request, _, _| {
        let preambles = preambles.clone();
        async move {
            let code = PreambleErrorCode::VALIDATION_FAILED.as_str();
            let input = read_json_request(request, code).await?;
            match action(&preambles, input).await {
                Ok(snapshot) => Ok(json_response(
                    status,
                    &PreamblesMutationResponse {
                        success: true,
                        snapshot,
                    },
                )?),
                Err(error) => route_failure(error.into()).into_response(),
            }
        }
    })
    .workspace_mutation()
}

pub fn create_preamble_mutation_routes(preambles: &Rc<PreambleService>) -> RouteMap<Route> {
    RouteMap::from([
        (
            "/api/v1/preambles/data".into(),
            [
                (
                    Method::POST,
                    data_route(preambles, |input: ReadPreambleDataRequest| {
                        Ok((input.id.into_string(), DataChange::Read))
                    }),
                ),
                (
                    Method::PUT,
                    data_route(preambles, |input: SetPreambleDataRequest| {
                        Ok((
                            input.id.into_string(),
                            DataChange::Write {
                                key: input.key,
                                expected: input.expected.map(parse_value).transpose()?,
                                value: input.value.map(parse_value).transpose()?,
                                chat_id: None,
                            },
                        ))
                    })
                    .workspace_mutation(),
                ),
                (
                    Method::DELETE,
                    data_route(preambles, |input: ClearPreambleDataRequest| {
                        Ok((
                            input.id.into_string(),
                            DataChange::Clear(input.expected_revision),
                        ))
                    })
                    .workspace_mutation(),
                ),
            ]
            .into(),
        ),
        (
            "/api/v1/preambles".into(),
            [
                (
                    Method::POST,
                    mutation_route(
                        preambles,
                        StatusCode::CREATED,
                        async |service, body: CreatePreambleBody| {
                            service
                                .create(body.expected_revision.get(), body.preamble.as_value())
                                .await
                        },
                    ),
                ),
                (
                    Method::PUT,
                    mutation_route(
                        preambles,
                        StatusCode::OK,
                        async |service, body: UpdatePreambleBody| {
                            service
                                .update(
                                    body.expected_revision.get(),
                                    &Value::String(body.id.into_string()),
                                    body.preamble.as_value(),
                                )
                                .await
                        },
                    ),
                ),
                (
                    Method::DELETE,
                    mutation_route(
                        preambles,
                        StatusCode::OK,
                        async |service, body: RemovePreambleBody| {
                            service
                                .remove(
                                    body.expected_revision.get(),
                                    &Value::String(body.id.into_string()),
                                )
                                .await
                        },
                    ),
                ),
            ]
            .into(),
        ),
        (
            "/api/v1/preambles/restore".into(),
            [(
                Method::POST,
                mutation_route(
                    preambles,
                    StatusCode::OK,
                    async |service, body: RestorePreamblesBody| {
                        service
                            .restore(body.expected_revision.get(), body.ids)
                            .await
                    },
                ),
            )]
            .into(),
        ),
        (
            "/api/v1/preambles/reorder".into(),
            [(
                Method::PUT,
                mutation_route(
                    preambles,
                    StatusCode::OK,
                    async |service, body: ReorderPreamblesBody| {
                        service
                            .reorder(
                                body.expected_revision.get(),
                                &serde_json::to_value(body.ordered_preamble_ids)?,
                            )
                            .await
                    },
                ),
            )]
            .into(),
        ),
    ])
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct CreatePreambleBody {
    expected_revision: JsSafeU64,
    preamble: RequestJson,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct UpdatePreambleBody {
    expected_revision: JsSafeU64,
    id: PreambleUuid,
    preamble: RequestJson,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct RemovePreambleBody {
    expected_revision: JsSafeU64,
    id: PreambleUuid,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct RestorePreamblesBody {
    expected_revision: JsSafeU64,
    ids: Vec<PreambleUuid>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ReorderPreamblesBody {
    expected_revision: JsSafeU64,
    ordered_preamble_ids: Vec<PreambleUuid>,
}

fn route_failure(error: Box<dyn Error>) -> RouteError {
    if let Some(refusal) = preamble_refusal(error.as_ref()) {
        return RouteError::refusal(refusal);
    }
    RouteError::reported(error)
}

#[cfg(test)]
mod tests;
