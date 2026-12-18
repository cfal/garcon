use super::*;
use std::{future::Future, path::PathBuf};

use garcon_interface::diagnostics::error_metadata;
use serde_json::{Value, json};
use tokio::{fs, task::LocalSet, time::sleep};

struct Peer {
    root: tempfile::TempDir,
    executable: PathBuf,
}

impl Peer {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let executable = root.path().join("agy");
        garcon_cases::fixtures::write_executable(
            &executable,
            include_bytes!("../../tests/fixtures/account-status.sh"),
            0o700,
        )
        .unwrap();
        std::fs::write(root.path().join("model"), "model-a").unwrap();
        Self { root, executable }
    }

    fn config(&self, method: &str, key: Option<&str>) -> AntigravityConfig {
        use garcon_test_doubles::TestEnvironment;
        let mut vars = IndexMap::from([
            (
                "GARCON_ANTIGRAVITY_BINARY",
                self.executable.to_str().unwrap().to_owned(),
            ),
            ("GARCON_ANTIGRAVITY_AUTH_METHOD", method.into()),
        ]);
        if let Some(key) = key {
            vars.insert("GEMINI_API_KEY", key.into());
        }
        AntigravityConfig::new(Rc::new(TestEnvironment::new(vars)))
    }

    fn probes(&self, method: &str) -> AntigravityProbes {
        AntigravityProbes::new(self.config(method, None))
    }

    async fn set(&self, name: &str, value: &str) {
        fs::write(self.root.path().join(name), value).await.unwrap();
    }

    async fn calls(&self) -> Vec<String> {
        fs::read_to_string(self.root.path().join("calls"))
            .await
            .unwrap_or_default()
            .lines()
            .map(str::to_owned)
            .collect()
    }

    async fn reached(&self, call: &str) {
        while !self.calls().await.iter().any(|value| value == call) {
            sleep(Duration::from_millis(2)).await;
        }
    }
}

async fn bounded(test: impl Future<Output = ()>) {
    LocalSet::new()
        .run_until(timeout(Duration::from_secs(8), test))
        .await
        .unwrap();
}

async fn status(probes: &AntigravityProbes, in_progress: bool, headless: bool) -> Value {
    serde_json::to_value(
        get_antigravity_auth_status(probes, &CancellationToken::new(), in_progress, headless)
            .await
            .unwrap(),
    )
    .unwrap()
}

fn expired(probes: &AntigravityProbes) {
    probes
        .listings
        .borrow_mut()
        .values_mut()
        .for_each(|listing| listing.listed_at -= MODEL_LISTING_REUSE);
}

#[tokio::test]
async fn answers_the_catalog_from_the_last_listing_while_a_stale_one_refreshes() {
    bounded(async {
        let peer = Peer::new();
        let probes = peer.probes("oauth-personal");
        assert_eq!(
            probes.list_models().await.unwrap().stdout,
            "model-a\tModel\n"
        );
        peer.set("model", "model-b").await;
        expired(&probes);
        assert_eq!(
            probes.list_models().await.unwrap().stdout,
            "model-a\tModel\n"
        );
        while probes.list_models().await.unwrap().stdout != "model-b\tModel\n" {
            sleep(Duration::from_millis(2)).await;
        }
        assert_eq!(peer.calls().await, ["models", "models"]);
    })
    .await;
}

#[tokio::test]
async fn defers_listing_eviction_after_an_immediate_cli_refusal() {
    bounded(async {
        let peer = Peer::new();
        let probes = peer.probes("oauth-personal");
        let key = probes.models_key().await.unwrap();
        assert_eq!(
            probes.list_models().await.unwrap().stdout,
            "model-a\tModel\n"
        );
        fs::remove_file(&peer.executable).await.unwrap();

        let refresh = probes.refresh_listing(&key, MODELS_TIMEOUT);
        assert!(
            probes.listings.borrow().contains_key(&key),
            "a rejected CLI future must not evict the listing inline"
        );
        let error = refresh.await.unwrap_err();
        assert_eq!(
            error.downcast_ref::<AgentIntegrationError>().unwrap().code,
            Code::BINARY_NOT_FOUND
        );
        assert!(!probes.listings.borrow().contains_key(&key));
    })
    .await;
}

