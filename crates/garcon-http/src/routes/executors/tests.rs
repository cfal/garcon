use crate::{
    http_request::request_url,
    http_route::{invoke_raw_route, invoke_shared_route},
    http_route_types::RouteBody,
    listener::{RequestBody, panic_child},
    route_request::ForwardedCall,
};
use std::{borrow::Cow, cell::Cell, fmt::Debug, path::Path};

use garcon_base::log::create_logger;
use garcon_cases::{markers::expand_repeats, round_tripped};
use garcon_contract::{
    executor_connection_url::executor_connection_url,
    executors::{
        CreatedExecutor, LOCAL_EXECUTOR_ID, parse_create_executor_request,
        parse_update_executor_request,
    },
    strict_json,
};
use garcon_remote_client::{
    executor_manager::{ExecutorConfigGuards, ExecutorManagerOptions},
    remote_client::RemoteExecutorClientFactory,
};
use garcon_stores::executors::public_url::executor_public_url;
use garcon_test_doubles::RuntimeFake;
use http::{HeaderMap, Request, header};
use serde_json::json;
use tokio::task::LocalSet;

use super::*;

const ORIGIN: &str = "11111111-1111-4111-8111-111111111111";
const CONTROLLER: &str = "https://controller.invalid";
const ROUTE: &str = "/api/v1/executors";

fn context(forwarded: bool) -> HttpRouteContext {
    if forwarded {
        HttpRouteContext::delegated(ORIGIN.into(), || Ok(()))
    } else {
        HttpRouteContext::private_cli(None)
    }
}

fn browser() -> HttpRouteContext {
    HttpRouteContext::new(None, ([127, 0, 0, 1], 0).into())
}

struct Fixture {
    root: tempfile::TempDir,
    manager: Rc<ExecutorManager>,
}

impl Fixture {
    async fn open() -> Self {
        let root = tempfile::tempdir().unwrap();
        let config = ExecutorConfigStore::open(root.path().to_str().unwrap())
            .await
            .unwrap();
        let manager = ExecutorManager::start_with_test_local(
            ExecutorManagerOptions {
                config,
                remote_factory: Rc::new(RemoteExecutorClientFactory),
                credentials: Rc::new(
                    garcon_remote_client::executor_manager::DeniedExecutorCredentials,
                ),
                logger: Rc::new(create_logger("executor-public-url-test")),
            },
            Rc::new(RuntimeFake::offline(
                LOCAL_EXECUTOR_ID,
                "Local executor is offline",
            )),
        )
        .await
        .unwrap();
        Self { root, manager }
    }

    async fn create(
        &self,
        public: Option<&str>,
        origin: &str,
        ctx: HttpRouteContext,
        body: Value,
    ) -> (StatusCode, Value) {
        let routes = ExecutorManagementRoutes::new(
            self.manager.clone(),
            public.map(str::to_owned),
            String::new(),
        );
        let url = Url::parse(&format!("{origin}{ROUTE}")).unwrap();
        let reply = routes
            .handle(
                ExecutorManagementOperation::Create,
                body,
                url.path(),
                Some((&url, None)),
                ctx,
            )
            .await
            .unwrap();
        assert_eq!(reply.headers()[header::CACHE_CONTROL], "no-store");
        (
            reply.status(),
            garcon_js::json::from_slice(reply.body().as_deref().unwrap()).unwrap(),
        )
    }

    async fn reveal(
        &self,
        id: &str,
        public: Option<&str>,
        origin: &str,
        ctx: HttpRouteContext,
    ) -> (StatusCode, Value) {
        self.reveal_mounted(id, public, "", origin, ctx).await
    }

    async fn reveal_mounted(
        &self,
        id: &str,
        public: Option<&str>,
        base_path: &str,
        origin: &str,
        ctx: HttpRouteContext,
    ) -> (StatusCode, Value) {
        let routes = create_executor_connection_routes(
            &self.manager.config,
            public.map(str::to_owned),
            base_path.to_owned(),
        );
        let url = Url::parse(&format!("{origin}{ROUTE}/{id}/connection")).unwrap();
        let request = Request::builder()
            .uri(url.as_str())
            .body(RequestBody::new(
                http_body_util::Full::new(Default::default()),
                Default::default(),
            ))
            .unwrap();
        let reply = invoke_raw_route(
            &routes["/api/v1/executors/:executorId/connection"][&Method::GET],
            request,
            url,
            ctx,
        )
        .await
        .unwrap();
        assert_eq!(reply.headers()[header::CACHE_CONTROL], "no-store");
        let RouteBody::Buffered(Some(bytes)) = reply.body() else {
            panic!("expected JSON");
        };
        (reply.status(), garcon_js::json::from_slice(bytes).unwrap())
    }

    fn connection_revision(&self, id: &str) -> String {
        self.manager.config.browser_connection(id).unwrap().revision
    }

    async fn update(
        &self,
        id: &str,
        origin: &str,
        ctx: HttpRouteContext,
        body: Value,
    ) -> StatusCode {
        self.update_with(None, id, origin, ctx, body).await.0
    }

    async fn update_with(
        &self,
        public: Option<&str>,
        id: &str,
        origin: &str,
        ctx: HttpRouteContext,
        body: Value,
    ) -> (StatusCode, Value) {
        let routes = ExecutorManagementRoutes::new(
            self.manager.clone(),
            public.map(str::to_owned),
            String::new(),
        );
        let url = Url::parse(&format!("{origin}{ROUTE}/{id}")).unwrap();
        let reply = routes
            .handle(
                ExecutorManagementOperation::Update,
                body,
                url.path(),
                Some((&url, None)),
                ctx,
            )
            .await
            .unwrap();
        let body = reply
            .body()
            .as_deref()
            .map(|bytes| garcon_js::json::from_slice(bytes).unwrap())
            .unwrap_or(Value::Null);
        (reply.status(), body)
    }

    async fn persisted(&self, id: &str) -> RemoteExecutorConnection {
        ExecutorConfigStore::open(self.root.path().to_str().unwrap())
            .await
            .unwrap()
            .require(id)
            .unwrap()
            .connection
    }

    async fn dispose(self) {
        self.manager.dispose().await.unwrap();
    }
}

fn input(label: &str) -> Value {
    json!({"label":label,"direction":"executor-connects"})
}

fn connection(body: &Value) -> &str {
    body["connectionUrl"].as_str().unwrap()
}

#[tokio::test]
async fn direct_onboarding_suggests_the_request_host_without_saving_it() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::open().await;
            let (status, created) = f
                .create(
                    None,
                    "https://browser.test",
                    context(false),
                    input("Inherited"),
                )
                .await;
            assert_eq!(status, StatusCode::OK);
            let id = created["id"].as_str().unwrap();
            assert!(
                connection(&created)
                    .starts_with(&format!("wss://browser.test/executor/{id}#secret="))
            );
            let (status, reveal) = f
                .reveal(id, None, "https://another-browser.test", context(false))
                .await;
            assert_eq!(status, StatusCode::OK);
            assert!(
                connection(&reveal)
                    .starts_with(&format!("wss://another-browser.test/executor/{id}#secret="))
            );
            assert!(matches!(
                f.persisted(id).await,
                RemoteExecutorConnection::ExecutorConnects {
                    advertised_url: None,
                    ..
                }
            ));
            f.dispose().await;
        })
        .await;
}

