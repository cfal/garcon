use crate::{remote_fault_test, support::remote_faults};

use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use garcon_base::{
    event_loop_stalls::ActivityTracker, json_file_store::testing::fail_directory_sync,
    log::create_logger,
};
use garcon_chats::store::{ChatRegistry, NewChatRegistryEntry};
use garcon_cli::{
    args::{
        connection_options::CliConnectionOptions,
        executor::{ExecutorCliCommand, ExecutorOperation},
    },
    client::{GarconClient, GarconClientError},
    commands::executor::run_executor_command,
    errors::CliErrorPhase,
    output::CliOutput,
};
use garcon_contract::{
    chat_title_contracts::{CHAT_TITLE_MAX_BYTES, UpdateChatTitleRequest},
    cli_runtime_paths::RuntimeSelection,
    executors::{CreateExecutorRequest, ExecutorConnectionTarget},
    preambles::ChatPreambleSelection,
    server_runtime::CliContext,
};
use garcon_http::{
    cli_listener::{CliListener, CliListenerOptions},
    compose_routes::{RouteMap, compose_routes},
    controller_cli_routes::HttpControllerCliRoutes,
    http_route_types::Route,
    routes::{
        executors::create_executor_management_routes, session_name::create_session_name_routes,
    },
};
use garcon_remote_client::{
    executor_manager::{ExecutorManager, ExecutorManagerOptions},
    executor_manager_ports::BindReverseRequests,
    remote_client::RemoteExecutorClientFactory,
};
use garcon_stores::{executors::config_store::ExecutorConfigStore, settings::SettingsStore};
use remote_faults::{
    cli::{CONTROLLER, bind_discoverable_dispatcher, discover_client},
    in_both_directions_with_reverse_requests,
};
use serde_json::Value;
use tokio::task::{LocalSet, spawn_local};
use tokio_util::sync::CancellationToken;

const CHAT: &str = "1785337200123456";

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
        let manager = ExecutorManager::start_without_local(ExecutorManagerOptions {
            config: ExecutorConfigStore::open(path).await.unwrap(),
            remote_factory: Rc::new(RemoteExecutorClientFactory),
            credentials: Rc::new(garcon_remote_client::executor_manager::DeniedExecutorCredentials),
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
            let listener = CliListener::bind(
                stores.workspace.path(),
                CliContext {
                    server_instance_id: CONTROLLER.into(),
                    default_executor_id: "local".into(),
                    workspace_name: None,
                },
                CliListenerOptions {
                    web_origin: "http://127.0.0.1".parse().unwrap(),
                    body_limit: 32 * 1024,
                    idle_timeout: std::time::Duration::from_secs(10),
                    quiescing: Rc::default(),
                    routes: Rc::new(HttpControllerCliRoutes::new(&stores.routes())),
                    activities: Rc::new(ActivityTracker::default()),
                },
            )
            .await
            .unwrap();
            let stop = CancellationToken::new();
            let serving = spawn_local(listener.serve(stop.clone()));
            let client = discover_client(
                stores.workspace.path().to_str().unwrap(),
                RuntimeSelection::Controller,
            )
            .await;
            assert_eq!(client.default_executor_id(), "local");
            mutation.check(&client, &stores).await;
            stop.cancel();
            serving.await.unwrap().unwrap();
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
        let (dispatch, described) =
            bind_discoverable_dispatcher(Rc::new(HttpControllerCliRoutes::new(&stores.routes())));
        for rpc in endpoints.take() {
            dispatch(rpc);
        }
        fixture.start_cli_gateway().await;
        let client = discover_client(&fixture.project, RuntimeSelection::Executor).await;
        assert!(described.get());
        assert_eq!(client.default_executor_id(), fixture.client.id());
        mutation.check(&client, &stores).await;
        stores.manager.dispose().await.unwrap();
    })
    .await;
}

async fn assert_title(client: &GarconClient, stores: &Stores) {
    let title = "\u{1f600}".repeat(CHAT_TITLE_MAX_BYTES / 4);
    let request = |title| UpdateChatTitleRequest {
        chat_id: CHAT.into(),
        title: format!(" {title} "),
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
    let missing = client
        .update_chat_title(
            &UpdateChatTitleRequest {
                chat_id: "not-a-registry-id".into(),
                title: "Never stored".into(),
            },
            None,
        )
        .await
        .unwrap_err();
    let GarconClientError::Http(missing) = missing else {
        panic!("{missing}");
    };
    assert_eq!(missing.status, 404);
    assert_eq!(missing.error_code.as_deref(), Some("SESSION_NOT_FOUND"));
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
