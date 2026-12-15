mod page;
#[cfg(test)]
mod route_tests;

pub use page::{SharedPageOptions, create_shared_page_routes};

use std::{borrow::Cow, error::Error, rc::Rc};

use garcon_base::{
    errors::{ErrorInput, js_string},
    event_loop::spawn_started,
};
use garcon_chats::{metadata_store::MetadataIndex, shares::render_share_rows, store::ChatRegistry};
use garcon_contract::{
    chat_id::ChatId,
    error_codes::ErrorCode,
    request_json::RequestJson,
    share_types::{
        RevokeShareResponse, ShareChatResponse, ShareStatusResponse, SharedChatMessagePage,
        SharedChatOrigin,
    },
    strict_json,
    trimmed_string::NonEmptyTrimmedString,
};
use garcon_interface::domain_error::{DomainError, as_domain_error};
use garcon_js::{
    clock::{Clock, to_iso_string},
    is_safe_integer,
    json::as_number,
    string_to_number, trim,
};
use garcon_ledger::{store::TranscriptReadSignal, view_reader::TranscriptViewReader};
use garcon_stores::{
    settings::SettingsStore,
    shares::{SharePublication, ShareSnapshotHeader, ShareStore, SharedChatMessages},
};
use http::{
    HeaderMap, HeaderValue, Method, StatusCode,
    header::{CACHE_CONTROL, CONTENT_TYPE, RETRY_AFTER},
};
use serde::{Deserialize, Deserializer, Serialize, de::Error as _};
use serde_json::Value;
use tokio_util::sync::CancellationToken;
use tokio_util::task::TaskTracker;
use url::Url;

use crate::{
    compose_routes::RouteMap,
    http_route::response,
    http_route_types::{Route, RouteMetadata, RouteResponse, RouteResult, own_detached_route},
    json_route::{json_response, read_json_body},
    rate_limit::{RateLimited, RateLimiter, RateLimits},
    route_error::RouteError,
};

pub const SHARE_PATH: &str = "/api/v1/chats/share";
pub const SHARE_STATUS_PATH: &str = "/api/v1/chats/share/status";
pub const SHARED_SNAPSHOT_PATH: &str = "/api/v1/shared";
const NO_STORE: HeaderValue = HeaderValue::from_static("no-cache, no-store, must-revalidate");
const MAX_SHARED_CHAT_PAGE_SIZE: u64 = 200;

pub struct ShareApiRoutes {
    pub shares: Rc<ShareStore>,
    pub registry: Rc<ChatRegistry>,
    pub settings: Rc<SettingsStore>,
    pub metadata: Rc<MetadataIndex>,
    pub transcripts: Rc<TranscriptViewReader>,
    pub base_path: String,
    pub clock: Rc<dyn Clock>,
    pub limiter: Rc<RateLimiter<ShareClock>>,
    pub writes: TaskTracker,
}

pub struct ShareClock(Rc<dyn Clock>);

impl Clock for ShareClock {
    fn now_ms(&self) -> i64 {
        self.0.now_ms()
    }
}

pub fn shared_chat_limiter(trust_proxy: bool, clock: Rc<dyn Clock>) -> Rc<RateLimiter<ShareClock>> {
    RateLimiter::new(
        RateLimits::new(60_000.0, 60.0, 10_000.0).expect("fixed share limits"),
        trust_proxy,
        ShareClock(clock),
    )
}

fn public_share_route() -> RouteMetadata {
    RouteMetadata {
        no_auth: true,
        response_headers: HeaderMap::from_iter([
            (
                http::HeaderName::from_static("x-robots-tag"),
                HeaderValue::from_static("noindex, nofollow, noarchive"),
            ),
            (
                http::HeaderName::from_static("referrer-policy"),
                HeaderValue::from_static("no-referrer"),
            ),
        ]),
        ..Default::default()
    }
}

