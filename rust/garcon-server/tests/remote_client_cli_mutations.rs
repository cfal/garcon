//! Mirrors cli-title-mutation.test.js and executor-cli-mutation.test.ts.

#[path = "support/remote_faults/mod.rs"]
mod remote_faults;

use std::{
    cell::{Cell, RefCell},
    net::SocketAddr,
    rc::Rc,
};

use garcon_base::{json_file_store::testing::fail_directory_sync, log::create_logger};
use garcon_chats::store::{ChatRegistry, NewChatRegistryEntry};
use garcon_cli::{
    connection_options::CliConnectionOptions,
    discovery::RuntimeConnection,
    errors::CliErrorPhase,
    executor_args::{ExecutorCliCommand, ExecutorOperation},
    executor_commands::run_executor_command,
    garcon_client::{GarconClient, GarconClientError},
    output::CliOutput,
};
use garcon_contract::{
    chat_title_contracts::{CHAT_TITLE_MAX_BYTES, UpdateChatTitleRequest},
    cli_runtime_paths::RuntimeSelection,
    executors::{CreateExecutorRequest, ExecutorConnectionTarget},
    preambles::ChatPreambleSelection,
};
use garcon_controller::server::UnavailableLocalExecutor;
use garcon_execution::{
    executor_manager::{ExecutorManager, ExecutorManagerOptions},
    executor_manager_ports::BindReverseRequests,
    remote_client::RemoteExecutorClientFactory,
};
use garcon_http::{
    compose_routes::{RouteMap, compose_routes},
    controller_cli_routes::HttpControllerCliRoutes,
    http_route::{HttpRouteOptions, HttpRouter},
    http_route_types::{
        AuthenticateHttpRequest, Route, RouteFuture, RouteResponse, ServerPrincipal,
    },
    listener::{HttpRequest, Listener},
    routes::{
        executors::create_executor_management_routes, session_name::create_session_name_routes,
    },
};
use garcon_stores::{executors::config_store::ExecutorConfigStore, settings::SettingsStore};
use remote_faults::{
    cli::{CONTROLLER, bind_dispatcher, gateway},
    in_both_directions_with_reverse_requests,
};
use serde_json::Value;
use tokio::task::{LocalSet, spawn_local};
use tokio_util::sync::CancellationToken;

const CHAT: &str = "1785337200123456";
const CAPABILITY: &str = "synthetic-direct-capability";

struct TestAuth;

impl AuthenticateHttpRequest for TestAuth {
    fn authenticate<'a>(
        &'a self,
        request: &'a HttpRequest,
    ) -> RouteFuture<'a, Result<ServerPrincipal, Box<RouteResponse>>> {
        assert_eq!(
            request.headers()["authorization"]
                .to_str()
                .unwrap()
                .strip_prefix("Bearer "),
            Some(CAPABILITY)
        );
        Box::pin(async { Ok(ServerPrincipal::Local) })
    }
}

struct Stores {
    workspace: tempfile::TempDir,
    settings: Rc<SettingsStore>,
    manager: Rc<ExecutorManager>,
    registry: Rc<ChatRegistry>,
}

impl Stores {
    async fn new() -> Self {
        let workspace = tempfile::tempdir().unwrap();
        let path = workspace.path().to_str().unwrap();
        let registry = ChatRegistry::open(workspace.path()).await.unwrap();
        registry
            .add_chat(NewChatRegistryEntry::new(
                CHAT.parse().unwrap(),
                "fixture".into(),
                "synthetic".into(),
                path.into(),
                ChatPreambleSelection {
                    revision: 0,
                    ordered_preamble_ids: vec![],
                },
            ))
            .unwrap();
        registry.flush().await.unwrap();
        let settings = SettingsStore::open(path, Default::default()).await.unwrap();
        let manager = ExecutorManager::start(ExecutorManagerOptions {
            local: Rc::new(UnavailableLocalExecutor),
            config: ExecutorConfigStore::open(path).await.unwrap(),
            remote_factory: Rc::new(RemoteExecutorClientFactory),
            resolve_credential: Rc::new(|_, _, _| Box::pin(async { Ok(None) })),
            logger: Rc::new(create_logger("remote-cli-mutations")),
        })
        .await
        .unwrap();
        Self {
            workspace,
            settings,
            manager,
            registry,
        }
    }

    fn routes(&self) -> RouteMap<Route> {
        compose_routes([
            &create_executor_management_routes(&self.manager, None, String::new()),
            &create_session_name_routes(&self.settings, self.registry.clone()),
        ])
        .unwrap()
    }

    async fn read(&self, file: &str) -> Value {
        garcon_js::json::from_slice(
            &tokio::fs::read(self.workspace.path().join(file))
                .await
                .unwrap(),
        )
        .unwrap()
    }
}

fn client(address: SocketAddr) -> GarconClient {
    GarconClient::new(RuntimeConnection {
        base_url: format!("http://127.0.0.1:{}", address.port()),
        instance_id: CONTROLLER.into(),
        endpoint_instance_id: CONTROLLER.into(),
        default_executor_id: "local".into(),
        workspace_name: None,
        workspace_dir: None,
        local_capability: CAPABILITY.into(),
    })
}

#[derive(Clone, Copy)]
enum Mutation {
    Title,
    Executor,
}

impl Mutation {
    async fn check(self, client: &GarconClient, stores: &Stores) {
        match self {
            Self::Title => assert_title(client, stores).await,
            Self::Executor => assert_executor(client, stores).await,
        }
    }
}

