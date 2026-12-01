//! Ports `server-agents/common/src/shared/single-query-control.ts`.

use std::error::Error;
use std::future::Future;
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

use garcon_base::executor_disconnect::as_agent_integration_error;
use garcon_base::{
    errors::{ErrorInput, share_error},
    event_loop::microtask_hop,
};
use garcon_interface::abort_signal::AbortSignal;
use garcon_interface::errors::{AgentIntegrationError, AgentIntegrationErrorCode};
use garcon_interface::resources::ExecutorResult;
use garcon_interface::services::AgentSingleQueryRequest;
use garcon_js::json::{Opaque, as_number};
use garcon_js::{math_round, number_to_string, timer_delay};
use indexmap::IndexMap;
use serde_json::Value;
use tokio::time::sleep;

use crate::auth::cli_login_controller::CliLoginSessionError;
use crate::errors::error_message;

pub async fn with_single_query_directory<T, F, Fut>(
    signal: &AbortSignal,
    operation: F,
) -> ExecutorResult<T>
where
    F: FnOnce(String) -> Fut,
    Fut: Future<Output = ExecutorResult<T>>,
{
    signal.throw_if_aborted()?;
    let directory = tokio::task::spawn_blocking(|| {
        let mut builder = tempfile::Builder::new();
        builder.prefix("garcon-single-query-");
        #[cfg(unix)]
        builder.permissions(std::fs::Permissions::from_mode(0o700));
        builder.tempdir_in(std::env::temp_dir())
    })
    .await;
    microtask_hop().await;
    let directory = directory??;
    let result = match signal.throw_if_aborted() {
        Ok(()) => operation(directory.path().to_string_lossy().into_owned()).await,
        Err(error) => Err(error),
    };
    remove_directory(directory.path()).await?;
    result
}

