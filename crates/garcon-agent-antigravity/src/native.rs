use std::cell::RefCell;
use std::error::Error;
use std::process::Stdio;
use std::rc::Rc;

use async_trait::async_trait;
use futures::{StreamExt, TryStreamExt, stream};
use garcon_agents_acp::{
    client::{AcpClient, AcpClientOptions, AcpLoadSessionParams},
    errors::{
        as_rpc_error, is_invalid_params_error, is_method_not_found_error,
        is_session_not_found_error,
    },
    event_converter::{AcpEventConverter, AcpSessionUpdateContext, acp_content_text, as_object},
    protocol::garcon_initialize_params,
    shutdown::AcpShutdown,
    transport::{AcpCommand, AcpSpawnSpec, AcpTransport, AcpTransportOptions},
};
use garcon_agents_common::{
    execution::{admission::check_signal, provider_proxy::launch_proxy},
    native_session::{
        path_native_session::PathNativeSessionValue, provider_metadata::provider_metadata,
    },
    shared::{
        shared_probe::wait_unless_aborted, transcript_timestamp::deterministic_transcript_timestamp,
    },
};
use garcon_base::event_loop::EventLoopSteps;
use garcon_contract::{
    chat_types::{ChatMessage, UserMessage},
    file_mention_context::strip_resolved_file_mention_context,
    transcript_seed::retarget_native_seed_receipt,
};
use garcon_interface::{
    errors::{AgentIntegrationError, AgentIntegrationErrorCode as Code},
    native_fork::{AgentNativeFork, AgentNativeForkOutcome, AgentNativeForkRequest},
    native_history::{
        AgentHistoryImport, AgentHistoryImportRequest, AgentHistoryStream,
        AgentImportedTranscriptRow,
    },
    native_message_source::NativeSourced,
    producer::AgentEstablishedSession,
    resources::{AgentInstanceCallOptions, ExecutorResult},
};
use garcon_js::{json::Opaque, trim};
use serde_json::{Map, Value, json};
use tokio::process::Command;
use tokio_util::sync::CancellationToken;
use tokio_util::task::task_tracker::TaskTrackerToken;
use uuid::Uuid;

use crate::{
    NativeSessions,
    acp_event_converter::AntigravityAcpEventConverter,
    acp_policy::create_antigravity_native_path,
    config::{AntigravityConfig, child_environment, classify_launch_error},
};

const IMPORT_BATCH_ROWS: usize = 256;
const MINIMUM_POINT_FORK_VERSION: [u64; 3] = [1, 5, 28];

struct FreshAcpClient {
    client: AcpClient,
    _admitted: Option<TaskTrackerToken>,
}

impl FreshAcpClient {
    async fn open(
        config: &AntigravityConfig,
        cwd: &str,
        signal: &CancellationToken,
    ) -> ExecutorResult<Self> {
        check_stopped(config, signal)?;
        let admitted = config
            .shutdown
            .as_ref()
            .map(AcpShutdown::admit)
            .transpose()?;
        let binary = wait_unless_aborted(config.binary_async(), Some(signal)).await?;
        check_stopped(config, signal)?;
        let proxy = launch_proxy(None, config.proxy.as_ref(), signal).await?;
        check_stopped(config, signal)?;
        let transport = AcpTransport::new(AcpTransportOptions::default());
        let transport = match &config.shutdown {
            Some(shutdown) => transport.with_shutdown(shutdown.clone()),
            None => transport,
        };
        let initialize = garcon_initialize_params(Some(&json!({
            "clientCapabilities": {},
            "mcpServers": [],
        })))?;
        let client = AcpClient::new(
            transport,
            AcpClientOptions {
                initialize,
                authenticate_method_id: Some(config.auth_method()?.to_owned()),
            },
        );
        let guard = Self {
            client,
            _admitted: admitted,
        };
        let spec = AcpSpawnSpec {
            proxy,
            command: binary.clone(),
            args: vec!["acp".into()],
            cwd: cwd.to_owned(),
            env: child_environment(config, &Default::default())?,
        };
        let connected = wait_unless_aborted(guard.client.connect(&spec), Some(signal)).await;
        check_stopped(config, signal)?;
        connected.map_err(|error| classify_launch_error(error, Some(&binary)))?;
        Ok(guard)
    }
}

impl Drop for FreshAcpClient {
    fn drop(&mut self) {
        self.client.close();
    }
}

fn check_stopped(config: &AntigravityConfig, signal: &CancellationToken) -> ExecutorResult<()> {
    check_signal(Some(signal))?;
    if config
        .shutdown
        .as_ref()
        .is_some_and(|shutdown| shutdown.signal().is_cancelled())
    {
        return Err("ACP integration is shutting down.".into());
    }
    Ok(())
}