#[tokio::test]
async fn browser_onboarding_and_reveal_return_only_secret_free_projections() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::open().await;
            let (status, created) = f
                .create(None, "https://browser.test", browser(), input("Browser"))
                .await;
            assert_eq!(status, StatusCode::OK);
            let id = created["id"].as_str().unwrap().to_owned();
            assert_eq!(
                created,
                json!({"id": id, "revision": f.connection_revision(&id), "direction": "executor-connects", "noTls": false, "allowUnverifiedTls": false})
            );
            let (status, revealed) = f
                .reveal(&id, None, "https://browser.test", browser())
                .await;
            assert_eq!(status, StatusCode::OK);
            assert_eq!(
                revealed,
                json!({"revision": f.connection_revision(&id), "direction": "executor-connects", "noTls": false, "allowUnverifiedTls": false})
            );
            let (_, exported) = f
                .reveal(&id, None, "https://browser.test", context(false))
                .await;
            let secret = connection(&exported).split("#secret=").nth(1).unwrap().to_owned();
            assert!(!created.to_string().contains(&secret));
            assert!(!revealed.to_string().contains(&secret));
            let listener_secret = format!("{}A", "B".repeat(42));
            let listener = json!({
                "label": "Browser listener", "direction": "controller-connects", "noTls": true,
                "connectionUrl": format!("ws://worker.test/executor#secret={listener_secret}"),
            });
            let (status, created) = f
                .create(None, "https://browser.test", browser(), listener)
                .await;
            assert_eq!(status, StatusCode::OK);
            let id = created["id"].as_str().unwrap().to_owned();
            assert_eq!(created["targetUrl"], "ws://worker.test/executor");
            assert!(!created.to_string().contains(&listener_secret));
            let (_, revealed) = f
                .reveal(&id, None, "https://browser.test", browser())
                .await;
            assert_eq!(
                revealed,
                json!({"revision": f.connection_revision(&id), "direction": "controller-connects", "targetUrl": "ws://worker.test/executor", "noTls": true, "allowUnverifiedTls": false})
            );
            f.dispose().await;
        })
        .await;
}

#[tokio::test]
async fn cli_exports_reuse_the_browser_onboarding_address_instead_of_the_listener_origin() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::open().await;
            let (status, created) = f
                .create(None, "http://workstation.lan:8080", browser(), json!({"label":"Lan","direction":"executor-connects","noTls":true}))
                .await;
            assert_eq!(status, StatusCode::OK);
            let id = created["id"].as_str().unwrap().to_owned();
            assert_eq!(
                created,
                json!({"id": id, "revision": f.connection_revision(&id), "direction": "executor-connects", "noTls": true, "allowUnverifiedTls": false})
            );
            let (status, exported) = f
                .reveal(&id, None, "http://127.0.0.1:4100", context(false))
                .await;
            assert_eq!(status, StatusCode::OK, "{exported}");
            assert!(
                connection(&exported).starts_with(&format!("ws://workstation.lan:8080/executor/{id}#secret=")),
                "{exported}"
            );
            let (_, remounted) = f
                .reveal_mounted(&id, None, "/tools", "http://127.0.0.1:4100", context(false))
                .await;
            assert!(
                connection(&remounted).starts_with(&format!("ws://workstation.lan:8080/tools/executor/{id}#secret=")),
                "{remounted}"
            );
            let (_, configured) = f
                .reveal(&id, Some("https://public.example.test/garcon"), "http://127.0.0.1:4100", context(false))
                .await;
            assert!(connection(&configured).starts_with(&format!("wss://public.example.test/garcon/executor/{id}#secret=")));
            let (_, cli_created) = f
                .create(None, "http://127.0.0.1:4100", context(false), json!({"label":"Cli","direction":"executor-connects","noTls":true}))
                .await;
            let cli_id = cli_created["id"].as_str().unwrap();
            assert!(matches!(
                f.persisted(cli_id).await,
                RemoteExecutorConnection::ExecutorConnects { advertised_url: None, public_base: None }
            ));
            f.dispose().await;
        })
        .await;
}

#[tokio::test]
async fn converting_a_listener_to_a_dialing_worker_exports_the_controller_address() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::open().await;
            let listener_secret = format!("{}A", "C".repeat(42));
            let (status, created) = f
                .create(
                    None,
                    "http://workstation.lan:8080",
                    browser(),
                    json!({
                        "label": "Converted", "direction": "controller-connects", "noTls": true,
                        "connectionUrl": format!("ws://listener.lan:9000/executor#secret={listener_secret}"),
                    }),
                )
                .await;
            assert_eq!(status, StatusCode::OK);
            let id = created["id"].as_str().unwrap().to_owned();
            let status = f
                .update(
                    &id,
                    "http://workstation.lan:8080",
                    browser(),
                    json!({"connection": {"direction": "executor-connects", "noTls": true, "expectedRevision": f.connection_revision(&id)}}),
                )
                .await;
            assert_eq!(status, StatusCode::OK);
            let persisted = f.persisted(&id).await;
            assert!(matches!(
                &persisted,
                RemoteExecutorConnection::ExecutorConnects { advertised_url: None, public_base: Some(base) }
                    if base == "http://workstation.lan:8080/"
            ), "{}", serde_json::to_string(&persisted).unwrap());
            let (status, exported) = f
                .reveal(&id, None, "http://127.0.0.1:4100", context(false))
                .await;
            assert_eq!(status, StatusCode::OK, "{exported}");
            assert_eq!(
                connection(&exported),
                format!("ws://workstation.lan:8080/executor/{id}#secret={listener_secret}")
            );
            assert!(!exported.to_string().contains("listener.lan"));
            let status = f
                .update(
                    &id,
                    "http://workstation.lan:8080",
                    browser(),
                    json!({"connection": {"direction": "controller-connects", "noTls": true}}),
                )
                .await;
            assert_eq!(status, StatusCode::BAD_REQUEST);
            f.dispose().await;
        })
        .await;
}

#[tokio::test]
async fn a_browser_update_records_the_address_an_existing_dialing_executor_lacks() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::open().await;
            let (status, created) = f
                .create(None, CONTROLLER, context(false), json!({"label":"Existing","direction":"executor-connects","noTls":true}))
                .await;
            assert_eq!(status, StatusCode::OK, "{created}");
            let id = created["id"].as_str().unwrap().to_owned();
            let rename = |label: &str| json!({"label": label});
            let public = Some("https://public.example.test/garcon");
            for (public, origin, ctx, label) in [
                (None, "http://127.0.0.1:4100", context(false), "Renamed by CLI"),
                (public, "http://workstation.lan:8080", browser(), "Renamed with public URL"),
            ] {
                let (status, reply) = f.update_with(public, &id, origin, ctx, rename(label)).await;
                assert_eq!(status, StatusCode::OK, "{reply}");
                assert!(matches!(
                    f.persisted(&id).await,
                    RemoteExecutorConnection::ExecutorConnects { advertised_url: None, public_base: None }
                ), "{label}");
            }
            for (origin, label) in [
                ("http://workstation.lan:8080", "Renamed in browser"),
                ("http://other.lan:8080", "Renamed elsewhere"),
            ] {
                let status = f.update(&id, origin, browser(), rename(label)).await;
                assert_eq!(status, StatusCode::OK);
                assert!(matches!(
                    f.persisted(&id).await,
                    RemoteExecutorConnection::ExecutorConnects { advertised_url: None, public_base: Some(base) }
                        if base == "http://workstation.lan:8080/"
                ), "{label}");
            }
            let (status, exported) = f
                .reveal(&id, None, "http://127.0.0.1:4100", context(false))
                .await;
            assert_eq!(status, StatusCode::OK, "{exported}");
            assert!(
                connection(&exported).starts_with(&format!("ws://workstation.lan:8080/executor/{id}#secret=")),
                "{exported}"
            );
            f.dispose().await;
        })
        .await;
}

