use std::cell::Cell;

use bytes::Bytes;
use garcon_chats::store::ChatRegistry;
use garcon_js::ManualClock;
use http::Request;
use serde_json::json;
use url::Url;

use crate::{
    http_route::invoke_raw_route,
    http_route_types::{HttpRouteContext, RouteBody, ServerPrincipal},
    listener::RequestBody,
    routes::{
        folders::create_folder_routes, saved_searches::create_saved_search_routes,
        session_name::create_session_name_routes,
    },
};

use super::*;

mod failures;
mod workspace_generation;
mod workspace_patch;

#[derive(Default)]
struct Host {
    validation_calls: Cell<usize>,
}

#[async_trait(?Send)]
impl RemoteSettingsSource for Host {
    async fn remote_settings_snapshot(&self) -> ExecutorResult<AppSettingsSnapshot> {
        panic!("rejected requests must not resolve a snapshot")
    }
}

#[async_trait(?Send)]
impl AppSettingsHost for Host {
    async fn effective_generation_settings(
        &self,
    ) -> ExecutorResult<EffectiveGenerationSettingsWireResponse> {
        panic!("this request does not resolve a generation projection")
    }

    async fn assert_generation_selections_supported(
        &self,
        _: &Map<String, Value>,
    ) -> ExecutorResult<()> {
        self.validation_calls.set(self.validation_calls.get() + 1);
        Ok(())
    }

    async fn set_search_enabled(
        &self,
        _: bool,
        _: SettingsFeaturePatch,
    ) -> Result<(), SearchSettingsError> {
        panic!("this request does not start transcript search")
    }
}

struct Fixture {
    root: tempfile::TempDir,
    store: Rc<SettingsStore>,
    registry: Rc<ChatRegistry>,
}

impl Fixture {
    async fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let store = SettingsStore::open(root.path().to_str().unwrap(), Default::default())
            .await
            .unwrap();
        let registry = ChatRegistry::open(root.path()).await.unwrap();
        Self {
            root,
            store,
            registry,
        }
    }
}

async fn call(
    routes: &RouteMap<Route>,
    method: Method,
    path: &str,
    body: Bytes,
) -> (StatusCode, Value) {
    let url = Url::parse(&format!("http://localhost{path}")).unwrap();
    let route = &routes[url.path()][&method];
    let request = Request::builder()
        .method(method)
        .uri(url.as_str())
        .header(http::header::CONTENT_TYPE, "application/json")
        .body(RequestBody::new(
            http_body_util::Full::new(body),
            Default::default(),
        ))
        .unwrap();
    let response = invoke_raw_route(
        route,
        request,
        url,
        HttpRouteContext::new(Some(ServerPrincipal::Local), ([127, 0, 0, 1], 12345).into()),
    )
    .await
    .unwrap();
    let (parts, RouteBody::Buffered(Some(body))) = response.into_parts() else {
        panic!("expected workspace JSON");
    };
    (parts.status, garcon_js::json::from_slice(&body).unwrap())
}

#[tokio::test]
async fn rejects_malformed_json_before_calling_workspace_domain_services() {
    let Fixture {
        root,
        store,
        registry,
    } = Fixture::new().await;
    let host = Rc::new(Host::default());
    let clock = Rc::new(ManualClock::new(1000));
    for (routes, method, path) in [
        (
            create_session_name_routes(&store, registry),
            Method::PUT,
            "/api/v1/app/session-name",
        ),
        (
            create_app_settings_routes(store.clone(), host.clone()),
            Method::PUT,
            "/api/v1/app/settings",
        ),
        (
            create_folder_routes(&store, clock.clone()),
            Method::POST,
            "/api/v1/app/folders",
        ),
        (
            create_saved_search_routes(&store, clock),
            Method::POST,
            "/api/v1/app/saved-searches",
        ),
    ] {
        let (status, body) = call(&routes, method, path, Bytes::from_static(b"{")).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{path}");
        assert_eq!(body["success"], false, "{path}");
        assert_eq!(body["error"], "Malformed JSON", "{path}");
    }
    assert_eq!(host.validation_calls.get(), 0);
    assert!(!root.path().join("project-settings.json").exists());
}

#[tokio::test]
async fn forwarded_settings_uses_only_the_cli_execution_projection() {
    let fixture = Fixture::new().await;
    let routes = create_app_settings_routes(fixture.store.clone(), Rc::new(Host::default()));
    let path = "/api/v1/app/settings";
    let url = Url::parse(&format!("http://localhost{path}")).unwrap();
    let request = Request::get(url.as_str())
        .body(RequestBody::new(
            http_body_util::Full::new(Bytes::new()),
            Default::default(),
        ))
        .unwrap();
    let reply = invoke_raw_route(
        &routes[path][&Method::GET],
        request,
        url,
        HttpRouteContext::delegated("synthetic".into(), || Ok(())),
    )
    .await
    .unwrap();
    let (parts, body) = reply.into_parts();
    assert_eq!(parts.status, StatusCode::OK);
    let RouteBody::Buffered(Some(body)) = body else {
        panic!("expected settings JSON");
    };
    let result: Value = garcon_js::json::from_slice(&body).unwrap();
    assert_eq!(
        result,
        json!({"executionDefaults": fixture.store.snapshot().execution_defaults})
    );
}