fn missing_session() -> AgentIntegrationError {
    AgentIntegrationError::new(
        Code::TRANSCRIPT_UNAVAILABLE,
        "Antigravity native session is unavailable",
        false,
        None,
    )
}

fn timestamp_at(sequence: u64) -> ExecutorResult<String> {
    Ok(deterministic_transcript_timestamp(
        Some(sequence as f64),
        None,
    )?)
}

struct Replay {
    converter: AntigravityAcpEventConverter,
    chat_id: String,
    session_id: String,
    rows: Vec<NativeSourced<ChatMessage>>,
    sequence: u64,
    failure: Option<Box<dyn Error>>,
}

impl Replay {
    fn new(chat_id: String, session_id: String) -> Self {
        let converter = AntigravityAcpEventConverter::default();
        converter.begin_turn(&session_id);
        Self {
            converter,
            chat_id,
            session_id,
            rows: Vec::new(),
            sequence: 0,
            failure: None,
        }
    }

    fn accept(&mut self, notification: &Map<String, Value>) {
        if self.failure.is_some() {
            return;
        }
        self.sequence += 1;
        let timestamp = match timestamp_at(self.sequence) {
            Ok(timestamp) => timestamp,
            Err(error) => {
                self.failure = Some(error);
                return;
            }
        };
        let context = AcpSessionUpdateContext {
            chat_id: self.chat_id.clone(),
            session_id: self.session_id.clone(),
            timestamp: timestamp.clone(),
        };
        let update = as_object(notification.get("update").unwrap_or(&Value::Null));
        if update.get("sessionUpdate").and_then(Value::as_str) == Some("user_message_chunk") {
            self.rows.extend(self.converter.finish_prompt(&context));
            let text = acp_content_text(update.get("content").unwrap_or(&Value::Null));
            let content = strip_resolved_file_mention_context(&text);
            if !trim(content).is_empty() {
                self.rows
                    .push(NativeSourced::new(ChatMessage::User(UserMessage {
                        timestamp,
                        content: content.to_owned(),
                        images: None,
                        metadata: None,
                        presentation: None,
                    })));
            }
        }
        for message in self.converter.from_session_update(notification, &context) {
            self.rows.push(NativeSourced::new(message));
        }
    }

    fn finish(&mut self) -> ExecutorResult<Vec<NativeSourced<ChatMessage>>> {
        if let Some(error) = self.failure.take() {
            return Err(error);
        }
        self.sequence += 1;
        let timestamp = timestamp_at(self.sequence)?;
        let context = AcpSessionUpdateContext {
            chat_id: self.chat_id.clone(),
            session_id: self.session_id.clone(),
            timestamp,
        };
        self.rows.extend(self.converter.finish_prompt(&context));
        Ok(std::mem::take(&mut self.rows))
    }
}

impl NativeSessions {
    async fn load_history(
        &self,
        request: AgentHistoryImportRequest,
    ) -> ExecutorResult<Vec<NativeSourced<ChatMessage>>> {
        let signal = &request.signal;
        check_stopped(&self.config, signal)?;
        let Some(session_id) = self.session_id(&request.chat)?.filter(|id| !id.is_empty()) else {
            return Err(missing_session().into());
        };
        let replay = Rc::new(RefCell::new(Replay::new(
            request.chat.chat_id.clone(),
            session_id.clone(),
        )));
        let connection =
            FreshAcpClient::open(&self.config, &request.chat.project_path, signal).await?;
        let subscription = connection.client.on_rpc_message({
            let replay = Rc::clone(&replay);
            let session_id = session_id.clone();
            let signal = signal.clone();
            move |message| {
                if signal.is_cancelled() || message.method() != Some("session/update") {
                    return Ok(());
                }
                let params = as_object(message.params());
                if params.get("sessionId").and_then(Value::as_str) != Some(session_id.as_str()) {
                    return Ok(());
                }
                replay.borrow_mut().accept(params);
                Ok(())
            }
        });
        let loaded = wait_unless_aborted(
            connection.client.load_session(&AcpLoadSessionParams {
                cwd: &request.chat.project_path,
                mcp_servers: Some(&[]),
                session_id: &session_id,
            }),
            Some(signal),
        )
        .await;
        drop(subscription);
        check_stopped(&self.config, signal)?;
        if let Err(error) = loaded {
            if is_session_not_found_error(error.as_ref())
                || is_method_not_found_error(error.as_ref())
            {
                return Err(missing_session().into());
            }
            return Err(error);
        }
        drop(connection);
        replay.borrow_mut().finish()
    }
}

