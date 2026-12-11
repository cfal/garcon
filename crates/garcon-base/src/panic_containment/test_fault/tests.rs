use std::{
    future::Future,
    pin::pin,
    task::{Context, Poll, Waker},
    time::Duration,
};

use tokio::time::timeout;
use tokio_util::sync::CancellationToken;

use super::*;

const SITE: &str = "test_fault.gate";
const WAIT: Duration = Duration::from_secs(5);

#[test]
fn an_unarmed_point_proceeds_and_resolves_on_its_first_poll() {
    let _elsewhere = hold(SITE, "unarmed.elsewhere");
    assert_eq!(reach_blocking(SITE, "unarmed"), Reached::Proceed);
    let mut point = pin!(reach(SITE, "unarmed"));
    assert_eq!(
        point.as_mut().poll(&mut Context::from_waker(Waker::noop())),
        Poll::Ready(Reached::Proceed)
    );
}

#[tokio::test]
async fn a_held_gate_stops_a_worker_thread_until_it_is_released() {
    let mut gate = hold(SITE, "worker");
    let worker = tokio::task::spawn_blocking(|| reach_blocking(SITE, "worker"));
    timeout(WAIT, gate.entered()).await.unwrap();
    assert!(!worker.is_finished());
    gate.release();
    assert_eq!(
        timeout(WAIT, worker).await.unwrap().unwrap(),
        Reached::Proceed
    );
}

#[tokio::test]
async fn a_held_gate_fails_its_point_when_released_failing() {
    let mut gate = hold(SITE, "release-failing");
    let worker = tokio::task::spawn_blocking(|| reach_blocking(SITE, "release-failing"));
    timeout(WAIT, gate.entered()).await.unwrap();
    gate.release_failing();
    assert_eq!(timeout(WAIT, worker).await.unwrap().unwrap(), Reached::Fail);
}

#[tokio::test]
async fn dropping_a_held_gate_lets_its_point_proceed() {
    let mut gate = hold(SITE, "dropped-held");
    let worker = tokio::task::spawn_blocking(|| reach_blocking(SITE, "dropped-held"));
    timeout(WAIT, gate.entered()).await.unwrap();
    drop(gate);
    assert_eq!(
        timeout(WAIT, worker).await.unwrap().unwrap(),
        Reached::Proceed
    );
}

#[test]
fn a_failing_gate_fails_one_point_at_once_and_reports_it() {
    let mut gate = fail(SITE, "fail");
    assert_eq!(reach_blocking(SITE, "fail"), Reached::Fail);
    gate.entered_blocking();
    assert_eq!(reach_blocking(SITE, "fail"), Reached::Proceed);
}

#[test]
fn a_passing_gate_reports_one_point_and_lets_it_proceed() {
    let mut gate = pass(SITE, "pass");
    assert_eq!(reach_blocking(SITE, "pass"), Reached::Proceed);
    gate.entered_blocking();
}

#[test]
fn a_panicking_gate_panics_one_point_at_once() {
    let mut gate = panic(SITE, "panic");
    let report = crate::panic_containment::contain_sync("test_fault.panic", || {
        reach_blocking(SITE, "panic")
    })
    .unwrap_err();
    assert_eq!(report.message, format!("test fault at {SITE}"));
    gate.entered_blocking();
    assert_eq!(reach_blocking(SITE, "panic"), Reached::Proceed);
}

#[tokio::test]
async fn a_held_gate_panics_its_point_when_released_panicking() {
    let mut gate = hold(SITE, "release-panicking");
    let worker = tokio::task::spawn_blocking(|| reach_blocking(SITE, "release-panicking"));
    timeout(WAIT, gate.entered()).await.unwrap();
    gate.release_panicking();
    assert!(timeout(WAIT, worker).await.unwrap().unwrap_err().is_panic());
}

#[test]
fn a_gate_scope_compares_as_a_path() {
    let mut gate = fail(SITE, "root//chat/./ledger.sqlite");
    assert_eq!(
        reach_blocking(
            SITE,
            std::path::Path::new("root/chat")
                .join("ledger.sqlite")
                .as_path()
        ),
        Reached::Fail
    );
    gate.entered_blocking();
}

#[test]
fn a_gate_stops_a_point_scoped_beneath_its_path() {
    let mut gate = fail(SITE, "tree");
    assert_eq!(reach_blocking(SITE, "treeline/leaf"), Reached::Proceed);
    assert_eq!(reach_blocking(SITE, "tree/branch/leaf"), Reached::Fail);
    gate.entered_blocking();
}

#[test]
#[should_panic(expected = "already armed")]
fn a_gate_is_refused_beneath_an_armed_one() {
    let _outer = hold(SITE, "nested");
    let _inner = fail(SITE, "nested/inner");
}

#[test]
#[should_panic(expected = "already armed")]
fn a_gate_is_refused_around_an_armed_one() {
    let _inner = hold(SITE, "around/inner");
    let _outer = fail(SITE, "around");
}

