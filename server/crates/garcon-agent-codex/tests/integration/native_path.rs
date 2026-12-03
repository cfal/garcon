use std::{cell::RefCell, future, path::Path};

use garcon_agent_codex::{
    app_server::runtime_support::NoopLogger, native_path::resolve_codex_native_path,
};
use garcon_base::errors::NamedError;
use garcon_interface::{
    errors::{AgentIntegrationError, AgentIntegrationErrorCode as Code},
    host::AgentLogger,
    resources::ExecutorResult,
};
use garcon_js::json::Opaque;
use indexmap::IndexMap;
use serde_json::json;
use tokio_util::sync::CancellationToken;

const THREAD: &str = "thread-1";

async fn write_rollout(directory: &Path, thread: &str) -> String {
    let path = directory.join(format!("{thread}.jsonl"));
    let record = json!({
        "type": "session_meta", "timestamp": "2026-07-24T00:00:00.000Z",
        "payload": {"id": thread},
    });
    tokio::fs::write(&path, format!("{record}\n"))
        .await
        .unwrap();
    path.to_str().unwrap().to_owned()
}

async fn unexpected_discovery() -> ExecutorResult<Option<String>> {
    panic!("native path resolution must not run discovery")
}

#[tokio::test]
async fn preserves_a_valid_stored_path_without_discovery() {
    let root = tempfile::tempdir().unwrap();
    let path = write_rollout(root.path(), THREAD).await;
    let resolved = resolve_codex_native_path(
        Some(THREAD),
        Some(&path),
        unexpected_discovery,
        &NoopLogger,
        &CancellationToken::new(),
    )
    .await
    .unwrap();
    assert_eq!(resolved, Some(path));
}

#[tokio::test]
async fn uses_a_valid_discovered_path_when_the_stored_path_is_missing() {
    let root = tempfile::tempdir().unwrap();
    let path = write_rollout(root.path(), THREAD).await;
    let missing = root.path().join("missing.jsonl");
    let resolved = resolve_codex_native_path(
        Some(THREAD),
        missing.to_str(),
        || future::ready(Ok(Some(path.clone()))),
        &NoopLogger,
        &CancellationToken::new(),
    )
    .await
    .unwrap();
    assert_eq!(resolved, Some(path));
}

#[tokio::test]
async fn uses_normal_discovery_for_a_pathless_reference() {
    let root = tempfile::tempdir().unwrap();
    let path = write_rollout(root.path(), THREAD).await;
    let resolved = resolve_codex_native_path(
        Some(THREAD),
        None,
        || future::ready(Ok(Some(path.clone()))),
        &NoopLogger,
        &CancellationToken::new(),
    )
    .await
    .unwrap();
    assert_eq!(resolved, Some(path));
}

#[tokio::test]
async fn returns_null_when_a_missing_stored_path_is_not_discovered() {
    let root = tempfile::tempdir().unwrap();
    let missing = root.path().join("missing.jsonl");
    let resolved = resolve_codex_native_path(
        Some(THREAD),
        missing.to_str(),
        || future::ready(Ok(None)),
        &NoopLogger,
        &CancellationToken::new(),
    )
    .await
    .unwrap();
    assert_eq!(resolved, None);
}

#[tokio::test]
async fn propagates_non_missing_stored_path_failures_without_attempting_discovery() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().to_str().unwrap();
    let error = resolve_codex_native_path(
        Some(THREAD),
        Some(path),
        unexpected_discovery,
        &NoopLogger,
        &CancellationToken::new(),
    )
    .await
    .unwrap_err();
    let error = error.downcast_ref::<AgentIntegrationError>().unwrap();
    assert_eq!(error.code, Code::UNAVAILABLE);
    assert!(error.retryable);
    let details = error.details.as_ref().unwrap();
    assert_eq!(details["provider"], "codex");
    assert_eq!(details["agentSessionId"], THREAD);
    assert_eq!(details["nativePath"], path);
    assert_eq!(details["reason"], "path-read-error");
}

#[derive(Default)]
struct Warnings(RefCell<Vec<IndexMap<String, Opaque>>>);

impl AgentLogger for Warnings {
    fn debug(&self, _: &str, _: Option<&IndexMap<String, Opaque>>) {}
    fn info(&self, _: &str, _: Option<&IndexMap<String, Opaque>>) {}
    fn error(&self, _: &str, _: Option<&IndexMap<String, Opaque>>) {}
    fn warn(&self, _: &str, fields: Option<&IndexMap<String, Opaque>>) {
        if let Some(fields) = fields {
            self.0.borrow_mut().push(fields.clone());
        }
    }
}

#[tokio::test]
async fn rejects_mismatched_stored_and_discovered_transcripts() {
    let root = tempfile::tempdir().unwrap();
    let stored = write_rollout(root.path(), "other-thread").await;
    let discovered = write_rollout(root.path(), "another-thread").await;
    for (stored, source) in [(Some(stored.as_str()), "stored"), (None, "app-server")] {
        let warnings = Warnings::default();
        let error = resolve_codex_native_path(
            Some(THREAD),
            stored,
            || future::ready(Ok(Some(discovered.clone()))),
            &warnings,
            &CancellationToken::new(),
        )
        .await
        .unwrap_err();
        let error = error.downcast_ref::<AgentIntegrationError>().unwrap();
        assert_eq!(error.code, Code::TRANSCRIPT_UNAVAILABLE);
        assert!(warnings.0.borrow().iter().any(|fields| {
            fields.get("reason").and_then(|value| value.as_str()) == Some("thread-mismatch")
                && fields
                    .get("resolutionSource")
                    .and_then(|value| value.as_str())
                    == Some(source)
        }));
    }
}

#[tokio::test]
async fn propagates_discovery_failures_as_retryable_provider_errors() {
    let error = resolve_codex_native_path(
        Some(THREAD),
        None,
        || future::ready(Err("synthetic app server unavailable".into())),
        &NoopLogger,
        &CancellationToken::new(),
    )
    .await
    .unwrap_err();
    let error = error.downcast_ref::<AgentIntegrationError>().unwrap();
    assert_eq!(error.code, Code::UNAVAILABLE);
    assert!(error.retryable);
    let details = error.details.as_ref().unwrap();
    assert_eq!(details["provider"], "codex");
    assert_eq!(details["agentSessionId"], THREAD);
    assert_eq!(details["reason"], "discovery-error");
}

#[tokio::test]
async fn returns_null_without_discovery_when_the_session_id_is_absent() {
    let resolved = resolve_codex_native_path(
        None,
        Some("unused.jsonl"),
        unexpected_discovery,
        &NoopLogger,
        &CancellationToken::new(),
    )
    .await
    .unwrap();
    assert_eq!(resolved, None);
}

#[tokio::test]
async fn honors_an_aborted_signal() {
    let signal = CancellationToken::new();
    signal.cancel();
    let error = resolve_codex_native_path(
        Some(THREAD),
        None,
        unexpected_discovery,
        &NoopLogger,
        &signal,
    )
    .await
    .unwrap_err();
    assert_eq!(
        error.downcast_ref::<NamedError>().unwrap().name,
        "AbortError"
    );
}