#[tokio::test]
async fn a_conversion_without_a_usable_or_bounded_export_address_is_refused_before_saving() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::open().await;
            let listener_secret = format!("{}A", "D".repeat(42));
            let (status, created) = f
                .create(
                    None,
                    CONTROLLER,
                    context(false),
                    json!({
                        "label": "Unconverted", "direction": "controller-connects", "noTls": true,
                        "connectionUrl": format!("ws://listener.lan:9000/executor#secret={listener_secret}"),
                    }),
                )
                .await;
            assert_eq!(status, StatusCode::OK, "{created}");
            let id = created["id"].as_str().unwrap().to_owned();
            let convert = json!({"connection": {"direction": "executor-connects", "noTls": false, "expectedRevision": f.connection_revision(&id)}});
            let base = "https://controller.test/";
            let example = executor_connection_url(
                executor_public_url(base, &id).unwrap().as_str(),
                &listener_secret,
            )
            .unwrap();
            let maximum = format!("{base}{}/", "a".repeat(4096 - example.len() - 1));
            let oversized = format!("{}a/", maximum.trim_end_matches('/'));
            let refusals = [
                (None, context(true), "GARCON_PUBLIC_URL"),
                (Some(oversized.as_str()), context(false), "4096"),
            ];
            for (public, ctx, reason) in refusals {
                let (status, refusal) = f
                    .update_with(public, &id, "https://forged-host.test", ctx, convert.clone())
                    .await;
                assert_eq!(status, StatusCode::BAD_REQUEST, "{refusal}");
                assert_eq!(refusal["errorCode"], "VALIDATION_FAILED");
                assert!(refusal["error"].as_str().unwrap().contains(reason), "{refusal}");
                assert!(matches!(
                    f.persisted(&id).await,
                    RemoteExecutorConnection::ControllerConnects { target_url } if target_url == "ws://listener.lan:9000/executor"
                ));
            }
            let (status, converted) = f
                .update_with(Some(&maximum), &id, CONTROLLER, context(false), convert)
                .await;
            assert_eq!(status, StatusCode::OK, "{converted}");
            let (_, exported) = f.reveal(&id, Some(&maximum), CONTROLLER, context(false)).await;
            assert_eq!(connection(&exported).len(), 4096);
            f.dispose().await;
        })
        .await;
}

#[tokio::test]
async fn only_cli_exports_derive_and_validate_the_connection_url() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::open().await;
            let (status, created) = f
                .create(
                    None,
                    "https://browser.test",
                    context(false),
                    input("Unreachable"),
                )
                .await;
            assert_eq!(status, StatusCode::OK);
            let id = created["id"].as_str().unwrap().to_owned();
            let unreachable = "http://0.0.0.0:7400";
            let (status, revealed) = f.reveal(&id, None, unreachable, browser()).await;
            assert_eq!(status, StatusCode::OK);
            assert!(revealed.get("connectionUrl").is_none(), "{revealed}");
            let (status, exported) = f.reveal(&id, None, unreachable, context(false)).await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{exported}");
            assert!(
                exported["error"]
                    .as_str()
                    .unwrap()
                    .starts_with("Public URL must have a reachable HTTP(S) host"),
                "{exported}"
            );
            f.dispose().await;
        })
        .await;
}

#[tokio::test]
async fn executor_onboarding_and_connection_export_use_one_request_origin() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::open().await;
            let manage = create_executor_management_routes(&f.manager, None, String::new());
            let reveal = create_executor_connection_routes(&f.manager.config, None, String::new());
            for (target, advertised) in [
                ("", "ws://header.local:8081"),
                ("https://target.local:8443", "wss://target.local:8443"),
            ] {
                let send = async |route: &Route, method: Method, path: String, body: String| {
                    let request = Request::builder()
                        .method(method)
                        .uri(format!("{target}{path}"))
                        .header(header::HOST, "header.local:8081")
                        .header(header::CONTENT_TYPE, "application/json")
                        .body(RequestBody::new(
                            http_body_util::Full::new(body.into()),
                            Default::default(),
                        ))
                        .unwrap();
                    let url = request_url(&request).unwrap();
                    let response = invoke_raw_route(route, request, url, context(false))
                        .await
                        .unwrap();
                    assert_eq!(response.status(), StatusCode::OK);
                    let RouteBody::Buffered(Some(body)) = response.body() else {
                        panic!("expected JSON");
                    };
                    garcon_js::json::from_slice::<Value>(body).unwrap()
                };
                let created = send(
                    &manage[ROUTE][&Method::POST],
                    Method::POST,
                    ROUTE.into(),
                    input(advertised).to_string(),
                )
                .await;
                let id = created["id"].as_str().unwrap();
                assert!(
                    connection(&created)
                        .starts_with(&format!("{advertised}/executor/{id}#secret="))
                );
                let exported = send(
                    &reveal["/api/v1/executors/:executorId/connection"][&Method::GET],
                    Method::GET,
                    format!("{ROUTE}/{id}/connection"),
                    String::new(),
                )
                .await;
                assert_eq!(connection(&exported), connection(&created));
            }
            f.dispose().await;
        })
        .await;
}

#[tokio::test]
async fn inherited_connection_urls_enforce_the_complete_url_limit_before_saving_and_on_reveal() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::open().await;
            let base = "https://controller.test/";
            let example = executor_connection_url(
                executor_public_url(base, ORIGIN).unwrap().as_str(),
                &"A".repeat(43),
            )
            .unwrap();
            let maximum = format!("{base}{}/", "a".repeat(4096 - example.len() - 1));
            let oversized = format!("{}a/", maximum.trim_end_matches('/'));
            for forwarded in [false, true] {
                let (status, body) = f
                    .create(
                        Some(&oversized),
                        CONTROLLER,
                        context(forwarded),
                        input("Too long"),
                    )
                    .await;
                assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
                assert_eq!(body["errorCode"], "VALIDATION_FAILED");
                assert!(body["error"].as_str().unwrap().contains("4096"));
                let disk = ExecutorConfigStore::open(f.root.path().to_str().unwrap())
                    .await
                    .unwrap();
                assert!(disk.list().is_empty());
            }
            let (status, made) = f
                .create(Some(&maximum), CONTROLLER, context(true), input("At limit"))
                .await;
            assert_eq!(status, StatusCode::OK, "{made}");
            let id = made["id"].as_str().unwrap();
            assert_eq!(connection(&made).len(), 4096);
            assert_eq!(
                strict_json::decode::<CreatedExecutor>(&made)
                    .ok()
                    .map(|created| created.id)
                    .as_deref(),
                Some(id)
            );
            assert!(matches!(
                f.persisted(id).await,
                RemoteExecutorConnection::ExecutorConnects {
                    advertised_url: None,
                    ..
                }
            ));
            let (status, refusal) = f
                .reveal(id, Some(&oversized), CONTROLLER, context(true))
                .await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{refusal}");
            assert_eq!(refusal["errorCode"], "VALIDATION_FAILED");
            assert!(refusal["error"].as_str().unwrap().contains("4096"));
            let (status, restored) = f
                .reveal(id, Some(&maximum), CONTROLLER, context(true))
                .await;
            assert_eq!(status, StatusCode::OK);
            assert_eq!(connection(&restored), connection(&made));
            f.dispose().await;
        })
        .await;
}

