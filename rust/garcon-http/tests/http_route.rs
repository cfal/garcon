use std::cell::Cell;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::rc::Rc;
use std::time::Duration;

use bytes::Bytes;
use garcon_base::http_body::get_token_from_request;
use garcon_base::http_error::json_error;
use garcon_base::server_runtime::ServerRuntimeState;
use garcon_contract::server_runtime::{CLI_SERVER_INSTANCE_HEADER, ServerRuntimeIdentity};
use garcon_http::compose_routes;
use garcon_http::http_route::{HttpRouteOptions, HttpRouter, cli_instance_mismatch};
use garcon_http::http_route_types::{
    AuthenticateHttpRequest, Route, RouteFuture, RouteMetadata, RouteResponse, ServerPrincipal,
};
use garcon_http::listener::{HttpRequest, Listener};
use garcon_http::{app_title, routes};
use http::{HeaderValue, Method, Request, Response};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::task::LocalSet;
use tokio_util::sync::CancellationToken;

struct FixtureAuth;

impl AuthenticateHttpRequest for FixtureAuth {
    fn authenticate<'a>(
        &'a self,
        request: &'a HttpRequest,
    ) -> RouteFuture<'a, Result<ServerPrincipal, Box<RouteResponse>>> {
        Box::pin(async move {
            if get_token_from_request(request).as_deref() == Some("fixture") {
                Ok(ServerPrincipal::Local)
            } else {
                Err(Box::new(
                    json_error(
                        "Invalid token",
                        401.0,
                        Some("AUTH_SESSION_INVALID"),
                        None,
                        None,
                    )
                    .unwrap()
                    .map(Some),
                ))
            }
        })
    }
}

async fn exchange(addr: SocketAddr, method: &str, path: &str, headers: &str) -> String {
    let mut socket = TcpStream::connect(addr).await.unwrap();
    socket
        .write_all(
            format!("{method} {path} HTTP/1.1\r\nConnection: close\r\n{headers}\r\n").as_bytes(),
        )
        .await
        .unwrap();
    let mut response = String::new();
    tokio::time::timeout(Duration::from_secs(3), socket.read_to_string(&mut response))
        .await
        .unwrap()
        .unwrap();
    response
}

fn options(shutting_down: Rc<Cell<bool>>, auth_disabled: bool) -> HttpRouteOptions {
    HttpRouteOptions {
        base_path: "/tools".into(),
        auth_disabled,
        compression_enabled: true,
        server_instance_id: Some("fixture-instance".into()),
        shutting_down,
        unported_log: None,
    }
}

async fn start(router: HttpRouter) -> (SocketAddr, CancellationToken) {
    let listener = Listener::bind("0.0.0.0", 0, 1024, 0).await.unwrap();
    let addr = SocketAddr::from(([127, 0, 0, 1], listener.local_addr().unwrap().port()));
    let router = Rc::new(router);
    let shutdown = CancellationToken::new();
    tokio::task::spawn_local(listener.serve(
        move |request, peer| {
            let router = Rc::clone(&router);
            async move { router.handle(request, peer).await }
        },
        shutdown.clone(),
    ));
    (addr, shutdown)
}

const HOST: &str = "Host: localhost\r\n";
const AUTHORIZED: &str = "Host: localhost\r\nAuthorization: Bearer fixture\r\n";

#[tokio::test]
async fn preserves_missing_file_errors_despite_a_range_header() {
    LocalSet::new()
        .run_until(async {
            let missing = Route::new(
                RouteMetadata {
                    no_auth: true,
                    ..Default::default()
                },
                |_, _, _| async {
                    Ok(Response::builder()
                        .status(404)
                        .header("content-length", "9")
                        .body(Some(bytes::Bytes::from_static(b"Not found")))
                        .unwrap())
                },
            );
            let router = HttpRouter::new(
                [("/missing.txt".into(), [(Method::GET, missing)].into())].into(),
                options(Rc::new(Cell::new(false)), false),
                Rc::new(FixtureAuth),
            )
            .unwrap();
            let (addr, shutdown) = start(router).await;
            let reply = exchange(
                addr,
                "GET",
                "/tools/missing.txt",
                "Host: localhost\r\nRange: bytes=0-2\r\n",
            )
            .await;
            shutdown.cancel();
            let (headers, body) = reply.split_once("\r\n\r\n").unwrap();
            assert!(headers.starts_with("HTTP/1.1 404 "), "{headers}");
            assert!(!headers.contains("\r\ncontent-range:"), "{headers}");
            assert!(!headers.contains("\r\ncontent-encoding:"), "{headers}");
            assert_eq!(body, "Not found");
        })
        .await;
}