// `rm(directory, { recursive: true, force: true })`: a directory that is
// already gone is no error, and its failure replaces the operation's outcome.
async fn remove_directory(path: &Path) -> std::io::Result<()> {
    match tokio::fs::remove_dir_all(path).await {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

// Runs a one-shot query in a disposable directory. A failure that is not
// already an integration error becomes a non-retryable provider failure.
pub async fn run_isolated_single_query<T, F, Fut>(
    request: &AgentSingleQueryRequest,
    operation: F,
) -> ExecutorResult<T>
where
    F: FnOnce(String) -> Fut,
    Fut: Future<Output = ExecutorResult<T>>,
{
    request.signal.throw_if_aborted()?;
    with_single_query_directory(&request.signal, operation)
        .await
        .map_err(|error| {
            if is_agent_integration_error(error.as_ref()) {
                return error;
            }
            AgentIntegrationError::new(
                AgentIntegrationErrorCode::PROVIDER_FAILURE,
                error_message(ErrorInput::Error(error.as_ref())),
                false,
                None,
            )
            .into()
        })
}

fn is_agent_integration_error(error: &(dyn Error + 'static)) -> bool {
    as_agent_integration_error(error).is_some() || error.is::<CliLoginSessionError>()
}

#[derive(Debug, Clone)]
pub struct SingleQueryRuntimeOptions {
    pub values: IndexMap<String, Opaque>,
    pub signal: AbortSignal,
}

pub fn single_query_runtime_options(
    request: &AgentSingleQueryRequest,
) -> SingleQueryRuntimeOptions {
    let mut values = IndexMap::new();
    if let Some(settings) = request.settings.values.as_object() {
        values.extend(
            settings
                .iter()
                .filter(|(key, _)| key.as_str() != "signal")
                .map(|(key, item)| (key.clone(), Opaque::from_ref(item))),
        );
    }
    values.insert(
        "thinkingMode".to_owned(),
        Value::String(request.thinking_mode.as_str().to_owned()).into(),
    );
    if let Some(timeout_ms) = &request.timeout_ms {
        values.insert("timeoutMs".to_owned(), Value::from(timeout_ms.0).into());
    }
    SingleQueryRuntimeOptions {
        values,
        signal: request.signal.clone(),
    }
}

pub enum CliSingleQueryDirectory {
    Cwd(String),
    ProjectPath(String),
}

pub fn single_query_cli_options(
    request: &AgentSingleQueryRequest,
    directory: CliSingleQueryDirectory,
) -> (Value, AbortSignal) {
    let options = single_query_runtime_options(request);
    let (directory_key, directory) = match directory {
        CliSingleQueryDirectory::Cwd(directory) => ("cwd", directory),
        CliSingleQueryDirectory::ProjectPath(directory) => ("projectPath", directory),
    };
    let mut values = serde_json::Map::new();
    values.insert("model".to_owned(), Value::String(request.model.clone()));
    for (key, value) in options.values {
        values.insert(key, value.into_value());
    }
    values.insert(directory_key.to_owned(), Value::String(directory));
    (Value::Object(values), options.signal)
}

#[derive(Debug, Default)]
pub struct SingleQueryControlOptions<'a> {
    pub signal: Option<AbortSignal>,
    /// `timeoutMs` as the caller passed it: anything but a positive finite number means no timeout.
    pub timeout_ms: Option<&'a Value>,
}

pub async fn with_single_query_control<T, F, Fut>(
    options: SingleQueryControlOptions<'_>,
    operation: F,
) -> ExecutorResult<T>
where
    F: FnOnce(AbortSignal) -> Fut,
    Fut: Future<Output = ExecutorResult<T>>,
{
    let controller = AbortSignal::new();
    let caller = options.signal;
    let timeout_ms = normalized_timeout_ms(options.timeout_ms);
    if let Some(caller) = &caller {
        caller.throw_if_aborted()?;
    }

    let caller_cancelled = async {
        match &caller {
            Some(signal) => {
                signal.token().cancelled().await;
                signal.abort_reason()
            }
            None => std::future::pending().await,
        }
    };
    let timeout = async {
        match timeout_ms {
            Some(timeout_ms) => sleep(timer_delay(timeout_ms)).await,
            None => std::future::pending().await,
        }
    };
    let operation = operation(controller.clone());
    tokio::pin!(caller_cancelled, timeout, operation);

    // An abort settles the caller's wait before the operation can react to it,
    // as the abort listener registered first does in the original.
    tokio::select! {
        biased;
        reason = &mut caller_cancelled => {
            controller.abort(reason.clone());
            Err(reason.into())
        }
        _ = &mut timeout => {
            let timeout_ms = timeout_ms.unwrap_or_default();
            let error = AgentIntegrationError::new(
                AgentIntegrationErrorCode::TIMEOUT,
                format!("Single query timed out after {}ms.", number_to_string(timeout_ms)),
                true,
                None,
            );
            controller.abort(share_error(error.clone().into()));
            Err(error.into())
        }
        result = &mut operation => result,
    }
}

fn normalized_timeout_ms(value: Option<&Value>) -> Option<f64> {
    let value = as_number(value?)?;
    (value.is_finite() && value > 0.0).then(|| math_round(value).max(1.0))
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::path::PathBuf;

    use garcon_base::errors::{SharedDiagnosticError, abort_error_with_message, error_metadata};
    use garcon_base::executor_disconnect::{ExecutorSessionLostError, as_agent_call_error};
    use garcon_contract::agent_integration::AgentSettingsEnvelope;
    use garcon_contract::chat_modes::ThinkingMode;
    use garcon_interface::errors::{AgentCallError, AgentDeliveryOutcome};
    use garcon_js::Number;
    use serde_json::json;
    use tokio::fs;

    use super::*;

    fn is_aborted(error: &(dyn Error + 'static)) -> bool {
        error_metadata(error).name == "AbortError"
            && error.to_string() == "The operation was aborted."
    }

    fn request() -> AgentSingleQueryRequest {
        AgentSingleQueryRequest {
            prompt: "prompt".to_owned(),
            model: "model-a".to_owned(),
            thinking_mode: ThinkingMode::High,
            timeout_ms: Some(Number(42_000.0)),
            settings: AgentSettingsEnvelope {
                owner_id: "test".to_owned(),
                schema_version: 1,
                values: Opaque::from_value(
                    json!({ "providerOption": true, "thinkingMode": "low", "timeoutMs": 1 }),
                ),
            },
            endpoint: None,
            signal: AbortSignal::new(),
        }
    }

    #[test]
    fn preserves_cli_option_precedence_and_directory_keys() {
        let mut request = request();
        request.settings.values = json!({
            "model": "provider-model", "cwd": "configured-cwd", "projectPath": "configured-project",
            "signal": "not-a-token", "providerSetting": true,
        })
        .into();
        for (directory, cwd, project_path) in [
            (
                CliSingleQueryDirectory::Cwd("isolated".into()),
                "isolated",
                "configured-project",
            ),
            (
                CliSingleQueryDirectory::ProjectPath("isolated".into()),
                "configured-cwd",
                "isolated",
            ),
        ] {
            let (values, signal) = single_query_cli_options(&request, directory);
            assert_eq!(
                values,
                json!({
                    "model": "provider-model", "cwd": cwd, "projectPath": project_path,
                    "providerSetting": true, "thinkingMode": "high", "timeoutMs": 42_000.0,
                })
            );
            assert_eq!(
                values
                    .as_object()
                    .unwrap()
                    .keys()
                    .map(String::as_str)
                    .collect::<Vec<_>>(),
                [
                    "model",
                    "cwd",
                    "projectPath",
                    "providerSetting",
                    "thinkingMode",
                    "timeoutMs"
                ],
            );
            assert!(!signal.token().is_cancelled());
        }
    }

    #[derive(Clone, Copy, Debug)]
    enum Outcome {
        Success,
        Failure,
        Cancelled,
        Timeout,
    }

    async fn cleans_the_provider_owned_temporary_directory_after(outcome: Outcome) {
        let controller = AbortSignal::new();
        let cancellation = controller.clone();
        let directory = RefCell::new(String::new());
        let timeout_ms = json!(1);
        let operation = with_single_query_directory(&controller, |created| {
            *directory.borrow_mut() = created.clone();
            let created = PathBuf::from(created);
            async move {
                assert!(fs::read_dir(&created).await?.next_entry().await?.is_none());
                #[cfg(unix)]
                assert_eq!(
                    fs::metadata(&created).await?.permissions().mode() & 0o777,
                    0o700
                );
                fs::write(created.join("synthetic-output"), "synthetic data").await?;
                match outcome {
                    Outcome::Cancelled => {
                        cancellation.token().cancel();
                        cancellation.throw_if_aborted()?;
                    }
                    Outcome::Failure => return Err("provider failed".into()),
                    Outcome::Timeout => {
                        return with_single_query_control(
                            SingleQueryControlOptions {
                                signal: None,
                                timeout_ms: Some(&timeout_ms),
                            },
                            |_| std::future::pending(),
                        )
                        .await
                        .map(|_: ()| "unreachable");
                    }
                    Outcome::Success => {}
                }
                Ok("answer")
            }
        });

        let result = operation.await;

        match outcome {
            Outcome::Success => assert_eq!(result.unwrap(), "answer"),
            Outcome::Failure => assert_eq!(result.unwrap_err().to_string(), "provider failed"),
            Outcome::Timeout => {
                assert_eq!(
                    result
                        .unwrap_err()
                        .downcast_ref::<AgentIntegrationError>()
                        .map(|error| error.code),
                    Some(AgentIntegrationErrorCode::TIMEOUT)
                );
            }
            Outcome::Cancelled => {
                assert!(is_aborted(result.unwrap_err().as_ref()));
            }
        }
        let directory = directory.into_inner();
        let removed = fs::metadata(&directory).await;
        assert_eq!(removed.unwrap_err().kind(), std::io::ErrorKind::NotFound);
    }

    #[tokio::test(start_paused = true)]
    async fn cleans_the_provider_owned_temporary_directory_after_success() {
        cleans_the_provider_owned_temporary_directory_after(Outcome::Success).await;
    }

    #[tokio::test(start_paused = true)]
    async fn cleans_the_provider_owned_temporary_directory_after_failure() {
        cleans_the_provider_owned_temporary_directory_after(Outcome::Failure).await;
    }

    #[tokio::test(start_paused = true)]
    async fn cleans_the_provider_owned_temporary_directory_after_cancelled() {
        cleans_the_provider_owned_temporary_directory_after(Outcome::Cancelled).await;
    }

    #[tokio::test(start_paused = true)]
    async fn cleans_the_provider_owned_temporary_directory_after_timeout() {
        cleans_the_provider_owned_temporary_directory_after(Outcome::Timeout).await;
    }

    #[tokio::test(start_paused = true)]
    async fn an_aborted_signal_creates_no_directory() {
        let controller = AbortSignal::new();
        controller.token().cancel();
        let error =
            with_single_query_directory(&controller, |_| async { Ok::<_, Box<dyn Error>>(()) })
                .await
                .unwrap_err();
        assert!(is_aborted(error.as_ref()));
    }

    #[test]
    fn places_canonical_controls_after_provider_settings() {
        let request = request();

        let options = single_query_runtime_options(&request);

        assert_eq!(
            serde_json::to_string(&options.values).unwrap(),
            r#"{"providerOption":true,"thinkingMode":"high","timeoutMs":42000}"#
        );
        options.signal.token().cancel();
        assert!(request.signal.aborted());
    }

    #[tokio::test(start_paused = true)]
    async fn propagates_caller_cancellation_to_the_running_operation() {
        let caller = AbortSignal::new();
        let operation_signal = RefCell::new(None);
        let running = with_single_query_control(
            SingleQueryControlOptions {
                signal: Some(caller.clone()),
                timeout_ms: None,
            },
            |signal| {
                operation_signal.replace(Some(signal));
                std::future::pending::<ExecutorResult<()>>()
            },
        );
        tokio::pin!(running);
        assert!(futures::poll!(running.as_mut()).is_pending());

        caller.abort(SharedDiagnosticError::from_diagnostic(
            abort_error_with_message("Stopped"),
        ));

        let error = running.await.unwrap_err();
        assert_eq!(error_metadata(error.as_ref()).name, "AbortError");
        assert_eq!(error.to_string(), "Stopped");
        assert_eq!(
            operation_signal
                .borrow_mut()
                .take()
                .unwrap()
                .abort_reason()
                .to_string(),
            "Stopped"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn terminates_the_operation_at_the_requested_timeout() {
        let timeout_ms = json!(1);
        let running = with_single_query_control(
            SingleQueryControlOptions {
                signal: None,
                timeout_ms: Some(&timeout_ms),
            },
            |_| std::future::pending::<ExecutorResult<()>>(),
        );

        let error = running.await.unwrap_err();
        let error = error.downcast_ref::<AgentIntegrationError>().unwrap();
        assert_eq!(error.code, AgentIntegrationErrorCode::TIMEOUT);
        assert_eq!(error.message, "Single query timed out after 1ms.");
        assert!(error.retryable);
    }

    #[tokio::test(start_paused = true)]
    async fn cancels_the_operation_signal_before_reporting_timeout() {
        let timeout_ms = json!(5);
        let operation_signal = RefCell::new(None);
        let error = with_single_query_control(
            SingleQueryControlOptions {
                signal: None,
                timeout_ms: Some(&timeout_ms),
            },
            |signal| {
                operation_signal.replace(Some(signal));
                std::future::pending::<ExecutorResult<()>>()
            },
        )
        .await
        .unwrap_err();
        assert!(operation_signal.into_inner().unwrap().aborted());
        assert_eq!(
            error
                .downcast_ref::<AgentIntegrationError>()
                .map(|error| error.code),
            Some(AgentIntegrationErrorCode::TIMEOUT)
        );
    }

    #[tokio::test(start_paused = true)]
    async fn an_isolated_query_keeps_integration_errors_and_wraps_the_rest() {
        let failure =
            AgentIntegrationError::new(AgentIntegrationErrorCode::TIMEOUT, "Timed out", true, None);
        let kept = run_isolated_single_query(&request(), |_| async {
            Err::<(), _>(failure.clone().into())
        })
        .await
        .unwrap_err();
        assert_eq!(kept.downcast_ref::<AgentIntegrationError>(), Some(&failure));

        // Each subclass passes as the integration error it extends.
        let call = AgentCallError::new(AgentDeliveryOutcome::Rejected, "Refused");
        let kept = run_isolated_single_query(&request(), {
            let call = call.clone();
            |_| async move { Err::<(), _>(call.into()) }
        })
        .await
        .unwrap_err();
        assert_eq!(as_agent_call_error(kept.as_ref()), Some(&call));
        let lost = ExecutorSessionLostError::new(AgentDeliveryOutcome::Unknown, "Lost");
        let kept = run_isolated_single_query(&request(), {
            let lost = lost.clone();
            |_| async move { Err::<(), _>(lost.into()) }
        })
        .await
        .unwrap_err();
        assert_eq!(
            as_agent_call_error(kept.as_ref()).map(|error| error.outcome),
            Some(AgentDeliveryOutcome::Unknown)
        );
        let kept = run_isolated_single_query(&request(), |_| async {
            Err::<(), _>(CliLoginSessionError::new("Login session not found").into())
        })
        .await
        .unwrap_err();
        assert!(kept.is::<CliLoginSessionError>());
        assert_eq!(kept.to_string(), "Login session not found");

        let wrapped = run_isolated_single_query(&request(), |_| async {
            Err::<(), _>("process exited".into())
        })
        .await
        .unwrap_err();
        let wrapped = wrapped.downcast_ref::<AgentIntegrationError>().unwrap();
        assert_eq!(wrapped.code, AgentIntegrationErrorCode::PROVIDER_FAILURE);
        assert_eq!(wrapped.message, "process exited");
        assert!(!wrapped.retryable);
    }

    #[tokio::test(start_paused = true)]
    async fn an_aborted_request_stops_before_a_directory_is_created() {
        let request = request();
        request.signal.token().cancel();
        let error = run_isolated_single_query(&request, |_| async { Ok::<_, Box<dyn Error>>(()) })
            .await
            .unwrap_err();
        assert!(is_aborted(error.as_ref()));
    }
}