#[tokio::test]
async fn forwarded_executor_grant_changes_never_reach_configuration_storage() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::open().await;
            let file = f.root.path().join("executors.json");
            let public_url = "https://public.test";
            let ctx = || HttpRouteContext::delegated(ORIGIN.into(), || Ok(()));
            let keys = ["allowControllerCli", "allowExecutorManagement"];
            let assert_denied = |status, body: Value, key| {
                assert_eq!(status, StatusCode::FORBIDDEN, "{key}");
                assert_eq!(body["errorCode"], "CLI_ACCESS_DENIED", "{key}");
                assert_eq!(
                    body["error"], "A forwarded executor request cannot change CLI grants",
                    "{key}"
                );
            };
            for key in keys {
                let mut request = input("Forbidden synthetic worker");
                request[key] = json!(true);
                let (status, body) = f.create(Some(public_url), CONTROLLER, ctx(), request).await;
                assert_denied(status, body, key);
                assert!(f.manager.config.list().is_empty());
                assert!(!tokio::fs::try_exists(&file).await.unwrap());
            }

            let routes = ExecutorManagementRoutes::new(
                f.manager.clone(),
                Some(public_url.into()),
                String::new(),
            );
            for value in [true, false] {
                let mut seed = input(if value {
                    "Synthetic ungranted worker"
                } else {
                    "Synthetic granted worker"
                });
                for key in keys {
                    seed[key] = json!(!value);
                }
                let existing = f
                    .manager
                    .create(
                        seed,
                        Some(ExecutorPublicBase::Current(public_url.into())),
                        None,
                    )
                    .await
                    .unwrap();
                assert_ne!(existing.id, ORIGIN);
                let url = Url::parse(&format!("{CONTROLLER}{ROUTE}/{}", existing.id)).unwrap();
                let before = tokio::fs::read(&file).await.unwrap();
                for key in keys {
                    let mut request = json!({"label":"Refused update"});
                    request[key] = json!(value);
                    let reply = routes
                        .handle(
                            ExecutorManagementOperation::Update,
                            request,
                            url.path(),
                            Some((&url, None)),
                            ctx(),
                        )
                        .await
                        .unwrap();
                    let body =
                        garcon_js::json::from_slice(reply.body().as_deref().unwrap()).unwrap();
                    assert_denied(reply.status(), body, key);
                    let current = f.manager.config.require(&existing.id).unwrap();
                    assert_eq!(current.label, existing.label);
                    assert_eq!(current.allow_controller_cli, !value);
                    assert_eq!(current.allow_executor_management, !value);
                    assert!(
                        tokio::fs::read(&file).await.unwrap() == before,
                        "{key}: rejected PATCH changed the saved configuration"
                    );
                }
            }
            f.dispose().await;
        })
        .await;
}

#[tokio::test]
async fn forwarded_onboarding_rejects_missing_public_configuration_before_saving() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::open().await;
            let (status, refusal) = f
                .create(
                    None,
                    "https://forged-host.test",
                    context(true),
                    input("Missing address"),
                )
                .await;
            assert_eq!(status, StatusCode::BAD_REQUEST);
            assert_eq!(refusal["errorCode"], "VALIDATION_FAILED");
            assert!(
                refusal["error"]
                    .as_str()
                    .unwrap()
                    .contains("GARCON_PUBLIC_URL")
            );
            assert!(f.manager.config.list().is_empty());
            f.dispose().await;
        })
        .await;
}

#[tokio::test]
async fn forwarded_reveal_rejects_inherited_addresses_rather_than_returning_a_synthetic_host() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::open().await;
            let created = f
                .manager
                .create(input("Inherited"), None, None)
                .await
                .unwrap();
            let (status, refusal) = f.reveal(&created.id, None, CONTROLLER, context(true)).await;
            assert_eq!(status, StatusCode::BAD_REQUEST);
            let text = refusal.to_string();
            assert!(text.contains("GARCON_PUBLIC_URL"));
            assert!(!text.contains("controller.invalid"));
            assert!(!text.contains(&created.secret));
            f.dispose().await;
        })
        .await;
}

#[tokio::test]
async fn forwarded_creation_and_reveal_inherit_public_configuration_without_persisting_a_copy() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::open().await;
            let (status, created) = f
                .create(
                    Some("https://public.test/garcon"),
                    CONTROLLER,
                    context(true),
                    input("Inherited"),
                )
                .await;
            assert_eq!(status, StatusCode::OK);
            let id = created["id"].as_str().unwrap();
            assert!(
                connection(&created)
                    .starts_with(&format!("wss://public.test/garcon/executor/{id}#secret="))
            );
            let (status, reveal) = f
                .reveal(
                    id,
                    Some("https://replacement.test/path"),
                    CONTROLLER,
                    context(true),
                )
                .await;
            assert_eq!(status, StatusCode::OK);
            let secret = f.manager.config.require(id).unwrap().secret;
            assert_eq!(
                connection(&reveal),
                format!("wss://replacement.test/path/executor/{id}#secret={secret}")
            );
            assert!(matches!(
                f.persisted(id).await,
                RemoteExecutorConnection::ExecutorConnects {
                    advertised_url: None,
                    ..
                }
            ));
            f.dispose().await;
        })
        .await;
}

#[tokio::test]
async fn forwarded_explicit_overrides_expand_once_and_take_precedence_over_the_public_base() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::open().await;
            let mut body = input("Explicit");
            body["advertisedUrl"] = json!("wss://proxy.test/worker/{executorId}?route=synthetic");
            let (status, created) = f.create(None, CONTROLLER, context(true), body).await;
            assert_eq!(status, StatusCode::OK);
            let id = created["id"].as_str().unwrap();
            let address = format!("wss://proxy.test/worker/{id}?route=synthetic");
            let (status, reveal) = f
                .reveal(id, Some("https://unused.test"), CONTROLLER, context(true))
                .await;
            assert_eq!(status, StatusCode::OK);
            assert_eq!(connection(&reveal), connection(&created));
            assert!(connection(&created).starts_with(&format!("{address}#secret=")));
            let RemoteExecutorConnection::ExecutorConnects { advertised_url, .. } =
                f.persisted(id).await
            else {
                panic!("expected executor-connects");
            };
            assert_eq!(advertised_url.as_deref(), Some(address.as_str()));
            f.dispose().await;
        })
        .await;
}

#[tokio::test]
async fn public_url_resolution_preserves_the_cli_admission_fence_before_creation() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::open().await;
            let ctx = HttpRouteContext::delegated(ORIGIN.into(), || {
                Err(DomainError::new(
                    ErrorCode::CLI_ACCESS_DENIED,
                    "Synthetic revoked grant",
                    403,
                    false,
                ))
            });
            let (status, refusal) = f
                .create(
                    Some("https://public.test"),
                    CONTROLLER,
                    ctx,
                    input("Revoked"),
                )
                .await;
            assert_eq!(status, StatusCode::FORBIDDEN);
            assert_eq!(refusal["errorCode"], "CLI_ACCESS_DENIED");
            assert!(f.manager.config.list().is_empty());
            f.dispose().await;
        })
        .await;
}

