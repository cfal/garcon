#[cfg(unix)]
use std::{
    cell::{Cell, RefCell},
    collections::VecDeque,
    rc::Rc,
    time::Duration,
};

#[cfg(unix)]
use futures::FutureExt;
#[cfg(unix)]
use garcon_interface::host::AgentEnvironmentReader;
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
use crate::{
    config::{FX_BINARY_VARIABLE, FxConfig},
    status::FxProbes,
};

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
type HeldRelease<T> = (oneshot::Sender<ExecutorResult<T>>, ExecutorResult<T>);

#[cfg(unix)]
type GatedRunner<T> = Rc<dyn Fn(String) -> LocalBoxFuture<'static, ExecutorResult<T>>>;

#[cfg(unix)]
struct Gated<T> {
    calls: Rc<Cell<usize>>,
    started: RefCell<Option<mpsc::UnboundedReceiver<usize>>>,
    hold: Rc<Cell<usize>>,
    releases: Rc<RefCell<VecDeque<HeldRelease<T>>>>,
    arguments: Rc<RefCell<Vec<String>>>,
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
    gated_results(values.into_iter().map(Ok).collect())
}

#[cfg(unix)]
fn gated_results<T: 'static>(values: Vec<ExecutorResult<T>>) -> (GatedRunner<T>, Rc<Gated<T>>) {
    let (started, receive) = mpsc::unbounded_channel();
    let calls = Rc::new(Cell::new(0));
    let releases = Rc::new(RefCell::new(VecDeque::new()));
    let values = Rc::new(RefCell::new(values.into_iter().collect::<VecDeque<_>>()));
    let hold = Rc::new(Cell::new(0usize));
    let arguments = Rc::new(RefCell::new(Vec::new()));
    let runner = Rc::new({
        let calls = calls.clone();
        let releases = releases.clone();
        let values = values.clone();
        let hold = hold.clone();
        let arguments = arguments.clone();
        move |binary| {
            arguments.borrow_mut().push(binary);
            let attempt = calls.replace(calls.get() + 1);
            let value = values.borrow_mut().pop_front().unwrap();
            let remaining = hold.get();
            if remaining > 0 {
                hold.set(remaining - 1);
                let _ = started.send(attempt);
                let (release, held) = oneshot::channel();
                releases.borrow_mut().push_back((release, value));
                async move { held.await? }.boxed_local()
            } else {
                async move { value }.boxed_local()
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
            arguments,
        }),
    )
}

#[cfg(unix)]
fn write_binary(path: &std::path::Path) {
    use std::{fs, os::unix::fs::PermissionsExt};

    fs::write(path, "#!/bin/sh\necho 0.0.20\n").unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
}

