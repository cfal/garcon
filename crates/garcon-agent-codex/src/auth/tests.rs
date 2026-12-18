use std::{pin::pin, rc::Rc};

use futures::FutureExt;
use garcon_cases::fixtures::write_executable;
use garcon_test_doubles::TestEnvironment;
use serde_json::json;

use super::*;

#[tokio::test]
async fn auth_probe_matches_bun_without_a_real_account_or_cli() {
    const ORACLES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/oracles");
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("codex-home");
    tokio::fs::create_dir_all(&home).await.unwrap();
    let binary = dir.path().join("fake-codex");
    let fixture = format!("{ORACLES}/auth-fixture.ts").replace('\'', "'\\''");
    write_executable(
        &binary,
        format!("#!/bin/sh\nexec bun '{fixture}' \"$@\"\n"),
        0o755,
    )
    .unwrap();
    let token = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .encode(b"{\"email\":\"synthetic@example.invalid\"}");
    tokio::fs::write(
        home.join("auth.json"),
        serde_json::to_vec(&json!({"tokens":{"id_token":format!("synthetic.{token}.synthetic")}}))
            .unwrap(),
    )
    .await
    .unwrap();
    for mode in [
        "chatgpt",
        "api-key",
        "not-logged-in",
        "configured-key",
        "failure",
        "timeout",
        "missing-cli",
    ] {
        let executable = if mode == "missing-cli" {
            dir.path().join("unavailable-codex")
        } else {
            binary.clone()
        };
        let timeout = if mode == "timeout" { 75 } else { 3_000 };
        let mut variables = vec![("CODEX_HOME", home.to_str().unwrap())];
        if mode == "configured-key" {
            variables.push(("OPENAI_API_KEY", "synthetic-key"));
        }
        let config = CodexConfig::new(Rc::new(TestEnvironment::new(variables)));
        let expected = match mode {
            "chatgpt" => {
                r#"{"status":{"authenticated":true,"canReauth":true,"label":"synthetic@example.invalid","kind":"chatgpt"}}"#
            }
            "api-key" | "configured-key" => {
                r#"{"status":{"authenticated":true,"canReauth":false,"label":"","kind":"api-key"}}"#
            }
            "not-logged-in" => {
                r#"{"status":{"authenticated":false,"canReauth":true,"label":"","kind":"none"}}"#
            }
            "failure" => {
                r#"{"error":{"code":"PROVIDER_FAILURE","message":"Codex login status exited with code 9: Synthetic fault","retryable":true}}"#
            }
            "timeout" => {
                r#"{"error":{"code":"TIMEOUT","message":"Codex authentication check timed out after 75ms.","retryable":true}}"#
            }
            "missing-cli" => {
                r#"{"error":{"code":"PROVIDER_FAILURE","message":"Codex CLI was not found on this executor. Put Codex on the service PATH or set GARCON_CODEX_CLI to its executable (codex.exe on Windows).","retryable":false}}"#
            }
            _ => unreachable!(),
        };
        let actual = get_auth_status_with_environment(
            &config,
            Duration::from_millis(timeout),
            &TaskTracker::new(),
            || {
                IndexMap::from([
                    (
                        "GARCON_CODEX_CLI".into(),
                        executable.to_str().unwrap().into(),
                    ),
                    ("SYNTHETIC_MODE".into(), mode.into()),
                    ("PATH".into(), std::env::var("PATH").unwrap()),
                ])
            },
        )
        .await;
        let actual = match actual {
            Ok(status) => json!({"status":status}),
            Err(error) => {
                let error = error.downcast_ref::<AgentIntegrationError>().unwrap();
                json!({"error":{"code":error.code.as_str(),"message":error.message,"retryable":error.retryable}})
            }
        };
        assert_eq!(serde_json::to_string(&actual).unwrap(), expected, "{mode}");
    }
}

#[tokio::test]
async fn login_status_creates_a_private_home_even_if_launch_fails() {
    use std::os::unix::fs::PermissionsExt;
    let root = tempfile::tempdir().unwrap();
    let home = root.path().join("codex-home");
    let config = CodexConfig::new(Rc::new(TestEnvironment::new([(
        "CODEX_HOME",
        home.to_str().unwrap(),
    )])));
    let missing = root.path().join("missing-cli");
    let result = run_codex_login_status(&config, &TaskTracker::new(), || {
        IndexMap::from([("GARCON_CODEX_CLI".into(), missing.to_str().unwrap().into())])
    })
    .await;
    assert!(result.is_err());
    assert_eq!(
        tokio::fs::metadata(home)
            .await
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o700
    );
}

struct ProbeFixture {
    dir: tempfile::TempDir,
    resolver: CodexAuthStatusResolver,
}