const REMOTE: &str = "22222222-2222-4222-8222-222222222222";
const URL: &str = "wss://worker.test/executor#secret=synthetic";

fn corpus_bodies(function: &str) -> Vec<Value> {
    let corpus = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../garcon-contract/tests/cases/common/executors");
    garcon_cases::read_case_text(&corpus)
        .unwrap()
        .lines()
        .map(|line| garcon_js::json::from_str::<Value>(line).unwrap())
        .filter(|case| case["fn"] == function)
        .map(|mut case| {
            let mut args = case["args"].take();
            expand_repeats([&mut args]).unwrap();
            round_tripped(function, args.get(0))
                .unwrap()
                .map_or(Value::Null, Cow::into_owned)
        })
        .collect()
}

fn palette() -> Vec<Option<Value>> {
    [
        Value::Null,
        json!(true),
        json!(false),
        json!(0),
        json!(-0.0),
        json!(1),
        json!(""),
        json!(" "),
        json!("Worker"),
        json!(" Worker "),
        json!("executor-connects"),
        json!("controller-connects"),
        json!(URL),
        json!("L".repeat(100)),
        json!("L".repeat(101)),
        json!("u".repeat(4097)),
        json!([]),
        json!([true]),
        json!({}),
        json!({ "executor-connects": null }),
        json!({ "direction": "controller-connects", "noTls": true }),
        json!({ "direction": "executor-connects", "noTls": false, "allowUnverifiedTls": true }),
    ]
    .into_iter()
    .map(Some)
    .chain([None])
    .collect()
}

fn pair_palette() -> Vec<Option<Value>> {
    [
        Value::Null,
        json!(true),
        json!(""),
        json!(URL),
        json!("executor-connects"),
        json!("controller-connects"),
        json!({}),
    ]
    .into_iter()
    .map(Some)
    .chain([None])
    .collect()
}

fn assigned(base: &Value, assignments: &[(&str, &Option<Value>)]) -> Value {
    let mut body = base.clone();
    let entries = body.as_object_mut().unwrap();
    for (key, value) in assignments {
        match value {
            Some(value) => entries.insert((*key).to_owned(), value.clone()),
            None => entries.shift_remove(*key),
        };
    }
    body
}

fn permutations(bases: &[Value], keys: &[&str]) -> Vec<Value> {
    let mut bodies = Vec::new();
    for base in bases {
        for key in keys {
            for value in &palette() {
                bodies.push(assigned(base, &[(key, value)]));
            }
        }
        for (index, first) in keys.iter().enumerate() {
            for second in &keys[index + 1..] {
                for first_value in &pair_palette() {
                    for second_value in &pair_palette() {
                        bodies.push(assigned(
                            base,
                            &[(first, first_value), (second, second_value)],
                        ));
                    }
                }
            }
        }
    }
    bodies
}

fn non_objects() -> [Value; 6] {
    [
        Value::Null,
        json!(true),
        json!(0),
        json!("body"),
        json!([]),
        json!([{}]),
    ]
}

#[derive(Debug, Default, PartialEq)]
struct Agreement {
    accepted: usize,
    refused: usize,
}

fn agreement<T: DeserializeOwned + PartialEq + Debug>(
    bodies: impl IntoIterator<Item = Value>,
    stored_configuration_parser: fn(&Value) -> Option<T>,
) -> Agreement {
    let mut agreement = Agreement::default();
    for body in bodies {
        let read = deserialize_request::<T>(&body, ErrorCode::VALIDATION_FAILED.as_str());
        match (stored_configuration_parser(&body), read) {
            (Some(parsed), Ok(read)) => {
                assert_eq!(read, parsed, "{body}");
                agreement.accepted += 1;
            }
            (None, Err(refused)) => {
                assert!(!refused.is_unsupported_shape(), "{body}: {refused}");
                agreement.refused += 1;
            }
            (parsed, read) => panic!("{body}: parsed {parsed:?}, read {read:?}"),
        }
    }
    agreement
}

#[test]
fn the_request_reader_accepts_exactly_the_executor_creations_the_stored_configuration_parser_accepts()
 {
    let recorded = corpus_bodies("parseCreateExecutorRequest");
    assert_eq!(recorded.len(), 97);
    let recorded = agreement(recorded, parse_create_executor_request);
    assert!(
        recorded.accepted > 0 && recorded.refused > 0,
        "{recorded:?}"
    );
    let bases = [
        json!({ "label": "Worker", "direction": "executor-connects" }),
        json!({
            "label": "Worker", "direction": "executor-connects", "advertisedUrl": URL, "noTls": true,
            "allowUnverifiedTls": false, "allowControllerCli": true, "allowExecutorManagement": false,
        }),
        json!({ "label": "Worker", "direction": "controller-connects", "connectionUrl": URL }),
        json!({
            "label": "Worker", "direction": "controller-connects", "connectionUrl": URL, "noTls": false,
            "allowUnverifiedTls": true, "allowControllerCli": false, "allowExecutorManagement": true,
        }),
    ];
    let generated = agreement(
        permutations(
            &bases,
            &[
                "label",
                "direction",
                "advertisedUrl",
                "connectionUrl",
                "noTls",
                "allowUnverifiedTls",
                "allowControllerCli",
                "allowExecutorManagement",
                "enabled",
                "secret",
            ],
        )
        .into_iter()
        .chain(non_objects()),
        parse_create_executor_request,
    );
    assert_eq!(
        generated,
        Agreement {
            accepted: 692,
            refused: 11_754
        }
    );
}

#[test]
fn the_request_reader_accepts_exactly_the_executor_updates_the_stored_configuration_parser_accepts()
{
    let recorded = corpus_bodies("parseUpdateExecutorRequest");
    assert_eq!(recorded.len(), 97);
    let recorded = agreement(recorded, parse_update_executor_request);
    assert!(
        recorded.accepted > 0 && recorded.refused > 0,
        "{recorded:?}"
    );
    let populated_connection = json!({
        "direction": "controller-connects", "connectionUrl": URL, "noTls": false, "allowUnverifiedTls": true,
    });
    let bases = [
        json!({}),
        json!({ "label": "Worker" }),
        json!({
            "label": " Worker ", "enabled": true, "allowControllerCli": false, "allowExecutorManagement": true,
            "connection": populated_connection,
        }),
    ];
    let connections = [
        json!({ "direction": "executor-connects", "noTls": true }),
        populated_connection,
    ];
    let generated = agreement(
        permutations(
            &bases,
            &[
                "label",
                "enabled",
                "connection",
                "allowControllerCli",
                "allowExecutorManagement",
                "direction",
                "secret",
            ],
        )
        .into_iter()
        .chain(
            permutations(
                &connections,
                &[
                    "direction",
                    "connectionUrl",
                    "noTls",
                    "allowUnverifiedTls",
                    "label",
                    "secret",
                ],
            )
            .into_iter()
            .map(|connection| json!({ "connection": connection })),
        )
        .chain(non_objects())
        .chain(non_objects().map(|connection| json!({ "connection": connection }))),
        parse_update_executor_request,
    );
    assert_eq!(
        generated,
        Agreement {
            accepted: 344,
            refused: 6_379
        }
    );
}

fn reply(result: RouteResult) -> (StatusCode, Value) {
    let reply = no_store(result).unwrap();
    (
        reply.status(),
        garcon_js::json::from_slice(reply.body().as_deref().unwrap()).unwrap(),
    )
}