impl AgentHistoryImport for NativeSessions {
    fn load(
        &self,
        request: AgentHistoryImportRequest,
        _options: Option<AgentInstanceCallOptions>,
    ) -> AgentHistoryStream<'_> {
        stream::once(async move {
            let signal = request.signal.clone();
            let messages = self.load_history(request).await?;
            let batches = stream::try_unfold(
                (
                    messages.into_iter(),
                    signal,
                    EventLoopSteps::new("antigravity-history-import-batch"),
                ),
                |(mut messages, signal, mut steps)| async move {
                    check_signal(Some(&signal))?;
                    let mut batch = Vec::new();
                    while batch.len() < IMPORT_BATCH_ROWS {
                        let Some(message) = messages.next() else {
                            break;
                        };
                        steps.next().await;
                        check_signal(Some(&signal))?;
                        let provider_meta = provider_metadata(&message);
                        batch.push(AgentImportedTranscriptRow {
                            message: message.value,
                            provider_meta,
                        });
                    }
                    Ok::<_, Box<dyn Error>>(
                        (!batch.is_empty()).then_some((batch, (messages, signal, steps))),
                    )
                },
            );
            Ok::<_, Box<dyn Error>>(batches)
        })
        .try_flatten()
        .boxed_local()
    }
}

#[async_trait(?Send)]
impl AgentNativeFork for NativeSessions {
    async fn fork(
        &self,
        request: AgentNativeForkRequest,
        _options: Option<AgentInstanceCallOptions>,
    ) -> ExecutorResult<AgentNativeForkOutcome> {
        check_stopped(&self.config, &request.signal)?;
        let Some(source_id) = self
            .session_id(&request.source)?
            .filter(|id| !id.is_empty())
        else {
            if request.provider_meta.is_some() {
                return Err(not_settled().into());
            }
            return Ok(AgentNativeForkOutcome::Unmaterialized);
        };
        let point_entry = request
            .provider_meta
            .as_ref()
            .map(parse_point_entry)
            .transpose()?;
        let connection =
            FreshAcpClient::open(&self.config, &request.project_path, &request.signal).await?;
        let at_point = point_entry.is_some();
        if at_point {
            let supported = connection.client.supports_fork()
                && connection
                    .client
                    .agent_version()
                    .as_deref()
                    .is_some_and(version_supports_point_fork);
            if !supported {
                return Err(not_settled().into());
            }
        } else if !connection.client.supports_fork() {
            return Err(operation_unsupported().into());
        }
        let meta = point_entry.map(|entry| {
            json!({
                "jetbrains": {
                    "air": {
                        "fork": {
                            "messageId": entry,
                        },
                    },
                },
            })
        });
        let params = AcpLoadSessionParams {
            cwd: &request.project_path,
            mcp_servers: Some(&[]),
            session_id: &source_id,
        };
        check_stopped(&self.config, &request.signal)?;
        let forked = connection.client.fork_session(&params, meta.as_ref()).await;
        drop(connection);
        let forked = match forked {
            Ok(value) => value,
            Err(error) => {
                check_stopped(&self.config, &request.signal)?;
                return Err(classify_fork_error(error, at_point));
            }
        };
        let child_id = parse_child_session_id(&forked, &source_id)?;
        let materialized = async {
            check_stopped(&self.config, &request.signal)?;
            let native_session = self
                .codec
                .encode(PathNativeSessionValue {
                    path: create_antigravity_native_path(&child_id),
                    agent_session_id: Some(child_id.clone()),
                    model_endpoint_id: None,
                })
                .ok_or_else(|| {
                    AgentIntegrationError::new(
                        Code::PROVIDER_FAILURE,
                        "Antigravity could not encode the forked session",
                        false,
                        None,
                    )
                })?;
            let native_seed_receipt = retarget_native_seed_receipt(
                request.source.native_seed_receipt.as_ref(),
                &child_id,
            )?;
            Ok::<_, Box<dyn Error>>(AgentEstablishedSession {
                agent_session_id: child_id.clone(),
                native_session: Some(native_session),
                native_seed_receipt,
            })
        }
        .await;
        match materialized {
            Ok(session) => Ok(AgentNativeForkOutcome::Materialized { session }),
            Err(error) => {
                let _ = discard_child(&self.config, &child_id, &CancellationToken::new()).await;
                Err(error)
            }
        }
    }

    async fn discard(
        &self,
        session: AgentEstablishedSession,
        signal: CancellationToken,
        _options: Option<AgentInstanceCallOptions>,
    ) -> ExecutorResult<()> {
        check_stopped(&self.config, &signal)?;
        if canonical_uuid(&session.agent_session_id).is_none() {
            return Err(AgentIntegrationError::new(
                Code::PROVIDER_FAILURE,
                "Antigravity cannot clean up an invalid forked session id",
                false,
                None,
            )
            .into());
        }
        discard_child(&self.config, &session.agent_session_id, &signal).await
    }
}

