#![cfg(unix)]

use std::{cell::Cell, ffi::OsStr, io, path::Path, rc::Rc, time::Duration};

use futures::FutureExt;
use garcon_agent_pi::{
    auth::get_pi_auth_status,
    config::create_pi_config,
    models::{
        PiModelCatalogService, PiModelListingError, get_pi_available_models, parse_pi_model_listing,
    },
};
use garcon_agents_common::test_support::assert_cli_probe_skipped;
use garcon_base::errors::{ErrorInput, NamedError, SharedDiagnosticError};
use garcon_cases::fixtures::write_executable;
use garcon_contract::{
    agent_execution::{AgentAuthSource, AgentAuthStatus},
    agents::AgentModelOption,
};
use garcon_interface::{
    diagnostics::{diagnostic_error_code, error_metadata},
    model_discovery_error::ModelDiscoveryUnavailableError,
    resources::ExecutorResult,
};
use garcon_js::ManualClock;
use tokio::{fs, process::Command, sync::oneshot, task::LocalSet, time::timeout};
use tokio_util::sync::CancellationToken;

fn listing() -> Vec<AgentModelOption> {
    parse_pi_model_listing("provider  model  context  max-out  thinking  images\nfixture   text   32K      4K       no        no\n", "").unwrap()
}

#[test]
fn reads_the_padded_cli_table_without_splitting_provider_model_ids_on_single_spaces_or_slashes() {
    let raw = [
        "Synthetic extension loaded",
        "provider  model                    context  max-out  thinking  images",
        "cloud     accounts/x/model id      200K     32K      yes       no",
        "cloud     scope/model/             200K     32K      yes       no",
        "vision    preview                  1M       16K      no        yes",
    ]
    .join("\r\n");
    let models = parse_pi_model_listing(&raw, "").unwrap();
    assert_eq!(
        models
            .iter()
            .map(|model| (
                model.value.as_str(),
                model.label.as_str(),
                model.supports_images
            ))
            .collect::<Vec<_>>(),
        [
            ("cloud/accounts/x/model id", "cloud: model id", Some(false)),
            ("cloud/scope/model/", "cloud: model", Some(false)),
            ("vision/preview", "vision: preview", Some(true)),
        ]
    );
    assert_eq!(
        parse_pi_model_listing(&raw.replace("no        yes", "no        unknown"), ""),
        Err(PiModelListingError::Malformed)
    );
}

#[test]
fn accepts_only_a_clean_empty_listing_not_failed_or_unrecognized_discovery() {
    let empty = "No models available. Use /login to log into a provider via OAuth or API key. See:\n  /docs/providers.md\n  /docs/models.md\n";
    let warning = format!("Warning: {empty}");
    assert!(parse_pi_model_listing(empty, "").unwrap().is_empty());
    assert!(
        parse_pi_model_listing(&format!("Migration complete\n{empty}"), "")
            .unwrap()
            .is_empty()
    );
    assert!(
        parse_pi_model_listing(empty, &warning.replace('\n', "\r\n"))
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        parse_pi_model_listing(&format!("{empty}unexpected row"), ""),
        Err(PiModelListingError::Unexpected)
    );
    for invalid in [
        "Warning: errors loading models.json".into(),
        format!("{warning}Warning: errors loading models.json"),
        warning.replacen("/docs/", "/other/", 1),
    ] {
        assert_eq!(
            parse_pi_model_listing(empty, &invalid),
            Err(PiModelListingError::Diagnostics)
        );
    }
    assert_eq!(
        parse_pi_model_listing("", ""),
        Err(PiModelListingError::Unexpected)
    );
}

