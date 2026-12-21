use std::{error::Error, rc::Rc};

use garcon_chats::chat_tag_mutation_service::ChatTagMutationService;
use garcon_contract::{
    chat_boards::{ChatBoardColumnId, ChatBoardId, ChatBoardUuid},
    chat_tag_mutations::{
        ApplyChatTagDeltaRequest, CHAT_TAG_ERROR_CODES, ChatTagTransitionTarget,
        ReplaceChatTagsRequest, TransitionChatTagsRequest,
    },
    chat_tags_contracts::SetChatTagsRequest,
    js_safe_u64::JsSafeU64,
    tags::NormalizedTags,
    trimmed_string::NonEmptyTrimmedString,
};
use garcon_interface::domain_error::AssertAuthority;
use garcon_js::{OptionalNullable, trim};
use garcon_stores::chat_boards::errors::as_chat_board_error;
use http::{Method, StatusCode};
use serde::{Deserialize, Serialize};

use crate::{
    compose_routes::RouteMap,
    http_route_types::{Route, RouteResult},
    json_route::json_response,
    route_error::{Envelope, RouteError},
    route_request::RouteRequest,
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
        Route::shared(Default::default(), move |request, context| {
            let service = service.clone();
            async move {
                let mut id = None;
                for (key, value) in request.query_pairs() {
                    if key != "chatId" {
                        return validation_error("chatId is required").into_response();
                    }
                    id.get_or_insert(value);
                }
                let Some(id) = id else {
                    return validation_error("chatId is required").into_response();
                };
                let id = trim(&id);
                if id.is_empty() {
                    return validation_error("chatId is required").into_response();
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
    Route::shared(Default::default(), move |mut request, context| {
        let mutate = mutate.clone();
        async move {
            match TagWrite::read(kind, &mut request).await? {
                Ok(input) => {
                    let authority = context.executor_authority();
                    context
                        .workspace_write(async move { mutate(input, authority).await })
                        .await
                }
                Err(message) => validation_error(message).into_response(),
            }
        }
    })
    .workspace_mutation()
}

impl TagWrite {
    async fn read(
        kind: Mutation,
        request: &mut RouteRequest,
    ) -> Result<Result<Self, &'static str>, Box<dyn Error>> {
        let code = CHAT_TAG_ERROR_CODES.validation_failed;
        Ok(match kind {
            Mutation::Set => {
                let body: SetTagsBody = request.read_json_request(code).await?;
                Ok(Self::Set(SetChatTagsRequest {
                    chat_id: body.chat_id.into_string(),
                    tags: body.tags.into_vec(),
                }))
            }
            Mutation::Replace => {
                let body: ReplaceTagsBody = request.read_json_request(code).await?;
                Ok(Self::Replace(ReplaceChatTagsRequest {
                    chat_id: body.chat_id.into_string(),
                    expected_tags: body.expected_tags.into_vec(),
                    tags: body.tags.into_vec(),
                }))
            }
            Mutation::Delta => request
                .read_json_request::<DeltaTagsBody>(code)
                .await?
                .try_into()
                .map(Self::Delta),
            Mutation::Transition => request
                .read_json_request::<TransitionBody>(code)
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

fn validation_error(message: &'static str) -> RouteError {
    RouteError::envelope(
        StatusCode::BAD_REQUEST,
        CHAT_TAG_ERROR_CODES.validation_failed,
        message,
        false,
    )
}

fn route_failure(error: Box<dyn Error>) -> RouteResult {
    let Some(tag) = as_chat_board_error(error.as_ref()) else {
        return RouteError::reported(error).into_response();
    };
    let recovery_required = (tag.code == CHAT_TAG_ERROR_CODES.save_unknown).then_some(true);
    let envelope = Envelope::new(
        StatusCode::from_u16(tag.status)?,
        tag.code.clone(),
        tag.message.clone(),
        tag.retryable,
    )
    .with_field("currentTags", tag.current_tags.as_deref())?
    .with_field("catalog", tag.catalog.as_ref())?
    .with_field("recoveryRequired", recovery_required.as_ref())?;
    RouteError::from(envelope).into_response()
}

fn reply(result: Result<impl Serialize, Box<dyn Error>>) -> RouteResult {
    match result {
        Ok(value) => Ok(json_response(StatusCode::OK, &value)?),
        Err(error) => route_failure(error),
    }
}

#[cfg(test)]
mod tests;
