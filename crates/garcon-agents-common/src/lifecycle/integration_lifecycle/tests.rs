use std::{cell::Cell, rc::Rc};

use futures::FutureExt;

use super::*;

#[tokio::test]
async fn is_idempotent_and_cleans_up_a_partial_start() {
    let starts = Rc::new(Cell::new(0));
    let stops = Rc::new(Cell::new(0));
    let start_count = starts.clone();
    let stop_count = stops.clone();
    let lifecycle = IntegrationLifecycle::new(IntegrationLifecycleOptions {
        start: Some(Box::new(move || {
            let starts = start_count.clone();
            Box::pin(async move {
                let count = starts.get() + 1;
                starts.set(count);
                if count == 1 {
                    return Err("boom".into());
                }
                Ok(())
            })
        })),
        stop: Some(Box::new(move || {
            let stops = stop_count.clone();
            Box::pin(async move {
                stops.set(stops.get() + 1);
                Ok(())
            })
        })),
    });
    assert_eq!(lifecycle.start().await.unwrap_err().to_string(), "boom");
    assert_eq!(stops.get(), 1);
    lifecycle.start().await.unwrap();
    lifecycle.start().await.unwrap();
    lifecycle.stop().await.unwrap();
    lifecycle.stop().await.unwrap();
    assert_eq!((starts.get(), stops.get()), (2, 2));
}

#[tokio::test]
async fn a_dropped_rollback_requires_cleanup_before_another_start() {
    let starts = Rc::new(Cell::new(0));
    let stops = Rc::new(Cell::new(0));
    let start_count = starts.clone();
    let stop_count = stops.clone();
    let lifecycle = IntegrationLifecycle::new(IntegrationLifecycleOptions {
        start: Some(Box::new(move || {
            start_count.set(start_count.get() + 1);
            let first = start_count.get() == 1;
            Box::pin(async move { if first { Err("boom".into()) } else { Ok(()) } })
        })),
        stop: Some(Box::new(move || {
            stop_count.set(stop_count.get() + 1);
            let first = stop_count.get() == 1;
            Box::pin(async move {
                if first {
                    std::future::pending().await
                } else {
                    Ok(())
                }
            })
        })),
    });
    {
        let mut rolling_back = lifecycle.start();
        assert!(futures::poll!(&mut rolling_back).is_pending());
        assert!(lifecycle.start().now_or_never().unwrap().is_err());
    }
    lifecycle.start().await.unwrap();
    assert_eq!((starts.get(), stops.get()), (2, 2));
    lifecycle.stop().await.unwrap();
    assert_eq!(stops.get(), 3);
}

fn yielding_lifecycle() -> (IntegrationLifecycle, Rc<Cell<usize>>) {
    let cleanups = Rc::new(Cell::new(0));
    let completed = cleanups.clone();
    let lifecycle = IntegrationLifecycle::new(IntegrationLifecycleOptions {
        start: Some(Box::new(|| {
            Box::pin(async {
                tokio::task::yield_now().await;
                Ok(())
            })
        })),
        stop: Some(Box::new(move || {
            let completed = completed.clone();
            Box::pin(async move {
                tokio::task::yield_now().await;
                completed.set(completed.get() + 1);
                Ok(())
            })
        })),
    });
    (lifecycle, cleanups)
}

#[tokio::test]
async fn concurrent_stops_wait_for_start_and_complete_one_cleanup() {
    let (lifecycle, cleanups) = yielding_lifecycle();
    let mut starting = lifecycle.start();
    assert!(futures::poll!(&mut starting).is_pending());
    assert!(lifecycle.start().now_or_never().unwrap().is_err());
    let mut first = lifecycle.stop();
    assert!(futures::poll!(&mut first).is_pending());
    starting.await.unwrap();

    assert!(futures::poll!(&mut first).is_pending());
    let mut second = lifecycle.stop();
    assert!(futures::poll!(&mut second).is_pending());
    assert_eq!(cleanups.get(), 0);
    first.await.unwrap();
    second.await.unwrap();
    assert_eq!(cleanups.get(), 1);
}

#[tokio::test]
async fn a_waiting_stop_finishes_cleanup_after_interrupted_transitions() {
    let (lifecycle, cleanups) = yielding_lifecycle();
    let mut starting = lifecycle.start();
    assert!(futures::poll!(&mut starting).is_pending());
    let mut first = lifecycle.stop();
    assert!(futures::poll!(&mut first).is_pending());
    drop(starting);

    assert!(futures::poll!(&mut first).is_pending());
    let mut second = lifecycle.stop();
    assert!(futures::poll!(&mut second).is_pending());
    drop(first);
    second.await.unwrap();
    assert_eq!(cleanups.get(), 1);
    lifecycle.start().await.unwrap();
    lifecycle.stop().await.unwrap();
    assert_eq!(cleanups.get(), 2);
}