impl ProbeFixture {
    fn new(timeout: Duration) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("codex-home");
        std::fs::create_dir_all(&home).unwrap();
        let binary = dir.path().join("fake-codex");
        let root = dir.path().to_str().unwrap().replace('\'', "'\\''");
        write_executable(
            &binary,
            format!(
                r#"#!/bin/sh
echo probe >> '{root}/probes'
case "$(cat '{root}/mode')" in
    hang) exec sleep 10 ;;
    chatgpt) echo 'Logged in using ChatGPT' ;;
    ready) echo 'Logged in using an API key' ;;
    *) exit 1 ;;
esac
"#
            ),
            0o755,
        )
        .unwrap();
        let config = CodexConfig::new(Rc::new(TestEnvironment::new(vec![(
            "CODEX_HOME",
            home.to_str().unwrap(),
        )])));
        let executable = binary.to_str().unwrap().to_owned();
        let resolver = CodexAuthStatusResolver::with_environment(
            config,
            Some(timeout),
            Rc::new(move || {
                IndexMap::from([
                    ("GARCON_CODEX_CLI".into(), executable.clone()),
                    ("PATH".into(), std::env::var("PATH").unwrap()),
                ])
            }),
        );
        let fixture = Self { dir, resolver };
        fixture.set_mode("ready");
        fixture
    }

    fn set_mode(&self, mode: &str) {
        std::fs::write(self.dir.path().join("mode"), mode).unwrap();
    }

    fn probes(&self) -> usize {
        std::fs::read_to_string(self.dir.path().join("probes"))
            .map(|probes| probes.lines().count())
            .unwrap_or_default()
    }

    async fn refresh(&self) -> ExecutorResult<CodexAuthStatus> {
        self.resolver.refresh(&CancellationToken::new()).await
    }
}

fn error_code(result: ExecutorResult<CodexAuthStatus>) -> Code {
    result
        .unwrap_err()
        .downcast_ref::<AgentIntegrationError>()
        .unwrap()
        .code
}

#[tokio::test]
async fn concurrent_refreshes_share_one_login_status_probe() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let fixture = ProbeFixture::new(Duration::from_secs(5));
            let (first, second, third) =
                tokio::join!(fixture.refresh(), fixture.refresh(), fixture.refresh());
            for status in [first, second, third] {
                assert_eq!(status.unwrap().kind, CodexAuthKind::ApiKey);
            }
            assert_eq!(fixture.probes(), 1);
            fixture.refresh().await.unwrap();
            assert_eq!(fixture.probes(), 2);
        })
        .await;
}

#[tokio::test]
async fn a_timed_out_probe_answers_later_refreshes_while_one_probe_retries() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let fixture = ProbeFixture::new(Duration::from_secs(1));
            fixture.set_mode("hang");
            assert_eq!(error_code(fixture.refresh().await), Code::TIMEOUT);

            for _ in 0..2 {
                let immediate = fixture.refresh().now_or_never().unwrap();
                assert_eq!(error_code(immediate), Code::TIMEOUT);
            }

            let signal = CancellationToken::new();
            assert_eq!(
                error_code(fixture.resolver.current(&signal).await),
                Code::TIMEOUT
            );
            assert_eq!(fixture.probes(), 2);
            fixture.set_mode("ready");
            assert_eq!(error_code(fixture.refresh().await), Code::TIMEOUT);
            assert_eq!(
                fixture.resolver.current(&signal).await.unwrap().kind,
                CodexAuthKind::ApiKey
            );
            assert_eq!(fixture.refresh().await.unwrap().kind, CodexAuthKind::ApiKey);
            assert_eq!(fixture.probes(), 4);
        })
        .await;
}

#[tokio::test]
async fn execution_waits_for_the_shared_retry_after_a_settings_timeout() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let fixture = ProbeFixture::new(Duration::from_secs(1));
            fixture.set_mode("hang");
            assert_eq!(error_code(fixture.refresh().await), Code::TIMEOUT);
            fixture.set_mode("ready");
            assert_eq!(error_code(fixture.refresh().await), Code::TIMEOUT);

            let signal = CancellationToken::new();
            let (turn, query) = tokio::join!(
                fixture.resolver.current(&signal),
                fixture.resolver.for_exec(&signal)
            );
            assert_eq!(turn.unwrap().kind, CodexAuthKind::ApiKey);
            assert_eq!(query.unwrap().kind, CodexAuthKind::ApiKey);
            assert_eq!(fixture.probes(), 2);
        })
        .await;
}

#[tokio::test]
async fn a_delayed_waiter_cannot_overwrite_a_newer_auth_status() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let fixture = ProbeFixture::new(Duration::from_secs(5));
            let mut delayed = pin!(fixture.refresh());
            assert!(futures::poll!(&mut delayed).is_pending());
            assert_eq!(fixture.refresh().await.unwrap().kind, CodexAuthKind::ApiKey);

            fixture.set_mode("chatgpt");
            assert_eq!(
                fixture.refresh().await.unwrap().kind,
                CodexAuthKind::Chatgpt
            );
            assert_eq!(delayed.await.unwrap().kind, CodexAuthKind::ApiKey);
            let current = fixture.resolver.current(&CancellationToken::new()).await;
            assert_eq!(current.unwrap().kind, CodexAuthKind::Chatgpt);
            assert_eq!(fixture.probes(), 2);
        })
        .await;
}

