use std::cell::Cell;

use garcon_base::path_boundary::resolve_real_within_base;
use garcon_contract::{error_codes::ErrorCode, file_contracts::FileTreeResponse};
use garcon_interface::{
    domain_error::as_domain_error,
    files::{ExecutionDirectoryRequest, ExecutionFileTarget, ExecutionFilesService},
};
use garcon_runtime::files::service::{FilesService, FilesServiceOptions};

use super::*;
use crate::managed_local::{EXECUTOR, ManagedLocalWorker, bind_link};

#[tokio::test]
async fn returns_a_quiet_client_closed_response_for_cancelled_local_file_requests() {
    use garcon_base::log::create_logger;
    use garcon_http::{
        http_route::{HttpRouteOptions, HttpRouter},
        http_route_types::{AuthenticateHttpRequest, RouteFuture, RouteResponse, ServerPrincipal},
        listener::{HttpRequest, RequestBody},
        routes::files::create_files_routes,
    };
    use garcon_remote_client::{
        executor_manager::{ExecutorManager, ExecutorManagerOptions},
        remote_client::RemoteExecutorClientFactory,
    };
    use garcon_stores::executors::config_store::ExecutorConfigStore;
    use http_body_util::BodyExt;
    use hyper::Request;
    use tokio_util::sync::CancellationToken;
    use url::Url;

    struct AuthDisabled;

    impl AuthenticateHttpRequest for AuthDisabled {
        fn authenticate<'a>(
            &'a self,
            _: &'a HttpRequest,
        ) -> RouteFuture<'a, Result<ServerPrincipal, Box<RouteResponse>>> {
            panic!("the fixture uses the Local principal")
        }
    }

    LocalSet::new()
        .run_until(async {
            let fixture = Home::new().await;
            let base = fixture.base.to_str().unwrap().to_owned();
            let registry = ChatRegistry::open(fixture.root.path()).await.unwrap();
            let config = ExecutorConfigStore::open(fixture.root.path().to_str().unwrap())
                .await
                .unwrap();
            let (link, url, secret) = bind_link().await;
            let manager = ExecutorManager::start_with_managed_local(
                ExecutorManagerOptions {
                    config,
                    remote_factory: Rc::new(RemoteExecutorClientFactory),
                    credentials: Rc::new(
                        garcon_remote_client::executor_manager::DeniedExecutorCredentials,
                    ),
                    logger: Rc::new(create_logger("cancelled-file-requests")),
                },
                link,
            )
            .await
            .unwrap();
            let worker = ManagedLocalWorker::launch(
                Path::new(EXECUTOR),
                Path::new(&base),
                (&url, &secret),
                &manager,
            )
            .await;
            let router = HttpRouter::new(
                create_files_routes(registry, manager.clone()),
                HttpRouteOptions {
                    base_path: String::new(),
                    auth_disabled: true,
                    compression_enabled: false,
                    server_instance_id: None,
                    shutting_down: Rc::new(Cell::new(false)),
                },
                Rc::new(AuthDisabled),
            );
            for endpoint in [
                "tree", "browse", "list", "identity", "revision", "content", "text",
            ] {
                let path = format!("/api/v1/files/{endpoint}");
                let mut url = Url::parse(&format!("http://localhost{path}")).unwrap();
                url.query_pairs_mut()
                    .append_pair("projectPath", fixture.directory.to_str().unwrap())
                    .append_pair("path", "synthetic.txt");
                let cancellation = CancellationToken::new();
                cancellation.cancel();
                let request = Request::get(url.as_str())
                    .header(hyper::header::HOST, "localhost")
                    .body(RequestBody::new(String::new(), cancellation))
                    .unwrap();
                let reply = router.handle(request, ([127, 0, 0, 1], 0).into()).await;
                assert_eq!(reply.status().as_u16(), 499, "{endpoint}");
                assert!(
                    reply
                        .into_body()
                        .collect()
                        .await
                        .unwrap()
                        .to_bytes()
                        .is_empty(),
                    "{endpoint}"
                );
            }
            manager.dispose().await.unwrap();
            assert!(worker.stop().await.success());
        })
        .await;
}

struct Home {
    root: tempfile::TempDir,
    base: std::path::PathBuf,
    directory: std::path::PathBuf,
}

impl Home {
    async fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let base = root.path().canonicalize().unwrap().join("base");
        let directory = base.join("users/me");
        fs::create_dir_all(&directory).await.unwrap();
        Self {
            root,
            base,
            directory,
        }
    }

    async fn tree(&self, home: &Path) -> FileTreeResponse {
        let tree = service(&self.base, home)
            .tree(
                ExecutionDirectoryRequest {
                    directory_path: None,
                },
                None,
            )
            .await
            .unwrap();
        serde_json::from_value(json!(tree)).unwrap()
    }

    fn expected(&self) -> Value {
        json!({
            "path":self.directory,
            "breadcrumbs":[
                {"name":"base","path":self.base},
                {"name":"users","path":self.base.join("users")},
                {"name":"me","path":self.directory},
            ],
        })
    }
}

fn service(base: &Path, home: &Path) -> FilesService {
    FilesService::new(FilesServiceOptions {
        executor_id: LOCAL_EXECUTOR_ID.into(),
        project_base_path: base.to_str().unwrap().into(),
        home_directory: Some(home.to_str().unwrap().into()),
        ..Default::default()
    })
}

