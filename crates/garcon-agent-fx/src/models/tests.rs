use super::*;

fn cached(value: &str) -> Listing {
    Listing {
        result: Ok(vec![model(value, value, None)]),
        listed_at: 0,
    }
}

#[test]
fn key_changes_and_native_confirmation_advance_the_epoch_and_fence_stale_publishes() {
    let mut cache = ListingCache::default();
    let ListingPlan::Refresh(epoch_a) = cache.plan("a", 1, ListingRead::Ordinary, 0) else {
        panic!("expected cold refresh for a");
    };
    cache.publish(epoch_a, Some(cached("a-models")));
    let ListingPlan::Cached(Ok(models)) = cache.plan("a", 1, ListingRead::Strict, 0) else {
        panic!("expected fresh cache hit for a");
    };
    assert_eq!(models[0].value, "a-models");

    let ListingPlan::Refresh(confirmed) = cache.plan("a", 2, ListingRead::NativeConfirmation, 0)
    else {
        panic!("expected refresh for native confirmation");
    };
    assert!(confirmed > epoch_a);
    assert!(matches!(
        cache.plan("a", 1, ListingRead::NativeConfirmation, 0),
        ListingPlan::Uncached
    ));
    cache.publish(epoch_a, Some(cached("stale-a")));
    cache.publish(epoch_a, None);
    cache.publish(confirmed, Some(cached("confirmed")));
    let ListingPlan::Cached(Ok(models)) = cache.plan("a", 2, ListingRead::Strict, 0) else {
        panic!("expected confirmed cache hit for a");
    };
    assert_eq!(models[0].value, "confirmed");

    let ListingPlan::Refresh(epoch_b) = cache.plan("b", 3, ListingRead::Strict, 0) else {
        panic!("expected refresh on key change");
    };
    assert!(epoch_b > confirmed);
    assert!(cache.listing.is_none());
    assert!(matches!(
        cache.plan("a", 2, ListingRead::Strict, 0),
        ListingPlan::Uncached
    ));
    cache.publish(confirmed, Some(cached("late-a")));
    assert!(cache.listing.is_none());
    cache.publish(epoch_b, Some(cached("b-models")));
    let ListingPlan::Cached(Ok(models)) = cache.plan("b", 3, ListingRead::Ordinary, 0) else {
        panic!("expected fresh cache hit for b");
    };
    assert_eq!(models[0].value, "b-models");

    let ListingPlan::Refresh(reopened_a) = cache.plan("a", 4, ListingRead::Strict, 0) else {
        panic!("switching back to a must not resurrect an old slot");
    };
    assert!(reopened_a > epoch_b);
    assert!(cache.listing.is_none());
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
    for ignored in ["", "none", "auto", "instant", "HIGH"] {
        assert_eq!(thinking_mode(ignored), None, "{ignored}");
    }
}

#[cfg(unix)]
mod unix_tests {
    use std::{
        cell::{Cell, RefCell},
        collections::VecDeque,
        fs,
        os::unix::fs::PermissionsExt,
        path::Path,
        rc::Rc,
        time::Duration,
    };

    use futures::FutureExt;
    use garcon_interface::host::AgentEnvironmentReader;
    use garcon_js::ManualClock;
    use tokio::{
        sync::{mpsc, oneshot},
        task::LocalSet,
    };
    use tokio_util::sync::CancellationToken;

    use super::*;
    use crate::{
        config::{FX_BINARY_VARIABLE, FxConfig},
        status::{FxAuth, FxProbes},
    };
    use garcon_interface::services::AgentAuth;

    type HeldRelease<T> = (oneshot::Sender<ExecutorResult<T>>, ExecutorResult<T>);
    type GatedRunner<T> = Rc<dyn Fn(String) -> LocalBoxFuture<'static, ExecutorResult<T>>>;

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

    fn one_model(value: &str) -> Vec<AgentModelOption> {
        vec![model(value, value, None)]
    }

    fn model_failure() -> ExecutorResult<Vec<AgentModelOption>> {
        Err(
            AgentIntegrationError::new(Code::UNAVAILABLE, "synthetic model failure", true, None)
                .into(),
        )
    }