#[tokio::test]
async fn invalidation_isolates_an_unfinished_probe_from_the_new_cache() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let fixture = ProbeFixture::new(Duration::from_secs(5));
            let mut previous = pin!(fixture.refresh());
            assert!(futures::poll!(&mut previous).is_pending());
            fixture.resolver.invalidate();
            assert_eq!(previous.await.unwrap().kind, CodexAuthKind::ApiKey);

            fixture.set_mode("chatgpt");
            let current = fixture.resolver.current(&CancellationToken::new()).await;
            assert_eq!(current.unwrap().kind, CodexAuthKind::Chatgpt);
            assert_eq!(fixture.probes(), 2);
        })
        .await;
}

#[tokio::test]
async fn invalidate_forgets_a_timed_out_probe() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let fixture = ProbeFixture::new(Duration::from_secs(1));
            fixture.set_mode("hang");
            assert_eq!(error_code(fixture.refresh().await), Code::TIMEOUT);
            fixture.set_mode("ready");
            fixture.resolver.invalidate();
            assert_eq!(fixture.refresh().await.unwrap().kind, CodexAuthKind::ApiKey);
        })
        .await;
}

#[tokio::test]
async fn a_failed_retry_clears_the_timeout_and_remains_retryable() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let fixture = ProbeFixture::new(Duration::from_secs(1));
            fixture.set_mode("hang");
            assert_eq!(error_code(fixture.refresh().await), Code::TIMEOUT);
            fixture.set_mode("failure");
            assert_eq!(error_code(fixture.refresh().await), Code::TIMEOUT);
            let retry = fixture.resolver.current(&CancellationToken::new()).await;
            assert_eq!(error_code(retry), Code::PROVIDER_FAILURE);

            fixture.set_mode("ready");
            assert_eq!(fixture.refresh().await.unwrap().kind, CodexAuthKind::ApiKey);
            assert_eq!(fixture.probes(), 3);
        })
        .await;
}

#[tokio::test]
async fn restart_is_refused_until_the_previous_probe_drains() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let fixture = ProbeFixture::new(Duration::from_secs(5));
            fixture.set_mode("hang");
            let mut previous = pin!(fixture.refresh());
            assert!(futures::poll!(&mut previous).is_pending());
            let mut stopping = pin!(fixture.resolver.stop());
            assert!(futures::poll!(&mut stopping).is_pending());

            assert!(fixture.resolver.start().is_err());
            fixture.set_mode("ready");
            assert!(previous.await.is_err());
            tokio::time::timeout(Duration::from_secs(3), stopping)
                .await
                .unwrap();
            fixture.resolver.start().unwrap();
            assert_eq!(fixture.refresh().await.unwrap().kind, CodexAuthKind::ApiKey);
            fixture.resolver.stop().await;
        })
        .await;
}

#[test]
fn shutdown_drains_a_cancelled_account_label_read() {
    tokio::runtime::Builder::new_current_thread()
        .max_blocking_threads(1)
        .build()
        .unwrap()
        .block_on(async {
            let fixture = ProbeFixture::new(Duration::from_secs(5));
            let resolver = &fixture.resolver;
            let (release, held) = tokio::sync::oneshot::channel::<()>();
            let blocker = tokio::task::spawn_blocking(move || held.blocking_recv());
            let read = read_auth_label(&resolver.config, &resolver.pending);
            assert!(read.now_or_never().is_none());

            let mut stopping = pin!(resolver.stop());
            assert!(futures::poll!(&mut stopping).is_pending());
            assert!(resolver.start().is_err());
            release.send(()).unwrap();
            blocker.await.unwrap().unwrap();
            stopping.await;
            resolver.start().unwrap();
        });
}

#[tokio::test]
async fn cancellation_only_aborts_the_waiter_and_preserves_the_cache() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let fixture = ProbeFixture::new(Duration::from_secs(5));
            let signal = CancellationToken::new();
            let mut cancelled = pin!(fixture.resolver.refresh(&signal));
            let mut other = pin!(fixture.refresh());
            assert!(futures::poll!(&mut cancelled).is_pending());
            assert!(futures::poll!(&mut other).is_pending());
            signal.cancel();
            let error = cancelled.await.unwrap_err();
            assert_eq!(
                error
                    .downcast_ref::<garcon_base::errors::NamedError>()
                    .unwrap()
                    .name,
                "AbortError"
            );
            assert_eq!(other.await.unwrap().kind, CodexAuthKind::ApiKey);

            assert!(fixture.resolver.refresh(&signal).await.is_err());
            let current = fixture.resolver.current(&CancellationToken::new()).await;
            assert_eq!(current.unwrap().kind, CodexAuthKind::ApiKey);
            assert_eq!(fixture.probes(), 1);
        })
        .await;
}