#[tokio::test]
async fn retries_a_failed_listing_after_a_short_cooldown_so_external_sign_in_surfaces() {
    bounded(async {
        let peer = Peer::new();
        let probes = peer.probes("oauth-personal");
        peer.set("fail-models", "").await;
        assert_eq!(probes.list_models().await.unwrap().exit_code, Some(1));
        fs::remove_file(peer.root.path().join("fail-models"))
            .await
            .unwrap();
        assert_eq!(probes.list_models().await.unwrap().exit_code, Some(1));
        assert_eq!(
            probes
                .run_models(&CancellationToken::new())
                .await
                .unwrap()
                .exit_code,
            Some(1)
        );
        assert_eq!(peer.calls().await, ["models"]);
        probes
            .listings
            .borrow_mut()
            .values_mut()
            .for_each(|listing| listing.listed_at -= MODEL_LISTING_FAILURE_COOLDOWN);
        assert_eq!(
            probes.list_models().await.unwrap().stdout,
            "model-a\tModel\n"
        );
        assert_eq!(peer.calls().await, ["models", "models"]);
    })
    .await;
}

#[tokio::test]
async fn reuses_a_post_spawn_timeout_until_the_failure_cooldown_expires() {
    bounded(async {
        let peer = Peer::new();
        let probes = peer.probes("oauth-personal");
        peer.set("hold", "").await;
        let error = probes
            .refresh_listing(&probes.models_key().await.unwrap(), Duration::from_secs(1))
            .await
            .unwrap_err();
        assert!(
            error
                .source()
                .is_some_and(|source| source.is::<AntigravityModelsTimeout>())
        );
        fs::remove_file(peer.root.path().join("hold"))
            .await
            .unwrap();

        let cached = probes.list_models().await.unwrap_err();
        assert!(cached.is::<AntigravityModelsTimeout>());
        assert_eq!(cached.to_string(), error.to_string());
        assert_eq!(peer.calls().await, ["models"]);
        probes
            .listings
            .borrow_mut()
            .values_mut()
            .for_each(|listing| listing.listed_at -= MODEL_LISTING_FAILURE_COOLDOWN);
        assert_eq!(
            probes.list_models().await.unwrap().stdout,
            "model-a\tModel\n"
        );
        assert_eq!(peer.calls().await, ["models", "models"]);
    })
    .await;
}

#[tokio::test]
async fn reports_a_sign_out_within_the_reuse_window_after_at_most_one_stale_status() {
    bounded(async {
        let peer = Peer::new();
        let probes = peer.probes("oauth-personal");
        assert_eq!(status(&probes, false, false).await["authenticated"], true);
        peer.set("fail-models", "").await;
        assert_eq!(status(&probes, false, false).await["authenticated"], true);
        while probes.listings.borrow().values().any(Listing::successful) {
            sleep(Duration::from_millis(2)).await;
        }
        assert_eq!(status(&probes, false, false).await["authenticated"], false);
        assert_eq!(probes.list_models().await.unwrap().exit_code, Some(1));
        assert!(peer.calls().await.len() <= 4);
    })
    .await;
}

#[tokio::test]
async fn waits_for_a_fresh_listing_when_the_last_status_check_is_older_than_the_reuse_window() {
    bounded(async {
        let peer = Peer::new();
        let probes = peer.probes("oauth-personal");
        assert_eq!(status(&probes, false, false).await["authenticated"], true);
        peer.set("fail-models", "").await;
        expired(&probes);
        assert_eq!(status(&probes, false, false).await["authenticated"], false);
        assert_eq!(peer.calls().await, ["models", "models"]);
    })
    .await;
}