#[test]
fn a_gate_stops_only_its_own_site_and_scope() {
    let mut gate = fail(SITE, "scoped");
    assert_eq!(reach_blocking(SITE, "scoped.other"), Reached::Proceed);
    assert_eq!(
        reach_blocking("test_fault.other", "scoped"),
        Reached::Proceed
    );
    assert_eq!(reach_blocking(SITE, "scoped"), Reached::Fail);
    gate.entered_blocking();
}

#[test]
fn dropping_an_unreached_gate_disarms_it() {
    drop(fail(SITE, "dropped-armed"));
    assert_eq!(reach_blocking(SITE, "dropped-armed"), Reached::Proceed);
}

#[test]
#[should_panic(expected = "already armed")]
fn a_site_and_scope_take_one_gate_at_a_time() {
    let _first = hold(SITE, "twice");
    let _second = fail(SITE, "twice");
}

#[tokio::test]
async fn a_held_point_on_the_loop_waits_without_blocking_the_thread() {
    let mut gate = hold(SITE, "loop");
    let point = tokio::spawn(reach(SITE, "loop"));
    timeout(WAIT, gate.entered()).await.unwrap();
    tokio::task::yield_now().await;
    assert!(!point.is_finished());
    gate.release_failing();
    assert_eq!(timeout(WAIT, point).await.unwrap().unwrap(), Reached::Fail);
}

#[tokio::test]
async fn a_cancellable_hold_ends_when_its_token_is_cancelled() {
    let cancel = CancellationToken::new();
    let mut gate = hold(SITE, "cancellable");
    let token = cancel.clone();
    let point = tokio::spawn(async move { reach_cancellable(SITE, "cancellable", &token).await });
    timeout(WAIT, gate.entered()).await.unwrap();
    cancel.cancel();
    assert_eq!(timeout(WAIT, point).await.unwrap().unwrap(), None);
    drop(gate);
    assert_eq!(
        reach_cancellable(SITE, "cancellable", &CancellationToken::new()).await,
        Some(Reached::Proceed)
    );
}

#[tokio::test]
async fn a_counting_tally_lets_every_point_proceed_and_counts_each_one() {
    let tally = count(SITE, "counted");
    assert_eq!(tally.count(), 0);
    assert_eq!(reach_blocking(SITE, "counted"), Reached::Proceed);
    assert_eq!(reach(SITE, "counted/beneath").await, Reached::Proceed);
    assert_eq!(reach_blocking(SITE, "counted"), Reached::Proceed);
    assert_eq!(tally.count(), 3);
}

#[test]
fn a_failing_tally_fails_every_point_and_counts_each_one() {
    let tally = fail_all(SITE, "failed-all");
    assert_eq!(reach_blocking(SITE, "failed-all"), Reached::Fail);
    assert_eq!(reach_blocking(SITE, "failed-all"), Reached::Fail);
    assert_eq!(tally.count(), 2);
}

#[test]
fn a_tally_counts_only_its_own_site_and_scope() {
    let tally = fail_all(SITE, "tallied");
    let _other = count(SITE, "tallied.other");
    assert_eq!(reach_blocking(SITE, "tallied.other"), Reached::Proceed);
    assert_eq!(
        reach_blocking("test_fault.other", "tallied"),
        Reached::Proceed
    );
    assert_eq!(reach_blocking(SITE, "untallied"), Reached::Proceed);
    assert_eq!(tally.count(), 0);
}

#[test]
fn dropping_a_tally_disarms_it_and_frees_its_scope() {
    let tally = fail_all(SITE, "dropped-tally");
    assert_eq!(reach_blocking(SITE, "dropped-tally"), Reached::Fail);
    drop(tally);
    assert_eq!(reach_blocking(SITE, "dropped-tally"), Reached::Proceed);
    let mut gate = fail(SITE, "dropped-tally");
    assert_eq!(reach_blocking(SITE, "dropped-tally"), Reached::Fail);
    gate.entered_blocking();
}

#[test]
#[should_panic(expected = "already armed")]
fn a_tally_is_refused_around_an_armed_gate() {
    let _gate = hold(SITE, "tally-around/inner");
    let _tally = count(SITE, "tally-around");
}

#[test]
#[should_panic(expected = "already armed")]
fn a_gate_is_refused_beneath_an_armed_tally() {
    let _tally = fail_all(SITE, "tally-beneath");
    let _gate = pass(SITE, "tally-beneath/inner");
}

#[tokio::test]
async fn a_cancelled_wait_for_entry_leaves_the_gate_waiting() {
    let mut gate = fail(SITE, "cancelled-wait");
    assert!(
        timeout(Duration::from_millis(20), gate.entered())
            .await
            .is_err()
    );
    let mut second = pin!(gate.entered());
    assert!(
        second
            .as_mut()
            .poll(&mut Context::from_waker(Waker::noop()))
            .is_pending()
    );
    assert_eq!(reach_blocking(SITE, "cancelled-wait"), Reached::Fail);
    timeout(WAIT, second).await.unwrap();
}

