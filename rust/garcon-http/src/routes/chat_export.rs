//! Authenticated ordinary transcript export.

use std::rc::Rc;

use garcon_base::{
    domain_error::DomainError, errors::ErrorInput, http_error::json_error_from_unknown,
};
use garcon_chats::transcript_export::{TranscriptExportRequest, TranscriptExportService};
use garcon_contract::{
    chat_export_contracts::{
        TranscriptExportFormat, canonical_transcript_export_categories,
        is_transcript_export_category, is_transcript_export_format,
    },
    chat_id::parse_chat_id,
};
use http::{
    HeaderValue, Method, StatusCode,
    header::{CACHE_CONTROL, CONTENT_TYPE},
};
use serde_json::Value;
use url::Url;

use crate::{compose_routes::RouteMap, http_route::response, http_route_types::Route};

pub const CHAT_EXPORT_PATH: &str = "/api/v1/chats/export";

pub fn create_chat_export_routes(service: &Rc<TranscriptExportService>) -> RouteMap<Route> {
    let service = Rc::clone(service);
    let get = Route::new(Default::default(), move |request, url, _| {
        let service = Rc::clone(&service);
        async move {
            let result = async {
                let query = export_query(&url)?;
                service.export(query, request.body().cancellation()).await
            }
            .await;
            let mut reply = match result {
                Ok(body) => {
                    let mut reply = response(StatusCode::OK, Some(body.into()));
                    reply.headers_mut().insert(
                        CONTENT_TYPE,
                        HeaderValue::from_static("application/json;charset=utf-8"),
                    );
                    reply
                }
                Err(error) => {
                    json_error_from_unknown(ErrorInput::Error(error.as_ref()), None, None, None)?
                        .map(Some)
                }
            };
            reply
                .headers_mut()
                .insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
            Ok(reply)
        }
    });
    RouteMap::from([(CHAT_EXPORT_PATH.into(), [(Method::GET, get)].into())])
}

fn export_query(url: &Url) -> Result<TranscriptExportRequest, DomainError> {
    let mut ids = url
        .query_pairs()
        .filter_map(|(key, value)| (key == "chatId").then_some(value));
    let raw_id = ids
        .next()
        .filter(|id| !id.is_empty())
        .filter(|_| ids.next().is_none())
        .ok_or_else(|| {
            DomainError::new_validation("chatId query parameter is required exactly once")
        })?;
    let mut formats = url
        .query_pairs()
        .filter_map(|(key, value)| (key == "format").then_some(value));
    let raw_format = formats.next();
    if formats.next().is_some() {
        return Err(DomainError::new_validation(
            "format query parameter must be provided at most once",
        ));
    }
    let format = raw_format
        .map(|value| {
            is_transcript_export_format(&Value::String(value.into_owned()))
                .ok_or_else(|| DomainError::new_validation("format must be markdown or xml"))
        })
        .transpose()?
        .unwrap_or(TranscriptExportFormat::Markdown);
    let exclusions = url.query_pairs().filter_map(|(key, value)| (key == "exclude").then_some(value)).map(|value| {
        is_transcript_export_category(&Value::String(value.into_owned())).ok_or_else(|| DomainError::new_validation("exclude must be one of: tool-calls, tool-results, reasoning, permissions, diagnostics, handoffs"))
    }).collect::<Result<Vec<_>, _>>()?;
    let chat_id = parse_chat_id(&Value::String(raw_id.into_owned()))
        .map_err(|e| DomainError::new_validation(e.to_string()))?;
    Ok(TranscriptExportRequest {
        chat_id,
        format,
        exclusions: canonical_transcript_export_categories(exclusions),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use garcon_contract::chat_export_contracts::TranscriptExportCategory;

    fn query(query: &str) -> Result<TranscriptExportRequest, DomainError> {
        export_query(&Url::parse(&format!("http://localhost{CHAT_EXPORT_PATH}?{query}")).unwrap())
    }

    #[test]
    fn validates_query_fields_in_original_order_and_canonicalizes_exclusions() {
        let request =
            query("chatId=1795856400000000&exclude=handoffs&exclude=reasoning&exclude=handoffs")
                .unwrap();
        assert_eq!(request.format, TranscriptExportFormat::Markdown);
        assert_eq!(
            request.exclusions,
            [
                TranscriptExportCategory::Reasoning,
                TranscriptExportCategory::Handoffs
            ]
        );
        for (raw, message) in [
            (
                "chatId=&format=bad",
                "chatId query parameter is required exactly once",
            ),
            (
                "chatId=bad&format=xml&format=",
                "format query parameter must be provided at most once",
            ),
            (
                "chatId=bad&format=&exclude=bad",
                "format must be markdown or xml",
            ),
            (
                "chatId=bad&exclude=BAD",
                "exclude must be one of: tool-calls, tool-results, reasoning, permissions, diagnostics, handoffs",
            ),
            (
                "chatId=bad",
                "Chat ID must be a valid 16-digit Unix-microsecond timestamp",
            ),
        ] {
            assert_eq!(query(raw).err().unwrap().message, message);
        }
    }
}