#[tokio::test]
async fn publishes_a_listing_before_another_caller_can_start_a_duplicate_run() {
    bounded(async {
        let peer = Peer::new();
        let probes = peer.probes("oauth-personal");
        peer.set("hold", "").await;
        let demand = async {
            let outputs = futures::future::join_all((0..21).map(|_| probes.list_models())).await;
            for result in outputs {
                assert_eq!(result.unwrap().stdout, "model-a\tModel\n");
            }
        };
        let release = async {
            peer.reached("models").await;
            fs::remove_file(peer.root.path().join("hold"))
                .await
                .unwrap();
        };
        tokio::join!(demand, release);
        assert_eq!(
            probes.list_models().await.unwrap().stdout,
            "model-a\tModel\n"
        );
        assert_eq!(peer.calls().await, ["models"]);
    })
    .await;
}

#[tokio::test]
async fn reports_an_invalid_auth_method_setting_instead_of_throwing() {
    let peer = Peer::new();
    let status = status(&peer.probes("password"), false, true).await;
    assert_eq!(status["authenticated"], false);
    assert_eq!(status["source"], "none");
    assert!(
        status["detail"]
            .as_str()
            .unwrap()
            .starts_with("GARCON_ANTIGRAVITY_AUTH_METHOD must be one of")
    );
    assert!(peer.calls().await.is_empty());
}

#[tokio::test]
async fn rejects_oauth_business_without_falling_back_to_a_gemini_key() {
    let peer = Peer::new();
    let probes = AntigravityProbes::new(peer.config("oauth-business", Some("synthetic-key")));
    let status = status(&probes, false, true).await;
    assert_eq!(status["authenticated"], false);
    assert_eq!(status["source"], "none");
    assert!(
        status["detail"]
            .as_str()
            .unwrap()
            .contains("oauth-business is no longer supported; use oauth-personal")
    );
    assert!(peer.calls().await.is_empty());
}

#[tokio::test]
async fn reports_the_configured_api_key_method_as_signed_out_without_a_key() {
    let peer = Peer::new();
    assert_eq!(
        status(&peer.probes("gemini-api-key"), false, true).await,
        json!({"authenticated":false,"canReauth":false,"label":"","source":"none","detail":"GEMINI_API_KEY is not set."})
    );
    assert!(peer.calls().await.is_empty());
}

#[tokio::test]
async fn keeps_the_last_probed_status_during_a_sign_in_and_ignores_it_for_the_api_key_method() {
    bounded(async {
        let peer = Peer::new();
        let signed_in = AgentAuthStatus {
            authenticated: true, can_reauth: true, label: "Google".into(), source: AgentAuthSource::Cli, detail: None,
        };
        let personal = peer.probes("oauth-personal");
        personal.last_probed.replace(Some(signed_in.clone()));
        assert_eq!(status(&personal, true, true).await, serde_json::to_value(&signed_in).unwrap());
        assert!(peer.calls().await.is_empty());
        let api = AntigravityProbes::new(peer.config("gemini-api-key", Some("synthetic-key")));
        api.last_probed.replace(Some(signed_in));
        assert_eq!(status(&api, true, true).await,
            json!({"authenticated":true,"canReauth":false,"label":"GEMINI_API_KEY","source":"environment"}));
        assert_eq!(peer.calls().await, ["--version"]);
    }).await;
}

#[tokio::test]
async fn does_not_probe_the_cli_while_an_in_app_sign_in_is_running() {
    let peer = Peer::new();
    let status = status(&peer.probes("oauth-personal"), true, true).await;
    assert_eq!(status["authenticated"], false);
    assert_eq!(status["detail"], "Sign-in in progress.");
    assert!(peer.calls().await.is_empty());
}

#[tokio::test]
async fn offers_in_app_sign_in_only_for_the_personal_google_method() {
    bounded(async {
        let peer = Peer::new();
        for (method, reauth, label) in [
            ("oauth-personal", true, "Google"),
            ("agent-platform", false, "agent-platform"),
        ] {
            assert_eq!(
                status(&peer.probes(method), false, true).await,
                json!({"authenticated":true,"canReauth":reauth,"label":label,"source":"cli"})
            );
        }
        assert_eq!(
            peer.calls().await,
            ["acp", "authenticate", "acp", "authenticate"]
        );
    })
    .await;
}

