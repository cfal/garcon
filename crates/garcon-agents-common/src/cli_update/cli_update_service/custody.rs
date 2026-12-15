use super::*;
use crate::cli_update::install_resolution::NativeCliInstaller;
use garcon_test_doubles::{SilentLogger, process_tree::TreeProbe};

enum Settlement {
    LeaderExit,
    Cancellation,
    Timeout,
}

fn service() -> CliUpdateService {
    CliUpdateService::new(CliUpdateServiceOptions {
        installer_locks: Rc::default(),
        label: "Test CLI".into(),
        definition: CliInstallDefinition {
            package_name: "test".into(),
            native: NativeCliInstaller {
                owns_command_path: Rc::new(|_| false),
                args: Vec::new(),
                env: None,
            },
        },
        target: Rc::new(|| unreachable!()),
        environment: Rc::new(|| unreachable!()),
        native_release: Rc::new(|| unreachable!()),
        on_updated: None,
        logger: Rc::new(SilentLogger),
        clock: None,
    })
}

async fn verify(test: &'static str, settlement: Settlement) {
    let Some(probe) = TreeProbe::bind(test).await else {
        return;
    };
    let service = service();
    let action = CliUpdateAction {
        executable: std::env::current_exe()
            .unwrap()
            .into_os_string()
            .into_string()
            .unwrap(),
        args: probe.args(),
        env: probe.cli_environment().into_iter().collect(),
        lock_key: "installer".into(),
        command: "test".into(),
    };
    let env = Environment::new();
    let mut run = Box::pin(service.run_installer(&action, &env));
    let limit = Duration::from_secs(15);
    let (mut leader, descendant) = tokio::select! {
        result = &mut run => panic!("installer settled before handshake: {result:?}"),
        pair = tokio::time::timeout(limit, probe.connected_pair()) => pair.expect("installer handshake"),
    };
    let next =
        service
            .0
            .options
            .installer_locks
            .run_exclusive_with_wait(&action.lock_key, || {}, async {});
    tokio::pin!(next);
    assert!(futures::poll!(&mut next).is_pending());
    match settlement {
        Settlement::LeaderExit => {
            use tokio::io::AsyncWriteExt;
            leader.write_u8(1).await.unwrap();
            let result = tokio::time::timeout(limit, run).await.unwrap().unwrap();
            assert_eq!(result.exit_code, Some(0));
            assert!(!result.timed_out);
        }
        Settlement::Cancellation => drop(run),
        Settlement::Timeout => {
            tokio::time::pause();
            tokio::time::advance(UPDATE_TIMEOUT + Duration::from_secs(1)).await;
            tokio::time::resume();
            let result = tokio::time::timeout(limit, run)
                .await
                .expect("installer survived timeout")
                .unwrap();
            assert!(result.timed_out);
            assert_eq!(result.exit_code, None);
        }
    }
    descendant.assert_swept().await;
    tokio::time::timeout(limit, next).await.unwrap();
}

#[tokio::test]
async fn leader_exit_sweeps_descendants() {
    verify(
        "cli_update::cli_update_service::custody::leader_exit_sweeps_descendants",
        Settlement::LeaderExit,
    )
    .await;
}

#[tokio::test]
async fn cancellation_sweeps_descendants() {
    verify(
        "cli_update::cli_update_service::custody::cancellation_sweeps_descendants",
        Settlement::Cancellation,
    )
    .await;
}

#[tokio::test]
async fn timeout_sweeps_descendants() {
    verify(
        "cli_update::cli_update_service::custody::timeout_sweeps_descendants",
        Settlement::Timeout,
    )
    .await;
}
