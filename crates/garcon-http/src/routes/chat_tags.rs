use std::{error::Error, rc::Rc};

use garcon_base::chat_board_error::as_chat_board_error;
use garcon_base::domain_error::AssertAuthority;
use garcon_chats::chat_tag_mutation_service::ChatTagMutationService;
use garcon_contract::{
    chat_boards::{ChatBoardCatalog, ChatBoardColumnId, ChatBoardId, ChatBoardUuid},
    chat_tag_mutations::{
        ApplyChatTagDeltaRequest, CHAT_TAG_ERROR_CODES, ChatTagTransitionTarget,
        ReplaceChatTagsRequest, TransitionChatTagsRequest,
    },
    chat_tags_contracts::SetChatTagsRequest,
    js_safe_u64::JsSafeU64,
    tags::NormalizedTags,
    trimmed_string::NonEmptyTrimmedString,
};
use garcon_js::{OptionalNullable, trim};
use http::{Method, StatusCode};
use serde::{Deserialize, Serialize};

use crate::{
    compose_routes::RouteMap,
    http_route::route_error,
    http_route_types::{Route, RouteResponse, RouteResult},
    json_route::{json_response, read_json_request, unknown_error_response},
    listener::HttpRequest,
};

#[derive(Clone, Copy)]
enum Mutation {
    Set,
    Replace,
    Delta,
    Transition,
}

pub fn create_chat_tag_routes(service: &Rc<ChatTagMutationService>) -> RouteMap<Route> {
    let recovery = {
        let service = service.clone();
        Route::new(Default::default(), move |_, url, context| {
            let service = service.clone();
            async move {
                let mut id = None;
                for (key, value) in url.query_pairs() {
                    if key != "chatId" {
                        return Ok(validation_error("chatId is required"));
                    }
                    id.get_or_insert(value);
                }
                let Some(id) = id else {
                    return Ok(validation_error("chatId is required"));
                };
                let id = trim(&id);
                if id.is_empty() {
                    return Ok(validation_error("chatId is required"));
                }
                let id = id.to_owned();
                let authority = context.executor_authority();
                context
                    .workspace_write(async move {
                        reply(service.recover_with_authority(&id, authority).await)
                    })
                    .await
            }
        })
        .workspace_mutation()
    };
    let mutation = |kind| {
        let service = service.clone();
        mutation_route(kind, async move |mutation, authority| match mutation {
            TagWrite::Set(input) => reply(service.set_with_authority(input, authority).await),
            TagWrite::Replace(input) => reply(service.replace(input).await),
            TagWrite::Delta(input) => reply(service.apply_delta(input).await),
            TagWrite::Transition(input) => reply(service.transition(input).await),
        })
    };
    RouteMap::from([
        (
            "/api/v1/chats/tags".into(),
            [
                (Method::PUT, mutation(Mutation::Set)),
                (Method::GET, recovery),
                (Method::PATCH, mutation(Mutation::Replace)),
            ]
            .into(),
        ),
        (
            "/api/v1/chats/tags/delta".into(),
            [(Method::PATCH, mutation(Mutation::Delta))].into(),
        ),
        (
            "/api/v1/chats/tag-transition".into(),
            [(Method::POST, mutation(Mutation::Transition))].into(),
        ),
    ])
}

enum TagWrite {
    Set(SetChatTagsRequest),
    Replace(ReplaceChatTagsRequest),
    Delta(ApplyChatTagDeltaRequest),
    Transition(TransitionChatTagsRequest),
}

fn mutation_route(
    kind: Mutation,
    mutate: impl AsyncFn(TagWrite, Option<AssertAuthority>) -> RouteResult + 'static,
) -> Route {
    let mutate = Rc::new(mutate);
    Route::new(Default::default(), move |request, _, context| {
        let mutate = mutate.clone();
        async move {
            match TagWrite::read(kind, request).await? {
                Ok(input) => {
                    let authority = context.executor_authority();
                    context
                        .workspace_write(async move { mutate(input, authority).await })
                        .await
                }
                Err(message) => Ok(validation_error(message)),
            }
        }
    })
    .workspace_mutation()
}

