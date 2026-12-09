use std::{borrow::Cow, path::PathBuf, rc::Rc};

use garcon_base::http_body::fetch_header_value;
use garcon_chats::shares::page::SharePage;
use garcon_contract::runtime_shell::render_runtime_shell;
use garcon_js::{string_to_number, trim};
use garcon_stores::shares::is_valid_share_token;
use http::{
    HeaderValue, Method, Response, StatusCode,
    header::{ACCEPT, CONTENT_TYPE, LINK, VARY},
};
use url::Url;

use crate::{
    app_title::{inject_app_title_into_shell, resolve_public_app_title},
    compose_routes::RouteMap,
    file_response::FileResponseBody,
    http_route::{response, route_error, text_response},
    http_route_types::{FileRouteResult, Route, RouteBody, RouteResponse},
    static_assets::read_text,
};

use super::{ShareApiRoutes, no_store, public_share_route, rate_limited, share_storage_errors};

pub const SHARED_PAGE_PATH: &str = "/shared/:token";
pub const SHARED_TEXT_PATH: &str = "/shared/llm/:token";

#[derive(Clone)]
pub struct SharedPageOptions {
    pub web_build_dir: PathBuf,
    pub public_url: Option<String>,
}

pub fn create_shared_page_routes(
    deps: &Rc<ShareApiRoutes>,
    options: SharedPageOptions,
) -> RouteMap<Route> {
    let share = deps.clone();
    let options = Rc::new(options);
    let page = Route::with_file_body(public_share_route(), move |request, url, context| {
        let share = share.clone();
        let options = options.clone();
        async move {
            if share
                .limiter
                .check(request.headers(), context.peer_ip())
                .is_err()
            {
                return Ok(rate_limited().map(RouteBody::Buffered));
            }
            context
                .workspace_write(async move {
                    let result = page_or_transcript(
                        &share,
                        &options,
                        &url,
                        request.method(),
                        fetch_header_value(request.headers(), &ACCEPT).as_deref(),
                    )
                    .await;
                    handle_storage_error(result)
                })
                .await
        }
    })
    .workspace_mutation();
    let share = deps.clone();
    let text = Route::with_file_body(public_share_route(), move |request, url, context| {
        let share = share.clone();
        async move {
            if share
                .limiter
                .check(request.headers(), context.peer_ip())
                .is_err()
            {
                return Ok(rate_limited().map(RouteBody::Buffered));
            }
            context
                .workspace_write(async move {
                    let token = token_from_path(url.path(), "/shared/llm/").unwrap_or_default();
                    let missing = || {
                        no_store(route_error(
                            "Share not found",
                            StatusCode::NOT_FOUND,
                            None,
                            None,
                        ))
                        .map(RouteBody::Buffered)
                    };
                    handle_storage_error(plain_text(&share, &token, missing).await)
                })
                .await
        }
    })
    .workspace_mutation();
    RouteMap::from([
        (SHARED_PAGE_PATH.into(), [(Method::GET, page)].into()),
        (SHARED_TEXT_PATH.into(), [(Method::GET, text)].into()),
    ])
}

fn handle_storage_error(result: FileRouteResult) -> FileRouteResult {
    match result {
        Err(error) => share_storage_errors(Err(error)).map(|reply| reply.map(RouteBody::Buffered)),
        reply => reply,
    }
}

async fn page_or_transcript(
    deps: &ShareApiRoutes,
    options: &SharedPageOptions,
    url: &Url,
    method: &Method,
    accept: Option<&str>,
) -> FileRouteResult {
    let shell = read_text(&options.web_build_dir, "/index.html")
        .await
        .map(|template| render_runtime_shell(&template, &deps.base_path))
        .transpose()?;
    let token = token_from_path(url.path(), "/shared/").unwrap_or_default();
    let snapshot = if token.is_empty() {
        None
    } else {
        deps.shares.get_header(&token).await?
    };
    let settings = deps.settings.snapshot();
    let title = resolve_public_app_title(&settings.ui, settings.remote_settings_version);
    let missing =
        || text_response(method, StatusCode::NOT_FOUND, "Not found").map(RouteBody::Buffered);
    let Some(snapshot) = snapshot else {
        return Ok(shell.map_or_else(missing, |shell| {
            html(inject_app_title_into_shell(&shell, &title), None).map(RouteBody::Buffered)
        }));
    };
    match negotiate(accept) {
        Some(Representation::Text) => plain_text(deps, &token, missing).await,
        Some(Representation::Html) => {
            let default_url = format!("{}{}/", url.origin().ascii_serialization(), deps.base_path);
            let public_base = Url::parse(options.public_url.as_deref().unwrap_or(&default_url))?;
            let canonical = public_base.join(&format!("shared/{token}"))?;
            let page = SharePage {
                snapshot: &snapshot,
                token: &token,
                canonical_url: canonical.as_str(),
                app_title: &title.title,
                app_title_version: title.version,
                base_path: &deps.base_path,
            };
            let page = match shell {
                Some(shell) => page.inject(&shell),
                None => page.standalone(),
            };
            let llm_path = format!("{}/shared/llm/{token}", deps.base_path);
            Ok(html(page, Some(&llm_path)).map(RouteBody::Buffered))
        }
        None => {
            let mut reply = no_store(response(
                StatusCode::NOT_ACCEPTABLE,
                Some(bytes::Bytes::from_static(b"Not acceptable")),
            ));
            reply
                .headers_mut()
                .insert(VARY, HeaderValue::from_static("Accept"));
            Ok(reply.map(RouteBody::Buffered))
        }
    }
}