async fn both_cli_transports(mutation: Mutation) {
    LocalSet::new()
        .run_until(async {
            let stores = Stores::new().await;
            let route = Rc::new(
                HttpRouter::new(
                    stores.routes(),
                    HttpRouteOptions {
                        base_path: String::new(),
                        auth_disabled: false,
                        compression_enabled: false,
                        server_instance_id: Some(CONTROLLER.into()),
                        shutting_down: Rc::default(),
                        unported_log: None,
                    },
                    Rc::new(TestAuth),
                )
                .unwrap(),
            );
            let listener = Listener::bind("0.0.0.0", 0, 32 * 1024, 10).await.unwrap();
            let client = client(listener.local_addr().unwrap());
            let stop = CancellationToken::new();
            let serving = spawn_local(listener.serve(
                move |request, peer| {
                    let route = route.clone();
                    async move { route.handle(request, peer).await }
                },
                stop.clone(),
            ));
            mutation.check(&client, &stores).await;
            stop.cancel();
            serving.await.unwrap();
            stores.manager.dispose().await.unwrap();
        })
        .await;

    let endpoints = Rc::new(RefCell::new(Vec::new()));
    let bind: BindReverseRequests = Rc::new({
        let endpoints = endpoints.clone();
        move |rpc| endpoints.borrow_mut().push(rpc)
    });
    in_both_directions_with_reverse_requests(bind, async |fixture| {
        let stores = Stores::new().await;
        let dispatch = bind_dispatcher(Rc::new(HttpControllerCliRoutes::new(
            &stores.routes(),
            None,
        )));
        for rpc in endpoints.take() {
            dispatch(rpc);
        }
        let endpoint = gateway(fixture).await;
        let client = GarconClient::new(RuntimeConnection {
            base_url: endpoint.base_url,
            instance_id: CONTROLLER.into(),
            endpoint_instance_id: endpoint.instance_id,
            default_executor_id: fixture.client.id().into(),
            workspace_name: None,
            workspace_dir: None,
            local_capability: endpoint.local_capability,
        });
        mutation.check(&client, &stores).await;
        stores.manager.dispose().await.unwrap();
    })
    .await;
}

async fn assert_title(client: &GarconClient, stores: &Stores) {
    let title = "\u{1f600}".repeat(CHAT_TITLE_MAX_BYTES / 4);
    let request = |title| UpdateChatTitleRequest {
        chat_id: CHAT.into(),
        title,
    };
    let accepted = client
        .update_chat_title(&request(title.clone()), None)
        .await
        .unwrap();
    assert!(accepted.changed);
    assert_eq!(accepted.title, title);
    let error = client
        .update_chat_title(&request(format!("{title}x")), None)
        .await
        .unwrap_err();
    let GarconClientError::Http(error) = error else {
        panic!("{error}");
    };
    assert_eq!(error.status, 400);
    assert_eq!(error.error_code.as_deref(), Some("VALIDATION_FAILED"));
    assert_eq!(
        stores.read("project-settings.json").await["chatNames"][CHAT],
        title
    );
    let _fault = fail_directory_sync(stores.workspace.path());
    let error = client
        .update_chat_title(&request("Committed without confirmation".into()), None)
        .await
        .unwrap_err();
    assert_eq!(error.diagnostic().phase, CliErrorPhase::TitleUpdate);
    assert!(error.to_string().contains("mutation outcome is unknown"));
    assert_eq!(
        stores.read("project-settings.json").await["chatNames"][CHAT],
        "Committed without confirmation"
    );
}

async fn assert_executor(client: &GarconClient, stores: &Stores) {
    let command = ExecutorCliCommand {
        connection: CliConnectionOptions {
            config_dir: stores.workspace.path().to_str().unwrap().into(),
            runtime: RuntimeSelection::Auto,
            server_url: None,
        },
        operation: ExecutorOperation::Create {
            request: CreateExecutorRequest {
                label: "Synthetic worker".into(),
                allow_executor_management: None,
                allow_controller_cli: None,
                no_tls: None,
                allow_unverified_tls: None,
                target: ExecutorConnectionTarget::ExecutorConnects {
                    advertised_url: Some("wss://controller.test/executor/{executorId}".into()),
                },
            },
        },
        json: false,
        reads_connection_from_stdin: false,
    };
    let _fault = fail_directory_sync(stores.workspace.path());
    let submissions = Cell::new(0);
    let mut stdout = Vec::new();
    let mut output = CliOutput::new(&mut stdout, std::io::sink(), false);
    let error = run_executor_command(&command, client, &mut output, None, || {
        submissions.update(|n| n + 1)
    })
    .await
    .unwrap_err();
    assert_eq!(submissions.get(), 1);
    assert!(stdout.is_empty());
    assert_eq!(error.diagnostic().phase, CliErrorPhase::Executors);
    assert!(error.to_string().contains("outcome is unknown"));
    assert_eq!(stores.manager.config.list().len(), 1);
    assert_eq!(
        stores.read("executors.json").await["executors"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
}

remote_fault_test! {
async fn title_limits_precede_writes_and_post_rename_failure_is_unknown() {
    both_cli_transports(Mutation::Title).await;
}
}

remote_fault_test! {
async fn executor_creation_that_renamed_is_uncertain_and_never_retried() {
    both_cli_transports(Mutation::Executor).await;
}
}