    fn assert_model_failure(error: &(dyn std::error::Error + 'static)) {
        assert_eq!(
            error
                .downcast_ref::<AgentIntegrationError>()
                .map(|error| error.code),
            Some(Code::UNAVAILABLE)
        );
    }

    struct Gated<T> {
        calls: Rc<Cell<usize>>,
        binaries: Rc<RefCell<Vec<String>>>,
        started: RefCell<Option<mpsc::UnboundedReceiver<usize>>>,
        hold: Rc<Cell<usize>>,
        releases: Rc<RefCell<VecDeque<HeldRelease<T>>>>,
    }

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
    }

    fn gated<T: 'static>(values: Vec<T>) -> (GatedRunner<T>, Rc<Gated<T>>) {
        gated_results(values.into_iter().map(Ok).collect())
    }

    fn gated_results<T: 'static>(values: Vec<ExecutorResult<T>>) -> (GatedRunner<T>, Rc<Gated<T>>) {
        let (started, receive) = mpsc::unbounded_channel();
        let calls = Rc::new(Cell::new(0));
        let binaries = Rc::new(RefCell::new(Vec::new()));
        let releases = Rc::new(RefCell::new(VecDeque::new()));
        let values = Rc::new(RefCell::new(values.into_iter().collect::<VecDeque<_>>()));
        let hold = Rc::new(Cell::new(0usize));
        let runner = Rc::new({
            let calls = calls.clone();
            let binaries = binaries.clone();
            let releases = releases.clone();
            let values = values.clone();
            let hold = hold.clone();
            move |binary: String| {
                let attempt = calls.replace(calls.get() + 1);
                binaries.borrow_mut().push(binary);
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
                binaries,
                started: RefCell::new(Some(receive)),
                hold,
                releases,
            }),
        )
    }

    fn write_binary(path: &Path) {
        fs::write(path, "#!/bin/sh\necho 0.0.20\n").unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
    }

    struct SwitchableBinary(RefCell<String>);

    impl AgentEnvironmentReader for SwitchableBinary {
        fn get(&self, name: &str) -> ExecutorResult<Option<String>> {
            Ok((name == FX_BINARY_VARIABLE).then(|| self.0.borrow().clone()))
        }
    }

    struct Fixture {
        listings: Rc<ModelListings>,
        status: Rc<Gated<FxStatus>>,
        models: Rc<Gated<Vec<AgentModelOption>>>,
        clock: Rc<ManualClock>,
        binary: Rc<SwitchableBinary>,
        directory: tempfile::TempDir,
    }

    impl Fixture {
        fn new_with_results(
            statuses: Vec<FxStatus>,
            models: Vec<ExecutorResult<Vec<AgentModelOption>>>,
        ) -> Self {
            let directory = tempfile::tempdir().unwrap();
            let binary_path = directory.path().join("fx");
            write_binary(&binary_path);
            let binary = Rc::new(SwitchableBinary(RefCell::new(
                binary_path.to_string_lossy().into_owned(),
            )));
            let clock = Rc::new(ManualClock::new(0));
            let (status_runner, status_gate) = gated(statuses);
            let probes = Rc::new(FxProbes::with_status_runner_and_clock(
                FxConfig::new(binary.clone()),
                status_runner,
                clock.clone(),
            ));
            let (model_runner, model_gate) = gated_results(models);
            Self {
                listings: Rc::new(ModelListings::with_models_and_clock(
                    probes,
                    model_runner,
                    clock.clone(),
                )),
                status: status_gate,
                models: model_gate,
                clock,
                binary,
                directory,
            }
        }

        fn new(statuses: Vec<FxStatus>, models: Vec<Vec<AgentModelOption>>) -> Self {
            Self::new_with_results(statuses, models.into_iter().map(Ok).collect())
        }

        async fn read(&self, read: ListingRead) -> ExecutorResult<Vec<AgentModelOption>> {
            self.listings.list(read, &CancellationToken::new()).await
        }

        async fn value(&self, read: ListingRead) -> String {
            self.read(read).await.unwrap()[0].value.clone()
        }

        fn in_flight(&self) -> SharedProbe<Vec<AgentModelOption>> {
            self.listings
                .in_flight
                .borrow()
                .values()
                .next()
                .cloned()
                .unwrap()
        }

        async fn wait_for_probe_handles(
            probe: &SharedProbe<Vec<AgentModelOption>>,
            expected: usize,
        ) {
            tokio::time::timeout(Duration::from_secs(5), async {
                while probe.handles() != expected {
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
            })
            .await
            .unwrap();
        }
    }

    async fn failure_cooldown(read: ListingRead) {
        let first = one_model("first");
        let fx = Fixture::new_with_results(
            vec![test_status("same"); 6],
            vec![Ok(first.clone()), model_failure(), Ok(first.clone())],
        );
        assert_eq!(fx.read(read).await.unwrap(), first);
        fx.clock.advance(MODEL_LISTING_REUSE.as_millis() as i64);
        if read == ListingRead::Strict {
            assert_model_failure(fx.read(read).await.unwrap_err().as_ref());
        } else {
            fx.models.hold_next();
            assert_eq!(fx.read(read).await.unwrap(), first);
            fx.models.started().await;
            let refreshing = fx.in_flight();
            fx.models.release_next();
            assert_model_failure(refreshing.await.unwrap_err().as_ref());
        }
        assert_eq!(fx.models.calls.get(), 2);
        fx.clock
            .advance(MODEL_LISTING_FAILURE_COOLDOWN.as_millis() as i64 - 1);
        assert_model_failure(fx.read(read).await.unwrap_err().as_ref());
        assert_eq!(fx.models.calls.get(), 2);
        fx.clock.advance(1);
        assert_eq!(fx.read(read).await.unwrap(), first);
        assert_eq!(fx.models.calls.get(), 3);
    }

    #[tokio::test]
    async fn fresh_listings_are_reused_stale_successes_refresh_and_failures_cool_down() {
        LocalSet::new()
            .run_until(async {
                for read in [ListingRead::Ordinary, ListingRead::Strict] {
                    failure_cooldown(read).await;
                }
            })
            .await;
    }

    #[tokio::test]
    async fn ordinary_listings_refresh_instead_of_serving_at_the_max_stale_boundary() {
        LocalSet::new()
            .run_until(async {
                let fx = Fixture::new(
                    vec![test_status("same"); 2],
                    vec![one_model("old"), one_model("fresh")],
                );
                assert_eq!(fx.value(ListingRead::Ordinary).await, "old");
                fx.clock.advance(MODEL_LISTING_MAX_STALE.as_millis() as i64);
                assert_eq!(fx.value(ListingRead::Ordinary).await, "fresh");
                assert_eq!(fx.models.calls.get(), 2);
            })
            .await;
    }

    #[tokio::test]
    async fn strict_read_shares_a_same_key_background_probe_and_fences_on_key_change() {
        LocalSet::new()
            .run_until(async {
                let fx = Fixture::new(
                    vec![test_status("a"), test_status("a"), test_status("a")],
                    vec![one_model("old"), one_model("shared")],
                );
                assert_eq!(fx.value(ListingRead::Ordinary).await, "old");
                fx.clock.advance(MODEL_LISTING_REUSE.as_millis() as i64);
                fx.models.hold_next();
                assert_eq!(fx.value(ListingRead::Ordinary).await, "old");
                fx.models.started().await;
                let background = fx.in_flight();
                let strict = tokio::task::spawn_local({
                    let listings = fx.listings.clone();
                    async move {
                        listings
                            .list(ListingRead::Strict, &CancellationToken::new())
                            .await
                    }
                });
                Fixture::wait_for_probe_handles(&background, 3).await;
                assert_eq!(fx.models.calls.get(), 2);
                fx.models.release_next();
                assert_eq!(strict.await.unwrap().unwrap()[0].value, "shared");
                background.await.unwrap();
                assert_eq!(fx.value(ListingRead::Ordinary).await, "shared");
                assert_eq!(fx.models.calls.get(), 2);

                let switched = Fixture::new(
                    vec![test_status("a"), test_status("a"), test_status("b")],
                    vec![
                        one_model("old-a"),
                        one_model("late-a"),
                        one_model("fresh-b"),
                    ],
                );
                assert_eq!(switched.value(ListingRead::Ordinary).await, "old-a");
                switched
                    .clock
                    .advance(MODEL_LISTING_REUSE.as_millis() as i64);
                switched.models.hold_next();
                assert_eq!(switched.value(ListingRead::Ordinary).await, "old-a");
                switched.models.started().await;
                let stale_probe = switched.in_flight();
                assert_eq!(switched.value(ListingRead::Strict).await, "fresh-b");
                switched.models.release_next();
                stale_probe.await.unwrap();
                assert_eq!(switched.value(ListingRead::Ordinary).await, "fresh-b");
                assert_eq!(switched.models.calls.get(), 3);
            })
            .await;
    }

    #[tokio::test]
    async fn converging_strict_readers_share_one_model_probe() {
        LocalSet::new()
            .run_until(async {
                let fx = Fixture::new(vec![test_status("same"); 3], vec![one_model("b")]);
                fx.status.hold_next();
                fx.status.hold_next();
                fx.models.hold_next();
                let first = tokio::task::spawn_local({
                    let listings = fx.listings.clone();
                    async move {
                        listings
                            .list(ListingRead::Strict, &CancellationToken::new())
                            .await
                    }
                });
                let second = tokio::task::spawn_local({
                    let listings = fx.listings.clone();
                    async move {
                        listings
                            .list(ListingRead::Strict, &CancellationToken::new())
                            .await
                    }
                });
                fx.status.started().await;
                fx.status.started().await;
                fx.status.release_next();
                fx.status.release_next();
                fx.models.started().await;
                let probe = fx.in_flight();
                Fixture::wait_for_probe_handles(&probe, 4).await;
                assert!(!first.is_finished());
                assert!(!second.is_finished());
                assert_eq!(fx.models.calls.get(), 1);
                fx.models.release_next();
                assert_eq!(first.await.unwrap().unwrap()[0].value, "b");
                assert_eq!(second.await.unwrap().unwrap()[0].value, "b");
                assert_eq!(fx.value(ListingRead::Strict).await, "b");
                assert_eq!(fx.models.calls.get(), 1);
                assert_eq!(fx.status.calls.get(), 3);
            })
            .await;
    }

    #[tokio::test]
    async fn strict_read_joins_in_flight_native_confirmation_without_fencing_it() {
        LocalSet::new()
            .run_until(async {
                let fx = Fixture::new(
                    vec![test_status("same"); 4],
                    vec![one_model("old"), one_model("confirmed")],
                );
                assert_eq!(fx.value(ListingRead::Ordinary).await, "old");
                fx.clock.advance(MODEL_LISTING_REUSE.as_millis() as i64);
                fx.models.hold_next();
                let confirm = tokio::task::spawn_local({
                    let listings = fx.listings.clone();
                    async move {
                        listings
                            .list(ListingRead::NativeConfirmation, &CancellationToken::new())
                            .await
                    }
                });
                fx.models.started().await;
                let probe = fx.in_flight();
                let strict = tokio::task::spawn_local({
                    let listings = fx.listings.clone();
                    async move {
                        listings
                            .list(ListingRead::Strict, &CancellationToken::new())
                            .await
                    }
                });
                Fixture::wait_for_probe_handles(&probe, 4).await;
                assert_eq!(fx.models.calls.get(), 2);
                fx.models.release_next();
                assert_eq!(confirm.await.unwrap().unwrap()[0].value, "confirmed");
                assert_eq!(strict.await.unwrap().unwrap()[0].value, "confirmed");
                assert_eq!(fx.value(ListingRead::Ordinary).await, "confirmed");
                assert_eq!(fx.models.calls.get(), 2);
            })
            .await;
    }

    async fn background_swr_fenced_by_native_confirmation(background_fails: bool) {
        let background = if background_fails {
            model_failure()
        } else {
            Ok(one_model("pre-confirmation"))
        };
        let fx = Fixture::new_with_results(
            vec![test_status("same"); 4],
            vec![Ok(one_model("old")), background, Ok(one_model("confirmed"))],
        );
        assert_eq!(fx.value(ListingRead::Ordinary).await, "old");
        fx.clock.advance(MODEL_LISTING_REUSE.as_millis() as i64);
        fx.models.hold_next();
        assert_eq!(fx.value(ListingRead::Ordinary).await, "old");
        fx.models.started().await;
        let background_probe = fx.in_flight();
        fx.models.hold_next();
        let confirm = tokio::task::spawn_local({
            let listings = fx.listings.clone();
            async move {
                listings
                    .list(ListingRead::NativeConfirmation, &CancellationToken::new())
                    .await
            }
        });
        fx.models.started().await;
        fx.models.release_next();
        let background_result = background_probe.await;
        if background_fails {
            assert_model_failure(background_result.unwrap_err().as_ref());
        } else {
            assert_eq!(background_result.unwrap()[0].value, "pre-confirmation");
        }
        assert_eq!(
            fx.listings
                .cached
                .borrow()
                .listing
                .as_ref()
                .unwrap()
                .result
                .as_ref()
                .unwrap()[0]
                .value,
            "old"
        );
        fx.models.release_next();
        assert_eq!(confirm.await.unwrap().unwrap()[0].value, "confirmed");
        assert_eq!(fx.value(ListingRead::Ordinary).await, "confirmed");
        assert_eq!(fx.models.calls.get(), 3);
    }

    #[tokio::test]
    async fn native_confirmation_fences_background_success_or_failure() {
        LocalSet::new()
            .run_until(async {
                for background_fails in [false, true] {
                    background_swr_fenced_by_native_confirmation(background_fails).await;
                }

                let fx = Fixture::new_with_results(
                    vec![test_status("same"); 5],
                    vec![
                        Ok(one_model("old")),
                        Ok(one_model("pre-confirmation")),
                        Ok(one_model("confirmed")),
                    ],
                );
                assert_eq!(fx.value(ListingRead::Ordinary).await, "old");
                fx.clock.advance(MODEL_LISTING_REUSE.as_millis() as i64);
                fx.models.hold_next();
                assert_eq!(fx.value(ListingRead::Ordinary).await, "old");
                fx.models.started().await;
                let background = fx.in_flight();

                fx.status.hold_next();
                let confirm = tokio::task::spawn_local({
                    let listings = fx.listings.clone();
                    async move {
                        listings
                            .list(ListingRead::NativeConfirmation, &CancellationToken::new())
                            .await
                    }
                });
                fx.status.started().await;
                assert!(
                    FxAuth(fx.listings.probes.clone())
                        .status(CancellationToken::new())
                        .await
                        .unwrap()
                        .authenticated
                );
                fx.status.release_next();
                assert_eq!(confirm.await.unwrap().unwrap()[0].value, "confirmed");
                fx.models.release_next();
                assert_eq!(background.await.unwrap()[0].value, "pre-confirmation");
                assert_eq!(fx.value(ListingRead::Strict).await, "confirmed");
                assert_eq!(fx.models.calls.get(), 3);

                let switched = Fixture::new(
                    vec![test_status("a"), test_status("b"), test_status("a")],
                    vec![one_model("b-live"), one_model("a-fresh")],
                );
                switched.status.hold_next();
                let confirm = tokio::task::spawn_local({
                    let listings = switched.listings.clone();
                    async move {
                        listings
                            .list(ListingRead::NativeConfirmation, &CancellationToken::new())
                            .await
                    }
                });
                switched.status.started().await;
                assert!(
                    FxAuth(switched.listings.probes.clone())
                        .status(CancellationToken::new())
                        .await
                        .unwrap()
                        .authenticated
                );
                switched.status.release_next();
                assert_eq!(confirm.await.unwrap().unwrap()[0].value, "b-live");
                assert_eq!(switched.value(ListingRead::Strict).await, "a-fresh");
                assert_eq!(switched.models.calls.get(), 2);
            })
            .await;
    }

    #[tokio::test]
    async fn stale_status_swr_chains_models_behind_fresh_status_across_connection_switches() {
        LocalSet::new()
            .run_until(async {
                let fx = Fixture::new(
                    vec![test_status("a"), test_status("b"), test_status("a")],
                    vec![
                        one_model("a-old"),
                        one_model("b-live"),
                        one_model("a-fresh"),
                    ],
                );
                assert_eq!(fx.value(ListingRead::Ordinary).await, "a-old");
                fx.clock.advance(MODEL_LISTING_REUSE.as_millis() as i64);
                fx.status.hold_next();
                fx.models.hold_next();
                assert_eq!(fx.value(ListingRead::Ordinary).await, "a-old");
                fx.status.started().await;
                assert_eq!(fx.models.calls.get(), 1);
                fx.status.release_next();
                fx.models.started().await;
                let probe_b = fx.in_flight();
                fx.models.release_next();
                assert_eq!(probe_b.await.unwrap()[0].value, "b-live");
                assert_eq!(fx.value(ListingRead::Ordinary).await, "b-live");
                assert_eq!(fx.value(ListingRead::Strict).await, "a-fresh");
                assert_eq!(fx.models.calls.get(), 3);

                let fenced = Fixture::new(
                    vec![test_status("a"), test_status("b"), test_status("a")],
                    vec![one_model("a-old"), one_model("a-strict")],
                );
                assert_eq!(fenced.value(ListingRead::Ordinary).await, "a-old");
                fenced.clock.advance(MODEL_LISTING_REUSE.as_millis() as i64);
                fenced.status.hold_next();
                assert_eq!(fenced.value(ListingRead::Ordinary).await, "a-old");
                fenced.status.started().await;
                assert_eq!(fenced.value(ListingRead::Strict).await, "a-strict");
                fenced.status.release_next();
                tokio::task::yield_now().await;
                assert_eq!(fenced.value(ListingRead::Ordinary).await, "a-strict");
                assert_eq!(fenced.models.calls.get(), 2);

                let staggered = Fixture::new(
                    vec![
                        test_status("a"),
                        test_status("a"),
                        test_status("b"),
                        test_status("a"),
                    ],
                    vec![
                        one_model("a-old"),
                        one_model("b-live"),
                        one_model("a-fresh"),
                    ],
                );
                assert_eq!(staggered.value(ListingRead::Ordinary).await, "a-old");
                staggered.clock.advance(4 * 60 * 1000);
                assert_eq!(staggered.value(ListingRead::Strict).await, "a-old");
                staggered.clock.advance(60 * 1000);
                staggered.status.hold_next();
                staggered.models.hold_next();
                assert_eq!(staggered.value(ListingRead::Ordinary).await, "a-old");
                staggered.status.started().await;
                assert_eq!(staggered.models.calls.get(), 1);
                staggered.status.release_next();
                staggered.models.started().await;
                let probe_b = staggered.in_flight();
                staggered.models.release_next();
                assert_eq!(probe_b.await.unwrap()[0].value, "b-live");
                assert_eq!(staggered.value(ListingRead::Ordinary).await, "b-live");
                assert_eq!(staggered.value(ListingRead::Strict).await, "a-fresh");
                assert_eq!(staggered.models.calls.get(), 3);
            })
            .await;
    }

    #[tokio::test]
    async fn superseded_status_for_another_key_keeps_the_current_key_cached_and_unfenced() {
        LocalSet::new()
            .run_until(async {
                let fx = Fixture::new(
                    vec![test_status("b"), test_status("a"), test_status("b")],
                    vec![one_model("b-cached"), one_model("a-late")],
                );
                assert_eq!(fx.value(ListingRead::Ordinary).await, "b-cached");
                fx.status.hold_next();
                let older = tokio::task::spawn_local({
                    let listings = fx.listings.clone();
                    async move {
                        listings
                            .list(ListingRead::Strict, &CancellationToken::new())
                            .await
                    }
                });
                fx.status.started().await;
                assert_eq!(fx.value(ListingRead::Strict).await, "b-cached");
                fx.status.release_next();
                assert_eq!(older.await.unwrap().unwrap()[0].value, "a-late");
                assert_eq!(fx.value(ListingRead::Ordinary).await, "b-cached");
                assert_eq!(fx.models.calls.get(), 2);

                let confirming = Fixture::new(
                    vec![test_status("a"), test_status("b")],
                    vec![one_model("b-confirmed"), one_model("a-late")],
                );
                confirming.status.hold_next();
                let older = tokio::task::spawn_local({
                    let listings = confirming.listings.clone();
                    async move {
                        listings
                            .list(ListingRead::Strict, &CancellationToken::new())
                            .await
                    }
                });
                confirming.status.started().await;
                confirming.models.hold_next();
                let newer = tokio::task::spawn_local({
                    let listings = confirming.listings.clone();
                    async move {
                        listings
                            .list(ListingRead::NativeConfirmation, &CancellationToken::new())
                            .await
                    }
                });
                confirming.models.started().await;
                confirming.status.release_next();
                assert_eq!(older.await.unwrap().unwrap()[0].value, "a-late");
                confirming.models.release_next();
                assert_eq!(newer.await.unwrap().unwrap()[0].value, "b-confirmed");
                assert_eq!(confirming.value(ListingRead::Ordinary).await, "b-confirmed");
                assert_eq!(confirming.models.calls.get(), 2);
            })
            .await;
    }

    #[tokio::test]
    async fn cold_read_at_max_stale_joins_the_background_probe_started_before_the_boundary() {
        LocalSet::new()
            .run_until(async {
                let fx = Fixture::new(
                    vec![test_status("same"); 4],
                    vec![one_model("old"), one_model("fresh")],
                );
                assert_eq!(fx.value(ListingRead::Ordinary).await, "old");
                fx.clock
                    .advance(MODEL_LISTING_MAX_STALE.as_millis() as i64 - 1000);
                fx.models.hold_next();
                assert_eq!(fx.value(ListingRead::Ordinary).await, "old");
                fx.models.started().await;
                let background = fx.in_flight();
                fx.clock.advance(1000);
                let cold = tokio::task::spawn_local({
                    let listings = fx.listings.clone();
                    async move {
                        listings
                            .list(ListingRead::Ordinary, &CancellationToken::new())
                            .await
                    }
                });
                Fixture::wait_for_probe_handles(&background, 3).await;
                assert!(!cold.is_finished());
                assert_eq!(fx.models.calls.get(), 2);
                fx.models.release_next();
                assert_eq!(cold.await.unwrap().unwrap()[0].value, "fresh");
                background.await.unwrap();
                assert_eq!(fx.models.calls.get(), 2);
                assert_eq!(fx.value(ListingRead::Ordinary).await, "fresh");
            })
            .await;
    }

    #[tokio::test]
    async fn superseded_binary_re_resolves_without_publishing_into_the_new_binarys_cache() {
        LocalSet::new()
            .run_until(async {
                let fx = Fixture::new(
                    vec![test_status("a"), test_status("b")],
                    vec![one_model("b-cached"), one_model("b-uncached")],
                );
                let second_binary = fx.directory.path().join("fx-v2");
                write_binary(&second_binary);
                let second_binary_str = second_binary.to_string_lossy().into_owned();
                fx.status.hold_next();
                let older = tokio::task::spawn_local({
                    let listings = fx.listings.clone();
                    async move {
                        listings
                            .list(ListingRead::Strict, &CancellationToken::new())
                            .await
                    }
                });
                fx.status.started().await;
                fx.binary.0.replace(second_binary_str.clone());
                assert_eq!(fx.value(ListingRead::Strict).await, "b-cached");
                fx.status.release_next();
                assert_eq!(older.await.unwrap().unwrap()[0].value, "b-uncached");
                assert_eq!(fx.value(ListingRead::Ordinary).await, "b-cached");
                assert_eq!(fx.models.calls.get(), 2);
                assert_eq!(
                    *fx.models.binaries.borrow(),
                    vec![second_binary_str.clone(), second_binary_str]
                );
            })
            .await;
    }
}
