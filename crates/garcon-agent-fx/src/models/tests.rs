#[cfg(unix)]
use std::{cell::Cell, collections::VecDeque};
#[cfg(unix)]
use std::{cell::RefCell, rc::Rc};

#[cfg(unix)]
use futures::FutureExt;
#[cfg(unix)]
use garcon_js::ManualClock;
#[cfg(unix)]
use tokio::{
    sync::{mpsc, oneshot},
    task::LocalSet,
};
#[cfg(unix)]
use tokio_util::sync::CancellationToken;

use super::*;
#[cfg(unix)]
use crate::status::FxProbes;

#[cfg(unix)]
fn test_status(auth: &str) -> FxStatus {
    FxStatus {
        auth: auth.to_owned(),
        auth_help: None,
        build_revision: None,
        model_source: None,
        provider_endpoint: None,
        team: None,
    }
}

#[cfg(unix)]
type HeldRelease<T> = (oneshot::Sender<T>, T);

#[cfg(unix)]
type GatedRunner<T> = Rc<dyn Fn(String) -> LocalBoxFuture<'static, ExecutorResult<T>>>;

#[cfg(unix)]
struct Gated<T> {
    calls: Rc<Cell<usize>>,
    started: RefCell<Option<mpsc::UnboundedReceiver<usize>>>,
    hold: Rc<Cell<usize>>,
    releases: Rc<RefCell<VecDeque<HeldRelease<T>>>>,
}

#[cfg(unix)]
impl<T> Gated<T> {
    fn hold_next(&self) {
        self.hold.set(self.hold.get() + 1);
    }

    async fn started(&self) -> usize {
        let mut receiver = self.started.borrow_mut().take().unwrap();
        let started = receiver.recv().await.unwrap();
        self.started.replace(Some(receiver));
        started
    }

    fn release_next(&self) {
        let (release, value) = self.releases.borrow_mut().pop_front().unwrap();
        release.send(value).ok().expect("gated receiver dropped");
    }

    fn release(&self, index: usize) {
        let (release, value) = self.releases.borrow_mut().remove(index).unwrap();
        release.send(value).ok().expect("gated receiver dropped");
    }
}

#[cfg(unix)]
fn gated<T: 'static>(values: Vec<T>) -> (GatedRunner<T>, Rc<Gated<T>>) {
    let (started, receive) = mpsc::unbounded_channel();
    let calls = Rc::new(Cell::new(0));
    let releases = Rc::new(RefCell::new(VecDeque::new()));
    let values = Rc::new(RefCell::new(values.into_iter().collect::<VecDeque<_>>()));
    let hold = Rc::new(Cell::new(0usize));
    let runner = Rc::new({
        let calls = calls.clone();
        let releases = releases.clone();
        let values = values.clone();
        let hold = hold.clone();
        move |_| {
            let attempt = calls.replace(calls.get() + 1);
            let _ = started.send(attempt);
            let value = values.borrow_mut().pop_front().unwrap();
            if hold.get() > 0 {
                hold.set(hold.get() - 1);
                let (release, held) = oneshot::channel();
                releases.borrow_mut().push_back((release, value));
                async move { Ok(held.await?) }.boxed_local()
            } else {
                async move { Ok(value) }.boxed_local()
            }
        }
    });
    (
        runner,
        Rc::new(Gated {
            calls,
            started: RefCell::new(Some(receive)),
            hold,
            releases,
        }),
    )
}

#[cfg(unix)]
fn config(directory: &tempfile::TempDir) -> crate::config::FxConfig {
    use garcon_test_doubles::TestEnvironment;
    use std::{fs, os::unix::fs::PermissionsExt};

    let binary = directory.path().join("fx");
    fs::write(&binary, "#!/bin/sh\necho 0.0.20\n").unwrap();
    fs::set_permissions(&binary, fs::Permissions::from_mode(0o700)).unwrap();
    crate::config::FxConfig::new(Rc::new(TestEnvironment::new([(
        crate::config::FX_BINARY_VARIABLE,
        binary.to_string_lossy().into_owned(),
    )])))
}

