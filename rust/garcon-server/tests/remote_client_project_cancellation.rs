//! Native counterpart to integration-tests/tests/server/executor-project-cancellation.test.ts.

#[path = "support/remote_faults/mod.rs"]
mod remote_faults;

use std::{cell::Cell, error::Error, rc::Rc, time::Duration};

use futures::poll;
use garcon_base::{
    errors::abort_error,
    executor_connection_url::create_executor_secret,
    json_file_store::{JsonFileStore, JsonWriteOptions},
    log::create_logger,
    subscription::Subscription,
};
use garcon_chats::store::ChatRegistry;
use garcon_execution::{
    executor_manager::{ExecutorManager, ExecutorManagerOptions},
    executor_manager_ports::{CreateRemoteExecutor, ManagedRemoteExecutor, RemoteExecutorFactory},
};
use garcon_executor::{Executor, ExecutorOptions};
use garcon_http::{
    file_response::buffered_body,
    http_route_types::{HttpRouteContext, Route, RouteBody},
    listener::{Listener, RequestBody},
    routes::project_resolution::create_project_resolution_routes,
};
use garcon_interface::execution_runtime::ExecutorAvailability;
use garcon_runtime::projects::project_service::testing::observe_inspection;
use garcon_stores::executors::config_store::ExecutorConfigStore;
use hyper::{Method, Request};
use remote_faults::{Fixture, assert_unknown, cancelled, in_both_directions};
use serde_json::json;
use tokio::{
    io::AsyncWriteExt,
    net::TcpStream,
    sync::{Notify, oneshot},
    task::LocalSet,
    time::timeout,
};
use tokio_util::sync::CancellationToken;
use url::Url;

struct Factory(Option<Rc<dyn ManagedRemoteExecutor>>);

impl RemoteExecutorFactory for Factory {
    fn create(
        &self,
        options: CreateRemoteExecutor,
    ) -> Result<Rc<dyn ManagedRemoteExecutor>, Box<dyn Error>> {
        let client = self.0.clone().unwrap();
        assert_eq!(options.executor_id, client.id());
        Ok(client)
    }
}

async fn manager(project: &str, fixture: Option<&Fixture>) -> (Rc<ExecutorManager>, Executor) {
    if let Some(fixture) = fixture {
        JsonFileStore::default()
            .write_json_file_atomic(
                std::path::Path::new(project)
                    .join("executors.json")
                    .to_str()
                    .unwrap(),
                &json!({"version":1,"executors":[{
                    "id":fixture.client.id(), "secret":create_executor_secret().unwrap(),
                    "label":"Synthetic worker", "enabled":true, "noTls":true,
                "connection":{"kind":"executor-connects","advertisedUrl":null}
                }]}),
                JsonWriteOptions {
                    mode: Some(0o600),
                    trailing_newline: None,
                },
            )
            .await
            .unwrap();
    }
    let local = Executor::start(ExecutorOptions {
        executor_id: "local".into(),
        project_base_path: project.into(),
        terminal_runtime_id: None,
        user_shell: None,
        child_environment: None,
        integrations: None,
    })
    .await
    .unwrap();
    let manager = ExecutorManager::start(ExecutorManagerOptions {
        local: local.api(),
        config: ExecutorConfigStore::open(project).await.unwrap(),
        remote_factory: Rc::new(Factory(fixture.map(|fixture| fixture.client.clone()))),
        resolve_credential: Rc::new(|_, _, _| Box::pin(async { panic!("unexpected credentials") })),
        logger: Rc::new(create_logger("project-cancellation-test")),
    })
    .await
    .unwrap();
    if let Some(fixture) = fixture {
        let changed = Rc::new(Notify::new());
        let _availability = manager.on_availability_changed(Rc::new({
            let changed = changed.clone();
            move |_, availability| {
                if availability == ExecutorAvailability::Ready {
                    changed.notify_one();
                }
            }
        }));
        fixture.controller.current().unwrap().close(None);
        while !manager.is_ready(fixture.client.id()) {
            changed.notified().await;
        }
    }
    (manager, local)
}

fn hold_inspection() -> (Subscription, oneshot::Receiver<()>, oneshot::Receiver<()>) {
    let (entered, entry) = oneshot::channel();
    let (observed, cancelled_at_worker) = oneshot::channel();
    let hold = Cell::new(Some((entered, observed)));
    let inspection = observe_inspection(Rc::new(move |_, signal| {
        let (entered, observed) = hold.take().unwrap();
        Box::pin(async move {
            let signal = signal.unwrap();
            tokio::task::spawn_local({
                let signal = signal.clone();
                async move {
                    signal.cancelled().await;
                    observed.send(()).unwrap();
                }
            });
            entered.send(()).unwrap();
            signal.cancelled().await;
            Err(abort_error())
        })
    }));
    (inspection, entry, cancelled_at_worker)
}

