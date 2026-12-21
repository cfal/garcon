use std::pin::pin;

use garcon_base::json_file_store::testing::hold_rename;
use tokio::{
    task::LocalSet,
    time::{Instant, timeout},
};

use super::*;
use crate::{ShutdownFlushPhase, ShutdownFlushProgress};

#[tokio::test]
async fn reports_the_await_holding_registry_shutdown() {
    const WAIT: Duration = Duration::from_secs(10);
    use ShutdownFlushPhase::*;

    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let registry = ChatRegistry::open(root.path()).await.unwrap();
            let path = root.path().join("chats.json");
            let first_rename = hold_rename(&path, 0);
            let write = tokio::task::spawn_local({
                let registry = registry.clone();
                async move { registry.flush().await }
            });
            timeout(WAIT, first_rename.entered).await.unwrap().unwrap();

            let mut lock = pin!(registry.write_lock.lock());
            assert!(futures::poll!(&mut lock).is_pending());
            let progress = Rc::new(ShutdownFlushProgress::new(WritingFinalSnapshot));
            let mut flush = pin!(registry.flush_on_shutdown(progress.clone()));
            assert!(futures::poll!(&mut flush).is_pending());
            assert_eq!(progress.sample(Instant::now()).phase, DrainingWrites);
            first_rename.release.send(Ok(())).unwrap();
            let guard = timeout(WAIT, lock).await.unwrap();
            write.await.unwrap().unwrap();

            assert!(futures::poll!(&mut flush).is_pending());
            assert_eq!(progress.sample(Instant::now()).phase, TakingWriteLock);
            let final_rename = hold_rename(&path, 0);
            drop(guard);
            tokio::select! {
                result = &mut flush => panic!("registry flush finished before snapshot rename: {result:?}"),
                entered = timeout(WAIT, final_rename.entered) => entered.unwrap().unwrap(),
            }
            let sample = progress.sample(Instant::now());
            assert_eq!(sample.phase, WritingFinalSnapshot);
            assert_eq!(sample.stage, "rename_wait");
            final_rename.release.send(Ok(())).unwrap();
            timeout(WAIT, flush).await.unwrap().unwrap();
        })
        .await;
}