fn refusal<T: DeserializeOwned + Debug>(body: &Value) -> (StatusCode, Value) {
    reply(Err(executor_request::<T>(body).unwrap_err()))
}

fn without_message(mut envelope: Value) -> Value {
    envelope.as_object_mut().unwrap().shift_remove("error");
    envelope
}

#[test]
fn executor_request_refusals_keep_the_status_and_envelope_of_the_hand_written_parsers() {
    let (legacy_status, legacy) = reply(Err(DomainError::new_validation(
        "Invalid executor configuration",
    )
    .into()));
    assert_eq!(legacy_status, StatusCode::BAD_REQUEST);
    assert_eq!(legacy["errorCode"], "VALIDATION_FAILED");
    for body in [
        json!({ "label": "Worker", "direction": "executor-connects", "secret": "hidden" }),
        json!({ "label": "Worker", "direction": "executor-connects", "allowUnverifiedTls": true }),
        json!({ "label": " ", "direction": "executor-connects" }),
        json!(null),
    ] {
        let (status, envelope) = refusal::<CreateExecutorRequest>(&body);
        assert_eq!(status, legacy_status, "{body}");
        assert_eq!(
            without_message(envelope),
            without_message(legacy.clone()),
            "{body}"
        );
    }
    for body in [
        json!({}),
        json!({ "enabled": null }),
        json!({ "connection": { "direction": "executor-connects", "noTls": true, "allowUnverifiedTls": true } }),
    ] {
        let (status, envelope) = refusal::<UpdateExecutorRequest>(&body);
        assert_eq!(status, legacy_status, "{body}");
        assert_eq!(
            without_message(envelope),
            without_message(legacy.clone()),
            "{body}"
        );
    }
}

#[test]
fn executor_request_directions_refuse_the_object_form_of_their_variant() {
    let create = json!({ "label": "Worker", "direction": "executor-connects" });
    executor_request::<CreateExecutorRequest>(&create).unwrap();
    let mut object_form = create;
    object_form["direction"] = json!({ "executor-connects": null });
    let (status, envelope) = refusal::<CreateExecutorRequest>(&object_form);
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(envelope["errorCode"], "VALIDATION_FAILED");
    let update = json!({ "connection": { "direction": "controller-connects", "noTls": true } });
    executor_request::<UpdateExecutorRequest>(&update).unwrap();
    let mut object_form = update;
    object_form["connection"]["direction"] = json!({ "controller-connects": null });
    let (status, envelope) = refusal::<UpdateExecutorRequest>(&object_form);
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(envelope["errorCode"], "VALIDATION_FAILED");
}

#[test]
fn fully_populated_executor_requests_are_read_without_self_describing_shapes() {
    for body in [
        json!({
            "label": "Worker", "direction": "executor-connects", "advertisedUrl": URL, "noTls": true,
            "allowUnverifiedTls": false, "allowControllerCli": true, "allowExecutorManagement": true,
        }),
        json!({
            "label": "Worker", "direction": "controller-connects", "connectionUrl": URL, "noTls": false,
            "allowUnverifiedTls": true, "allowControllerCli": false, "allowExecutorManagement": false,
        }),
    ] {
        executor_request::<CreateExecutorRequest>(&body).unwrap();
    }
    executor_request::<UpdateExecutorRequest>(&json!({
        "label": "Worker", "enabled": true, "allowControllerCli": true, "allowExecutorManagement": false,
        "connection": { "direction": "controller-connects", "connectionUrl": URL, "noTls": true, "allowUnverifiedTls": true, "expectedRevision": "synthetic-revision" },
    }))
    .unwrap();
}

#[tokio::test]
async fn executor_routes_read_creations_and_updates_through_the_request_reader() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::open().await;
            let invalid_direction =
                json!({ "label": "Worker", "direction": { "executor-connects": null } });
            let (status, refusal) = f
                .create(None, CONTROLLER, context(false), invalid_direction)
                .await;
            assert_eq!(status, StatusCode::BAD_REQUEST);
            assert_eq!(refusal["errorCode"], "VALIDATION_FAILED");
            assert!(
                refusal["error"].as_str().unwrap().contains("direction"),
                "{refusal}"
            );
            let routes = ExecutorManagementRoutes::new(f.manager.clone(), None, String::new());
            let url = Url::parse(&format!("{CONTROLLER}{ROUTE}/{REMOTE}")).unwrap();
            let reply = routes
                .handle(
                    ExecutorManagementOperation::Update,
                    json!({ "enabled": null }),
                    url.path(),
                    Some((&url, None)),
                    context(false),
                )
                .await
                .unwrap();
            let (status, refusal): (StatusCode, Value) = (
                reply.status(),
                garcon_js::json::from_slice(reply.body().as_deref().unwrap()).unwrap(),
            );
            assert_eq!(status, StatusCode::BAD_REQUEST);
            assert_eq!(refusal["errorCode"], "VALIDATION_FAILED");
            assert!(
                refusal["error"].as_str().unwrap().contains("enabled"),
                "{refusal}"
            );
            assert!(f.manager.config.list().is_empty());
            f.dispose().await;
        })
        .await;
}

const INVALID_CONNECTION_URL: &str = "Invalid executor connection URL";
const INVALID_CONNECTION_CREDENTIAL: &str = "Invalid executor connection credential";
const TLS_REQUIRED: &str = "Executor connections require TLS unless no-TLS mode is explicit";
const UNSPECIFIED_ADDRESS: &str = "Replace the unspecified address with a reachable hostname or IP";

fn validation_failure(message: &str) -> (StatusCode, Value) {
    (
        StatusCode::BAD_REQUEST,
        json!({ "success": false, "error": message, "errorCode": "VALIDATION_FAILED", "retryable": false }),
    )
}

#[tokio::test]
async fn executor_creations_and_updates_refuse_invalid_urls_as_validation_failures() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::open().await;
            let secret = "A".repeat(43);
            for (body, message) in [
                (
                    json!({ "label": "Worker", "direction": "controller-connects", "connectionUrl": "not a url" }),
                    INVALID_CONNECTION_URL,
                ),
                (
                    json!({ "label": "Worker", "direction": "controller-connects", "connectionUrl": "wss://worker.invalid/executor#secret=short" }),
                    INVALID_CONNECTION_CREDENTIAL,
                ),
                (
                    json!({ "label": "Worker", "direction": "executor-connects", "advertisedUrl": "http://worker.invalid/executor" }),
                    TLS_REQUIRED,
                ),
                (
                    json!({ "label": "Worker", "direction": "executor-connects", "advertisedUrl": "wss://0.0.0.0:7400/executor" }),
                    UNSPECIFIED_ADDRESS,
                ),
            ] {
                assert_eq!(
                    f.create(None, CONTROLLER, context(false), body.clone()).await,
                    validation_failure(message),
                    "{body}"
                );
            }
            assert!(f.manager.config.list().is_empty());
            let (status, created) = f
                .create(None, CONTROLLER, context(false), input("Worker"))
                .await;
            assert_eq!(status, StatusCode::OK);
            let id = created["id"].as_str().unwrap().to_owned();
            let before = f.persisted(&id).await;
            let routes = ExecutorManagementRoutes::new(f.manager.clone(), None, String::new());
            let url = Url::parse(&format!("{CONTROLLER}{ROUTE}/{id}")).unwrap();
            for (connection_url, message) in [
                ("not a url".to_owned(), INVALID_CONNECTION_URL),
                (
                    format!("ws://worker.invalid:7400/executor#secret={secret}"),
                    TLS_REQUIRED,
                ),
            ] {
                let body = json!({ "connection": { "direction": "controller-connects", "connectionUrl": connection_url, "noTls": false } });
                let reply = routes
                    .handle(
                        ExecutorManagementOperation::Update,
                        body.clone(),
                        url.path(),
                        Some((&url, None)),
                        context(false),
                    )
                    .await
                    .unwrap();
                assert_eq!(
                    (
                        reply.status(),
                        garcon_js::json::from_slice::<Value>(reply.body().as_deref().unwrap())
                            .unwrap(),
                    ),
                    validation_failure(message),
                    "{body}"
                );
            }
            assert!(f.persisted(&id).await == before);
            f.dispose().await;
        })
        .await;
}