#[tokio::test]
async fn returns_a_canonical_home_target_inside_the_configured_base() {
    let fixture = Home::new().await;
    assert_eq!(
        json!(fixture.tree(&fixture.directory).await.home_directory),
        fixture.expected()
    );
}

#[tokio::test]
async fn canonicalizes_an_in_base_symlinked_home_target() {
    let fixture = Home::new().await;
    let alias = fixture.base.join("home-alias");
    symlink(&fixture.directory, &alias).unwrap();
    assert_eq!(
        json!(fixture.tree(&alias).await.home_directory),
        fixture.expected()
    );
}

#[tokio::test]
async fn withholds_home_when_it_is_outside_the_configured_base() {
    let fixture = Home::new().await;
    let outside = fixture.root.path().join("outside");
    fs::create_dir(&outside).await.unwrap();
    let tree = fixture.tree(&outside).await;
    assert_eq!(tree.home_directory, None);
    assert!(!json!(tree).to_string().contains(outside.to_str().unwrap()));
}

#[tokio::test]
async fn withholds_home_when_an_in_base_symlink_escapes_the_configured_base() {
    let fixture = Home::new().await;
    let outside = fixture.root.path().join("outside");
    fs::create_dir(&outside).await.unwrap();
    let alias = fixture.base.join("home-alias");
    symlink(&outside, &alias).unwrap();
    let tree = fixture.tree(&alias).await;
    assert_eq!(tree.home_directory, None);
    assert!(!json!(tree).to_string().contains(outside.to_str().unwrap()));
}

#[tokio::test]
async fn withholds_home_when_the_configured_path_is_missing_or_not_a_directory() {
    let fixture = Home::new().await;
    let file = fixture.base.join("not-a-directory");
    fs::write(&file, "not a directory\n").await.unwrap();
    for home in [fixture.base.join("missing-home"), file] {
        assert_eq!(fixture.tree(&home).await.home_directory, None);
    }
}

#[tokio::test]
async fn keeps_the_file_tree_available_when_home_resolution_fails() {
    let fixture = Home::new().await;
    let tree = fixture.tree(&fixture.base.join("x".repeat(4096))).await;
    assert_eq!(tree.home_directory, None);
    assert_eq!(tree.file_root_path, fixture.base.to_str().unwrap());
    assert_eq!(tree.entries[0].name, "users");
}

#[tokio::test]
async fn accepts_canonical_directory_paths_beneath_a_symlinked_configured_base() {
    let fixture = Home::new().await;
    let alias = fixture.root.path().join("base-alias");
    symlink(&fixture.base, &alias).unwrap();
    fs::write(fixture.directory.join("synthetic.txt"), "visible")
        .await
        .unwrap();
    let tree = service(&alias, &fixture.directory)
        .tree(
            ExecutionDirectoryRequest {
                directory_path: Some(fixture.directory.to_str().unwrap().into()),
            },
            None,
        )
        .await
        .unwrap();
    assert_eq!(tree.file_root_path, fixture.base.to_str().unwrap());
    assert_eq!(tree.directory.path, fixture.directory.to_str().unwrap());
    assert_eq!(tree.entries[0].name, "synthetic.txt");
    assert_eq!(tree.entries[0].relative_path, "users/me/synthetic.txt");
}

#[tokio::test]
async fn revalidates_containment_under_the_save_lock() {
    LocalSet::new().run_until(async {
        let fixture = Home::new().await;
        let inside = fixture.base.join("target.txt");
        let outside = fixture.root.path().join("outside.txt");
        fs::write(&inside, "inside").await.unwrap();
        fs::write(&outside, "outside").await.unwrap();
        let calls = Rc::new(Cell::new(0));
        let service = FilesService::new(FilesServiceOptions {
            executor_id: LOCAL_EXECUTOR_ID.into(),
            project_base_path: fixture.base.to_str().unwrap().into(),
            resolve_save_target: Some(Rc::new({
                let outside = outside.clone();
                let calls = calls.clone();
                move |root, input| {
                    let calls = calls.clone();
                    let outside = outside.clone();
                    Box::pin(async move {
                        let count = calls.get() + 1;
                        calls.set(count);
                        let resolved = resolve_real_within_base(root, input).await?;
                        if count == 1 {
                            fs::remove_file(&resolved).await.unwrap();
                            symlink(&outside, &resolved).unwrap();
                        }
                        Ok(resolved)
                    })
                }
            })),
            ..Default::default()
        });
        let error = service.save_raw(
            ExecutionFileTarget {
                project_path: fixture.base.to_str().unwrap().into(),
                file_path: "target.txt".into(),
            },
            json!({"content":"must not escape","expectedRevision":"v1:loaded","conflictResolution":"overwrite"}),
            None,
        ).await.unwrap_err();
        let error = as_domain_error(error.as_ref()).unwrap();
        assert_eq!(error.status, 403);
        assert_eq!(error.code, ErrorCode::FILE_OUTSIDE_ROOT);
        assert_eq!(calls.get(), 2);
        assert_eq!(fs::read_to_string(&outside).await.unwrap(), "outside");
    }).await;
}