#[tokio::test]
async fn streamed_file_ranges_and_atomic_replacement_match_bun_on_the_wire() {
    use garcon_http::{file_response::FileResponseBody, http_route_types::RouteBody};
    use http::header::{CONTENT_LENGTH, CONTENT_TYPE, ETAG};

    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let dir = root.path().to_owned();
            let route = Route::with_file_body(
                RouteMetadata {
                    no_auth: true,
                    ..Default::default()
                },
                move |_, url, _| {
                    let file = dir.join(if url.path().starts_with("/short") {
                        "short.txt"
                    } else if url.path().starts_with("/empty") {
                        "empty.txt"
                    } else {
                        "data.txt"
                    });
                    async move {
                        let file = FileResponseBody::open(&file).await?;
                        let mut response = Response::builder()
                            .header(CONTENT_TYPE, "text/plain; charset=utf-8")
                            .header(ETAG, "\"current\"");
                        if !url.path().ends_with("implicit") {
                            response = response.header(CONTENT_LENGTH, file.len());
                        }
                        Ok(response.body(RouteBody::File(file))?)
                    }
                },
            );
            let router = HttpRouter::new(
                [
                    "/explicit",
                    "/implicit",
                    "/short-implicit",
                    "/short-explicit",
                    "/empty-implicit",
                ]
                .into_iter()
                .map(|path| (path.into(), [(Method::GET, route.clone())].into()))
                .collect(),
                HttpRouteOptions {
                    base_path: String::new(),
                    ..options(Rc::new(Cell::new(false)), false)
                },
                Rc::new(FixtureAuth),
            )
            .unwrap();
            let (addr, shutdown) = start(router).await;
            let root = root.path().to_owned();
            let output = tokio::task::spawn_blocking(move || {
                let run = |port: Option<u16>| {
                    let mut command = Command::new("bun");
                    command
                        .arg(concat!(
                            env!("CARGO_MANIFEST_DIR"),
                            "/tests/oracles/file-response.ts"
                        ))
                        .arg(&root);
                    if let Some(port) = port {
                        command.arg(port.to_string());
                    }
                    let output = command.output().unwrap();
                    assert!(
                        output.status.success(),
                        "{}",
                        String::from_utf8_lossy(&output.stderr)
                    );
                    garcon_js::json::parse(&String::from_utf8(output.stdout).unwrap()).unwrap()
                };
                let original = run(None);
                let native = run(Some(addr.port()));
                (original, native)
            })
            .await
            .unwrap();
            shutdown.cancel();
            let (mut original, native) = output;
            assert_eq!(
                original["consumer"],
                serde_json::json!({ "stoppedBeforeEof": true, "cancelled": true })
            );
            original.as_object_mut().unwrap().shift_remove("consumer");
            // On HEAD with Range fallback Bun sends chunked, but Hyper sends no framing header.
            for index in [13, 14] {
                let case = &mut original["responses"][index];
                assert_eq!(case["headers"]["transfer-encoding"], "chunked");
                case["headers"]
                    .as_object_mut()
                    .unwrap()
                    .shift_remove("transfer-encoding");
                assert_eq!(native["responses"][index]["headers"], serde_json::json!({}));
                assert_eq!(
                    garcon_js::json::as_number(&native["responses"][index]["length"]),
                    Some(0.0)
                );
            }
            for (index, (native, original)) in native["responses"]
                .as_array()
                .unwrap()
                .iter()
                .zip(original["responses"].as_array().unwrap())
                .enumerate()
            {
                assert_eq!(native, original, "wire file-response case {index}");
            }
            assert_eq!(native, original);
        })
        .await;
}