const GUARD_FAILURE: &str = "synthetic executor guard failure";

type Refusal = Rc<Cell<Option<fn() -> Box<dyn Error>>>>;

fn durability_unknown() -> Box<dyn Error> {
    DomainError::new(
        ErrorCode::EXECUTOR_UNAVAILABLE,
        "Executor configuration durability is unknown. Restart the controller before changing executors.",
        503,
        false,
    )
    .into()
}

fn guard_failure() -> Box<dyn Error> {
    GUARD_FAILURE.into()
}

fn refuse_removal(manager: &ExecutorManager) -> Refusal {
    let refusal: Refusal = Rc::default();
    let guard = refusal.clone();
    manager.set_guards(ExecutorConfigGuards {
        assert_removable: Rc::new(move |_: &str| guard.get().map_or(Ok(()), |error| Err(error()))),
        ..Default::default()
    });
    refusal
}

fn principal(executor_id: &str) -> HttpRouteContext {
    HttpRouteContext::new(
        Some(ServerPrincipal::Executor {
            key: "synthetic-principal".into(),
            executor_id: executor_id.into(),
        }),
        ([127, 0, 0, 1], 0).into(),
    )
}

async fn manage(
    manager: &Rc<ExecutorManager>,
    operation: ExecutorManagementOperation,
    id: &str,
    ctx: HttpRouteContext,
) -> (StatusCode, HeaderMap, Vec<u8>) {
    let routes = ExecutorManagementRoutes::new(manager.clone(), None, String::new());
    let url = Url::parse(&format!("{CONTROLLER}{ROUTE}/{id}")).unwrap();
    let reply = routes
        .handle(
            operation,
            json!({"label": "Renamed"}),
            url.path(),
            Some((&url, None)),
            ctx,
        )
        .await
        .unwrap();
    (
        reply.status(),
        reply.headers().clone(),
        reply.body().as_deref().unwrap().to_vec(),
    )
}

async fn http_raw(
    routes: &RouteMap<Route>,
    pattern: &str,
    method: Method,
    path: &str,
) -> (StatusCode, HeaderMap, Vec<u8>) {
    let url = Url::parse(&format!("{CONTROLLER}{path}")).unwrap();
    let request = Request::builder()
        .method(method.clone())
        .uri(url.as_str())
        .body(RequestBody::new(
            http_body_util::Full::new(Default::default()),
            Default::default(),
        ))
        .unwrap();
    let reply = invoke_raw_route(&routes[pattern][&method], request, url, context(false))
        .await
        .unwrap();
    let RouteBody::Buffered(Some(bytes)) = reply.body() else {
        panic!("expected JSON");
    };
    (reply.status(), reply.headers().clone(), bytes.to_vec())
}

fn assert_reply(reply: (StatusCode, HeaderMap, Vec<u8>), status: StatusCode, body: &str) {
    let (actual, headers, bytes) = reply;
    assert_eq!(actual, status, "{body}");
    assert_eq!(headers.len(), 2, "{headers:?}");
    assert_eq!(
        headers[header::CONTENT_TYPE],
        "application/json;charset=utf-8"
    );
    assert_eq!(headers[header::CACHE_CONTROL], "no-store");
    assert_eq!(String::from_utf8(bytes).unwrap(), body);
}

#[tokio::test]
async fn management_failures_keep_their_reply_bytes_status_headers_and_target() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::open().await;
            let (status, created) = f
                .create(None, CONTROLLER, context(false), input("Worker"))
                .await;
            assert_eq!(status, StatusCode::OK);
            let worker = created["id"].as_str().unwrap().to_owned();
            let refusal = refuse_removal(&f.manager);
            let not_found = r#"{"success":false,"error":"Executor not found","errorCode":"EXECUTOR_NOT_FOUND","retryable":false}"#;
            assert_reply(
                manage(
                    &f.manager,
                    ExecutorManagementOperation::Update,
                    REMOTE,
                    context(false),
                )
                .await,
                StatusCode::NOT_FOUND,
                not_found,
            );
            refusal.set(Some(durability_unknown));
            assert_reply(
                manage(
                    &f.manager,
                    ExecutorManagementOperation::Remove,
                    &worker,
                    context(false),
                )
                .await,
                StatusCode::SERVICE_UNAVAILABLE,
                r#"{"success":false,"error":"Executor configuration durability is unknown. Restart the controller before changing executors.","errorCode":"EXECUTOR_UNAVAILABLE","retryable":false}"#,
            );
            refusal.set(Some(guard_failure));
            assert_reply(
                manage(
                    &f.manager,
                    ExecutorManagementOperation::Remove,
                    &worker,
                    context(false),
                )
                .await,
                StatusCode::INTERNAL_SERVER_ERROR,
                r#"{"success":false,"error":"Internal server error","errorCode":"INTERNAL_ERROR","retryable":true}"#,
            );
            refusal.set(None);
            assert_reply(
                manage(
                    &f.manager,
                    ExecutorManagementOperation::Remove,
                    &worker,
                    principal(&worker),
                )
                .await,
                StatusCode::FORBIDDEN,
                r#"{"success":false,"error":"Delete this executor through another executor or the controller","errorCode":"CLI_ACCESS_DENIED","retryable":false}"#,
            );
            let management = create_executor_management_routes(&f.manager, None, String::new());
            assert_reply(
                http_raw(
                    &management,
                    "/api/v1/executors/:executorId",
                    Method::DELETE,
                    &format!("{ROUTE}/{REMOTE}"),
                )
                .await,
                StatusCode::NOT_FOUND,
                not_found,
            );
            let connections =
                create_executor_connection_routes(&f.manager.config, None, String::new());
            assert_reply(
                http_raw(
                    &connections,
                    "/api/v1/executors/:executorId/connection",
                    Method::GET,
                    &format!("{ROUTE}/{REMOTE}/connection"),
                )
                .await,
                StatusCode::NOT_FOUND,
                not_found,
            );
            let configured = f.manager.config.list();
            assert_eq!(configured.len(), 1);
            assert_eq!(configured[0].id, worker);
            assert_eq!(configured[0].label, "Worker");
            f.dispose().await;
        })
        .await;
}