async fn assert_invalid_session_name_request(body: Value) {
    let Fixture {
        root,
        store,
        registry,
    } = Fixture::new().await;
    let routes = create_session_name_routes(&store, registry);
    let (status, body) = call(
        &routes,
        Method::PUT,
        "/api/v1/app/session-name",
        Bytes::from(body.to_string()),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["errorCode"], "VALIDATION_FAILED");
    assert_eq!(body["retryable"], false);
    assert!(!root.path().join("project-settings.json").exists());
}

#[tokio::test]
async fn returns_400_when_chat_id_is_missing() {
    assert_invalid_session_name_request(json!({"title":"My Chat"})).await;
}

#[tokio::test]
async fn returns_400_when_title_is_empty() {
    assert_invalid_session_name_request(json!({"chatId":"123", "title":""})).await;
}

#[tokio::test]
async fn reports_filesystem_write_failures_as_opaque_server_errors() {
    let Fixture { root, store, .. } = Fixture::new().await;
    std::fs::create_dir(root.path().join("project-settings.json")).unwrap();
    let host = Rc::new(Host::default());
    let routes = create_app_settings_routes(store.clone(), host.clone());
    let (status, body) = call(
        &routes,
        Method::PUT,
        "/api/v1/app/settings",
        Bytes::from_static(br#"{"ui":{"fontSize":14}}"#),
    )
    .await;

    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(
        body,
        json!({"success":false,"error":"Internal server error","errorCode":"INTERNAL_ERROR","retryable":true})
    );
    assert_eq!(host.validation_calls.get(), 1);
    assert!(store.snapshot().ui["fontSize"].is_null());
}

#[tokio::test]
async fn deletes_a_saved_search_by_id() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let Fixture { root, store, .. } = Fixture::new().await;
            let routes = create_saved_search_routes(&store, Rc::new(ManualClock::new(1000)));
            let path = "/api/v1/app/saved-searches";
            let (status, created) = call(
                &routes,
                Method::POST,
                path,
                Bytes::from_static(br#"{"query":"status:unread","showAsSidebarPill":true}"#),
            )
            .await;
            assert_eq!(status, StatusCode::OK);
            let id = created["savedSearch"]["id"].as_str().unwrap();

            let (status, body) = call(
                &routes,
                Method::DELETE,
                &format!("{path}?id={id}"),
                Bytes::new(),
            )
            .await;
            assert_eq!(status, StatusCode::OK);
            assert_eq!(body, json!({"success":true}));
            let reopened = SettingsStore::open(root.path().to_str().unwrap(), Default::default())
                .await
                .unwrap();
            assert!(reopened.saved_searches().is_empty());
        })
        .await;
}

#[tokio::test]
async fn settings_reject_array_shaped_features_after_title_validation() {
    let fixture = Fixture::new().await;
    let host = Rc::new(Host::default());
    let routes = create_app_settings_routes(fixture.store.clone(), host.clone());
    for (patch, code) in [
        (
            json!({"features":[], "ui":{"appIdentity":{"title":" "}}}),
            "title_required",
        ),
        (json!({"features":[]}), "INVALID_REMOTE_SETTINGS"),
        (json!({"features":null}), "INVALID_REMOTE_SETTINGS"),
        (
            json!({"features":{"transcriptSearch":[true]}}),
            "INVALID_REMOTE_SETTINGS",
        ),
        (
            json!({"features":{"transcriptSearch":null}}),
            "INVALID_REMOTE_SETTINGS",
        ),
    ] {
        let (status, body) = call(
            &routes,
            Method::PUT,
            "/api/v1/app/settings",
            patch.to_string().into(),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(body["errorCode"], code);
    }
    assert_eq!(host.validation_calls.get(), 0);
    assert!(!fixture.root.path().join("project-settings.json").exists());
}

#[tokio::test]
async fn settings_prioritize_path_then_prompt_then_identity_refusals() {
    let fixture = Fixture::new().await;
    let host = Rc::new(Host::default());
    let routes = create_app_settings_routes(fixture.store.clone(), host.clone());
    for (patch, code) in [
        (
            json!({"paths":{"byExecutor":false},"ui":{"appIdentity":{"title":null}}}),
            "INVALID_REMOTE_SETTINGS",
        ),
        (
            json!({"ui":{"commitMessage":{"customPrompt":null},"appIdentity":{"title":null}}}),
            "INVALID_REMOTE_SETTINGS",
        ),
        (
            json!({"ui":{"commitMessage":[null],"appIdentity":{"title":null}}}),
            "title_invalid",
        ),
    ] {
        let (status, body) = call(
            &routes,
            Method::PUT,
            "/api/v1/app/settings",
            patch.to_string().into(),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(body["errorCode"], code);
    }
    assert_eq!(host.validation_calls.get(), 0);
}