impl TagWrite {
    async fn read(
        kind: Mutation,
        request: HttpRequest,
    ) -> Result<Result<Self, &'static str>, Box<dyn Error>> {
        let code = CHAT_TAG_ERROR_CODES.validation_failed;
        Ok(match kind {
            Mutation::Set => {
                let body: SetTagsBody = read_json_request(request, code).await?;
                Ok(Self::Set(SetChatTagsRequest {
                    chat_id: body.chat_id.into_string(),
                    tags: body.tags.into_vec(),
                }))
            }
            Mutation::Replace => {
                let body: ReplaceTagsBody = read_json_request(request, code).await?;
                Ok(Self::Replace(ReplaceChatTagsRequest {
                    chat_id: body.chat_id.into_string(),
                    expected_tags: body.expected_tags.into_vec(),
                    tags: body.tags.into_vec(),
                }))
            }
            Mutation::Delta => read_json_request::<DeltaTagsBody>(request, code)
                .await?
                .try_into()
                .map(Self::Delta),
            Mutation::Transition => read_json_request::<TransitionBody>(request, code)
                .await?
                .try_into()
                .map(Self::Transition),
        })
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct SetTagsBody {
    chat_id: NonEmptyTrimmedString,
    tags: NormalizedTags,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ReplaceTagsBody {
    chat_id: NonEmptyTrimmedString,
    expected_tags: NormalizedTags,
    tags: NormalizedTags,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct DeltaTagsBody {
    chat_id: NonEmptyTrimmedString,
    #[serde(default = "absent")]
    add_tags: OptionalNullable<NormalizedTags>,
    #[serde(default = "absent")]
    remove_tags: OptionalNullable<NormalizedTags>,
}

impl TryFrom<DeltaTagsBody> for ApplyChatTagDeltaRequest {
    type Error = &'static str;

    fn try_from(body: DeltaTagsBody) -> Result<Self, Self::Error> {
        let add_tags = present_tags(body.add_tags).ok_or("addTags must be a tag list")?;
        let remove_tags = present_tags(body.remove_tags).ok_or("removeTags must be a tag list")?;
        if add_tags.as_ref().is_none_or(Vec::is_empty)
            && remove_tags.as_ref().is_none_or(Vec::is_empty)
        {
            return Err("chatId and at least one tag change are required");
        }
        Ok(Self {
            chat_id: body.chat_id.into_string(),
            add_tags,
            remove_tags,
        })
    }
}

fn absent<T>() -> OptionalNullable<T> {
    OptionalNullable::ABSENT
}

fn present_tags(tags: OptionalNullable<NormalizedTags>) -> Option<Option<Vec<String>>> {
    match tags.as_option() {
        Some(tags) => Some(Some(tags.clone().into_vec())),
        None if tags.is_null() => None,
        None => Some(None),
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct TransitionBody {
    chat_id: NonEmptyTrimmedString,
    board_id: ChatBoardUuid,
    source_column_id: ChatBoardUuid,
    target: TransitionTargetBody,
    expected_catalog_revision: JsSafeU64,
    expected_tags: NormalizedTags,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct TransitionTargetBody {
    kind: TransitionTargetKind,
    #[serde(default = "absent")]
    column_id: OptionalNullable<ChatBoardUuid>,
    #[serde(default = "absent")]
    selected_target_tags: OptionalNullable<NormalizedTags>,
}

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum TransitionTargetKind {
    None,
    Column,
}

impl TryFrom<TransitionBody> for TransitionChatTagsRequest {
    type Error = &'static str;

    fn try_from(body: TransitionBody) -> Result<Self, Self::Error> {
        let TransitionTargetBody {
            kind,
            column_id,
            selected_target_tags,
        } = body.target;
        let target = match kind {
            TransitionTargetKind::None => {
                if !column_id.is_absent() || !selected_target_tags.is_absent() {
                    return Err("A none target takes no columnId or selectedTargetTags");
                }
                ChatTagTransitionTarget::None
            }
            TransitionTargetKind::Column => ChatTagTransitionTarget::Column {
                column_id: column_id
                    .as_option()
                    .cloned()
                    .map(ChatBoardColumnId::from)
                    .ok_or("A column target requires columnId")?,
                selected_target_tags: present_tags(selected_target_tags)
                    .ok_or("selectedTargetTags must be a tag list")?,
            },
        };
        Ok(Self {
            chat_id: body.chat_id.into_string(),
            board_id: ChatBoardId::from(body.board_id),
            source_column_id: ChatBoardColumnId::from(body.source_column_id),
            target,
            expected_catalog_revision: body.expected_catalog_revision.get(),
            expected_tags: body.expected_tags.into_vec(),
        })
    }
}

fn validation_error(message: &'static str) -> RouteResponse {
    route_error(
        message,
        StatusCode::BAD_REQUEST,
        Some(CHAT_TAG_ERROR_CODES.validation_failed),
        Some(false),
    )
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct TagError<'a> {
    success: bool,
    error: &'a str,
    error_code: &'a str,
    retryable: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    current_tags: Option<&'a [String]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    catalog: Option<&'a ChatBoardCatalog>,
    #[serde(skip_serializing_if = "Option::is_none")]
    recovery_required: Option<bool>,
}

fn reply(result: Result<impl Serialize, Box<dyn Error>>) -> RouteResult {
    let error = match result {
        Ok(value) => return Ok(json_response(StatusCode::OK, &value)?),
        Err(error) => error,
    };
    if let Some(error) = as_chat_board_error(error.as_ref()) {
        return Ok(json_response(
            StatusCode::from_u16(error.status)?,
            &TagError {
                success: false,
                error: &error.message,
                error_code: &error.code,
                retryable: error.retryable,
                current_tags: error.current_tags.as_deref(),
                catalog: error.catalog.as_ref(),
                recovery_required: (error.code == CHAT_TAG_ERROR_CODES.save_unknown)
                    .then_some(true),
            },
        )?);
    }
    unknown_error_response(error.as_ref())
}

#[cfg(test)]
mod tests;