pub fn create_share_api_routes(deps: &Rc<ShareApiRoutes>) -> RouteMap<Route> {
    let share = Rc::clone(deps);
    let post = Route::new(Default::default(), move |request, _, context| {
        let deps = Rc::clone(&share);
        async move {
            let signal = request.body().cancellation().clone();
            let body = read_json_body(request).await?;
            let writes = deps.writes.clone();
            context
                .workspace_write(async move {
                    let write = own_detached_route("http.share.write", async move {
                        post_share(&deps, &body, &signal)
                            .await
                            .or_else(|error| route_failure(error).into_response())
                    });
                    spawn_started(writes.track_future(write)).await?
                })
                .await
        }
    })
    .workspace_mutation();
    let share = Rc::clone(deps);
    let delete = Route::new(Default::default(), move |_, url, context| {
        let deps = Rc::clone(&share);
        async move {
            let writes = deps.writes.clone();
            context
                .workspace_write(async move {
                    let write = own_detached_route("http.share.write", async move {
                        delete_share(&deps, &url)
                            .await
                            .or_else(|error| route_failure(error).into_response())
                    });
                    spawn_started(writes.track_future(write)).await?
                })
                .await
        }
    })
    .workspace_mutation();
    let share = Rc::clone(deps);
    let status = Route::new(Default::default(), move |_, url, _| {
        let deps = Rc::clone(&share);
        async move { share_storage_errors(share_status(&deps, &url)) }
    });
    let share = Rc::clone(deps);
    let snapshot = Route::new(public_share_route(), move |request, url, context| {
        let deps = Rc::clone(&share);
        async move {
            if deps
                .limiter
                .check(request.headers(), context.peer_ip())
                .is_err()
            {
                return rate_limited();
            }
            context
                .workspace_write(
                    async move { share_storage_errors(public_snapshot(&deps, &url).await) },
                )
                .await
        }
    })
    .workspace_mutation();
    RouteMap::from([
        (
            SHARE_PATH.into(),
            [(Method::POST, post), (Method::DELETE, delete)].into(),
        ),
        (SHARE_STATUS_PATH.into(), [(Method::GET, status)].into()),
        (
            SHARED_SNAPSHOT_PATH.into(),
            [(Method::GET, snapshot)].into(),
        ),
    ])
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ShareRequest {
    #[serde(deserialize_with = "share_chat_id")]
    chat_id: NonEmptyTrimmedString,
}

fn share_chat_id<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<NonEmptyTrimmedString, D::Error> {
    let value = RequestJson::deserialize(deserializer)?;
    let raw = value.as_value();
    let missing = || D::Error::custom("chatId is required");
    if raw.is_null() || raw == false || as_number(raw) == Some(0.0) {
        return Err(missing());
    }
    NonEmptyTrimmedString::new(js_string(ErrorInput::Json(raw)).into_owned()).ok_or_else(missing)
}

async fn post_share(
    deps: &ShareApiRoutes,
    body: &Value,
    signal: &CancellationToken,
) -> RouteResult {
    if body.is_null() {
        return Err(DomainError::new_validation("Request body must not be null").into());
    }
    let Ok(input) = strict_json::decode::<ShareRequest>(body) else {
        return RouteError::envelope(
            StatusCode::BAD_REQUEST,
            ErrorCode::VALIDATION_FAILED.as_str(),
            "chatId is required",
            false,
        )
        .into_response();
    };
    let chat = input.chat_id.as_str();
    let Some(session) = deps.registry.get_chat(chat) else {
        return RouteError::envelope(
            StatusCode::NOT_FOUND,
            ErrorCode::SESSION_NOT_FOUND.as_str(),
            "Session not found",
            false,
        )
        .into_response();
    };
    let chat_id = ChatId::parse_str(chat)?;
    let entry = deps
        .transcripts
        .with_stored_snapshot(
            chat,
            |capture| async move {
                let name = deps.settings.chat_name(chat);
                let metadata = deps.metadata.get_chat_metadata(&chat_id);
                let title = name
                    .as_deref()
                    .filter(|name| !name.is_empty())
                    .or_else(|| {
                        metadata
                            .as_ref()
                            .map(|m| m.first_message.as_str())
                            .filter(|text| !text.is_empty())
                    })
                    .unwrap_or("Untitled Chat");
                let first = trim(title.split('\n').next().unwrap_or_default());
                let publication = SharePublication {
                    chat_id: chat.into(),
                    title: first.into(),
                    agent_id: session.agent_id,
                    model: session.model,
                    project_path: session.project_path,
                    shared_at: to_iso_string(deps.clock.now_ms())?,
                    origin: Some(SharedChatOrigin {
                        transcript_view_id: capture.transcript_view_id.as_str().into(),
                        last_ordinal: capture.last_ordinal,
                    }),
                    content_start_ordinal: capture.content_start_ordinal,
                };
                deps.shares
                    .publish(
                        &chat_id,
                        publication,
                        render_share_rows(capture.rows),
                        Some(signal),
                    )
                    .await
            },
            Some(TranscriptReadSignal::new(signal)),
        )
        .await?;
    Ok(json_response(
        StatusCode::OK,
        &ShareChatResponse {
            success: true,
            share_url: format!("{}/shared/{}", deps.base_path, entry.share_token),
            share_token: entry.share_token,
        },
    )?)
}

async fn delete_share(deps: &ShareApiRoutes, url: &Url) -> RouteResult {
    let Some(chat) = parameter(url, "chatId").filter(|value| !value.is_empty()) else {
        return required_chat_id().into_response();
    };
    let revoked = deps.shares.revoke_share_by_chat_id(&chat).await?;
    if !revoked {
        return share_not_found().into_response();
    }
    Ok(json_response(
        StatusCode::OK,
        &RevokeShareResponse { success: true },
    )?)
}

fn share_status(deps: &ShareApiRoutes, url: &Url) -> RouteResult {
    let Some(chat) = parameter(url, "chatId").filter(|value| !value.is_empty()) else {
        return required_chat_id().into_response();
    };
    let entry = deps.shares.get_entry_by_chat_id(&chat)?;
    let status = match entry {
        Some(entry) => ShareStatusResponse {
            is_shared: true,
            share_url: Some(format!("{}/shared/{}", deps.base_path, entry.share_token)),
            share_token: Some(entry.share_token),
            shared_at: Some(entry.shared_at),
        },
        None => ShareStatusResponse {
            is_shared: false,
            share_token: None,
            share_url: None,
            shared_at: None,
        },
    };
    Ok(json_response(StatusCode::OK, &status)?)
}

async fn public_snapshot(deps: &ShareApiRoutes, url: &Url) -> RouteResult {
    let token = parameter(url, "token").unwrap_or_default();
    let query = ShareQuery::new(url);
    let select = {
        let query = query.clone();
        move |header: &ShareSnapshotHeader| {
            let page = query.page(header);
            page.start..page.end
        }
    };
    let Some(shared) = deps.shares.get_messages(&token, Some(&select)).await? else {
        return share_not_found().into_response().map(no_store);
    };
    let page = query.page(&shared.header);
    let body = tokio::task::spawn_blocking(move || snapshot_bytes(&shared, &page)).await??;
    let mut reply = no_store(response(StatusCode::OK, Some(body.into())));
    reply.headers_mut().insert(
        CONTENT_TYPE,
        HeaderValue::from_static("application/json;charset=utf-8"),
    );
    Ok(reply)
}

fn snapshot_bytes(
    shared: &SharedChatMessages,
    page: &SharedChatMessagePage,
) -> Result<Vec<u8>, serde_json::Error> {
    #[derive(Serialize)]
    #[serde(rename_all = "camelCase")]
    struct SnapshotFields<'a> {
        share_token: &'a str,
        title: &'a str,
        agent_id: &'a str,
        model: &'a str,
        shared_at: &'a str,
        #[serde(skip_serializing_if = "Option::is_none")]
        frozen_message_count: Option<u64>,
    }
    let header = &shared.header;
    let entry = &header.entry;
    let mut bytes = b"{\"snapshot\":".to_vec();
    serde_json::to_writer(
        &mut bytes,
        &SnapshotFields {
            share_token: &entry.share_token,
            title: &entry.title,
            agent_id: &entry.agent_id,
            model: &entry.model,
            shared_at: &entry.shared_at,
            frozen_message_count: header.frozen_message_count,
        },
    )?;
    bytes.pop();
    bytes.extend_from_slice(b",\"messages\":[");
    for (i, row) in shared.messages.iter().enumerate() {
        if i != 0 {
            bytes.push(b',');
        }
        bytes.extend_from_slice(row.as_bytes());
    }
    bytes.extend_from_slice(b"]},\"page\":");
    garcon_js::json::to_writer(&mut bytes, page)?;
    bytes.push(b'}');
    Ok(bytes)
}