async fn http_cancellation(project: &str, fixture: Option<&Fixture>) {
    let (manager, _local) = manager(project, fixture).await;
    let registry = ChatRegistry::open(std::path::Path::new(project))
        .await
        .unwrap();
    let routes = create_project_resolution_routes(registry, manager.clone());
    let Route::Ported { handler, .. } = &routes["/api/v1/projects/resolve"][&Method::GET] else {
        panic!("expected native project resolution");
    };
    let (inspection, entry, cancelled_at_worker) = hold_inspection();
    let signal = CancellationToken::new();
    let mut url = Url::parse("http://127.0.0.1/api/v1/projects/resolve").unwrap();
    let executor = fixture.map_or("local", |fixture| fixture.client.id());
    url.query_pairs_mut()
        .append_pair("projectPath", project)
        .append_pair("executorId", executor);
    let request = Request::builder()
        .uri(url.as_str())
        .body(RequestBody::empty_for_test(signal.clone()))
        .unwrap();
    let mut response = handler(
        request,
        url.clone(),
        HttpRouteContext::new(None, "127.0.0.1:0".parse().unwrap()),
    );
    let mut dispatched = fixture.map(|fixture| {
        fixture
            .from_controller
            .observe("request", "projects.inspect")
    });
    assert!(poll!(&mut response).is_pending());
    entry.await.unwrap();
    if let Some(dispatched) = &mut dispatched {
        assert_eq!(
            dispatched.recv().await.unwrap().session.executor_id,
            executor
        );
    }
    signal.cancel();
    assert_eq!(response.await.unwrap().status().as_u16(), 499);
    cancelled_at_worker.await.unwrap();
    drop(inspection);

    let (_inspection, entry, cancelled_at_worker) = hold_inspection();
    let shutdown = CancellationToken::new();
    let listener = Listener::bind("0.0.0.0", 0, 1024, 0).await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let serving = tokio::task::spawn_local(listener.serve(
        {
            let handler = handler.clone();
            let url = url.clone();
            move |request, peer| {
                let response = handler(request, url.clone(), HttpRouteContext::new(None, peer));
                async move {
                    response.await.unwrap().map(|body| match body {
                        RouteBody::Buffered(bytes) => buffered_body(bytes.unwrap_or_default()),
                        RouteBody::File(_) => panic!("expected a buffered response"),
                    })
                }
            }
        },
        shutdown.clone(),
    ));
    let mut socket = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    socket
        .write_all(
            format!(
                "GET {}?{} HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n",
                url.path(),
                url.query().unwrap()
            )
            .as_bytes(),
        )
        .await
        .unwrap();
    entry.await.unwrap();
    drop(socket);
    cancelled_at_worker.await.unwrap();
    shutdown.cancel();
    serving.await.unwrap();
    manager.dispose().await.unwrap();
}

remote_fault_test! {
async fn http_cancellation_reaches_the_project_inspector() {
    LocalSet::new()
        .run_until(timeout(Duration::from_secs(10), async {
            let local = tempfile::tempdir().unwrap();
            http_cancellation(local.path().canonicalize().unwrap().to_str().unwrap(), None).await;
        }))
        .await
        .unwrap();
    in_both_directions(async |fixture| {
        http_cancellation(&fixture.project, Some(fixture)).await;
    })
    .await;
}
}

remote_fault_test! {
async fn abandoned_mention_lookups_cancel_on_their_original_executor() {
    in_both_directions(async |fixture| {
        let (manager, _local) = manager(&fixture.project, Some(fixture)).await;
        let id = fixture.client.id();
        let (entered, entry) = oneshot::channel();
        let (observed, cancelled_at_worker) = oneshot::channel();
        let hold = Cell::new(Some((entered, observed)));
        let calls = Rc::new(Cell::new(0usize));
        let _inspection = observe_inspection(Rc::new({
            let calls = calls.clone();
            move |_, signal| {
                calls.set(calls.get() + 1);
                let hold = hold.take();
                Box::pin(async move {
                    if let Some((entered, observed)) = hold {
                        entered.send(()).unwrap();
                        signal.unwrap().cancelled().await;
                        observed.send(()).unwrap();
                        return Err(abort_error());
                    }
                    Ok(())
                })
            }
        }));
        let signal = CancellationToken::new();
        let mut dispatched = fixture
            .from_controller
            .observe("request", "projects.resolveFileMentions");
        let mut pending = Box::pin(manager.resolve_file_mentions(
            "Read @stalled.txt".into(),
            fixture.project.clone(),
            Some(id),
            cancelled(&signal),
        ));
        assert!(poll!(&mut pending).is_pending());
        entry.await.unwrap();
        assert_eq!(dispatched.recv().await.unwrap().session.executor_id, id);
        signal.cancel();
        assert_unknown(pending.await.unwrap_err().as_ref());
        cancelled_at_worker.await.unwrap();
        tokio::fs::write(
            std::path::Path::new(&fixture.project).join("next.txt"),
            "Synthetic expanded context",
        )
        .await
        .unwrap();
        let next = manager
            .resolve_file_mentions(
                "Read @next.txt".into(),
                fixture.project.clone(),
                Some(id),
                None,
            )
            .await
            .unwrap();
        assert!(next.starts_with("Read @next.txt"));
        assert!(next.contains("Synthetic expanded context"));
        assert_eq!(calls.get(), 2);
        manager.dispose().await.unwrap();
    })
    .await;
}
}
