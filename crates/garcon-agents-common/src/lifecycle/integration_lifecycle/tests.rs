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