#[cfg(unix)]
fn config(directory: &tempfile::TempDir) -> FxConfig {
    use garcon_test_doubles::TestEnvironment;

    let binary = directory.path().join("fx");
    write_binary(&binary);
    FxConfig::new(Rc::new(TestEnvironment::new([(
        FX_BINARY_VARIABLE,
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
fn fixture_with_results(
    statuses: Vec<FxStatus>,
    models: Vec<ExecutorResult<Vec<AgentModelOption>>>,
) -> Fixture {
    let directory = tempfile::tempdir().unwrap();
    let clock = Rc::new(ManualClock::new(0));
    let (status_runner, status_gate) = gated(statuses);
    let probes = Rc::new(FxProbes::with_status_runner_and_clock(
        config(&directory),
        status_runner,
        clock.clone(),
    ));
    let (model_runner, model_gate) = gated_results(models);
    Fixture {
        listings: ModelListings::with_models_and_clock(probes, model_runner, clock.clone()),
        status: status_gate,
        models: model_gate,
        clock,
        binary: directory.path().join("fx").to_string_lossy().into_owned(),
        _directory: directory,
    }
}

#[cfg(unix)]
fn fixture(statuses: Vec<FxStatus>, models: Vec<Vec<AgentModelOption>>) -> Fixture {
    fixture_with_results(statuses, models.into_iter().map(Ok).collect())
}

fn cached(value: &str) -> Listing {
    Listing {
        result: Ok(vec![model(value, value, None)]),
        listed_at: 0,
    }
}

fn select(cache: &mut ListingCache, key: &str, observed: u64, read: ListingRead) -> SelectOutcome {
    cache.select(key, observed, read, 0, |_| false)
}

fn selected_models(outcome: SelectOutcome) -> (Option<Listing>, u64) {
    let SelectOutcome::Selected {
        cached,
        incarnation,
    } = outcome
    else {
        panic!("listing was unexpectedly superseded");
    };
    (cached, incarnation)
}

#[test]
fn a_late_refresh_cannot_replace_or_clear_another_connections_listing() {
    let mut cache = ListingCache::default();
    let (cached_a, incarnation_a) =
        selected_models(select(&mut cache, "a", 1, ListingRead::Ordinary));
    assert!(cached_a.is_none());
    cache.publish("a", incarnation_a, Some(cached("old")));
    let (_, incarnation_b) = selected_models(select(&mut cache, "b", 2, ListingRead::Strict));
    cache.publish("b", incarnation_b, Some(cached("current")));
    cache.publish("a", incarnation_a, Some(cached("late")));
    cache.publish("a", incarnation_a, None);
    let (current, _) = selected_models(select(&mut cache, "b", 2, ListingRead::Ordinary));
    assert_eq!(current.unwrap().result.unwrap()[0].value, "current");
    assert!(matches!(
        select(&mut cache, "a", 1, ListingRead::Strict),
        SelectOutcome::Superseded
    ));
}

#[test]
fn native_confirmation_fences_the_previous_incarnation() {
    let mut cache = ListingCache::default();
    let (_, ordinary) = selected_models(select(&mut cache, "a", 1, ListingRead::Ordinary));
    cache.publish("a", ordinary, Some(cached("old")));
    let (_, confirmed) =
        selected_models(select(&mut cache, "a", 2, ListingRead::NativeConfirmation));
    assert_eq!(confirmed, ordinary + 1);
    cache.publish("a", ordinary, Some(cached("pre-confirmation")));
    cache.publish("a", ordinary, None);
    cache.publish("a", confirmed, Some(cached("confirmed")));
    let (current, incarnation) = selected_models(select(&mut cache, "a", 2, ListingRead::Strict));
    assert_eq!(incarnation, confirmed);
    assert_eq!(current.unwrap().result.unwrap()[0].value, "confirmed");
}

#[test]
fn freshness_uses_the_injected_clock_without_timestamp_arithmetic() {
    let listing = cached("model");
    assert!(listing.recent(MODEL_LISTING_REUSE.as_millis() as i64 - 1));
    assert!(!listing.recent(MODEL_LISTING_REUSE.as_millis() as i64));
    assert!(listing.can_revalidate(MODEL_LISTING_MAX_STALE.as_millis() as i64 - 1));
    assert!(!listing.can_revalidate(MODEL_LISTING_MAX_STALE.as_millis() as i64));
}

#[test]
fn listing_identity_tracks_the_executable_and_connection() {
    let mut status = crate::status::parse_fx_status(
        r#"{"kind":"status","permission_mode":"ask","auth":"fx login","model_source":"first"}"#,
    )
    .unwrap();
    let key = listing_key("/first/fx", &status).unwrap();
    assert_ne!(key, listing_key("/second/fx", &status).unwrap());
    status.model_source = Some("second".to_owned());
    assert_ne!(key, listing_key("/first/fx", &status).unwrap());
}

#[cfg(unix)]
async fn read_models(
    listings: &ModelListings,
    signal: &CancellationToken,
    strict: bool,
) -> ExecutorResult<Vec<AgentModelOption>> {
    if strict {
        listings.list_strict(signal, false).await
    } else {
        listings.list(signal).await
    }
}

#[cfg(unix)]
fn model_failure() -> ExecutorResult<Vec<AgentModelOption>> {
    Err(AgentIntegrationError::new(Code::UNAVAILABLE, "synthetic model failure", true, None).into())
}

#[cfg(unix)]
fn assert_model_failure(error: &(dyn std::error::Error + 'static)) {
    assert_eq!(
        error
            .downcast_ref::<AgentIntegrationError>()
            .map(|error| error.code),
        Some(Code::UNAVAILABLE)
    );
}

#[cfg(unix)]
async fn failure_cooldown(strict: bool) {
    let first = vec![model("first", "First", None)];
    let Fixture {
        listings,
        models,
        clock,
        _directory,
        ..
    } = fixture_with_results(
        vec![test_status("same"); 6],
        vec![Ok(first.clone()), model_failure(), Ok(first.clone())],
    );
    let signal = CancellationToken::new();
    assert_eq!(
        read_models(&listings, &signal, strict).await.unwrap(),
        first
    );
    clock.advance(MODEL_LISTING_REUSE.as_millis() as i64);
    if strict {
        assert_model_failure(
            read_models(&listings, &signal, true)
                .await
                .unwrap_err()
                .as_ref(),
        );
    } else {
        assert_eq!(listings.list(&signal).await.unwrap(), first);
        let refreshing = listings
            .in_flight
            .borrow()
            .values()
            .next()
            .cloned()
            .unwrap();
        assert_model_failure(refreshing.await.unwrap_err().as_ref());
    }
    assert_eq!(models.calls.get(), 2);
    clock.advance(MODEL_LISTING_FAILURE_COOLDOWN.as_millis() as i64 - 1);
    assert_model_failure(
        read_models(&listings, &signal, strict)
            .await
            .unwrap_err()
            .as_ref(),
    );
    assert_eq!(models.calls.get(), 2);
    clock.advance(1);
    assert_eq!(
        read_models(&listings, &signal, strict).await.unwrap(),
        first
    );
    assert_eq!(models.calls.get(), 3);
}

#[cfg(unix)]
#[tokio::test]
async fn fresh_listings_are_reused_stale_successes_refresh_and_failures_cool_down() {
    LocalSet::new()
        .run_until(async {
            for strict in [false, true] {
                failure_cooldown(strict).await;
            }
        })
        .await;
}

#[cfg(unix)]
#[tokio::test]
async fn ordinary_listings_refresh_instead_of_serving_at_the_max_stale_boundary() {
    LocalSet::new()
        .run_until(async {
            let Fixture {
                listings,
                models,
                clock,
                _directory,
                ..
            } = fixture(
                vec![test_status("same"), test_status("same")],
                vec![
                    vec![model("old", "Old", None)],
                    vec![model("fresh", "Fresh", None)],
                ],
            );
            let signal = CancellationToken::new();
            assert_eq!(listings.list(&signal).await.unwrap()[0].value, "old");
            clock.advance(MODEL_LISTING_MAX_STALE.as_millis() as i64);
            assert_eq!(listings.list(&signal).await.unwrap()[0].value, "fresh");
            assert_eq!(models.calls.get(), 2);
        })
        .await;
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
            let background = listings
                .in_flight
                .borrow()
                .values()
                .next()
                .cloned()
                .unwrap();
            assert_eq!(
                listings
                    .list_strict(&CancellationToken::new(), false)
                    .await
                    .unwrap()[0]
                    .value,
                "fresh"
            );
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
            let probe = listings
                .in_flight
                .borrow()
                .values()
                .next()
                .cloned()
                .unwrap();
            tokio::time::timeout(Duration::from_secs(5), async {
                while probe.handles() != 4 {
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
            })
            .await
            .unwrap();
            assert_eq!(probe.handles(), 4);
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
            let background = listings
                .in_flight
                .borrow()
                .values()
                .next()
                .cloned()
                .unwrap();
            assert_eq!(
                listings
                    .list_strict(&CancellationToken::new(), true)
                    .await
                    .unwrap()[0]
                    .value,
                "confirmed"
            );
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
#[tokio::test]
async fn stale_key_switch_cannot_evict_the_current_cached_key() {
    LocalSet::new()
        .run_until(async {
            let Fixture {
                listings,
                status,
                models,
                binary,
                _directory,
                ..
            } = fixture(
                vec![test_status("b"), test_status("a"), test_status("b")],
                vec![
                    vec![model("b-cached", "B cached", None)],
                    vec![model("a-late", "A late", None)],
                ],
            );
            let listings = Rc::new(listings);
            assert_eq!(
                listings.list(&CancellationToken::new()).await.unwrap()[0].value,
                "b-cached"
            );
            status.hold_next();
            let older = tokio::task::spawn_local({
                let listings = listings.clone();
                async move { listings.list_strict(&CancellationToken::new(), false).await }
            });
            status.started().await;
            assert_eq!(
                listings
                    .list_strict(&CancellationToken::new(), false)
                    .await
                    .unwrap()[0]
                    .value,
                "b-cached"
            );
            status.release_next();
            assert_eq!(older.await.unwrap().unwrap()[0].value, "a-late");
            assert_eq!(
                listings.list(&CancellationToken::new()).await.unwrap()[0].value,
                "b-cached"
            );
            assert_eq!(
                listings.cached.borrow().key,
                listing_key(&binary, &test_status("b")).unwrap()
            );
            assert_eq!(models.calls.get(), 2);
        })
        .await;
}

#[cfg(unix)]
#[tokio::test]
async fn a_key_bounce_starts_a_new_probe_instead_of_joining_the_old_key() {
    LocalSet::new()
        .run_until(async {
            let Fixture {
                listings,
                models,
                binary,
                _directory,
                ..
            } = fixture(
                vec![test_status("a"), test_status("b"), test_status("a")],
                vec![
                    vec![model("a-old", "A old", None)],
                    vec![model("b", "B", None)],
                    vec![model("a-current", "A current", None)],
                ],
            );
            let listings = Rc::new(listings);
            models.hold_next();
            let old = tokio::task::spawn_local({
                let listings = listings.clone();
                async move { listings.list(&CancellationToken::new()).await }
            });
            models.started().await;
            assert_eq!(
                listings
                    .list_strict(&CancellationToken::new(), false)
                    .await
                    .unwrap()[0]
                    .value,
                "b"
            );
            assert_eq!(
                listings
                    .list_strict(&CancellationToken::new(), false)
                    .await
                    .unwrap()[0]
                    .value,
                "a-current"
            );
            assert_eq!(models.calls.get(), 3);
            let key_a = listing_key(&binary, &test_status("a")).unwrap();
            assert!(
                listings
                    .in_flight
                    .borrow()
                    .contains_key(&probe_key(1, &key_a))
            );
            models.release_next();
            assert_eq!(old.await.unwrap().unwrap()[0].value, "a-old");
            assert_eq!(
                listings.list(&CancellationToken::new()).await.unwrap()[0].value,
                "a-current"
            );
            assert_eq!(models.calls.get(), 3);
        })
        .await;
}

#[cfg(unix)]
async fn background_swr_settles_before_strict(background_fails: bool) {
    let background = if background_fails {
        model_failure()
    } else {
        Ok(vec![model("pre-confirmation", "Pre-confirmation", None)])
    };
    let Fixture {
        listings,
        models,
        clock,
        _directory,
        ..
    } = fixture_with_results(
        vec![test_status("same"); 4],
        vec![
            Ok(vec![model("old", "Old", None)]),
            background,
            Ok(vec![model("fresh", "Fresh", None)]),
        ],
    );
    let listings = Rc::new(listings);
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
    let background_probe = listings
        .in_flight
        .borrow()
        .values()
        .next()
        .cloned()
        .unwrap();
    models.hold_next();
    let strict = tokio::task::spawn_local({
        let listings = listings.clone();
        async move { listings.list_strict(&CancellationToken::new(), false).await }
    });
    models.started().await;
    models.release_next();
    let background_result = background_probe.await;
    if background_fails {
        assert_model_failure(background_result.unwrap_err().as_ref());
    } else {
        assert_eq!(background_result.unwrap()[0].value, "pre-confirmation");
    }
    let cached = listings.cached.borrow().listing.clone().unwrap();
    assert_eq!(cached.result.unwrap()[0].value, "old");
    models.release_next();
    assert_eq!(strict.await.unwrap().unwrap()[0].value, "fresh");
    assert_eq!(
        listings.list(&CancellationToken::new()).await.unwrap()[0].value,
        "fresh"
    );
    assert_eq!(models.calls.get(), 3);
}

#[cfg(unix)]
#[tokio::test]
async fn background_success_or_failure_cannot_publish_over_a_strict_incarnation() {
    LocalSet::new()
        .run_until(async {
            for background_fails in [false, true] {
                background_swr_settles_before_strict(background_fails).await;
            }
        })
        .await;
}

#[cfg(unix)]
#[tokio::test]
async fn cold_read_at_max_stale_joins_the_background_probe_started_before_the_boundary() {
    LocalSet::new()
        .run_until(async {
            let Fixture {
                listings,
                models,
                clock,
                _directory,
                ..
            } = fixture(
                vec![test_status("same"); 4],
                vec![
                    vec![model("old", "Old", None)],
                    vec![model("fresh", "Fresh", None)],
                ],
            );
            let listings = Rc::new(listings);
            assert_eq!(
                listings.list(&CancellationToken::new()).await.unwrap()[0].value,
                "old"
            );
            clock.advance(MODEL_LISTING_MAX_STALE.as_millis() as i64 - 1000);
            models.hold_next();
            assert_eq!(
                listings.list(&CancellationToken::new()).await.unwrap()[0].value,
                "old"
            );
            models.started().await;
            let background = listings
                .in_flight
                .borrow()
                .values()
                .next()
                .cloned()
                .unwrap();
            clock.advance(1000);
            let cold = tokio::task::spawn_local({
                let listings = listings.clone();
                async move { listings.list(&CancellationToken::new()).await }
            });
            tokio::time::timeout(Duration::from_secs(5), async {
                while background.handles() != 3 {
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
            })
            .await
            .unwrap();
            assert_eq!(background.handles(), 3);
            assert!(!cold.is_finished());
            assert_eq!(models.calls.get(), 2);
            models.release_next();
            assert_eq!(cold.await.unwrap().unwrap()[0].value, "fresh");
            background.await.unwrap();
            assert_eq!(models.calls.get(), 2);
            assert_eq!(
                listings.list(&CancellationToken::new()).await.unwrap()[0].value,
                "fresh"
            );
        })
        .await;
}

#[cfg(unix)]
struct BinaryEnvironment(Rc<RefCell<String>>);

#[cfg(unix)]
impl AgentEnvironmentReader for BinaryEnvironment {
    fn get(&self, name: &str) -> ExecutorResult<Option<String>> {
        Ok((name == FX_BINARY_VARIABLE).then(|| self.0.borrow().clone()))
    }
}

#[cfg(unix)]
struct SwitchFixture {
    listings: Rc<ModelListings>,
    status: Rc<Gated<FxStatus>>,
    models: Rc<Gated<Vec<AgentModelOption>>>,
    selected_binary: Rc<RefCell<String>>,
    second_binary: String,
    _directory: tempfile::TempDir,
}

#[cfg(unix)]
fn switch_fixture() -> SwitchFixture {
    let directory = tempfile::tempdir().unwrap();
    let first_binary = directory.path().join("fx-a");
    let second_binary = directory.path().join("fx-b");
    write_binary(&first_binary);
    write_binary(&second_binary);
    let selected_binary = Rc::new(RefCell::new(first_binary.to_string_lossy().into_owned()));
    let environment = Rc::new(BinaryEnvironment(selected_binary.clone()));
    let clock = Rc::new(ManualClock::new(0));
    let (status_runner, status) = gated(vec![test_status("old"), test_status("new")]);
    let probes = Rc::new(FxProbes::with_status_runner_and_clock(
        FxConfig::new(environment),
        status_runner,
        clock.clone(),
    ));
    let (model_runner, models) = gated(vec![
        vec![model("b-cached", "B cached", None)],
        vec![model("b-rerun", "B rerun", None)],
    ]);
    SwitchFixture {
        listings: Rc::new(ModelListings::with_models_and_clock(
            probes,
            model_runner,
            clock,
        )),
        status,
        models,
        selected_binary,
        second_binary: second_binary.to_string_lossy().into_owned(),
        _directory: directory,
    }
}

#[cfg(unix)]
async fn superseded_read_re_resolves_the_current_binary(strict: bool) {
    let SwitchFixture {
        listings,
        status,
        models,
        selected_binary,
        second_binary,
        _directory,
    } = switch_fixture();
    status.hold_next();
    let older = tokio::task::spawn_local({
        let listings = listings.clone();
        async move { read_models(&listings, &CancellationToken::new(), strict).await }
    });
    status.started().await;
    *selected_binary.borrow_mut() = second_binary.clone();
    assert_eq!(
        listings
            .list_strict(&CancellationToken::new(), false)
            .await
            .unwrap()[0]
            .value,
        "b-cached"
    );
    status.release_next();
    assert_eq!(older.await.unwrap().unwrap()[0].value, "b-rerun");
    assert_eq!(
        *models.arguments.borrow(),
        [second_binary.clone(), second_binary]
    );
    assert_eq!(
        listings.list(&CancellationToken::new()).await.unwrap()[0].value,
        "b-cached"
    );
    assert_eq!(models.calls.get(), 2);
}

#[cfg(unix)]
#[tokio::test]
async fn superseded_ordinary_read_re_resolves_the_current_binary() {
    LocalSet::new()
        .run_until(superseded_read_re_resolves_the_current_binary(false))
        .await;
}

#[cfg(unix)]
#[tokio::test]
async fn superseded_strict_read_re_resolves_the_current_binary() {
    LocalSet::new()
        .run_until(superseded_read_re_resolves_the_current_binary(true))
        .await;
}

const CATALOG: &str = concat!(
    "{\"kind\":\"models\",\"count\":3,\"shown_count\":3,\"more_count\":0,\"private_models_hidden\":true,",
    "\"ids\":[\"synthetic/ladder\",\"synthetic/plain\",\"synthetic/ladder\"],",
    "\"models\":[",
    "{\"id\":\"synthetic/ladder\",\"name\":\"Synthetic Ladder\",\"efforts\":[\"low\",\"medium\",\"high\",\"xhigh\",\"max\",\"instant\"],\"fast\":true,\"ultrafast\":false},",
    "{\"id\":\"synthetic/plain\",\"name\":\"\",\"efforts\":[],\"fast\":false,\"ultrafast\":false}],",
    "\"connections\":[{\"name\":\"other\",\"source\":\"settings\",\"ids\":[\"other/hidden\"]}]}"
);

#[test]
fn parses_models_and_only_mapped_efforts() {
    let options = parse_fx_models(CATALOG).unwrap();
    assert_eq!(
        options
            .iter()
            .map(|option| (option.value.as_str(), option.label.as_str()))
            .collect::<Vec<_>>(),
        [
            ("synthetic/ladder", "Synthetic Ladder"),
            ("synthetic/plain", "synthetic/plain"),
        ],
        "other connections and repeated ids stay out of the catalog"
    );
    assert_eq!(
        options[0].thinking_modes,
        Some(vec![
            ThinkingMode::None,
            ThinkingMode::Low,
            ThinkingMode::Medium,
            ThinkingMode::High,
            ThinkingMode::Xhigh,
            ThinkingMode::Max,
        ])
    );
    assert_eq!(options[1].thinking_modes, Some(vec![ThinkingMode::None]));
    assert!(
        options
            .iter()
            .all(|option| option.supports_images.is_none())
    );
}

#[test]
fn accepts_a_connection_without_details_and_an_empty_catalog() {
    let options =
        parse_fx_models("{\"kind\":\"models\",\"count\":1,\"ids\":[\"synthetic/only\"]}").unwrap();
    assert_eq!(options[0].label, "synthetic/only");
    assert_eq!(options[0].thinking_modes, Some(vec![ThinkingMode::None]));
    assert!(
        parse_fx_models("{\"kind\":\"models\",\"count\":0,\"ids\":[]}")
            .unwrap()
            .is_empty()
    );
}

#[test]
fn refuses_incomplete_or_malformed_catalogs() {
    for (name, output) in [
        ("empty", String::new()),
        ("not json", "synthetic/model".to_owned()),
        ("another kind", "{\"kind\":\"status\",\"ids\":[]}".to_owned()),
        ("no ids", "{\"kind\":\"models\",\"count\":1}".to_owned()),
        ("blank id", "{\"kind\":\"models\",\"ids\":[\" \"]}".to_owned()),
        (
            "truncated",
            "{\"kind\":\"models\",\"more_count\":2,\"ids\":[\"synthetic/a\"]}".to_owned(),
        ),
        (
            "transport failure",
            "{\"kind\":\"models\",\"error\":\"could not list models: Unavailable\",\"code\":\"Unavailable\"}".to_owned(),
        ),
    ] {
        let error = parse_fx_models(&output).unwrap_err();
        assert_eq!(error.code, Code::UNAVAILABLE, "{name}");
    }
}

#[test]
fn reads_a_complete_catalog_from_the_javascript_number_wire_parser() {
    let options =
        parse_fx_models("{\"kind\":\"models\",\"more_count\":0.0,\"ids\":[\"synthetic/model\"]}")
            .unwrap();
    assert_eq!(options.len(), 1);
    for more_count in ["0.5", "-1", "null", "\"0\""] {
        let output = format!(
            "{{\"kind\":\"models\",\"more_count\":{more_count},\"ids\":[\"synthetic/model\"]}}"
        );
        assert!(parse_fx_models(&output).is_err(), "{more_count}");
    }
}

#[test]
fn maps_only_the_effort_ladder() {
    for effort in ["low", "medium", "high", "xhigh", "max"] {
        assert_eq!(
            thinking_mode(effort).map(|mode| mode.as_str()),
            Some(effort)
        );
    }
    for effort in ["auto", "none", "minimal", "instant", "ultra", "High", ""] {
        assert_eq!(thinking_mode(effort), None, "{effort}");
    }
}