fn parse_point_entry(meta: &Opaque) -> ExecutorResult<String> {
    let entry = meta
        .get("entryId")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let valid = entry.strip_prefix("step-").is_some_and(|number| {
        !number.is_empty()
            && number.bytes().all(|byte| byte.is_ascii_digit())
            && number
                .parse::<u64>()
                .ok()
                .is_some_and(|value| value > 0 && value.to_string() == number)
    });
    if !valid {
        return Err(not_settled().into());
    }
    Ok(entry.to_owned())
}

fn canonical_uuid(value: &str) -> Option<Uuid> {
    let parsed = Uuid::parse_str(value).ok()?;
    (parsed.to_string() == value).then_some(parsed)
}

fn parse_child_session_id(result: &Value, source_id: &str) -> ExecutorResult<String> {
    let id = result
        .get("sessionId")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let Some(parsed) = canonical_uuid(id) else {
        return Err(AgentIntegrationError::new(
            Code::PROVIDER_FAILURE,
            "Antigravity returned an invalid forked session id",
            false,
            None,
        )
        .into());
    };
    if id == source_id || Uuid::parse_str(source_id).ok() == Some(parsed) {
        return Err(AgentIntegrationError::new(
            Code::PROVIDER_FAILURE,
            "Antigravity returned the source session for a fork",
            false,
            None,
        )
        .into());
    }
    Ok(id.to_owned())
}

fn version_supports_point_fork(version: &str) -> bool {
    let mut parts = version.split('.');
    let (Some(major), Some(minor), Some(patch), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return false;
    };
    let parse = |part: &str| -> Option<u64> {
        if part.is_empty() || !part.bytes().all(|byte| byte.is_ascii_digit()) {
            return None;
        }
        part.parse::<u64>().ok()
    };
    let (Some(major), Some(minor), Some(patch)) = (parse(major), parse(minor), parse(patch)) else {
        return false;
    };
    [major, minor, patch] >= MINIMUM_POINT_FORK_VERSION
}

fn classify_fork_error(error: Box<dyn Error>, at_point: bool) -> Box<dyn Error> {
    if as_rpc_error(error.as_ref()).is_some_and(|rpc| rpc.has_code(-32002.0)) {
        return fork_failure(
            "The Antigravity source session is unavailable for forking",
            "source-missing",
        )
        .into();
    }
    if at_point && is_invalid_params_error(error.as_ref()) {
        return not_settled().into();
    }
    if !at_point && is_method_not_found_error(error.as_ref()) {
        return operation_unsupported().into();
    }
    error
}

fn not_settled() -> AgentIntegrationError {
    fork_failure(
        "The selected ledger row has no provider-native fork position",
        "not-settled",
    )
}

fn fork_failure(message: &str, reason: &str) -> AgentIntegrationError {
    AgentIntegrationError::new(
        Code::TRANSCRIPT_UNAVAILABLE,
        message,
        true,
        Some(Map::from_iter([(
            "nativeForkReason".to_owned(),
            json!(reason),
        )])),
    )
}

fn operation_unsupported() -> AgentIntegrationError {
    AgentIntegrationError::new(
        Code::OPERATION_UNSUPPORTED,
        "Antigravity CLI does not support native forking",
        false,
        None,
    )
}

async fn discard_child(
    config: &AntigravityConfig,
    id: &str,
    signal: &CancellationToken,
) -> ExecutorResult<()> {
    check_stopped(config, signal)?;
    let _admitted = config
        .shutdown
        .as_ref()
        .map(AcpShutdown::admit)
        .transpose()?;
    let binary = wait_unless_aborted(config.binary_async(), Some(signal)).await?;
    check_stopped(config, signal)?;
    let env = child_environment(config, &Default::default())?;
    let mut command = Command::new(&binary);
    command
        .args(["conversations", "clean", "--yes", id])
        .env_clear()
        .envs(
            env.into_iter()
                .filter_map(|(name, value)| Some((name, value?))),
        )
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(unix)]
    command.kill_on_drop(true);
    let process = AcpCommand::spawn(command, config.shutdown.as_ref(), |error| {
        classify_launch_error(error.into(), Some(&binary))
    })
    .await?;
    let wait = async {
        let status = process.wait().await?;
        Ok::<_, Box<dyn Error>>(status)
    };
    let status = wait_unless_aborted(wait, Some(signal)).await?;
    if status != 0 {
        return Err(AgentIntegrationError::new(
            Code::PROVIDER_FAILURE,
            format!(
                "Antigravity could not clean up forked session {id}: exited with code {status}"
            ),
            false,
            None,
        )
        .into());
    }
    Ok(())
}