#[test]
fn a_blocking_point_holds_a_runtime_thread_until_release() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    let mut gate = hold(SITE, "runtime-thread");
    let releaser = std::thread::spawn(move || {
        gate.entered_blocking();
        gate.release();
    });
    let reached = runtime.block_on(async { reach_blocking(SITE, "runtime-thread") });
    releaser.join().unwrap();
    assert_eq!(reached, Reached::Proceed);
}

#[tokio::test]
async fn a_releaser_releases_a_held_point_from_another_thread() {
    let mut gate = hold(SITE, "releaser");
    let worker = tokio::task::spawn_blocking(|| reach_blocking(SITE, "releaser"));
    timeout(WAIT, gate.entered()).await.unwrap();
    let releaser = gate.releaser();
    std::thread::spawn(move || releaser.release())
        .join()
        .unwrap();
    assert_eq!(
        timeout(WAIT, worker).await.unwrap().unwrap(),
        Reached::Proceed
    );
    gate.release();
}

#[tokio::test]
async fn dropping_a_held_gate_frees_its_point_while_a_releaser_lives() {
    let mut gate = hold(SITE, "releaser.dropped");
    let _releaser = gate.releaser();
    let worker = tokio::task::spawn_blocking(|| reach_blocking(SITE, "releaser.dropped"));
    timeout(WAIT, gate.entered()).await.unwrap();
    drop(gate);
    assert_eq!(
        timeout(WAIT, worker).await.unwrap().unwrap(),
        Reached::Proceed
    );
}

#[test]
fn has_entered_reports_entry_without_blocking() {
    let mut gate = pass(SITE, "has_entered");
    assert!(!gate.has_entered());
    assert_eq!(reach_blocking(SITE, "has_entered"), Reached::Proceed);
    assert!(gate.has_entered());
    assert!(gate.has_entered());
}

#[tokio::test]
async fn release_resumed_returns_after_the_held_point_resumes() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let resumed = std::rc::Rc::new(std::cell::Cell::new(false));
            let mut gate = hold(SITE, "resumed");
            let point = tokio::task::spawn_local({
                let resumed = resumed.clone();
                async move {
                    let reached = reach(SITE, "resumed").await;
                    resumed.set(true);
                    reached
                }
            });
            timeout(WAIT, gate.entered()).await.unwrap();
            assert!(!resumed.get());
            timeout(WAIT, gate.release_resumed()).await.unwrap();
            assert!(resumed.get());
            assert_eq!(point.await.unwrap(), Reached::Proceed);
        })
        .await;
}

#[test]
fn a_lazy_scope_is_built_only_to_meet_an_armed_gate() {
    let _failing = fail(SITE, "lazy");
    assert_eq!(reach_blocking_with(SITE, || "lazy"), Reached::Fail);
    assert_eq!(
        reach_blocking_with(SITE, || "lazy.elsewhere"),
        Reached::Proceed
    );
}

#[tokio::test]
async fn an_async_lazy_scope_meets_its_gate() {
    let _failing = fail(SITE, "lazy.async");
    assert_eq!(reach_with(SITE, || "lazy.async").await, Reached::Fail);
}

#[test]
fn a_stored_scope_reaches_its_gate_and_an_absent_scope_proceeds() {
    let _failing = fail_all(SITE, "stored");
    let stored = Scope::new(|| Some("stored"));
    let absent = Scope::new(|| None::<&str>);
    assert_eq!(reach_blocking_scoped(SITE, &stored), Reached::Fail);
    assert_eq!(reach_blocking_scoped(SITE, &absent), Reached::Proceed);
}

#[tokio::test]
async fn an_async_stored_scope_reaches_its_gate() {
    let _failing = fail(SITE, "stored.async");
    let stored = Scope::new(|| Some("stored.async"));
    assert_eq!(reach_scoped(SITE, &stored).await, Reached::Fail);
}

#[tokio::test]
#[should_panic(expected = "only after the point has entered it")]
async fn release_resumed_refuses_a_gate_its_point_never_entered() {
    hold(SITE, "resumed.unentered").release_resumed().await;
}

#[tokio::test]
async fn a_cancelled_held_point_unblocks_release_resumed() {
    let mut gate = hold(SITE, "resumed.cancelled");
    let cancel = CancellationToken::new();
    let point = tokio::spawn({
        let cancel = cancel.clone();
        async move { reach_cancellable(SITE, "resumed.cancelled", &cancel).await }
    });
    timeout(WAIT, gate.entered()).await.unwrap();
    cancel.cancel();
    assert_eq!(timeout(WAIT, point).await.unwrap().unwrap(), None);
    timeout(WAIT, gate.release_resumed()).await.unwrap();
}

#[tokio::test]
async fn a_dropped_held_point_unblocks_release_resumed() {
    let mut gate = hold(SITE, "resumed.dropped");
    let point = tokio::spawn(async { reach(SITE, "resumed.dropped").await });
    timeout(WAIT, gate.entered()).await.unwrap();
    point.abort();
    assert!(
        timeout(WAIT, point)
            .await
            .unwrap()
            .unwrap_err()
            .is_cancelled()
    );
    timeout(WAIT, gate.release_resumed()).await.unwrap();
}