#[cfg(unix)]
struct Fixture {
    listings: ModelListings,
    status: Rc<Gated<FxStatus>>,
    models: Rc<Gated<Vec<AgentModelOption>>>,
    clock: Rc<ManualClock>,
    _directory: tempfile::TempDir,
    binary: String,
}

#[cfg(unix)]
fn fixture(statuses: Vec<FxStatus>, models: Vec<Vec<AgentModelOption>>) -> Fixture {
    let directory = tempfile::tempdir().unwrap();
    let clock = Rc::new(ManualClock::new(0));
    let (status_runner, status_gate) = gated(statuses);
    let probes = Rc::new(FxProbes::with_status_runner_and_clock(
        config(&directory),
        status_runner,
        clock.clone(),
    ));
    let (model_runner, model_gate) = gated(models);
    Fixture {
        listings: ModelListings::with_models_and_clock(probes, model_runner, clock.clone()),
        status: status_gate,
        models: model_gate,
        clock,
        binary: directory.path().join("fx").to_string_lossy().into_owned(),
        _directory: directory,
    }
}

fn cached(value: &str, observed: u64) -> Listing {
    Listing {
        result: Ok(vec![model(value, value, None)]),
        listed_at: 0,
        observed,
    }
}

#[test]
fn cache_orders_keys_and_late_publications_by_observed_generation() {
    let mut cache = ListingCache::default();
    assert!(matches!(
        cache.select("a", 1, ListingRead::Ordinary),
        SelectOutcome::Selected(None)
    ));
    cache.publish("a", 1, Some(cached("a", 1)));
    assert!(matches!(
        cache.select("b", 2, ListingRead::Strict),
        SelectOutcome::Selected(None)
    ));
    cache.publish("b", 2, Some(cached("b", 2)));
    assert!(matches!(
        cache.select("a", 1, ListingRead::Strict),
        SelectOutcome::Superseded
    ));
    cache.publish("a", 1, Some(cached("late-a", 1)));
    let SelectOutcome::Selected(Some(current)) = cache.select("b", 2, ListingRead::Strict) else {
        panic!("newer key B must remain selected");
    };
    assert_eq!(current.result.unwrap()[0].value, "b");
    cache.publish("b", 1, Some(cached("older-b", 1)));
    let SelectOutcome::Selected(Some(current)) = cache.select("b", 2, ListingRead::Strict) else {
        panic!("older publication must not replace B");
    };
    assert_eq!(current.result.unwrap()[0].value, "b");
    cache.select("b", 3, ListingRead::NativeConfirmation);
    cache.publish("b", 2, Some(cached("pre-confirmation", 2)));
    let SelectOutcome::Selected(Some(current)) = cache.select("b", 3, ListingRead::Strict) else {
        panic!("pre-confirmation publication must be fenced");
    };
    assert_eq!(current.result.unwrap()[0].value, "b");
    cache.publish("b", 3, Some(cached("confirmed", 3)));
    let SelectOutcome::Selected(Some(current)) = cache.select("b", 3, ListingRead::Strict) else {
        panic!("confirmed publication must be accepted");
    };
    assert_eq!(current.result.unwrap()[0].value, "confirmed");
}

#[test]
fn freshness_uses_the_injected_clock_without_timestamp_arithmetic() {
    let listing = cached("model", 1);
    assert!(listing.recent(MODEL_LISTING_REUSE.as_millis() as i64 - 1));
    assert!(!listing.recent(MODEL_LISTING_REUSE.as_millis() as i64));
    assert!(listing.can_revalidate(MODEL_LISTING_MAX_STALE.as_millis() as i64 - 1));
    assert!(!listing.can_revalidate(MODEL_LISTING_MAX_STALE.as_millis() as i64));
}

