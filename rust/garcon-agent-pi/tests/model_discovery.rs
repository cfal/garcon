#![cfg(unix)]

use std::{cell::Cell, os::unix::fs::PermissionsExt, rc::Rc, time::Duration};

use futures::FutureExt;
use garcon_agent_pi::{
    config::create_pi_config,
    pi_models::{
        PiModelCatalogService, PiModelListingError, get_pi_available_models, parse_pi_model_listing,
    },
};
use garcon_base::errors::{ErrorInput, diagnostic_error_code, error_metadata};
use garcon_interface::{
    host::AgentEnvironmentReader, model_discovery_error::ModelDiscoveryUnavailableError,
    resources::ExecutorResult,
};
use garcon_js::ManualClock;
use tokio::{fs, process::Command, task::LocalSet, time::timeout};
use tokio_util::sync::CancellationToken;

struct TestEnvironment;

impl AgentEnvironmentReader for TestEnvironment {
    fn get(&self, name: &str) -> ExecutorResult<Option<String>> {
        Ok((name == "NODE_ENV").then(|| "test".to_owned()))
    }
}

#[tokio::test]
async fn strict_discovery_preserves_stale_models_and_the_pi_diagnostic_after_erasure() {
    LocalSet::new().run_until(async {
        let models = parse_pi_model_listing("provider  model  context  max-out  thinking  images\nfixture   text   32K      4K       no        no\n", "").unwrap();
        let clock = Rc::new(ManualClock::new(0));
        let attempts = Rc::new(Cell::new(0));
        let catalog = PiModelCatalogService::with_discover(Rc::new(create_pi_config(Rc::new(TestEnvironment))), clock.clone(), Rc::new({
            let models = models.clone();
            let attempts = attempts.clone();
            move |_| {
                let result = if attempts.replace(attempts.get() + 1) == 0 {
                    Ok(models.clone())
                } else {
                    Err(PiModelListingError::Unexpected.into())
                };
                async move { result }.boxed_local()
            }
        }));
        assert_eq!(catalog.get_models_strict(None).await.unwrap(), models);
        clock.set(5 * 60 * 1_000);
        let error = catalog.get_models_strict(None).await.unwrap_err();
        assert_eq!(error.to_string(), "Unexpected Pi --list-models output. Check the installed Pi CLI version.");
        assert_eq!(diagnostic_error_code(ErrorInput::Error(error.as_ref())), "PI_MODEL_DISCOVERY_UNAVAILABLE");
        assert_eq!(error_metadata(error.as_ref()).name, "PiModelDiscoveryUnavailableError");
        assert_eq!(error.downcast_ref::<ModelDiscoveryUnavailableError>().unwrap().stale_models, models);
        assert_eq!(catalog.get_models(None).await.unwrap(), models);
        assert_eq!(attempts.get(), 2);
    }).await;
}

#[tokio::test]
async fn the_output_cap_preserves_the_exit_diagnostic_from_bun() {
    let directory = tempfile::tempdir().unwrap();
    let binary = directory.path().join("pi");
    fs::write(
        &binary,
        b"#!/bin/sh\nexec dd if=/dev/zero bs=65536 count=100\n",
    )
    .await
    .unwrap();
    fs::set_permissions(&binary, std::fs::Permissions::from_mode(0o700))
        .await
        .unwrap();
    let oracle = Command::new("bun")
        .arg(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/oracles/model-discovery.ts"
        ))
        .arg(&binary)
        .output()
        .await
        .unwrap();
    assert!(
        oracle.status.success(),
        "{}",
        String::from_utf8_lossy(&oracle.stderr)
    );
    let result = get_pi_available_models(binary.to_str().unwrap(), &CancellationToken::new())
        .await
        .unwrap_err();
    assert_eq!(
        result.to_string(),
        String::from_utf8(oracle.stdout).unwrap()
    );
}

#[tokio::test]
async fn reads_the_completed_listing_and_stops_a_descendant_that_inherits_the_pipe() {
    let directory = tempfile::tempdir().unwrap();
    let binary = directory.path().join("pi");
    fs::write(&binary, include_bytes!("fixtures/model-discovery.sh"))
        .await
        .unwrap();
    fs::set_permissions(&binary, std::fs::Permissions::from_mode(0o700))
        .await
        .unwrap();

    let cancel = CancellationToken::new();
    let release = cancel.clone();
    let discover = get_pi_available_models(binary.to_str().unwrap(), &cancel);
    tokio::pin!(discover);
    let results = match timeout(Duration::from_secs(5), discover.as_mut()).await {
        Ok(result) => result.unwrap(),
        Err(error) => {
            release.cancel();
            let _ = discover.await;
            panic!("Pi did not finish reading the listing: {error}");
        }
    };
    assert_eq!(results.len(), 1);
    assert_eq!(results[0].value, "fixture/text");
    assert_eq!(results[0].supports_images, Some(false));

    let pid = fs::read_to_string(binary.with_extension("ready"))
        .await
        .unwrap();
    assert!(pid.parse::<u32>().unwrap() > 1);
    let status = Command::new("ps")
        .args(["-p", &pid, "-o", "stat="])
        .output()
        .await
        .unwrap();
    let status = String::from_utf8_lossy(&status.stdout);
    assert!(
        status.trim().is_empty() || status.trim().starts_with('Z'),
        "the descendant is still running: {status}"
    );
}