#[test]
fn management_reports_an_unexpected_failure_once() {
    if let Some(stderr) = panic_child::stderr_of(
        "routes::executors::tests::management_reports_an_unexpected_failure_once",
    ) {
        let expected = format!("[http:error] Unhandled route error: {GUARD_FAILURE}");
        assert_eq!(stderr.matches(&expected).count(), 1, "{stderr}");
        assert_eq!(
            stderr.matches("Unhandled route error").count(),
            1,
            "{stderr}"
        );
        return;
    }
    panic_child::run_local(async {
        let f = Fixture::open().await;
        let (_, created) = f
            .create(None, CONTROLLER, context(false), input("Worker"))
            .await;
        let worker = created["id"].as_str().unwrap().to_owned();
        refuse_removal(&f.manager).set(Some(guard_failure));
        let (status, _, _) = manage(
            &f.manager,
            ExecutorManagementOperation::Remove,
            &worker,
            context(false),
        )
        .await;
        assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
        assert!(f.manager.config.get(&worker).is_some());
        f.dispose().await;
    });
}

type ExecutorReply = (StatusCode, Vec<String>, String);

fn reply_headers(headers: &HeaderMap) -> Vec<String> {
    let mut headers: Vec<String> = headers
        .iter()
        .map(|(name, value)| format!("{name}: {}", value.to_str().unwrap()))
        .collect();
    headers.sort();
    headers
}

async fn synthetic_exchange(
    route: &Route,
    method: Method,
    path: &str,
    body: &garcon_js::json::Opaque,
    ctx: HttpRouteContext,
) -> ExecutorReply {
    let url = Url::parse(&format!("http://controller.invalid{path}")).unwrap();
    let bytes = if body.is_null() {
        Vec::new()
    } else {
        garcon_js::json::to_vec(body).unwrap()
    };
    let request = Request::builder()
        .method(method)
        .uri(url.as_str())
        .header(header::ACCEPT, "application/json")
        .header(header::CONTENT_TYPE, "application/json")
        .body(RequestBody::new(
            http_body_util::Full::new(bytes.into()),
            Default::default(),
        ))
        .unwrap();
    let reply = invoke_raw_route(route, request, url, ctx).await.unwrap();
    let RouteBody::Buffered(Some(bytes)) = reply.body() else {
        panic!("expected JSON");
    };
    (
        reply.status(),
        reply_headers(reply.headers()),
        String::from_utf8(bytes.to_vec()).unwrap(),
    )
}

async fn forwarded_exchange(
    route: &Route,
    path: &str,
    body: garcon_js::json::Opaque,
    ctx: HttpRouteContext,
) -> ExecutorReply {
    let call = ForwardedCall {
        path: path.into(),
        query: Vec::new(),
        body,
        signal: Default::default(),
    };
    let Some(reply) = route.handle_forwarded(call, ctx) else {
        panic!("executor routes must be shared routes");
    };
    let reply = invoke_shared_route(reply).await.unwrap();
    let body = reply.body().as_deref().expect("expected JSON");
    (
        reply.status(),
        reply_headers(reply.headers()),
        String::from_utf8(body.to_vec()).unwrap(),
    )
}

fn delegated(executor_id: &str) -> HttpRouteContext {
    HttpRouteContext::delegated(executor_id.into(), || Ok(()))
}

#[tokio::test]
async fn forwarded_executor_requests_answer_like_the_synthetic_requests_they_replace() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::open().await;
            let (status, created) = f
                .create(None, CONTROLLER, context(false), input("Worker"))
                .await;
            assert_eq!(status, StatusCode::OK);
            let worker = created["id"].as_str().unwrap().to_owned();
            let item = format!("{ROUTE}/{worker}");
            let missing = format!("{ROUTE}/{REMOTE}");
            let reveal_worker = format!("{item}/connection");
            let reveal_missing = format!("{missing}/connection");
            let connection_pattern = "/api/v1/executors/:executorId/connection";
            for public in [None, Some("https://controller.test/")] {
                let manage = create_executor_management_routes(
                    &f.manager,
                    public.map(str::to_owned),
                    String::new(),
                );
                let reveal = create_executor_connection_routes(
                    &f.manager.config,
                    public.map(str::to_owned),
                    String::new(),
                );
                let mut cases = vec![
                    (
                        &manage[ROUTE][&Method::GET],
                        Method::GET,
                        ROUTE,
                        Value::Null,
                        ORIGIN,
                        StatusCode::OK,
                    ),
                    (
                        &manage[ROUTE][&Method::POST],
                        Method::POST,
                        ROUTE,
                        Value::Null,
                        ORIGIN,
                        StatusCode::BAD_REQUEST,
                    ),
                    (
                        &manage[ROUTE][&Method::POST],
                        Method::POST,
                        ROUTE,
                        json!([]),
                        ORIGIN,
                        StatusCode::BAD_REQUEST,
                    ),
                    (
                        &manage[ROUTE][&Method::POST],
                        Method::POST,
                        ROUTE,
                        json!({ "label": "Worker", "direction": { "executor-connects": null } }),
                        ORIGIN,
                        StatusCode::BAD_REQUEST,
                    ),
                    (
                        &manage["/api/v1/executors/:executorId"][&Method::PATCH],
                        Method::PATCH,
                        item.as_str(),
                        json!({ "enabled": false }),
                        worker.as_str(),
                        StatusCode::FORBIDDEN,
                    ),
                    (
                        &manage["/api/v1/executors/:executorId"][&Method::DELETE],
                        Method::DELETE,
                        item.as_str(),
                        Value::Null,
                        worker.as_str(),
                        StatusCode::FORBIDDEN,
                    ),
                    (
                        &manage["/api/v1/executors/:executorId"][&Method::PATCH],
                        Method::PATCH,
                        missing.as_str(),
                        json!({ "label": "Renamed" }),
                        ORIGIN,
                        StatusCode::NOT_FOUND,
                    ),
                    (
                        &manage["/api/v1/executors/:executorId"][&Method::DELETE],
                        Method::DELETE,
                        missing.as_str(),
                        Value::Null,
                        ORIGIN,
                        StatusCode::NOT_FOUND,
                    ),
                    (
                        &reveal[connection_pattern][&Method::GET],
                        Method::GET,
                        reveal_missing.as_str(),
                        Value::Null,
                        ORIGIN,
                        StatusCode::NOT_FOUND,
                    ),
                ];
                if public.is_none() {
                    cases.push((
                        &manage[ROUTE][&Method::POST],
                        Method::POST,
                        ROUTE,
                        input("Missing address"),
                        ORIGIN,
                        StatusCode::BAD_REQUEST,
                    ));
                    cases.push((
                        &reveal[connection_pattern][&Method::GET],
                        Method::GET,
                        reveal_worker.as_str(),
                        Value::Null,
                        ORIGIN,
                        StatusCode::BAD_REQUEST,
                    ));
                } else {
                    cases.push((
                        &reveal[connection_pattern][&Method::GET],
                        Method::GET,
                        reveal_worker.as_str(),
                        Value::Null,
                        ORIGIN,
                        StatusCode::OK,
                    ));
                }
                for (route, method, path, body, principal, status) in cases {
                    let body = garcon_js::json::Opaque::from_value(body);
                    let expected = synthetic_exchange(
                        route,
                        method.clone(),
                        path,
                        &body,
                        delegated(principal),
                    )
                    .await;
                    assert_eq!(
                        expected.0, status,
                        "{method} {path} {public:?} {}",
                        expected.2
                    );
                    assert_eq!(
                        forwarded_exchange(route, path, body, delegated(principal)).await,
                        expected,
                        "{method} {path} {public:?}"
                    );
                }
            }
            assert_eq!(f.manager.config.list().len(), 1);
            assert_eq!(f.manager.config.require(&worker).unwrap().label, "Worker");
            f.dispose().await;
        })
        .await;
}