fn route_failure(error: Box<dyn Error>) -> RouteError {
    RouteError::reported(error)
}

fn share_storage_errors(result: RouteResult) -> RouteResult {
    match result {
        Err(error) if as_domain_error(error.as_ref()).is_some() => {
            route_failure(error).into_response().map(no_store)
        }
        other => other,
    }
}

fn rate_limited() -> RouteResult {
    let mut reply = RateLimited.refusal().into_response().map(no_store)?;
    reply
        .headers_mut()
        .insert(RETRY_AFTER, HeaderValue::from_static("60"));
    Ok(reply)
}

fn no_store(mut reply: RouteResponse) -> RouteResponse {
    reply.headers_mut().insert(CACHE_CONTROL, NO_STORE);
    reply
}

fn required_chat_id() -> RouteError {
    RouteError::envelope(
        StatusCode::BAD_REQUEST,
        ErrorCode::VALIDATION_FAILED.as_str(),
        "chatId query parameter is required",
        false,
    )
}

fn share_not_found() -> RouteError {
    RouteError::envelope(
        StatusCode::NOT_FOUND,
        ErrorCode::SHARE_NOT_FOUND.as_str(),
        "Share not found",
        false,
    )
}

fn parameter<'a>(url: &'a Url, name: &str) -> Option<Cow<'a, str>> {
    url.query_pairs()
        .find_map(|(key, value)| (key == name).then_some(value))
}

