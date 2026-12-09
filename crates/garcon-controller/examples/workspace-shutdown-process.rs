//! Test-only entry point for workspace-writes-shutdown.test.ts. The controller
//! runs Local as its managed worker, named by `GARCON_EXECUTOR_BINARY`.

use std::{env, error::Error, path::Path, process::ExitCode, time::Duration};

use garcon_base::{
    json_file_store::testing::hold_rename,
    path_boundary::realpath,
    runtime_thread::{build_server_runtime, run_on_server_thread},
    workspace_lease::AcquireWorkspaceLeaseError,
};
use garcon_controller::{config::initialize_server_config, server::Controller};
use tokio::{fs, task::LocalSet, time};

fn main() -> ExitCode {
    run_on_server_thread(
        "workspace-shutdown-fixture",
        || match build_server_runtime()
            .unwrap()
            .block_on(LocalSet::new().run_until(run()))
        {
            Ok(()) => ExitCode::SUCCESS,
            Err(error) => {
                eprintln!("{error}");
                ExitCode::FAILURE
            }
        },
    )
}

async fn run() -> Result<(), Box<dyn Error>> {
    let control = env::var("GARCON_TEST_SHUTDOWN_CONTROL")?;
    let control = Path::new(&control);
    let args: Vec<_> = env::args().skip(1).collect();
    let config = initialize_server_config(&args, ".")?;
    let workspace = Path::new(&config.workspace_dir).to_owned();
    if env::var_os("GARCON_TEST_SHUTDOWN_CLAIMANT").is_some() {
        let workspace = realpath(&workspace).await?;
        time::pause();
        match Controller::start(config).await {
            Err(error)
                if matches!(error.downcast_ref::<AcquireWorkspaceLeaseError>(),
                Some(AcquireWorkspaceLeaseError::InUse(error)) if error.workspace_dir == workspace) =>
            {
                println!("second controller refused by workspace lease");
                return Ok(());
            }
            Err(error) => return Err(error),
            Ok(controller) => {
                controller.shutdown().await?;
                return Err("second controller acquired the held workspace".into());
            }
        }
    }
    let controller = Controller::start(config).await?;
    if env::var_os("GARCON_TEST_SHUTDOWN_HOLD").is_none() {
        wait_for(control, "shutdown").await?;
        return controller.shutdown().await;
    }

    tokio::select! {
        armed = wait_for(control, "arm") => armed?,
        stopped = wait_for(control, "shutdown") => {
            stopped?;
            return controller.shutdown().await;
        }
    }
    let mut gate = hold_rename(&realpath(&workspace).await?.join("chats.json"), 0);
    fs::write(control.join("armed"), []).await?;
    tokio::select! {
        held = &mut gate.entered => held?,
        shutdown = wait_for(control, "shutdown") => {
            shutdown?;
            let _ = gate.release.send(Ok(()));
            return controller.shutdown().await;
        }
    }
    fs::write(control.join("held"), []).await?;
    wait_for(control, "shutdown").await?;
    let shutdown = controller.shutdown();
    tokio::pin!(shutdown);
    tokio::select! {
        biased;
        result = &mut shutdown => {
            result?;
            Err("shutdown completed before the admitted write was released".into())
        }
        result = wait_for(control, "release") => {
            let _ = gate.release.send(result);
            shutdown.await
        }
    }
}

async fn wait_for(control: &Path, name: &str) -> std::io::Result<()> {
    let path = control.join(name);
    time::timeout(Duration::from_secs(30), async {
        while !fs::try_exists(&path).await? {
            time::sleep(Duration::from_millis(10)).await;
        }
        Ok(())
    })
    .await?
}