#[tokio::test]
async fn unmatched_paths_and_methods_validate_host_unless_shutting_down() {
    LocalSet::new()
        .run_until(async {
            let closing = Rc::new(Cell::new(false));
            let router = HttpRouter::new(
                compose_routes::RouteMap::new(),
                options(closing.clone(), false),
                Rc::new(FixtureAuth),
            )
            .unwrap();
            let (addr, shutdown) = start(router).await;
            for (method, path) in [("GET", "/tools/unknown"), ("PUT", "/tools/api/v1/tickets")] {
                let result = exchange(addr, method, path, "Host: a b\r\n").await;
                assert!(result.starts_with("HTTP/1.1 500 "), "{result}");
                assert!(result.contains("INTERNAL_ERROR"), "{result}");
            }
            let mut socket = TcpStream::connect(addr).await.unwrap();
            socket
                .write_all(b"GET /tools/unknown HTTP/1.0\r\n\r\n")
                .await
                .unwrap();
            let mut result = String::new();
            tokio::time::timeout(Duration::from_secs(3), socket.read_to_string(&mut result))
                .await
                .unwrap()
                .unwrap();
            assert!(result.starts_with("HTTP/1.0 500 "), "{result}");
            assert!(result.contains("INTERNAL_ERROR"), "{result}");
            closing.set(true);
            for headers in [HOST, "Host: a b\r\n"] {
                let result = exchange(addr, "GET", "/tools/unknown", headers).await;
                assert!(result.starts_with("HTTP/1.1 503 "), "{result}");
                assert!(result.contains("SERVER_SHUTTING_DOWN"), "{result}");
            }
            shutdown.cancel();
        })
        .await;
}

#[tokio::test]
async fn only_recognized_unported_routes_return_the_marker_and_are_logged() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let log = root.path().join("unported.log");
            let mut config = options(Rc::new(Cell::new(false)), false);
            config.unported_log = Some(log.clone());
            let router = HttpRouter::new(unported_fixture(), config, Rc::new(FixtureAuth)).unwrap();
            let (addr, shutdown) = start(router).await;
            for (method, path) in [
                ("POST", "/wrong/api/v1/unported-fixture"),
                ("PUT", "/tools/api/v1/unported-fixture"),
                ("GET", "/tools/unknown"),
            ] {
                let result = exchange(addr, method, path, HOST).await;
                assert!(result.starts_with("HTTP/1.1 404 "), "{result}");
                assert!(result.ends_with("\r\n\r\nNot found"), "{result}");
                assert!(!result.contains("x-garcon-rs-unported:"), "{result}");
            }
            let result = exchange(addr, "POST", "/tools/api/v1/unported-fixture", HOST).await;
            assert!(result.starts_with("HTTP/1.1 401 "), "{result}");
            assert!(result.contains("cache-control: no-store"), "{result}");
            let duplicate = format!("{AUTHORIZED}Authorization: Bearer surplus\r\n");
            let result = exchange(addr, "POST", "/tools/api/v1/unported-fixture", &duplicate).await;
            assert!(result.starts_with("HTTP/1.1 401 "), "{result}");
            assert!(result.contains("AUTH_SESSION_INVALID"), "{result}");
            assert!(!log.exists());
            let result = exchange(
                addr,
                "POST",
                "/tools/api/v1/unported-fixture?project=default",
                AUTHORIZED,
            )
            .await;
            assert!(result.starts_with("HTTP/1.1 501 "), "{result}");
            assert!(result.contains("x-garcon-rs-unported: 1"), "{result}");
            assert!(result.ends_with(r#"{"error":"not ported"}"#), "{result}");
            assert_eq!(
                tokio::fs::read_to_string(log).await.unwrap(),
                "POST /tools/api/v1/unported-fixture\n"
            );
            shutdown.cancel();
        })
        .await;
}

fn unported_fixture() -> compose_routes::RouteMap<Route> {
    compose_routes::RouteMap::from([(
        "/api/v1/unported-fixture".into(),
        [(
            Method::POST,
            Route::Unported(RouteMetadata {
                no_store: true,
                ..Default::default()
            }),
        )]
        .into(),
    )])
}