#[cfg(unix)]
#[tokio::test]
async fn strict_read_does_not_join_an_expired_background_listing() {
    LocalSet::new()
        .run_until(async {
            let Fixture {
                listings,
                models,
                clock,
                _directory,
                ..
            } = fixture(
                vec![
                    test_status("same"),
                    test_status("same"),
                    test_status("same"),
                ],
                vec![
                    vec![model("old", "Old", None)],
                    vec![model("old-swr", "Old SWR", None)],
                    vec![model("fresh", "Fresh", None)],
                ],
            );
            assert_eq!(
                listings.list(&CancellationToken::new()).await.unwrap()[0].value,
                "old"
            );
            clock.advance(MODEL_LISTING_REUSE.as_millis() as i64);
            models.hold_next();
            assert_eq!(
                listings.list(&CancellationToken::new()).await.unwrap()[0].value,
                "old"
            );
            models.started().await;
            assert_eq!(
                listings
                    .list_strict(&CancellationToken::new(), false)
                    .await
                    .unwrap()[0]
                    .value,
                "fresh"
            );
            let background = listings
                .in_flight
                .borrow()
                .values()
                .next()
                .cloned()
                .unwrap();
            models.release_next();
            background.await.unwrap();
            assert_eq!(
                listings.list(&CancellationToken::new()).await.unwrap()[0].value,
                "fresh"
            );
            assert_eq!(models.calls.get(), 3);
        })
        .await;
}

#[cfg(unix)]
#[tokio::test]
async fn converging_strict_readers_share_one_model_probe() {
    LocalSet::new()
        .run_until(async {
            let Fixture {
                listings,
                status,
                models,
                _directory,
                ..
            } = fixture(
                vec![
                    test_status("same"),
                    test_status("same"),
                    test_status("same"),
                ],
                vec![vec![model("b", "B", None)]],
            );
            let listings = Rc::new(listings);
            status.hold_next();
            status.hold_next();
            models.hold_next();
            let first = tokio::task::spawn_local({
                let listings = listings.clone();
                async move { listings.list_strict(&CancellationToken::new(), false).await }
            });
            let second = tokio::task::spawn_local({
                let listings = listings.clone();
                async move { listings.list_strict(&CancellationToken::new(), false).await }
            });
            status.started().await;
            status.started().await;
            status.release(0);
            status.release(0);
            models.started().await;
            tokio::task::yield_now().await;
            tokio::task::yield_now().await;
            assert!(!first.is_finished());
            assert!(!second.is_finished());
            assert_eq!(models.calls.get(), 1);
            models.release_next();
            assert_eq!(first.await.unwrap().unwrap()[0].value, "b");
            assert_eq!(second.await.unwrap().unwrap()[0].value, "b");
            assert_eq!(models.calls.get(), 1);
            assert_eq!(
                listings
                    .list_strict(&CancellationToken::new(), false)
                    .await
                    .unwrap()[0]
                    .value,
                "b"
            );
            assert_eq!(models.calls.get(), 1);
            assert_eq!(status.calls.get(), 3);
        })
        .await;
}

#[cfg(unix)]
#[tokio::test]
async fn native_confirmation_forces_fresh_models_and_fences_older_runs() {
    LocalSet::new()
        .run_until(async {
            let Fixture {
                listings,
                models,
                clock,
                _directory,
                ..
            } = fixture(
                vec![
                    test_status("same"),
                    test_status("same"),
                    test_status("same"),
                ],
                vec![
                    vec![model("old", "Old", None)],
                    vec![model("old-swr", "Old SWR", None)],
                    vec![model("confirmed", "Confirmed", None)],
                ],
            );
            assert_eq!(
                listings.list(&CancellationToken::new()).await.unwrap()[0].value,
                "old"
            );
            clock.advance(MODEL_LISTING_REUSE.as_millis() as i64);
            models.hold_next();
            assert_eq!(
                listings.list(&CancellationToken::new()).await.unwrap()[0].value,
                "old"
            );
            models.started().await;
            assert_eq!(
                listings
                    .list_strict(&CancellationToken::new(), true)
                    .await
                    .unwrap()[0]
                    .value,
                "confirmed"
            );
            let background = listings
                .in_flight
                .borrow()
                .values()
                .next()
                .cloned()
                .unwrap();
            models.release_next();
            background.await.unwrap();
            assert_eq!(
                listings.list(&CancellationToken::new()).await.unwrap()[0].value,
                "confirmed"
            );
            assert_eq!(models.calls.get(), 3);
        })
        .await;
}

