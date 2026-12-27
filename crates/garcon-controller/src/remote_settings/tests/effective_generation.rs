use std::{cell::Cell, net::SocketAddr, time::Duration};

use garcon_http::{
    http_route::{HttpRouteOptions, HttpRouter},
    http_route_types::{AuthenticateHttpRequest, RouteFuture, RouteResponse, ServerPrincipal},
    listener::{HttpRequest, Listener},
    routes::app_settings::create_app_settings_routes,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
    sync::oneshot,
    time::timeout,
};
use tokio_util::sync::CancellationToken;

use super::*;

const PATH: &str = "/api/v1/app/generation/effective";
type Hold = (oneshot::Sender<()>, oneshot::Receiver<()>);

struct Fixture {
    settings: Rc<SettingsStore>,
    hold: Cell<Option<Hold>>,
    fail: Cell<bool>,
}

#[async_trait(?Send)]
impl SettingsGenerationDiscovery for Fixture {
    fn local_generation_inventory(&self) -> ExecutorResult<GenerationInventory> {
        Ok([(
            "amp".to_owned(),
            Some(AgentGeneration {
                priority: Number(1.0),
                model: "synthetic-auto-model".into(),
            }),
        )]
        .into())
    }

    async fn auth_for(&self, agents: &HashSet<String>) -> ExecutorResult<AgentAuthMap> {
        assert_eq!(agents, &HashSet::from(["amp".to_owned()]));
        let (entered, release) = self.hold.take().expect("expected only one discovery");
        entered.send(()).unwrap();
        release.await?;
        Ok(AgentAuthMap::default())
    }

    async fn readiness_for(
        &self,
        _: &AgentAuthMap,
        _: &HashSet<String>,
    ) -> ExecutorResult<AgentReadinessMap> {
        Ok(AgentReadinessMap::default())
    }

    async fn catalog_for(&self, _: &str) -> ExecutorResult<Option<AgentCatalogEntry>> {
        panic!("the selected generation model is already known")
    }
}

#[async_trait(?Send)]
impl RemoteSettingsSource for Fixture {
    async fn remote_settings_snapshot(&self) -> ExecutorResult<AppSettingsSnapshot> {
        panic!("the effective route does not read an app settings snapshot")
    }
}

#[async_trait(?Send)]
impl AppSettingsHost for Fixture {
    fn admit_telegram_change(&self) -> WriteAdmission {
        panic!("this request does not change Telegram notifications")
    }

    async fn telegram_changes_settled(&self) {}

    async fn enable_telegram(&self, _: u64, _: &Map<String, Value>) -> ExecutorResult<()> {
        panic!("this request does not enable Telegram notifications")
    }

    async fn effective_generation_settings(
        &self,
    ) -> ExecutorResult<EffectiveGenerationSettingsWireResponse> {
        if self.fail.get() {
            return Err("synthetic private generation failure".into());
        }
        read_effective_generation_settings(&self.settings, self).await
    }

    async fn assert_generation_selections_supported(
        &self,
        _: &Map<String, Value>,
    ) -> ExecutorResult<()> {
        panic!("the effective route does not validate a mutation")
    }

    async fn set_search_enabled(&self, _: bool) -> Result<(), SearchSettingsError> {
        panic!("the effective route does not write settings")
    }
}

struct Auth;

impl AuthenticateHttpRequest for Auth {
    fn authenticate<'a>(
        &'a self,
        request: &'a HttpRequest,
    ) -> RouteFuture<'a, Result<ServerPrincipal, Box<RouteResponse>>> {
        Box::pin(async {
            if request.headers().contains_key("authorization") {
                Ok(ServerPrincipal::Local)
            } else {
                let mut rejection = RouteResponse::default();
                *rejection.status_mut() = 401.try_into().unwrap();
                Err(Box::new(rejection))
            }
        })
    }
}