async fn plain_text(
    deps: &ShareApiRoutes,
    token: &str,
    missing: impl FnOnce() -> Response<RouteBody>,
) -> FileRouteResult {
    let Some(path) = deps.shares.get_text_path(token).await? else {
        return Ok(missing());
    };
    let file = match FileResponseBody::open(&path).await {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(missing()),
        Err(error) => return Err(error.into()),
    };
    // Bun.file supplies the wire length, not an explicit Content-Length for range selection.
    Ok(no_store(
        Response::builder()
            .header(CONTENT_TYPE, "text/plain; charset=utf-8")
            .header(VARY, "Accept")
            .body(None)?,
    )
    .map(|_| RouteBody::File(file)))
}

fn html(page: String, llm_path: Option<&str>) -> RouteResponse {
    let mut reply = no_store(response(StatusCode::OK, Some(page.into())));
    let headers = reply.headers_mut();
    headers.insert(
        CONTENT_TYPE,
        HeaderValue::from_static("text/html; charset=utf-8"),
    );
    headers.insert(VARY, HeaderValue::from_static("Accept"));
    if let Some(path) = llm_path {
        // INFALLIBLE: the configured base path and validated token form an ASCII URI path.
        headers.insert(
            LINK,
            HeaderValue::from_str(&format!("<{path}>; rel=\"alternate\"; type=\"text/plain\""))
                .expect("share link header"),
        );
    }
    reply
}

fn token_from_path<'a>(path: &'a str, prefix: &str) -> Option<Cow<'a, str>> {
    let token = path.strip_prefix(prefix)?;
    if !token.contains('%') {
        return is_valid_share_token(token).then_some(Cow::Borrowed(token));
    }
    let mut input = token.bytes();
    let mut decoded = Vec::with_capacity(token.len());
    while let Some(byte) = input.next() {
        if byte != b'%' {
            decoded.push(byte);
            continue;
        }
        let hi = char::from(input.next()?).to_digit(16)?;
        let lo = char::from(input.next()?).to_digit(16)?;
        decoded.push((hi * 16 + lo) as u8);
    }
    let decoded = String::from_utf8(decoded).ok()?;
    is_valid_share_token(&decoded).then_some(Cow::Owned(decoded))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Representation {
    Text,
    Html,
}

#[derive(Clone, Copy)]
struct Match {
    quality: f64,
    specificity: u8,
    position: usize,
}

fn best_match(accept: &str, candidate: &str) -> Option<Match> {
    let mut best: Option<Match> = None;
    for (position, entry) in accept.split(',').enumerate() {
        let mut parts = entry.split(';');
        let Some(range) = parts.next() else { continue };
        let mut range = trim(range).split('/');
        let (Some(kind), Some(subtype)) = (range.next(), range.next()) else {
            continue;
        };
        if kind != "*" && !kind.eq_ignore_ascii_case("text")
            || subtype != "*" && !subtype.eq_ignore_ascii_case(candidate)
        {
            continue;
        }
        let specificity = if kind == "*" {
            0
        } else if subtype == "*" {
            1
        } else {
            2
        };
        let mut quality = 1.0;
        for parameter in parts {
            let mut pair = parameter.split('=').map(trim);
            if pair
                .next()
                .is_some_and(|name| name.eq_ignore_ascii_case("q"))
            {
                quality = pair
                    .next()
                    .map(string_to_number)
                    .filter(|q| (0.0..=1.0).contains(q))
                    .unwrap_or(0.0);
            }
        }
        if best.is_none_or(|other| {
            specificity > other.specificity
                || specificity == other.specificity && quality > other.quality
        }) {
            best = Some(Match {
                quality,
                specificity,
                position,
            });
        }
    }
    best.filter(|matched| matched.quality > 0.0)
}

fn negotiate(accept: Option<&str>) -> Option<Representation> {
    let Some(accept) = accept.map(trim).filter(|value| !value.is_empty()) else {
        return Some(Representation::Text);
    };
    match (best_match(accept, "plain"), best_match(accept, "html")) {
        (Some(text), Some(html)) => {
            let wins = html
                .quality
                .total_cmp(&text.quality)
                .then_with(|| html.specificity.cmp(&text.specificity))
                .then_with(|| text.position.cmp(&html.position))
                .is_gt();
            Some(if wins {
                Representation::Html
            } else {
                Representation::Text
            })
        }
        (Some(_), None) => Some(Representation::Text),
        (None, Some(_)) => Some(Representation::Html),
        (None, None) => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use Representation::{Html, Text};

    #[test]
    fn negotiates_by_quality_specificity_and_wire_order() {
        for (accept, expected) in [
            (None, Some(Text)),
            (Some("*/*"), Some(Text)),
            (Some("text/html, text/plain"), Some(Html)),
            (Some("text/plain, text/html"), Some(Text)),
            (Some("TEXT/HTML;q=0.4, text/*;q=0.8"), Some(Text)),
            (Some("text/html;q=0,text/*;q=0.1"), Some(Text)),
            (Some("text/html;q=Infinity, text/plain;q=1;q=0"), None),
            (Some("application/json"), None),
        ] {
            assert_eq!(negotiate(accept), expected, "{accept:?}");
        }
    }

    #[test]
    fn only_decodes_a_single_valid_store_token() {
        assert_eq!(
            token_from_path("/shared/%41b%2D_", "/shared/").as_deref(),
            Some("Ab-_")
        );
        for token in ["", "%", "%ED%A0%80", "%2F", "abc/def", "abc+def"] {
            assert!(
                token_from_path(&format!("/shared/{token}"), "/shared/").is_none(),
                "{token}"
            );
        }
    }
}