#[tokio::test]
async fn wraps_the_handler_after_auth_and_preserves_route_headers_on_failure() {
    LocalSet::new()
        .run_until(async {
            let closing = Rc::new(Cell::new(false));
            let mut metadata = RouteMetadata {
                no_auth: true,
                ..Default::default()
            };
            metadata
                .response_headers
                .insert("x-fixture", HeaderValue::from_static("always"));
            let public = Route::new(metadata, |_request, url, context| async move {
                assert_eq!(url.path(), "/fixture");
                assert!(context.principal.is_none());
                Ok(Response::new(Some(Bytes::from_static(b"public"))))
            });
            let mut routes = unported_fixture();
            routes.insert("/fixture".into(), [(Method::GET, public)].into());
            let router = HttpRouter::new(
                routes,
                options(closing.clone(), false),
                Rc::new(FixtureAuth),
            )
            .unwrap();
            let (addr, shutdown) = start(router).await;
            let result = exchange(addr, "GET", "/tools?next=%2Fchat", HOST).await;
            assert!(result.starts_with("HTTP/1.1 308 "), "{result}");
            assert!(
                result.contains("location: /tools/?next=%2Fchat"),
                "{result}"
            );
            let mismatched = format!("{HOST}{CLI_SERVER_INSTANCE_HEADER}: obsolete\r\n");
            let result = exchange(addr, "GET", "/tools/fixture", &mismatched).await;
            assert!(result.starts_with("HTTP/1.1 200 "), "{result}");
            let result = exchange(addr, "GET", "/tools/fixture", "Host: a b\r\n").await;
            assert!(result.starts_with("HTTP/1.1 500 "), "{result}");
            assert!(result.contains("x-fixture: always"), "{result}");
            assert!(result.contains("INTERNAL_ERROR"), "{result}");
            let result = exchange(
                addr,
                "POST",
                "/tools/api/v1/unported-fixture",
                "Host: a b\r\n",
            )
            .await;
            assert!(result.starts_with("HTTP/1.1 401 "), "{result}");
            let result = exchange(
                addr,
                "POST",
                "/tools/api/v1/unported-fixture",
                &format!("{AUTHORIZED}{CLI_SERVER_INSTANCE_HEADER}: obsolete\r\n"),
            )
            .await;
            assert!(result.starts_with("HTTP/1.1 409 "), "{result}");
            assert!(result.contains("CLI_CONTROLLER_CHANGED"), "{result}");
            closing.set(true);
            let result = exchange(addr, "GET", "/tools/fixture", HOST).await;
            assert!(result.starts_with("HTTP/1.1 503 "), "{result}");
            assert!(result.contains("x-fixture: always"), "{result}");
            assert!(result.contains("SERVER_SHUTTING_DOWN"), "{result}");
            shutdown.cancel();
        })
        .await;
}

#[tokio::test]
async fn disabled_auth_uses_the_local_principal_and_still_checks_cli_identity() {
    LocalSet::new()
        .run_until(async {
            let public = Route::new(
                RouteMetadata {
                    no_auth: true,
                    ..Default::default()
                },
                |_, _, context| async move {
                    assert_eq!(context.principal, Some(ServerPrincipal::Local));
                    Ok(Response::new(Some(Bytes::from_static(b"local"))))
                },
            );
            let routes = compose_routes::RouteMap::from([(
                "/fixture".into(),
                [(Method::GET, public)].into(),
            )]);
            let router = HttpRouter::new(
                routes,
                options(Rc::new(Cell::new(false)), true),
                Rc::new(FixtureAuth),
            )
            .unwrap();
            let (addr, shutdown) = start(router).await;
            let result = exchange(addr, "GET", "/tools/fixture", HOST).await;
            assert!(result.starts_with("HTTP/1.1 200 "), "{result}");
            let result = exchange(
                addr,
                "GET",
                "/tools/fixture",
                &format!("{HOST}{CLI_SERVER_INSTANCE_HEADER}: obsolete\r\n"),
            )
            .await;
            assert!(result.starts_with("HTTP/1.1 409 "), "{result}");
            shutdown.cancel();
        })
        .await;
}

#[test]
fn cli_instance_compares_the_complete_fetch_header() {
    let single = Request::builder()
        .header(CLI_SERVER_INSTANCE_HEADER, "current")
        .body(())
        .unwrap();
    assert!(cli_instance_mismatch(&single, Some("current")).is_none());
    let mut duplicate = single;
    duplicate.headers_mut().append(
        CLI_SERVER_INSTANCE_HEADER,
        HeaderValue::from_static("other"),
    );
    let reply = cli_instance_mismatch(&duplicate, Some("current")).unwrap();
    assert_eq!(reply.status(), 409);
}

#[test]
fn json_response_preserves_status_content_type_and_json_bytes() {
    let response = garcon_http::json_route::json_response(
        http::StatusCode::BAD_REQUEST,
        &serde_json::json!({"error": "fixture"}),
    )
    .unwrap();
    assert_eq!(response.status(), 400);
    assert_eq!(
        response.headers()["content-type"],
        "application/json;charset=utf-8"
    );
    assert_eq!(response.into_body().unwrap(), r#"{"error":"fixture"}"#);
}

async fn edge_routes(web_build_dir: PathBuf, config: &Path) -> compose_routes::RouteMap<Route> {
    use garcon_js::{Clock, SystemClock};
    use garcon_stores::auth::passwords::BunPasswords;
    use garcon_stores::auth::service::AuthService;
    use garcon_stores::auth::store::AuthAccountStore;
    use garcon_stores::auth::token::AuthTokens;

    let clock: Rc<dyn Clock> = Rc::new(SystemClock);
    let store = AuthAccountStore::open(config.to_str().unwrap(), clock.clone())
        .await
        .unwrap();
    let service = Rc::new(AuthService::new(
        store,
        AuthTokens::new("30d".into(), clock.clone()),
        Rc::new(BunPasswords),
        clock,
    ));
    let auth = routes::auth::AuthRoutes::new(service, false, false).unwrap();
    let runtime = Rc::new(ServerRuntimeState {
        identity: ServerRuntimeIdentity {
            schema_version: 1,
            instance_id: "fixture-instance".into(),
            workspace_dir: "/fixture/workspace".into(),
            started_at: "2026-01-01T00:00:00.000Z".into(),
        },
        local_capability: "garcon_local_fixture".into(),
    });
    routes::create_edge_routes(
        runtime,
        Some("fixture".into()),
        routes::r#static::StaticRoutes {
            web_build_dir,
            base_path: "/tools".into(),
            app_title: Rc::new(app_title::PublicAppTitle::default),
        },
        &auth,
    )
    .unwrap()
}