#[tokio::test]
async fn checks_an_enterprise_method_by_authenticating_with_it_not_by_listing_models() {
    bounded(async {
        let peer = Peer::new();
        peer.set(
            "auth-error",
            "GOOGLE_CLOUD_PROJECT must be set for Agent Platform authentication.",
        )
        .await;
        let status = status(&peer.probes("agent-platform"), false, true).await;
        assert_eq!(status["authenticated"], false);
        assert_eq!(status["canReauth"], false);
        assert_eq!(
            status["detail"],
            "GOOGLE_CLOUD_PROJECT must be set for Agent Platform authentication."
        );
        assert_eq!(peer.calls().await, ["acp", "authenticate"]);
        assert_eq!(
            fs::read_to_string(peer.root.path().join("method"))
                .await
                .unwrap(),
            "agent-platform"
        );
    })
    .await;
}

#[tokio::test]
async fn checks_an_enterprise_method_with_agy_models_where_authenticate_could_open_a_browser() {
    bounded(async {
        let peer = Peer::new();
        assert_eq!(
            status(&peer.probes("agent-platform"), false, false).await,
            json!({"authenticated":true,"canReauth":false,"label":"agent-platform","source":"cli"})
        );
        assert_eq!(peer.calls().await, ["models"]);
    })
    .await;
}

fn waiters<T>(in_flight: &InFlightProbes<T>) -> usize {
    in_flight
        .borrow()
        .values()
        .map(|probe| probe.handles().saturating_sub(1))
        .sum()
}

async fn abort_probe(
    method: &str,
    headless: bool,
    call: &str,
    in_flight_waiters: fn(&AntigravityProbes) -> usize,
) {
    let peer = Peer::new();
    let probes = peer.probes(method);
    peer.set("hold", "").await;
    let signal = CancellationToken::new();
    let pending = get_antigravity_auth_status(&probes, &signal, false, headless);
    let cancel = async {
        peer.reached(call).await;
        signal.cancel();
    };
    let (result, ()) = tokio::join!(pending, cancel);
    assert_eq!(
        error_metadata(result.unwrap_err().as_ref()).name,
        "AbortError"
    );
    assert_eq!(in_flight_waiters(&probes), 0);
    let next = status(&probes, false, headless);
    let release = async {
        while in_flight_waiters(&probes) == 0 {
            sleep(Duration::from_millis(2)).await;
        }
        fs::remove_file(peer.root.path().join("hold"))
            .await
            .unwrap();
    };
    let (next, ()) = tokio::join!(next, release);
    assert_eq!(next["authenticated"], true);
    assert_eq!(
        peer.calls()
            .await
            .iter()
            .filter(|value| *value == call)
            .count(),
        1
    );
}

#[test]
fn aborts_status_while_the_binary_probe_is_queued_without_launching_version() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .max_blocking_threads(1)
        .build()
        .unwrap();
    LocalSet::new().block_on(&runtime, async {
        let peer = Peer::new();
        let probes = AntigravityProbes::new(peer.config("gemini-api-key", Some("synthetic-key")));
        let (entered, busy) = tokio::sync::oneshot::channel();
        let (release, held) = tokio::sync::oneshot::channel();
        let blocking = tokio::task::spawn_blocking(move || {
            entered.send(()).unwrap();
            let _ = held.blocking_recv();
        });
        busy.await.unwrap();

        let signal = CancellationToken::new();
        let mut status = Box::pin(get_antigravity_auth_status(&probes, &signal, false, false));
        assert!(futures::poll!(&mut status).is_pending());
        signal.cancel();
        let std::task::Poll::Ready(result) = futures::poll!(&mut status) else {
            panic!("cancellation waited for the queued binary probe");
        };
        assert_eq!(
            error_metadata(result.unwrap_err().as_ref()).name,
            "AbortError"
        );

        release.send(()).unwrap();
        blocking.await.unwrap();
        assert!(peer.calls().await.is_empty());
    });
}