async fn get(addr: SocketAddr, authenticated: bool) -> String {
    let auth = if authenticated {
        "Authorization: Bearer synthetic\r\n"
    } else {
        ""
    };
    let mut stream = TcpStream::connect(addr).await.unwrap();
    stream
        .write_all(
            format!("GET {PATH} HTTP/1.1\r\nHost: localhost\r\n{auth}Connection: close\r\n\r\n")
                .as_bytes(),
        )
        .await
        .unwrap();
    let mut reply = String::new();
    timeout(Duration::from_secs(3), stream.read_to_string(&mut reply))
        .await
        .unwrap()
        .unwrap();
    reply
}

fn no_store_body(reply: &str, status: u16) -> &str {
    let (headers, body) = reply.split_once("\r\n\r\n").unwrap();
    assert!(
        headers.starts_with(&format!("HTTP/1.1 {status} ")),
        "{reply}"
    );
    assert!(
        headers
            .lines()
            .any(|line| line.eq_ignore_ascii_case("cache-control: no-store")),
        "{headers}"
    );
    body
}

#[tokio::test]
async fn effective_generation_captures_saved_settings_and_is_not_cacheable() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let settings = SettingsStore::open(root.path().to_str().unwrap(), Default::default())
                .await
                .unwrap();
            let saved = |model| json!({"commitMessage": {"agentId": "codex", "model": model}});
            settings
                .set_ui_settings(saved("before").as_object().unwrap())
                .await
                .unwrap();
            let version = settings.snapshot().remote_settings_version;
            let (entered, in_probe) = oneshot::channel();
            let (release, waiting) = oneshot::channel();
            let fixture = Rc::new(Fixture {
                settings: settings.clone(),
                hold: Cell::new(Some((entered, waiting))),
                fail: Cell::new(false),
            });
            let shutting_down = Rc::new(Cell::new(false));
            let router = Rc::new(HttpRouter::new(
                create_app_settings_routes(settings.clone(), fixture.clone()),
                HttpRouteOptions {
                    base_path: String::new(),
                    auth_disabled: false,
                    compression_enabled: false,
                    server_instance_id: None,
                    shutting_down: shutting_down.clone(),
                },
                Rc::new(Auth),
            ));
            let listener = Listener::bind("127.0.0.1", 0, 1024, Duration::ZERO)
                .await
                .unwrap();
            let addr = listener.local_addr().unwrap();
            let stop = CancellationToken::new();
            let serve = tokio::task::spawn_local(listener.serve(
                move |request, peer| {
                    let router = router.clone();
                    async move { router.handle(request, peer).await }
                },
                stop.clone(),
            ));
            no_store_body(&get(addr, false).await, 401);

            let save = async {
                in_probe.await.unwrap();
                settings
                    .set_ui_settings(saved("after").as_object().unwrap())
                    .await
                    .unwrap();
                assert_eq!(settings.snapshot().remote_settings_version, version + 1);
                release.send(()).unwrap();
            };
            let (reply, ()) = timeout(Duration::from_secs(3), async {
                tokio::join!(get(addr, true), save)
            })
            .await
            .expect("the effective GET must wait in discovery through the settings write");
            let body: Value = garcon_js::json::from_str(no_store_body(&reply, 200)).unwrap();
            assert_eq!(body["settingsVersion"], version);
            assert_eq!(body["effective"]["commitMessage"]["model"], "before");
            assert_eq!(
                body["effective"]["chatTitle"]["model"],
                "synthetic-auto-model"
            );

            fixture.fail.set(true);
            let failed = get(addr, true).await;
            let body = no_store_body(&failed, 500);
            assert!(!body.contains("synthetic private generation failure"));

            shutting_down.set(true);
            let unavailable = get(addr, true).await;
            let body: Value = garcon_js::json::from_str(no_store_body(&unavailable, 503)).unwrap();
            assert_eq!(body["errorCode"], "SERVER_SHUTTING_DOWN");
            stop.cancel();
            serve.await.unwrap();
        })
        .await;
}
