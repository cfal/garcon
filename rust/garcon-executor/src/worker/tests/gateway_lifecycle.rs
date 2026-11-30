use super::*;
use garcon_base::workspace_lease::AcquireWorkspaceLeaseError;
use tokio::process::Command;

fn worker_options(root: &Path) -> ExecutorWorkerOptions {
    let root = root.to_str().unwrap();
    ExecutorWorkerOptions {
        config_dir: root.into(),
        project_base_path: root.into(),
        advertised_url: None,
        connection: WorkerConnection::Listen {
            port: 0,
            bind_address: "0.0.0.0".into(),
            tls: None,
        },
        no_tls: true,
        allow_unverified_tls: false,
    }
}

fn without_retries() -> WorkspaceLeaseOptions {
    WorkspaceLeaseOptions {
        retries: Some(0),
        ..Default::default()
    }
}

async fn assert_lease_released(data: &Path) {
    let lease = acquire_workspace_lease(data, without_retries())
        .await
        .unwrap();
    lease.release().await.unwrap();
}

#[tokio::test]
async fn gateway_startup_failure_clears_stale_metadata_and_keeps_children_on_the_unavailable_worker_role()
 {
    LocalSet::new().run_until(async {
        let root = tempfile::tempdir().unwrap();
        let data = root.path().join("executor");
        let controller_file = root.path().join("runtime.json");
        let worker_file = data.join("runtime.json");
        fs::create_dir(&data).await.unwrap();
        fs::write(&worker_file, "Synthetic predecessor metadata").await.unwrap();
        fs::write(&controller_file, "Synthetic controller metadata").await.unwrap();
        let environment = [
            ("PATH".into(), std::env::var_os("PATH").unwrap()),
            ("GARCON_RUNTIME".into(), "controller".into()),
            ("GARCON_CONFIG_DIR".into(), "synthetic-inherited-root".into()),
            ("GARCON_CLI_RUNTIME".into(), "controller".into()),
            // Bun on Windows refuses to start without SystemRoot, which a real worker inherits.
            #[cfg(windows)]
            ("SystemRoot".into(), std::env::var_os("SystemRoot").unwrap()),
        ];
        let stop = CancellationToken::new();
        let listened = Cell::new(false);
        Executor::serve_with_gateway(
            worker_options(root.path()),
            environment.to_vec(),
            stop.clone(),
            async |data_dir, worker| {
                assert!(!worker_file.exists());
                fs::create_dir(&worker_file).await.unwrap();
                let result = start_gateway(data_dir, worker).await;
                fs::remove_dir(&worker_file).await.unwrap();
                assert!(result.is_err());

                let child = Command::new("bun")
                    .current_dir(Path::new(env!("CARGO_MANIFEST_DIR")).join("../.."))
                    .env_clear()
                    .envs(worker.child_environment.iter().cloned())
                    .args(["--eval", r#"
                        import assert from 'node:assert/strict';
                        import { discoverRuntime } from './cli/discovery.ts';
                        assert.equal(process.env.GARCON_RUNTIME, 'executor');
                        assert.equal(process.env.GARCON_CLI_RUNTIME, undefined);
                        await assert.rejects(discoverRuntime({
                            configDir: process.env.GARCON_CONFIG_DIR, runtime: process.env.GARCON_RUNTIME
                        }), /no executor runtime file/);
                    "#])
                    .output().await.unwrap();
                assert!(child.status.success(), "{}", String::from_utf8_lossy(&child.stderr));
                assert_eq!(fs::read_to_string(&controller_file).await.unwrap(), "Synthetic controller metadata");
                assert!(matches!(
                    acquire_workspace_lease(&data, without_retries()).await,
                    Err(AcquireWorkspaceLeaseError::InUse(_))
                ));
                result
            },
            |url, _| {
                assert!(url.port().is_some());
                listened.set(true);
                stop.cancel();
                Ok(())
            },
        ).await.unwrap();
        assert!(listened.get(), "must start the worker listener despite the gateway failure");
        assert_lease_released(&data).await;
    }).await;
}

#[tokio::test]
async fn gateway_cleanup_errors_do_not_skip_listener_shutdown_or_lease_release_on_startup_failure()
{
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let data = root.path().join("executor");
            let link = Cell::new(None);
            let result = Executor::serve_with_gateway(
                worker_options(root.path()),
                Vec::new(),
                CancellationToken::new(),
                async |data_dir, worker| {
                    link.set(Some(Rc::clone(&worker.link)));
                    let gateway = start_gateway(data_dir, worker).await?;
                    gateway.abort_accept_loop();
                    Ok(gateway)
                },
                |url, _| {
                    let bound = url.port().unwrap();
                    std::net::TcpStream::connect(("127.0.0.1", bound)).unwrap();
                    Err("Synthetic onboarding failure".into())
                },
            )
            .await;
            let error = result.unwrap_err();
            assert!(
                error
                    .downcast_ref::<tokio::task::JoinError>()
                    .unwrap()
                    .is_cancelled()
            );
            // Another test can hold the port number by the time the failure returns, so
            // binding that port again would not say which listener held it.
            assert_eq!(
                link.take().unwrap().listener_stopped(),
                Some(true),
                "the worker listener was shut down"
            );
            assert!(!data.join("runtime.json").exists());
            assert_lease_released(&data).await;
        })
        .await;
}