#[tokio::test]
async fn unported_inventory_matches_the_original_after_subtracting_registered_handlers() {
    use garcon_stores::api_providers::{
        access::ApiProviderAccess, assignments::ApiProviderAssignmentStore,
        service::ApiProviderService, store::ApiProviderStore,
    };
    use garcon_stores::executors::config_store::ExecutorConfigStore;
    use garcon_stores::snippets::setup::initialize_snippet_and_preamble_stores;
    use garcon_stores::tickets::{service::TicketServiceOptions, setup::initialize_tickets};
    use garcon_stores::{
        chat_boards::setup::initialize_chat_board_service, chat_canvas::store::CanvasStore,
    };

    let config = tempfile::tempdir().unwrap();
    let edge_routes = LocalSet::new()
        .run_until(edge_routes("/fixture/build".into(), config.path()))
        .await;
    let executors = ExecutorConfigStore::open(&config.path().to_string_lossy())
        .await
        .unwrap();
    let directory = config.path().to_str().unwrap();
    let registry = garcon_chats::store::ChatRegistry::open(config.path())
        .await
        .unwrap();
    let metadata = LocalSet::new()
        .run_until(garcon_chats::metadata_store::MetadataIndex::open(
            registry.clone(),
            Rc::new(
                garcon_chats::metadata_store::ledger_transcript_source::LedgerMetadataSource::new(
                    Rc::new(
                        garcon_ledger::store::TranscriptLedgerStore::new(
                            directory,
                            Default::default(),
                        )
                        .unwrap(),
                    ),
                ),
            ),
            Default::default(),
        ))
        .await;
    let settings = garcon_stores::settings::SettingsStore::open(directory, Default::default())
        .await
        .unwrap();
    let boards = initialize_chat_board_service(directory, None)
        .await
        .unwrap();
    let canvases = CanvasStore::new(directory, Rc::new(garcon_js::SystemClock));
    ApiProviderAssignmentStore::initialize_fresh_workspace(config.path())
        .await
        .unwrap();
    let profiles = ApiProviderStore::open(directory, Rc::new(garcon_js::SystemClock))
        .await
        .unwrap();
    let assignments = ApiProviderAssignmentStore::open(directory).await.unwrap();
    let providers = ApiProviderService::new(ApiProviderAccess::new(
        profiles,
        assignments,
        Rc::new(|id| id == "local"),
    ));
    let catalogs = LocalSet::new()
        .run_until(initialize_snippet_and_preamble_stores(
            directory,
            &garcon_js::SystemClock,
            None,
        ))
        .await
        .unwrap();
    let tickets = Rc::new(initialize_tickets(
        config.path(),
        TicketServiceOptions {
            chat_exists: None,
            commands_enabled: Rc::new(|| false),
            on_invalidated: None,
            clock: Rc::new(garcon_js::SystemClock),
        },
    ));
    let routes = compose_routes::compose_routes([
        &edge_routes,
        &routes::api_providers::create_api_provider_routes(
            providers,
            Rc::new(|_| true),
            Rc::new(|| {}),
        ),
        &Rc::new(routes::chat_order::ChatOrderRoutes {
            registry: registry.clone(),
            settings: settings.clone(),
            metadata,
            chat_mutation_lock: Rc::new(garcon_base::KeyedLock::new()),
            pending: tokio_util::task::TaskTracker::new(),
        })
        .routes(),
        &routes::chat_read::create_chat_read_routes(&registry, Rc::new(garcon_js::SystemClock)),
        &routes::chat_boards::create_chat_board_routes(&boards),
        &routes::chat_canvases::create_canvas_routes(&canvases),
        &routes::executors::create_executor_connection_routes(&executors, None, "/tools".into()),
        &routes::folders::create_folder_routes(&settings, Rc::new(garcon_js::SystemClock)),
        &routes::preambles::create_preamble_routes(&catalogs.preambles),
        &routes::saved_searches::create_saved_search_routes(
            &settings,
            Rc::new(garcon_js::SystemClock),
        ),
        &routes::snippets::create_snippet_routes(&catalogs.snippets),
        &routes::tickets::create_ticket_routes(&tickets),
    ])
    .unwrap();
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let output = Command::new("bun")
        .arg("rust/garcon-http/tests/oracles/unported-routes.ts")
        .args(routes.iter().flat_map(|(path, methods)| {
            methods.keys().map(move |method| format!("{method} {path}"))
        }))
        // The controller mounts these with live execution state and chat stores.
        .args([
            "GET /api/v1/agents",
            "GET /api/v1/agents/auth",
            "GET /api/v1/agents/auth/login",
            "GET /api/v1/agents/cli-updates",
            "GET /api/v1/agents/readiness",
            "GET /api/v1/models",
            "GET /api/v1/usage",
            "POST /api/v1/agents/auth/login",
            "POST /api/v1/agents/auth/login/complete",
            "POST /api/v1/agents/cli-updates",
            "POST /api/v1/api-providers/models",
            "POST /api/v1/api-providers/test",
            "POST /api/v1/app/generation/test",
            "POST /api/v1/chats/title/generate",
            "POST /api/v1/prompts/refine",
            "DELETE /api/v1/chats/share",
            "GET /api/v1/chats",
            "GET /api/v1/chats/details",
            "GET /api/v1/chats/export",
            "GET /api/v1/chats/handoff-artifact",
            "GET /api/v1/chats/messages",
            "GET /api/v1/chats/preambles",
            "GET /api/v1/chats/queue",
            "GET /api/v1/chats/rows",
            "GET /api/v1/chats/search/status",
            "GET /api/v1/chats/share/status",
            "GET /api/v1/chats/snapshot",
            "GET /api/v1/chats/tags",
            "GET /api/v1/chats/ticket-source",
            "PATCH /api/v1/chats/tags",
            "PATCH /api/v1/chats/tags/delta",
            "POST /api/v1/chats/tag-transition",
            "PUT /api/v1/chats/parent",
            "PUT /api/v1/chats/tags",
            "GET /api/v1/chats/turn-receipt",
            "GET /api/v1/chats/running",
            "GET /api/v1/chats/validate-start",
            "POST /api/v1/chats/lookup-native-session",
            "POST /api/v1/chats/permissions/decision",
            "POST /api/v1/chats/stop",
            "POST /api/v1/chats/interrupt-and-send",
            "POST /api/v1/chats/compact",
            "POST /api/v1/chats/clear",
            "DELETE /api/v1/chats",
            "PATCH /api/v1/chats/execution-settings",
            "PATCH /api/v1/chats/model",
            "PATCH /api/v1/chats/project-path",
            "POST /api/v1/chats/start",
            "POST /api/v1/chats/run",
            "POST /api/v1/chats/steer",
            "POST /api/v1/chats/queue/entries",
            "PUT /api/v1/chats/queue/entries",
            "DELETE /api/v1/chats/queue/entries",
            "PUT /api/v1/chats/queue/entries/move",
            "POST /api/v1/chats/queue/entries/steer",
            "POST /api/v1/chats/queue/clear",
            "POST /api/v1/chats/queue/pause",
            "POST /api/v1/chats/queue/resume",
            "GET /api/v1/commands",
            "GET /api/v1/executors",
            "GET /api/v1/files/browse",
            "GET /api/v1/files/content",
            "GET /api/v1/files/identity",
            "GET /api/v1/files/list",
            "GET /api/v1/files/revision",
            "GET /api/v1/files/text",
            "GET /api/v1/files/tree",
            "GET /api/v1/gh/pull-request",
            "GET /api/v1/gh/pull-requests",
            "GET /api/v1/gh/status",
            "GET /api/v1/git/status",
            "POST /api/v1/git/initial-commit",
            "POST /api/v1/git/commit",
            "POST /api/v1/git/generate-commit-message",
            "POST /api/v1/git/generate-name",
            "GET /api/v1/git/branches",
            "GET /api/v1/git/refs",
            "POST /api/v1/git/checkout",
            "POST /api/v1/git/create-branch",
            "POST /api/v1/git/history/commits",
            "POST /api/v1/git/history/commit/snapshot",
            "POST /api/v1/git/comparisons/snapshot",
            "POST /api/v1/git/comparisons/freshness",
            "GET /api/v1/git/remote-status",
            "POST /api/v1/git/fetch",
            "POST /api/v1/git/pull",
            "POST /api/v1/git/push",
            "GET /api/v1/git/remotes",
            "POST /api/v1/git/discard",
            "POST /api/v1/git/delete-untracked",
            "POST /api/v1/git/workbench/snapshot",
            "POST /api/v1/git/working-tree/fingerprint",
            "POST /api/v1/git/quick-summary",
            "POST /api/v1/git/review-documents/files",
            "POST /api/v1/git/stage-selection",
            "POST /api/v1/git/stage-hunk",
            "GET /api/v1/git/worktrees",
            "GET /api/v1/git/targets",
            "POST /api/v1/git/worktrees/create",
            "POST /api/v1/git/worktrees/remove",
            "POST /api/v1/git/revert-commit",
            "POST /api/v1/git/commit-index",
            "POST /api/v1/git/stage-paths",
            "GET /api/v1/git/conflicts",
            "GET /api/v1/git/conflict-details",
            "POST /api/v1/git/conflict/accept",
            "POST /api/v1/git/conflict/resolve",
            "GET /api/v1/git/stashes",
            "POST /api/v1/git/stash/create",
            "POST /api/v1/git/stash/apply",
            "POST /api/v1/git/stash/pop",
            "POST /api/v1/git/stash/drop",
            "GET /api/v1/git/file-history",
            "GET /api/v1/git/blame",
            "GET /api/v1/git/graph",
            "GET /api/v1/projects/resolve",
            "GET /api/v1/shared",
            "GET /shared/:token",
            "GET /shared/llm/:token",
            "GET /api/v1/terminals",
            "POST /api/v1/tickets/project-default",
            "POST /api/v1/terminals",
            "PATCH /api/v1/terminals",
            "DELETE /api/v1/terminals",
            "GET /api/v1/scheduled-prompts",
            "POST /api/v1/scheduled-prompts",
            "PUT /api/v1/scheduled-prompts",
            "DELETE /api/v1/scheduled-prompts",
            "PUT /api/v1/scheduled-prompts/enabled",
            "PUT /api/v1/scheduled-prompts/reorder",
            "POST /api/v1/scheduled-prompts/in",
            "POST /api/v1/chats/combined-messages",
            "POST /api/v1/chats/fork",
            "POST /api/v1/chats/fork-run",
            "POST /api/v1/chats/handoff-run",
            "POST /api/v1/chats/agent-handoff",
            "POST /api/v1/chats/rows",
            "POST /api/v1/chats/search",
            "POST /api/v1/chats/search/navigate",
            "POST /api/v1/chats/search/rebuild",
            "POST /api/v1/chats/share",
            "DELETE /api/v1/preambles",
            "POST /api/v1/preambles",
            "PUT /api/v1/preambles",
            "PUT /api/v1/preambles/reorder",
            "PUT /api/v1/chats/preambles",
            "POST /api/v1/preambles/selection-preview",
            "DELETE /api/v1/snippets",
            "POST /api/v1/snippets",
            "POST /api/v1/snippets/expand",
            "PUT /api/v1/snippets",
            "DELETE /api/v1/executors/:executorId",
            "PATCH /api/v1/executors/:executorId",
            "POST /api/v1/executors",
            "POST /api/v1/files/directories",
            "PUT /api/v1/app/session-name",
            "PUT /api/v1/chats/last-selected",
            "PUT /api/v1/files/text",
            "POST /api/v1/pull-request-reviews/runs/abandon",
            "GET /api/v1/pull-request-reviews",
            "POST /api/v1/pull-request-reviews/repositories",
            "PUT /api/v1/pull-request-reviews/repositories",
            "DELETE /api/v1/pull-request-reviews/repositories",
            "POST /api/v1/pull-request-reviews/scan",
            "GET /api/v1/pull-request-reviews/runs",
            "POST /api/v1/pull-request-reviews/runs",
            "GET /api/v1/pull-request-reviews/runs/detail",
            "GET /api/v1/pull-request-reviews/runs/recovery",
            "POST /api/v1/pull-request-reviews/runs/stop",
            "POST /api/v1/pull-request-reviews/runs/post",
            "GET /api/v1/app/settings",
            "PUT /api/v1/app/settings",
            "POST /api/v1/app/telegram/test",
            "POST /api/v1/app/telegram/token/test",
            "PUT /api/v1/app/telegram/token",
            "DELETE /api/v1/app/telegram/token",
            "POST /api/v1/app/telegram/recipient/link",
            "POST /api/v1/app/telegram/recipient/resolve",
            "DELETE /api/v1/app/telegram/recipient",
        ])
        .current_dir(root)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        include_str!("../src/unported-routes.json"),
        std::str::from_utf8(&output.stdout).unwrap(),
    );
}