#[tokio::test]
async fn cancelling_a_catalog_reader_preserves_the_shared_result_for_auth_and_later_readers() {
    LocalSet::new()
        .run_until(async {
            let (release, hold) = oneshot::channel();
            let (running, started) = oneshot::channel();
            let controls = std::cell::RefCell::new(Some((running, hold)));
            let catalog = PiModelCatalogService::with_discover(
                Rc::new(ManualClock::new(0)),
                Rc::new(move |signal| {
                    let (running, hold) = controls.take().expect("one shared discovery");
                    async move {
                        running.send(signal).unwrap();
                        hold.await?;
                        Ok(listing())
                    }
                    .boxed_local()
                }),
            );
            let caller = CancellationToken::new();
            let pending = catalog.get_models(Some(&caller));
            let auth = get_pi_auth_status(&catalog, None);
            tokio::pin!(pending, auth);
            assert!(futures::poll!(&mut pending).is_pending());
            assert!(futures::poll!(&mut auth).is_pending());
            let discovery = started.await.unwrap();
            caller.cancel();
            assert_eq!(
                error_metadata(pending.await.unwrap_err().as_ref()).name,
                "AbortError"
            );
            assert!(!discovery.is_cancelled());
            release.send(()).unwrap();
            assert!(auth.await.unwrap().authenticated);
            assert_eq!(catalog.get_models_strict(None).await.unwrap(), listing());
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn expired_empty_catalogs_wait_for_a_populated_listing() {
    LocalSet::new()
        .run_until(async {
            let attempts = Rc::new(Cell::new(0));
            let clock = Rc::new(ManualClock::new(0));
            let catalog = PiModelCatalogService::with_discover(
                clock.clone(),
                Rc::new({
                    let attempts = attempts.clone();
                    move |_| {
                        let attempt = attempts.replace(attempts.get() + 1);
                        async move {
                            if attempt == 0 {
                                Ok(Vec::new())
                            } else {
                                Ok(listing())
                            }
                        }
                        .boxed_local()
                    }
                }),
            );
            assert!(catalog.get_models(None).await.unwrap().is_empty());
            clock.set(5 * 60 * 1000);
            assert_eq!(catalog.get_models(None).await.unwrap(), listing());
            assert_eq!(attempts.get(), 2);
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn long_idle_non_strict_reads_wait_for_fresh_models() {
    LocalSet::new()
        .run_until(async {
            let attempts = Rc::new(Cell::new(0));
            let clock = Rc::new(ManualClock::new(0));
            let catalog = PiModelCatalogService::with_discover(
                clock.clone(),
                Rc::new({
                    let attempts = attempts.clone();
                    move |_| {
                        let attempt = attempts.replace(attempts.get() + 1);
                        async move {
                            let mut models = listing();
                            if attempt > 0 {
                                models[0].value = "fresh-after-idle".into();
                            }
                            Ok(models)
                        }
                        .boxed_local()
                    }
                }),
            );
            catalog.get_models(None).await.unwrap();
            clock.set(15 * 60 * 1000);
            let fresh = catalog.get_models(None).await.unwrap();
            assert_eq!(fresh[0].value, "fresh-after-idle");
            assert_eq!(attempts.get(), 2);
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn long_idle_refresh_failure_and_cooldown_both_return_last_known_models() {
    LocalSet::new()
        .run_until(async {
            let attempts = Rc::new(Cell::new(0));
            let clock = Rc::new(ManualClock::new(0));
            let catalog = PiModelCatalogService::with_discover(
                clock.clone(),
                Rc::new({
                    let attempts = attempts.clone();
                    move |_| {
                        let attempt = attempts.replace(attempts.get() + 1);
                        async move {
                            if attempt == 0 {
                                Ok(listing())
                            } else {
                                Err("temporarily unavailable".into())
                            }
                        }
                        .boxed_local()
                    }
                }),
            );
            let expected = catalog.get_models(None).await.unwrap();
            clock.set(15 * 60 * 1000);
            assert_eq!(catalog.get_models(None).await.unwrap(), expected);
            let attempts_after_failure = attempts.get();
            assert_eq!(catalog.get_models(None).await.unwrap(), expected);
            assert_eq!(attempts.get(), attempts_after_failure);
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn stale_non_strict_reads_refresh_in_background_while_strict_reads_wait_for_fresh_models() {
    LocalSet::new()
        .run_until(async {
            let (release, hold) = oneshot::channel();
            let hold = std::cell::RefCell::new(Some(hold));
            let attempts = Rc::new(Cell::new(0));
            let clock = Rc::new(ManualClock::new(0));
            let catalog = PiModelCatalogService::with_discover(
                clock.clone(),
                Rc::new({
                    let attempts = attempts.clone();
                    move |_| {
                        let attempt = attempts.replace(attempts.get() + 1);
                        let hold = if attempt == 0 {
                            None
                        } else {
                            hold.borrow_mut().take()
                        };
                        async move {
                            if attempt > 0 {
                                hold.unwrap().await?;
                                return Ok(vec![AgentModelOption {
                                    value: "fresh".into(),
                                    label: "Fresh".into(),
                                    supports_images: None,
                                    thinking_modes: None,
                                    is_local: None,
                                    api_provider_id: None,
                                    endpoint_id: None,
                                    raw_model: None,
                                    protocol: None,
                                }]);
                            }
                            Ok(listing())
                        }
                        .boxed_local()
                    }
                }),
            );
            assert_eq!(catalog.get_models_strict(None).await.unwrap(), listing());
            clock.set(5 * 60 * 1000);
            let mut stale = Box::pin(catalog.get_models(None));
            let std::task::Poll::Ready(result) = futures::poll!(stale.as_mut()) else {
                panic!("stale models must be returned without waiting for discovery");
            };
            assert_eq!(result.unwrap(), listing());
            assert_eq!(catalog.get_models(None).await.unwrap(), listing());
            assert_eq!(attempts.get(), 2);
            let mut strict = Box::pin(catalog.get_models_strict(None));
            assert!(futures::poll!(strict.as_mut()).is_pending());
            release.send(()).unwrap();
            let fresh = strict.await.unwrap();
            assert_eq!(fresh[0].value, "fresh");
            assert_eq!(catalog.get_models(None).await.unwrap(), fresh);
            assert_eq!(attempts.get(), 2);
        })
        .await;
}

#[tokio::test]
async fn executor_shutdown_drains_shared_discovery_without_retrying() {
    LocalSet::new()
        .run_until(async {
            let (release, hold) = oneshot::channel();
            let (running, started) = oneshot::channel();
            let controls = std::cell::RefCell::new(Some((running, hold)));
            let hits = Rc::new(Cell::new(0));
            let catalog = PiModelCatalogService::with_discover(
                Rc::new(ManualClock::new(0)),
                Rc::new({
                    let hits = hits.clone();
                    move |signal| {
                        hits.set(hits.get() + 1);
                        let controls = controls.take();
                        async move {
                            if let Some((running, hold)) = controls {
                                running.send(signal.clone()).unwrap();
                                signal.cancelled().await;
                                hold.await?;
                            }
                            Ok(vec![])
                        }
                        .boxed_local()
                    }
                }),
            );
            let pending = catalog.get_models_strict(None);
            let auth = get_pi_auth_status(&catalog, None);
            tokio::pin!(pending, auth);
            assert!(futures::poll!(&mut pending).is_pending());
            assert!(futures::poll!(&mut auth).is_pending());
            let signal = started.await.unwrap();
            let stopping = catalog.stop();
            tokio::pin!(stopping);
            assert!(futures::poll!(&mut stopping).is_pending());
            assert!(signal.is_cancelled());
            release.send(()).unwrap();
            for error in [pending.await.unwrap_err(), auth.await.unwrap_err()] {
                assert_eq!(error_metadata(error.as_ref()).name, "AbortError");
            }
            stopping.await;
            let after = catalog.get_models_strict(None).await.unwrap_err();
            assert_eq!(error_metadata(after.as_ref()).name, "AbortError");
            assert_eq!(hits.get(), 1);
            catalog.start();
            assert!(catalog.get_models_strict(None).await.unwrap().is_empty());
            assert_eq!(hits.get(), 2);
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn a_transient_retry_keeps_the_original_discovery_deadline() {
    LocalSet::new()
        .run_until(async {
            let hits = Rc::new(Cell::new(0));
            let catalog = PiModelCatalogService::with_discover(
                Rc::new(ManualClock::new(0)),
                Rc::new({
                    let hits = hits.clone();
                    move |signal| {
                        let attempt = hits.replace(hits.get() + 1);
                        async move {
                            if attempt == 0 {
                                tokio::time::sleep(Duration::from_secs(15)).await;
                                return Err("temporarily unavailable".into());
                            }
                            signal.cancelled().await;
                            Ok(vec![])
                        }
                        .boxed_local()
                    }
                }),
            );
            let start = tokio::time::Instant::now();
            let error = catalog.get_models_strict(None).await.unwrap_err();
            assert_eq!(error.to_string(), "The operation timed out.");
            assert_eq!(
                diagnostic_error_code(ErrorInput::Error(error.as_ref())),
                "PI_MODEL_DISCOVERY_UNAVAILABLE"
            );
            assert_eq!(hits.get(), 2);
            assert_eq!(start.elapsed(), Duration::from_secs(20));
        })
        .await;
}

use garcon_test_doubles::TestEnvironment;

async fn auth_from_cli(script: &[u8]) -> AgentAuthStatus {
    LocalSet::new()
        .run_until(async {
            let directory = tempfile::tempdir().unwrap();
            let binary = directory.path().join("pi");
            write_executable(&binary, script, 0o700).unwrap();
            let env = Rc::new(TestEnvironment::new([(
                "GARCON_PI_BINARY",
                binary.to_str().unwrap(),
            )]));
            let catalog = PiModelCatalogService::new(Rc::new(create_pi_config(env)));
            let auth = get_pi_auth_status(&catalog, None).await.unwrap();
            catalog.stop().await;
            auth
        })
        .await
}

#[tokio::test]
async fn is_authenticated_when_cli_model_discovery_returns_available_models() {
    let auth = auth_from_cli(b"#!/bin/sh\nprintf '%s\\n' 'provider  model  context  max-out  thinking  images' 'fixture   text   32K      4K       no        yes'\n").await;
    assert!(auth.authenticated);
    assert!(!auth.can_reauth);
    assert_eq!(auth.source, AgentAuthSource::Cli);
    assert!(auth.label.is_empty());
}

#[tokio::test]
async fn is_disconnected_when_cli_model_discovery_returns_no_models() {
    let auth = auth_from_cli(
        b"#!/bin/sh\nprintf '%s\\n' 'No models available. Use /login to authenticate. See:' '  /docs/providers.md' '  /docs/models.md'\n",
    )
    .await;
    assert!(!auth.authenticated);
    assert!(!auth.can_reauth);
    assert_eq!(auth.source, AgentAuthSource::None);
    assert!(auth.label.is_empty());
}

#[tokio::test]
async fn reports_cli_model_discovery_failures_as_the_auth_label() {
    let auth = auth_from_cli(b"#!/bin/sh\nexit 1\n").await;
    assert!(!auth.authenticated);
    assert!(!auth.can_reauth);
    assert_eq!(auth.source, AgentAuthSource::None);
    assert_eq!(
        auth.label,
        "Pi model discovery failed (exit 1). Check pi --list-models on this executor."
    );
}

#[tokio::test(start_paused = true)]
async fn waits_between_transient_discovery_retries() {
    LocalSet::new()
        .run_until(async {
            let attempts = Rc::new(Cell::new(0));
            let catalog = PiModelCatalogService::with_discover(
                Rc::new(ManualClock::new(0)),
                Rc::new({
                    let attempts = attempts.clone();
                    move |_| {
                        let attempt = attempts.replace(attempts.get() + 1);
                        let result: ExecutorResult<Vec<AgentModelOption>> = if attempt < 2 {
                            Err("temporary failure".into())
                        } else {
                            Ok(listing())
                        };
                        async move { result }.boxed_local()
                    }
                }),
            );
            let start = tokio::time::Instant::now();
            assert_eq!(catalog.get_models_strict(None).await.unwrap(), listing());
            assert_eq!(attempts.get(), 3);
            assert_eq!(start.elapsed(), Duration::from_millis(75 + 250));
        })
        .await;
}

#[tokio::test]
async fn retries_transient_errors_caches_success_and_preserves_last_known_good_only_for_non_strict_reads()
 {
    LocalSet::new()
        .run_until(async {
            let five_minutes = 5 * 60 * 1000;
            let expected = listing();
            let clock = Rc::new(ManualClock::new(0));
            let attempts = Rc::new(Cell::new(0));
            let catalog = PiModelCatalogService::with_discover(
                clock.clone(),
                Rc::new({
                    let expected = expected.clone();
                    let attempts = attempts.clone();
                    move |_| {
                        let attempt = attempts.replace(attempts.get() + 1);
                        let result: ExecutorResult<Vec<AgentModelOption>> = match attempt {
                            0 => Err("temporary failure".into()),
                            1 => Ok(expected.clone()),
                            6 => Ok(Vec::new()),
                            _ => Err("discovery unavailable".into()),
                        };
                        async move { result }.boxed_local()
                    }
                }),
            );
            assert_eq!(catalog.get_models_strict(None).await.unwrap(), expected);
            clock.set(five_minutes - 1);
            assert_eq!(catalog.get_models(None).await.unwrap(), expected);
            assert_eq!(attempts.get(), 2);
            clock.set(five_minutes);
            assert_eq!(catalog.get_models(None).await.unwrap(), expected);
            let error = catalog.get_models_strict(None).await.unwrap_err();
            assert_eq!(
                error
                    .downcast_ref::<ModelDiscoveryUnavailableError>()
                    .unwrap()
                    .stale_models,
                expected
            );
            assert_eq!(attempts.get(), 5);
            clock.set(five_minutes + 14_999);
            assert!(catalog.get_models_strict(None).await.is_err());
            assert_eq!(attempts.get(), 5);

            clock.set(five_minutes + 15_000);
            assert!(catalog.get_models_strict(None).await.unwrap().is_empty());
            assert!(catalog.get_models_strict(None).await.unwrap().is_empty());
            clock.set(2 * five_minutes + 15_000);
            let error = catalog.get_models_strict(None).await.unwrap_err();
            assert!(
                error
                    .downcast_ref::<ModelDiscoveryUnavailableError>()
                    .unwrap()
                    .stale_models
                    .is_empty()
            );
        })
        .await;
}

#[tokio::test]
async fn treats_as_final_and_forgets_the_failure_on_restart() {
    LocalSet::new()
        .run_until(async {
            let failures: Vec<Box<dyn Fn() -> ExecutorResult<Vec<AgentModelOption>>>> = vec![
                Box::new(|| -> ExecutorResult<Vec<AgentModelOption>> {
                    Err(NamedError {
                        name: "TimeoutError".to_owned(),
                        message: "Discovery timed out".to_owned(),
                        code: None,
                    }
                    .into())
                }),
                Box::new(|| -> ExecutorResult<Vec<AgentModelOption>> {
                    Err(SharedDiagnosticError::from_diagnostic(NamedError {
                        name: "TimeoutError".into(),
                        message: "Wrapped discovery timeout".into(),
                        code: None,
                    })
                    .into())
                }),
                Box::new(|| -> ExecutorResult<Vec<AgentModelOption>> {
                    Ok(parse_pi_model_listing("new format", "")?)
                }),
                Box::new(|| -> ExecutorResult<Vec<AgentModelOption>> {
                    Ok(parse_pi_model_listing(
                        "provider  model  context  max-out  thinking  images\ninvalid",
                        "",
                    )?)
                }),
            ];
            for fail in failures {
                let attempts = Rc::new(Cell::new(0));
                let restarted = Rc::new(Cell::new(false));
                let catalog = PiModelCatalogService::with_discover(
                    Rc::new(ManualClock::new(0)),
                    Rc::new({
                        let attempts = attempts.clone();
                        let restarted = restarted.clone();
                        move |_| {
                            attempts.set(attempts.get() + 1);
                            let result = if restarted.get() {
                                Ok(Vec::new())
                            } else {
                                fail()
                            };
                            async move { result }.boxed_local()
                        }
                    }),
                );
                assert!(catalog.get_models(None).await.unwrap().is_empty());
                let error = catalog.get_models_strict(None).await.unwrap_err();
                assert_eq!(
                    diagnostic_error_code(ErrorInput::Error(error.as_ref())),
                    "PI_MODEL_DISCOVERY_UNAVAILABLE"
                );
                assert_eq!(attempts.get(), 1);
                catalog.stop().await;
                catalog.start();
                restarted.set(true);
                assert!(catalog.get_models_strict(None).await.unwrap().is_empty());
            }
        })
        .await;
}

#[tokio::test]
async fn a_missing_pi_executable_fails_discovery_once_and_is_checked_again_on_the_next_request() {
    LocalSet::new()
        .run_until(async {
            let attempts = Rc::new(Cell::new(0));
            let catalog = PiModelCatalogService::with_discover(
                Rc::new(ManualClock::new(0)),
                Rc::new({
                    let attempts = attempts.clone();
                    move |_| {
                        let missing = attempts.replace(attempts.get() + 1) == 0;
                        let result: ExecutorResult<Vec<AgentModelOption>> = match missing {
                            true => Err(io::Error::from(io::ErrorKind::NotFound).into()),
                            false => Ok(Vec::new()),
                        };
                        async move { result }.boxed_local()
                    }
                }),
            );
            let error = catalog.get_models_strict(None).await.unwrap_err();
            assert_eq!(
                diagnostic_error_code(ErrorInput::Error(error.as_ref())),
                "PI_MODEL_DISCOVERY_UNAVAILABLE"
            );
            assert_eq!(attempts.get(), 1);
            assert!(catalog.get_models_strict(None).await.unwrap().is_empty());
            assert_eq!(attempts.get(), 2);
        })
        .await;
}

fn cli_with_child(redirect: &str, command: &str) -> String {
    format!(
        "#!/bin/sh\nwhile [ -f \"$0\" ]; do sleep 0.1; done {redirect} &\nprintf '%s' \"$!\" > \"$0.ready\"\n{command}\n"
    )
}

const LISTING: &str = "printf '%s\\n' 'provider  model  context  max-out  thinking  images' 'fixture   text   32K      4K       no        no'";

async fn assert_descendant_stopped(binary: &Path) {
    let pid = fs::read_to_string(binary.with_extension("ready"))
        .await
        .unwrap();
    let pid = pid.trim();
    assert!(pid.parse::<u32>().is_ok_and(|pid| pid > 1), "pid {pid:?}");
    let status = Command::new("ps")
        .args(["-p", pid, "-o", "stat="])
        .output()
        .await
        .unwrap();
    let status = String::from_utf8_lossy(&status.stdout);
    assert!(
        status.trim().is_empty() || status.trim().starts_with('Z'),
        "the descendant is still running: {status}"
    );
}

#[tokio::test]
async fn a_discovery_timeout_stops_a_hanging_cli_and_its_descendant() {
    LocalSet::new()
        .run_until(async {
            let directory = tempfile::tempdir().unwrap();
            let binary = directory.path().join("pi");
            write_executable(&binary, cli_with_child("", "wait"), 0o700).unwrap();
            let cancel = CancellationToken::new();
            tokio::spawn({
                let cancel = cancel.clone();
                async move {
                    tokio::time::sleep(Duration::from_millis(500)).await;
                    cancel.cancel();
                }
            });

            let result = timeout(
                Duration::from_secs(3),
                get_pi_available_models(binary.to_str().unwrap(), &cancel),
            )
            .await
            .expect("the discovery timeout did not end the read")
            .unwrap_err();
            assert_eq!(error_metadata(result.as_ref()).name, "AbortError");
            assert_descendant_stopped(&binary).await;
        })
        .await;
}

#[tokio::test]
async fn a_missing_pi_model_probe_reports_the_original_diagnostic_without_launching() {
    let binary = "garcon-pi-missing-75f2ce";
    let signal = CancellationToken::new();
    let error = assert_cli_probe_skipped(
        OsStr::new(binary),
        1,
        get_pi_available_models(binary, &signal),
    )
    .await
    .unwrap_err();
    assert_eq!(
        diagnostic_error_code(ErrorInput::Error(error.as_ref())),
        "ENOENT"
    );
    assert_eq!(
        error.to_string(),
        format!("Executable not found in $PATH: \"{binary}\"")
    );
}

#[tokio::test]
async fn the_output_cap_stops_the_entire_discovery_group_not_just_its_writer() {
    let directory = tempfile::tempdir().unwrap();
    let binary = directory.path().join("pi");
    write_executable(
        &binary,
        cli_with_child(">/dev/null 2>&1", "exec dd if=/dev/zero bs=65536 count=100"),
        0o700,
    )
    .unwrap();
    let result = get_pi_available_models(binary.to_str().unwrap(), &CancellationToken::new())
        .await
        .unwrap_err();
    assert_eq!(
        result.to_string(),
        "Pi model discovery failed (exit 137). Check pi --list-models on this executor."
    );
    assert_descendant_stopped(&binary).await;
}

#[tokio::test]
async fn reads_the_completed_listing_and_stops_a_descendant_with_stdio() {
    for (stdio, redirect) in [("inherit", ""), ("ignore", " >/dev/null 2>&1")] {
        LocalSet::new()
            .run_until(async move {
                let directory = tempfile::tempdir().unwrap();
                let binary = directory.path().join("pi");
                write_executable(&binary, cli_with_child(redirect, LISTING), 0o700).unwrap();

                let cancel = CancellationToken::new();
                let release = cancel.clone();
                let discover = get_pi_available_models(binary.to_str().unwrap(), &cancel);
                tokio::pin!(discover);
                let results = match timeout(Duration::from_secs(5), discover.as_mut()).await {
                    Ok(result) => result.unwrap(),
                    Err(error) => {
                        release.cancel();
                        let _ = discover.await;
                        panic!("stdio={stdio}: Pi did not finish reading the listing: {error}");
                    }
                };
                assert_eq!(results.len(), 1, "stdio={stdio}");
                assert_eq!(results[0].value, "fixture/text", "stdio={stdio}");
                assert_eq!(results[0].supports_images, Some(false), "stdio={stdio}");
                assert_descendant_stopped(&binary).await;
            })
            .await;
    }
}