#[derive(Clone)]
struct ShareQuery {
    before: Option<String>,
    version: Option<String>,
    limit: Option<String>,
}

impl ShareQuery {
    fn new(url: &Url) -> Self {
        let param = |name| parameter(url, name).map(Cow::into_owned);
        Self {
            before: param("before"),
            version: param("version"),
            limit: param("limit"),
        }
    }

    fn page(&self, header: &ShareSnapshotHeader) -> SharedChatMessagePage {
        let total = header.message_count;
        let reset = self.before.is_some()
            && self
                .version
                .as_ref()
                .is_some_and(|version| version != &header.entry.shared_at);
        let end = if reset {
            total
        } else {
            self.before
                .as_deref()
                .and_then(decimal)
                .filter(|&n| is_safe_integer(n))
                .map_or(total, |n| (n as u64).min(total))
        };
        let limit = self.limit.as_deref().map_or(total, |text| {
            decimal(text).map_or(MAX_SHARED_CHAT_PAGE_SIZE, |n| {
                (n as u64).clamp(1, MAX_SHARED_CHAT_PAGE_SIZE)
            })
        });
        let start = end.saturating_sub(limit);
        SharedChatMessagePage {
            snapshot_version: header.entry.shared_at.clone(),
            total_messages: total,
            start,
            end,
            next_before: (start > 0).then_some(start),
            reset: reset.then_some(true),
        }
    }
}

fn decimal(text: &str) -> Option<f64> {
    (!text.is_empty() && text.bytes().all(|ch| ch.is_ascii_digit())).then(|| string_to_number(text))
}

#[cfg(test)]
mod tests {
    use super::*;
    use garcon_stores::shares::ShareIndexEntry;

    fn header() -> ShareSnapshotHeader {
        ShareSnapshotHeader {
            entry: ShareIndexEntry {
                share_token: "opaque-token".into(),
                chat_id: "private-chat".into(),
                title: "Synthetic title".into(),
                agent_id: "fixture".into(),
                model: "test-model".into(),
                project_path: "/private/path".into(),
                shared_at: "version-2".into(),
            },
            origin: Some(SharedChatOrigin {
                transcript_view_id: "private-view".into(),
                last_ordinal: 301,
            }),
            message_count: 300,
            frozen_message_count: Some(3),
        }
    }

    fn page(query: &str) -> SharedChatMessagePage {
        ShareQuery::new(
            &Url::parse(&format!("http://localhost{SHARED_SNAPSHOT_PATH}?{query}")).unwrap(),
        )
        .page(&header())
    }

    #[test]
    fn pages_in_stored_message_offsets_and_resets_only_versioned_cursors() {
        for (query, start, end, reset) in [
            ("", 0, 300, None),
            ("before=0&limit=1", 0, 0, None),
            ("before=0003&limit=0", 2, 3, None),
            ("before=+3&limit=+1", 100, 300, None),
            ("before=9007199254740992&limit=5", 295, 300, None),
            ("before=7&limit=2&version=version-2", 5, 7, None),
            ("before=7&limit=2&version=old", 298, 300, Some(true)),
            ("before=&limit=2&version=old", 298, 300, Some(true)),
            ("limit=2&version=old", 298, 300, None),
            ("before=4&before=5&limit=2", 2, 4, None),
        ] {
            let page = page(query);
            assert_eq!(
                (page.start, page.end, page.reset),
                (start, end, reset),
                "{query}"
            );
            assert_eq!(page.next_before, (start > 0).then_some(start));
        }
    }

    #[test]
    fn writes_only_public_fields_and_keeps_stored_message_bytes() {
        let page = page("before=2&limit=1");
        let shared = SharedChatMessages {
            header: header(),
            messages: vec![r#"{"type":"text","content":"row","at":"time","n":1e+21}"#.into()],
        };
        assert_eq!(
            String::from_utf8(snapshot_bytes(&shared, &page).unwrap()).unwrap(),
            concat!(
                r#"{"snapshot":{"shareToken":"opaque-token","title":"Synthetic title","agentId":"fixture","model":"test-model","sharedAt":"version-2","frozenMessageCount":3,"#,
                r#""messages":[{"type":"text","content":"row","at":"time","n":1e+21}]},"#,
                r#""page":{"snapshotVersion":"version-2","totalMessages":300,"start":1,"end":2,"nextBefore":1}}"#,
            ),
        );
    }
}