#[tokio::test]
async fn native_routes_serve_the_shell_and_runtime_with_their_original_access_rules() {
    LocalSet::new().run_until(async {
        let build = tempfile::tempdir().unwrap();
        let config = tempfile::tempdir().unwrap();
        std::fs::write(
            build.path().join("index.html"),
            r#"<head><title>Before</title><link href="__GARCON_RUNTIME_BASE_PATH__/site.webmanifest" /></head>"#,
        ).unwrap();
        let router = HttpRouter::new(
            edge_routes(build.path().to_path_buf(), config.path()).await,
            options(Rc::new(Cell::new(false)), false),
            Rc::new(FixtureAuth),
        ).unwrap();
        let (addr, shutdown) = start(router).await;
        let shell = exchange(addr, "GET", "/tools/chat/fixture", HOST).await;
        assert!(shell.starts_with("HTTP/1.1 200 "), "{shell}");
        assert!(shell.contains(r#"href="/tools/site.webmanifest""#), "{shell}");
        assert!(shell.contains("<title>Garcon</title>"), "{shell}");
        let runtime = exchange(addr, "GET", "/tools/api/v1/runtime?challenge=invalid", HOST).await;
        assert!(runtime.starts_with("HTTP/1.1 400 "), "{runtime}");
        assert!(runtime.contains("cache-control: no-store"), "{runtime}");
        assert!(runtime.ends_with(r#"{"error":"challenge must be 32-byte base64url data"}"#), "{runtime}");
        let challenge = "A".repeat(43);
        let proof = exchange(addr, "GET", &format!("/tools/api/v1/runtime?challenge={challenge}"), HOST).await;
        assert!(proof.starts_with("HTTP/1.1 200 "), "{proof}");
        let (_, body) = proof.split_once("\r\n\r\n").unwrap();
        let json = garcon_js::json::parse(body).unwrap();
        assert_eq!(json["schemaVersion"], 1.0);
        assert_eq!(json["instanceId"], "fixture-instance");
        assert_eq!(json["proof"].as_str().unwrap().len(), 43);
        let context = exchange(addr, "GET", "/tools/api/v1/cli/context", HOST).await;
        assert!(context.starts_with("HTTP/1.1 401 "), "{context}");
        let context = exchange(addr, "GET", "/tools/api/v1/cli/context", AUTHORIZED).await;
        assert!(context.starts_with("HTTP/1.1 200 "), "{context}");
        assert!(context.contains("cache-control: no-store"), "{context}");
        assert!(context.ends_with(r#"{"serverInstanceId":"fixture-instance","defaultExecutorId":"local","workspaceName":"fixture"}"#), "{context}");
        shutdown.cancel();
    }).await;
}

#[tokio::test]
async fn native_head_preserves_buns_fallback_redirect_and_file_headers() {
    LocalSet::new()
        .run_until(async {
            let build = tempfile::tempdir().unwrap();
            let config = tempfile::tempdir().unwrap();
            std::fs::create_dir(build.path().join("_app")).unwrap();
            std::fs::write(build.path().join("_app/no-extension"), "payload").unwrap();
            let router = HttpRouter::new(
                edge_routes(build.path().to_path_buf(), config.path()).await,
                options(Rc::new(Cell::new(false)), false),
                Rc::new(FixtureAuth),
            )
            .unwrap();
            let (addr, shutdown) = start(router).await;
            for (path, status, length, omitted) in [
                ("/outside", "404", "9", "content-type:"),
                ("/tools", "308", "0", "content-type:"),
                (
                    "/tools/_app/no-extension",
                    "200",
                    "7",
                    "content-disposition:",
                ),
            ] {
                let response = exchange(addr, "HEAD", path, HOST).await;
                let (head, body) = response.split_once("\r\n\r\n").unwrap();
                assert!(
                    head.starts_with(&format!("HTTP/1.1 {status} ")),
                    "{response}"
                );
                assert!(
                    head.contains(&format!("\r\ncontent-length: {length}")),
                    "{head}"
                );
                assert!(!head.contains(omitted), "{head}");
                assert!(body.is_empty(), "{response}");
            }
            shutdown.cancel();
        })
        .await;
}