#[cfg(unix)]
async fn old_status_cannot_evict_newer_key(strict: bool) {
    let Fixture {
        listings,
        status,
        models,
        binary,
        _directory,
        ..
    } = fixture(
        vec![test_status("old"), test_status("new")],
        vec![vec![model("b", "B", None)], vec![model("a", "A", None)]],
    );
    let listings = Rc::new(listings);
    let signal = CancellationToken::new();
    status.hold_next();
    status.hold_next();
    let older = tokio::task::spawn_local({
        let listings = listings.clone();
        let signal = signal.clone();
        async move {
            if strict {
                listings.list_strict(&signal, false).await
            } else {
                listings.list(&signal).await
            }
        }
    });
    status.started().await;
    let newer = tokio::task::spawn_local({
        let listings = listings.clone();
        let signal = signal.clone();
        async move { listings.list_strict(&signal, false).await }
    });
    status.started().await;
    status.release(1);
    let newer = newer.await.unwrap().unwrap();
    assert_eq!(newer[0].value, "b");
    status.release(0);
    let older = older.await.unwrap().unwrap();
    assert_eq!(older[0].value, "a");
    let key_b = listing_key(&binary, &test_status("new")).unwrap();
    assert_eq!(listings.cached.borrow().key, key_b);
    assert_eq!(models.calls.get(), 2);
}

#[cfg(unix)]
#[tokio::test]
async fn old_status_cannot_evict_newer_key_on_ordinary_reads() {
    LocalSet::new()
        .run_until(old_status_cannot_evict_newer_key(false))
        .await;
}

#[cfg(unix)]
#[tokio::test]
async fn old_status_cannot_evict_newer_key_on_strict_reads() {
    LocalSet::new()
        .run_until(old_status_cannot_evict_newer_key(true))
        .await;
}

const CATALOG: &str = concat!(
    "{\"kind\":\"models\",\"count\":2,\"shown_count\":2,\"more_count\":0,\"private_models_hidden\":true,",
    "\"ids\":[\"synthetic/ladder\",\"synthetic/plain\"],",
    "\"models\":[",
    "{\"id\":\"synthetic/ladder\",\"name\":\"Synthetic Ladder\",\"efforts\":[\"low\",\"high\",\"instant\"],\"fast\":true},",
    "{\"id\":\"synthetic/plain\",\"name\":\"\",\"efforts\":[],\"fast\":false}]}"
);

#[test]
fn parses_models_and_only_mapped_efforts() {
    let options = parse_fx_models(CATALOG).unwrap();
    assert_eq!(options.len(), 2);
    assert_eq!(options[0].value, "synthetic/ladder");
    assert_eq!(options[0].label, "Synthetic Ladder");
    assert_eq!(
        options[0].thinking_modes,
        Some(vec![
            ThinkingMode::None,
            ThinkingMode::Low,
            ThinkingMode::High
        ])
    );
    assert_eq!(options[1].label, "synthetic/plain");
    assert_eq!(options[1].thinking_modes, Some(vec![ThinkingMode::None]));
}

#[test]
fn refuses_incomplete_or_malformed_catalogs() {
    for output in [
        "",
        "not json",
        "{\"kind\":\"status\",\"ids\":[]}",
        "{\"kind\":\"models\",\"ids\":[\" \"]}",
        "{\"kind\":\"models\",\"more_count\":1,\"ids\":[\"synthetic/a\"]}",
    ] {
        assert!(parse_fx_models(output).is_err(), "{output}");
    }
}