#[tokio::test]
async fn stops_waiting_on_the_shared_probe_when_the_caller_aborts() {
    bounded(abort_probe("oauth-personal", false, "models", |probes| {
        waiters(&probes.models)
    }))
    .await;
}

#[tokio::test]
async fn stops_waiting_on_a_shared_enterprise_probe_when_the_status_check_is_aborted() {
    bounded(abort_probe(
        "agent-platform",
        true,
        "authenticate",
        |probes| waiters(&probes.authentication),
    ))
    .await;
}

#[tokio::test]
async fn does_not_accept_a_model_listing_as_proof_of_personal_sign_in_on_a_headless_executor() {
    bounded(async {
        let peer = Peer::new();
        peer.set("auth-error", "Personal sign-in required").await;
        let status = status(&peer.probes("oauth-personal"), false, true).await;
        assert_eq!(status["authenticated"], false);
        assert_eq!(status["canReauth"], true);
        assert_eq!(status["detail"], "Personal sign-in required");
        assert_eq!(peer.calls().await, ["acp", "authenticate"]);
    })
    .await;
}

#[tokio::test]
async fn uses_the_cli_model_listing_where_personal_authenticate_could_open_a_browser() {
    bounded(async {
        let peer = Peer::new();
        assert_eq!(status(&peer.probes("oauth-personal"), false, false).await["source"], "cli");
        peer.set("fail-models", "").await;
        assert_eq!(status(&peer.probes("oauth-personal"), false, false).await,
            json!({"authenticated":false,"canReauth":true,"label":"","source":"none","detail":"agy models exited with code 1: Please sign in to view available models."}));
        assert_eq!(peer.calls().await, ["models", "models"]);
    }).await;
}

#[tokio::test]
async fn reports_an_api_key_as_environment_authentication_without_making_a_credential_or_model_request()
 {
    bounded(async {
        let peer = Peer::new();
        let probes = AntigravityProbes::new(peer.config("gemini-api-key", Some("synthetic-key")));
        assert_eq!(status(&probes, false, true).await,
            json!({"authenticated":true,"canReauth":false,"label":"GEMINI_API_KEY","source":"environment"}));
        assert_eq!(peer.calls().await, ["--version"]);
    }).await;
}

#[tokio::test]
async fn does_not_report_a_successful_sign_in_when_the_acp_peer_offers_no_in_band_authentication() {
    bounded(async {
        let peer = Peer::new();
        peer.set("no-auth", "").await;
        let status = status(&peer.probes("oauth-personal"), false, true).await;
        assert_eq!(status["authenticated"], false);
        assert_eq!(status["source"], "unknown");
        assert_eq!(status["canReauth"], false);
        assert!(
            status["detail"]
                .as_str()
                .unwrap()
                .contains("does not advertise in-band authentication")
        );
        assert_eq!(peer.calls().await, ["acp"]);
    })
    .await;
}

#[tokio::test]
async fn does_not_launch_personal_sign_in_for_api_key_or_enterprise_authentication() {
    let peer = Peer::new();
    let personal = antigravity_login_command(&peer.config("oauth-personal", None))
        .await
        .unwrap();
    assert_eq!(personal.executable, peer.executable);
    assert_eq!(personal.args, ["acp", "--login"]);
    for method in ["gemini-api-key", "agent-platform"] {
        let error = antigravity_login_command(&peer.config(method, None))
            .await
            .err()
            .unwrap();
        assert_eq!(
            error.to_string(),
            "In-app Antigravity sign-in requires oauth-personal."
        );
    }
    let obsolete = antigravity_login_command(&peer.config("oauth-business", Some("synthetic-key")))
        .await
        .err()
        .unwrap();
    assert_eq!(
        error_metadata(obsolete.as_ref()).code,
        Some("INVALID_SETTINGS")
    );
    assert!(
        obsolete
            .to_string()
            .contains("oauth-business is no longer supported; use oauth-personal")
    );
}
