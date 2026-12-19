use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::error::Error;
use std::path::Path;
use std::process::Stdio;
use std::rc::Rc;
use std::time::Duration;

use async_trait::async_trait;
use futures::{StreamExt, TryStreamExt, future::LocalBoxFuture, stream};
use garcon_agents_acp::{
    client::{AcpClient, AcpClientOptions, AcpLoadSessionParams},
    errors::{as_rpc_error, is_session_not_found_error},
    event_converter::{
        AcpEventConverter, AcpSessionUpdateContext, as_object, is_acp_terminal_tool_status,
    },
    protocol::garcon_initialize_params,
    shutdown::AcpShutdown,
    transport::{AcpCommand, AcpRequestOptions, AcpSpawnSpec, AcpTransport, AcpTransportOptions},
};
use garcon_agents_common::{
    execution::{admission::check_signal, provider_proxy::launch_proxy},
    forking::jsonl_forking::missing_native_point,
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
    transcript_seed::{
        NativeSeedPlacement, NativeSeedReceipt, matching_prefix_units, retarget_native_seed_receipt,
    },
};
use garcon_interface::{
    errors::{AgentIntegrationError, AgentIntegrationErrorCode as Code},
    native_fork::{AgentNativeFork, AgentNativeForkOutcome, AgentNativeForkRequest},
    native_history::{
        AgentHistoryImport, AgentHistoryImportRequest, AgentHistoryStream,
        AgentImportedTranscriptRow, NativeSessionAvailability, NativeSessionProbe,
    },
    native_message_source::NativeSourced,
    producer::AgentEstablishedSession,
    resources::{AgentInstanceCallOptions, ExecutorResult},
};
use garcon_js::{json::Opaque, trim, utf16};
use serde_json::{Map, Value, json};
use tokio::io::AsyncReadExt;
use tokio::process::Command;
use tokio::sync::{Notify, watch};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::{
    NativeSessions,
    acp_event_converter::AntigravityAcpEventConverter,
    acp_policy::create_antigravity_native_path,
    config::{
        AntigravityConfig, classify_launch_error, integration_error, noninteractive_environment,
    },
};

const IMPORT_BATCH_ROWS: usize = 256;
const MINIMUM_POINT_FORK_VERSION: [u64; 3] = [1, 5, 28];

struct FreshAcpClient {
    client: AcpClient,
}

impl FreshAcpClient {
    async fn open(
        config: &AntigravityConfig,
        cwd: &str,
        signal: &CancellationToken,
    ) -> ExecutorResult<Self> {
        check_stopped(config, signal)?;
        let binary = wait_for_operation(config, signal, config.binary_async()).await?;
        let proxy_signal = signal.child_token();
        let _cancel_proxy = proxy_signal.clone().drop_guard();
        let proxy = wait_for_operation(
            config,
            signal,
            launch_proxy(None, config.proxy.as_ref(), &proxy_signal),
        )
        .await?;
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
        let guard = Self { client };
        let spec = AcpSpawnSpec {
            proxy,
            command: binary,
            args: vec!["acp".into()],
            cwd: cwd.to_owned(),
            env: noninteractive_environment(config)?,
        };
        let connected = wait_for_operation(config, signal, guard.client.connect(&spec)).await;
        check_stopped(config, signal)?;
        connected.map_err(|error| classify_launch_error(error, Some(&spec.command)))?;
        Ok(guard)
    }
}

impl Drop for FreshAcpClient {
    fn drop(&mut self) {
        self.client.close();
    }
}

async fn wait_for_operation<T>(
    config: &AntigravityConfig,
    signal: &CancellationToken,
    operation: impl Future<Output = ExecutorResult<T>>,
) -> ExecutorResult<T> {
    let lifetime = shutdown_signal(config);
    tokio::select! {
        biased;
        () = lifetime.cancelled() => Err("ACP integration is shutting down.".into()),
        result = wait_unless_aborted(operation, Some(signal)) => result,
    }
}

fn shutdown_signal(config: &AntigravityConfig) -> CancellationToken {
    config
        .shutdown
        .as_ref()
        .map(AcpShutdown::signal)
        .unwrap_or_default()
}

fn check_stopped(config: &AntigravityConfig, signal: &CancellationToken) -> ExecutorResult<()> {
    check_signal(Some(signal))?;
    if let Some(shutdown) = &config.shutdown {
        shutdown.assert_open()?;
    }
    Ok(())
}

pub(super) fn conversation_path(id: &str) -> ExecutorResult<String> {
    let home = std::env::home_dir().ok_or("Could not resolve the executor's home directory")?;
    Ok(garcon_js::path::native::join(&[
        &home.to_string_lossy(),
        ".gemini",
        "antigravity-cli",
        "conversations",
        &format!("{id}.db"),
    ]))
}

async fn conversation_availability(path: &Path) -> NativeSessionAvailability {
    use NativeSessionAvailability::{Missing, Present, Unknown};

    match tokio::fs::symlink_metadata(path).await {
        Ok(metadata) if metadata.is_file() => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Missing,
        _ => return Unknown,
    }
    let Ok(mut file) = tokio::fs::File::open(path).await else {
        return Unknown;
    };
    const SQLITE_MAGIC: &[u8] = b"SQLite format 3\0";
    let mut header = [0; SQLITE_MAGIC.len()];
    if file.read_exact(&mut header).await.is_ok() && header.as_slice() == SQLITE_MAGIC {
        Present
    } else {
        Unknown
    }
}

#[async_trait(?Send)]
impl NativeSessionProbe for NativeSessions {
    async fn availability(
        &self,
        request: AgentHistoryImportRequest,
    ) -> ExecutorResult<NativeSessionAvailability> {
        use NativeSessionAvailability::{Present, Unknown};

        check_stopped(&self.config, &request.signal)?;
        let native = self.codec.decode(request.chat.native_session.as_ref())?;
        let Some(id) = native.agent_session_id.as_deref() else {
            return Ok(Unknown);
        };
        if request.chat.agent_session_id.as_deref() != Some(id)
            || native.path != create_antigravity_native_path(id)
            || canonical_uuid(id).is_none()
        {
            return Ok(Unknown);
        }
        if self.runtime.retains_session(&request.chat.chat_id, id) {
            return Ok(Present);
        }
        wait_for_operation(&self.config, &request.signal, async {
            let path = conversation_path(id)?;
            Ok(conversation_availability(Path::new(&path)).await)
        })
        .await
    }
}

fn missing_session() -> Box<dyn Error> {
    integration_error(
        Code::TRANSCRIPT_UNAVAILABLE,
        "Antigravity native session is unavailable",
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
    context: AcpSessionUpdateContext,
    seed_receipt: Option<NativeSeedReceipt>,
    rows: VecDeque<NativeSourced<ChatMessage>>,
    sequence: u64,
}

fn replay_text(content: &Value) -> ExecutorResult<Option<&str>> {
    match (content["type"].as_str(), content["text"].as_str()) {
        (Some("text"), Some(text)) => Ok(Some(text)),
        (Some("image" | "audio" | "resource" | "resource_link"), _) => Ok(None),
        _ => Err("Invalid Antigravity replay content".into()),
    }
}

fn validate_tool_content(content: &Value) -> ExecutorResult<()> {
    if content.is_null() {
        return Ok(());
    }
    let blocks = content
        .as_array()
        .ok_or("Invalid Antigravity tool content")?;
    for block in blocks {
        match block["type"].as_str() {
            Some("diff" | "terminal") => continue,
            Some("content") => replay_text(&block["content"])?,
            _ => replay_text(block)?,
        };
    }
    Ok(())
}

impl Replay {
    fn accept(&mut self, notification: &Map<String, Value>) -> ExecutorResult<()> {
        let update = notification
            .get("update")
            .and_then(Value::as_object)
            .ok_or("Missing Antigravity replay update")?;
        let kind = update
            .get("sessionUpdate")
            .and_then(Value::as_str)
            .ok_or("Invalid Antigravity replay update")?;
        self.sequence += 1;
        self.context.timestamp = timestamp_at(self.sequence)?;
        match kind {
            "user_message_chunk"
            | "agent_message_chunk"
            | "agent_message"
            | "agent_thought_chunk" => {
                let content = update
                    .get("content")
                    .ok_or("Missing Antigravity replay content")?;
                let text = replay_text(content)?;
                if kind == "user_message_chunk" {
                    self.rows
                        .extend(self.converter.finish_prompt(&self.context));
                    if let Some(text) = text {
                        self.push_user_message(text);
                    }
                    return Ok(());
                }
                if text.is_none() {
                    return Ok(());
                }
            }
            "tool_call" | "tool_call_update" => {
                if update
                    .get("toolCallId")
                    .and_then(Value::as_str)
                    .is_none_or(str::is_empty)
                {
                    return Err("Invalid Antigravity replay tool call".into());
                }
                match update.get("status") {
                    None | Some(Value::Null) => {}
                    Some(Value::String(status))
                        if matches!(status.as_str(), "pending" | "in_progress")
                            || is_acp_terminal_tool_status(status) => {}
                    _ => return Err("Invalid Antigravity replay tool status".into()),
                }
                if let Some(content) = update.get("content") {
                    validate_tool_content(content)?;
                }
            }
            _ => {}
        }
        self.rows.extend(
            self.converter
                .from_session_update(notification, &self.context)
                .into_iter()
                .map(NativeSourced::new),
        );
        Ok(())
    }

    fn push_user_message(&mut self, text: &str) {
        if trim(text).is_empty() {
            return;
        }
        let prefix_len = self
            .seed_receipt
            .take()
            .and_then(|receipt| matching_prefix_units(&receipt, text))
            .map_or(0, |units| utf16::slice(text, 0, Some(units)).len());
        let (prefix, prompt) = text.split_at(prefix_len);
        let content = strip_resolved_file_mention_context(prompt);
        if prefix.is_empty() && trim(content).is_empty() {
            return;
        }
        let message = UserMessage {
            timestamp: self.context.timestamp.clone(),
            content: format!("{prefix}{content}"),
            images: None,
            metadata: None,
            presentation: None,
        };
        self.rows
            .push_back(NativeSourced::new(ChatMessage::User(message)));
    }

    fn finish(&mut self) -> ExecutorResult<()> {
        self.context.timestamp = timestamp_at(self.sequence + 1)?;
        self.rows
            .extend(self.converter.finish_prompt(&self.context));
        Ok(())
    }
}

struct HistoryReader {
    replay: Rc<RefCell<Replay>>,
    updated: Rc<Notify>,
    pause: watch::Sender<bool>,
    load: Option<LocalBoxFuture<'static, ExecutorResult<()>>>,
    signal: CancellationToken,
    shutdown: CancellationToken,
    steps: EventLoopSteps,
}

impl HistoryReader {
    async fn next(mut self) -> ExecutorResult<Option<(Vec<AgentImportedTranscriptRow>, Self)>> {
        check_signal(Some(&self.signal))?;
        while let Some(load) = self.load.as_mut() {
            tokio::select! {
                biased;
                () = self.shutdown.cancelled() => return Err("ACP integration is shutting down.".into()),
                () = self.signal.cancelled() => check_signal(Some(&self.signal))?,
                result = load => {
                    result?;
                    self.load = None;
                    self.replay.borrow_mut().finish()?;
                }
                () = std::future::ready(()), if !self.replay.borrow().rows.is_empty() => break,
                () = self.updated.notified() => {}
                () = tokio::time::sleep(Duration::from_secs(120)) => {
                    return Err("Antigravity history replay stalled".into());
                }
            }
        }
        if self.replay.borrow().rows.is_empty() {
            return Ok(None);
        }
        let mut batch = Vec::new();
        while batch.len() < IMPORT_BATCH_ROWS {
            let Some(message) = self.replay.borrow_mut().rows.pop_front() else {
                break;
            };
            self.steps.next().await;
            check_signal(Some(&self.signal))?;
            if self.shutdown.is_cancelled() {
                return Err("ACP integration is shutting down.".into());
            }
            batch.push(AgentImportedTranscriptRow {
                provider_meta: provider_metadata(&message),
                message: message.value,
            });
        }
        if self.replay.borrow().rows.len() < IMPORT_BATCH_ROWS {
            self.pause.send_replace(false);
        }
        Ok(Some((batch, self)))
    }
}

impl NativeSessions {
    async fn open_history(
        &self,
        request: AgentHistoryImportRequest,
    ) -> ExecutorResult<HistoryReader> {
        let signal = request.signal;
        check_stopped(&self.config, &signal)?;
        let Some(session_id) = self.session_id(&request.chat)?.filter(|id| !id.is_empty()) else {
            return Err(missing_session());
        };
        let converter = AntigravityAcpEventConverter::default();
        converter.begin_turn(&session_id);
        let replay = Rc::new(RefCell::new(Replay {
            converter,
            seed_receipt: request.chat.native_seed_receipt.filter(|receipt| {
                receipt.placement == NativeSeedPlacement::UserPrefix
                    && receipt.agent_session_id == session_id
            }),
            context: AcpSessionUpdateContext {
                chat_id: request.chat.chat_id,
                session_id: session_id.clone(),
                timestamp: String::new(),
            },
            rows: VecDeque::new(),
            sequence: 0,
        }));
        let updated = Rc::new(Notify::new());
        let (pause, paused) = watch::channel(false);
        let connection =
            FreshAcpClient::open(&self.config, &request.chat.project_path, &signal).await?;
        let subscription = connection.client.on_rpc_message({
            let replay = replay.clone();
            let updated = updated.clone();
            let pause = pause.clone();
            let session_id = session_id.clone();
            move |message| {
                if message.method() != Some("session/update") {
                    return Ok(());
                }
                let params = as_object(message.params());
                let id = params
                    .get("sessionId")
                    .and_then(Value::as_str)
                    .ok_or("Missing Antigravity replay session ID")?;
                if id == session_id {
                    let mut replay = replay.borrow_mut();
                    replay.accept(params)?;
                    if replay.rows.len() >= IMPORT_BATCH_ROWS && !*pause.borrow() {
                        pause.send_replace(true);
                    }
                    updated.notify_one();
                }
                Ok(())
            }
        });
        let subscription = Cell::new(Some(subscription));
        let response = connection.client.load_session_with_options(
            &AcpLoadSessionParams {
                cwd: &request.chat.project_path,
                mcp_servers: None,
                session_id: &session_id,
            },
            AcpRequestOptions {
                strict_json_rpc: true,
                pause_stdout: Some(paused),
                on_reply: Some(Rc::new(move |_| {
                    drop(subscription.take());
                    Ok(())
                })),
                timeout_ms: Some(0.0),
                ..Default::default()
            },
        );
        let load = async move {
            let result = response.await;
            drop(connection);
            match result {
                Ok(result)
                    if result.is_object()
                        && result.get("sessionId").is_none_or(|id| id == &session_id) =>
                {
                    Ok(())
                }
                Ok(_) => Err("Invalid Antigravity session/load response".into()),
                Err(error)
                    if is_session_not_found_error(error.as_ref())
                        || as_rpc_error(error.as_ref())
                            .is_some_and(|rpc| rpc.has_code(-32002.0)) =>
                {
                    Err(missing_session())
                }
                Err(error) => Err(error),
            }
        };
        Ok(HistoryReader {
            replay,
            updated,
            pause,
            signal,
            shutdown: shutdown_signal(&self.config),
            load: Some(Box::pin(load)),
            steps: EventLoopSteps::new("antigravity-history-import-batch"),
        })
    }
}

impl AgentHistoryImport for NativeSessions {
    fn load(
        &self,
        request: AgentHistoryImportRequest,
        _options: Option<AgentInstanceCallOptions>,
    ) -> AgentHistoryStream<'_> {
        stream::once(self.open_history(request))
            .map_ok(|reader| stream::try_unfold(reader, HistoryReader::next))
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
        if request.at_user_input {
            return Err(missing_native_point().into());
        }
        let Some(source_id) = self
            .session_id(&request.source)?
            .filter(|id| !id.is_empty())
        else {
            if request.provider_meta.is_some() {
                return Err(missing_native_point().into());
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
        let meta = fork_metadata(&connection.client, point_entry)?;
        let params = AcpLoadSessionParams {
            cwd: &request.project_path,
            mcp_servers: None,
            session_id: &source_id,
        };
        check_stopped(&self.config, &request.signal)?;
        let sent = Rc::new(Cell::new(false));
        let on_sent = {
            let sent = sent.clone();
            Rc::new(move || {
                sent.set(true);
                Ok(())
            })
        };
        let forked = connection
            .client
            .fork_session(&params, meta.as_ref(), on_sent)
            .await;
        drop(connection);
        let forked = match forked {
            Ok(value) => value,
            Err(error) if sent.get() && as_rpc_error(error.as_ref()).is_none() => {
                return Err(integration_error(
                    Code::OUTCOME_UNKNOWN,
                    format!("Antigravity fork outcome unknown: {error}"),
                ));
            }
            Err(error) => {
                check_stopped(&self.config, &request.signal)?;
                return Err(classify_fork_error(
                    error,
                    &source_id,
                    point_entry.is_some(),
                ));
            }
        };
        let child_id = parse_child_session_id(&forked, &source_id)?;
        match self.establish_fork(&request, &child_id) {
            Ok(session) => Ok(AgentNativeForkOutcome::Materialized { session }),
            Err(error) => {
                if let Err(cleanup) =
                    discard_child(&self.config, &child_id, &CancellationToken::new()).await
                {
                    return Err(integration_error(
                        Code::OUTCOME_UNKNOWN,
                        format!("{error}. Antigravity fork {child_id} cleanup failed: {cleanup}"),
                    ));
                }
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
            return Err(integration_error(
                Code::PROVIDER_FAILURE,
                "Antigravity cannot clean up an invalid forked session id",
            ));
        }
        discard_child(&self.config, &session.agent_session_id, &signal).await
    }
}

impl NativeSessions {
    fn establish_fork(
        &self,
        request: &AgentNativeForkRequest,
        child_id: &str,
    ) -> ExecutorResult<AgentEstablishedSession> {
        check_stopped(&self.config, &request.signal)?;
        let native_session = self
            .codec
            .encode(PathNativeSessionValue {
                path: create_antigravity_native_path(child_id),
                agent_session_id: Some(child_id.to_owned()),
                model_endpoint_id: None,
            })
            .ok_or_else(|| {
                integration_error(
                    Code::PROVIDER_FAILURE,
                    "Antigravity could not encode the forked session",
                )
            })?;
        Ok(AgentEstablishedSession {
            agent_session_id: child_id.to_owned(),
            native_session: Some(native_session),
            native_seed_receipt: retarget_native_seed_receipt(
                request.source.native_seed_receipt.as_ref(),
                child_id,
            )?,
        })
    }
}

fn parse_point_entry(meta: &Opaque) -> ExecutorResult<&str> {
    let entry = meta["entryId"].as_str().ok_or_else(missing_native_point)?;
    let number = entry
        .strip_prefix("step-")
        .ok_or_else(missing_native_point)?;
    if !matches!(number.as_bytes().first(), Some(b'1'..=b'9')) || number.parse::<u64>().is_err() {
        return Err(missing_native_point().into());
    }
    Ok(entry)
}

fn fork_metadata(client: &AcpClient, entry: Option<&str>) -> ExecutorResult<Option<Value>> {
    match entry {
        None if client.supports_fork() => Ok(None),
        None => Err(operation_unsupported()),
        Some(entry)
            if client.supports_fork()
                && client
                    .agent_version()
                    .as_deref()
                    .is_some_and(version_supports_point_fork) =>
        {
            Ok(Some(json!({
                "jetbrains": { "air": { "fork": { "messageId": entry } } }
            })))
        }
        Some(_) => Err(missing_native_point().into()),
    }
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
        return Err(integration_error(
            Code::OUTCOME_UNKNOWN,
            "Antigravity returned an invalid forked session id",
        ));
    };
    if Uuid::parse_str(source_id).ok() == Some(parsed) {
        return Err(integration_error(
            Code::OUTCOME_UNKNOWN,
            "Antigravity returned the source session for a fork",
        ));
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

fn classify_fork_error(error: Box<dyn Error>, source_id: &str, at_point: bool) -> Box<dyn Error> {
    let Some(rpc) = as_rpc_error(error.as_ref()) else {
        return error;
    };
    if rpc.has_code(-32002.0) {
        return fork_failure(
            "The Antigravity source session is unavailable for forking",
            "source-missing",
        )
        .into();
    }
    if at_point && rpc.has_code(-32602.0) {
        return missing_native_point().into();
    }
    if at_point
        && rpc.has_code(-32603.0)
        && rpc.message
            == format!(
                "Failed to fork session {source_id}: failed to fork conversation {source_id}: failed to fork trajectory"
            )
    {
        return fork_failure(
            "Antigravity could not fork the selected trajectory",
            "not-settled",
        )
        .into();
    }
    if !at_point && rpc.has_code(-32601.0) {
        return operation_unsupported();
    }
    error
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

fn operation_unsupported() -> Box<dyn Error> {
    integration_error(
        Code::OPERATION_UNSUPPORTED,
        "Antigravity CLI does not support native forking",
    )
}

async fn discard_child(
    config: &AntigravityConfig,
    id: &str,
    signal: &CancellationToken,
) -> ExecutorResult<()> {
    check_stopped(config, signal)?;
    let binary = wait_for_operation(config, signal, config.binary_async()).await?;
    check_stopped(config, signal)?;
    let env = noninteractive_environment(config)?;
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
    let status = match tokio::time::timeout(
        Duration::from_secs(5),
        wait_unless_aborted(process.wait(), Some(signal)),
    )
    .await
    {
        Ok(result) => {
            check_stopped(config, signal)?;
            result?
        }
        Err(_) => {
            process.terminate();
            let _ = tokio::time::timeout(Duration::from_secs(2), process.wait()).await;
            return Err("Antigravity fork cleanup timed out".into());
        }
    };
    if status != 0 {
        return Err(integration_error(
            Code::PROVIDER_FAILURE,
            format!(
                "Antigravity could not clean up forked session {id}: exited with code {status}"
            ),
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{
        NativeSessionAvailability::{Missing, Present, Unknown},
        conversation_availability,
    };

    #[tokio::test]
    async fn only_an_absent_conversation_database_is_missing() {
        let root = tempfile::tempdir().unwrap();
        let file = root.path().join("session.db");
        assert_eq!(conversation_availability(&file).await, Missing);
        assert!(!file.exists());
        tokio::fs::write(&file, "invalid").await.unwrap();
        assert_eq!(conversation_availability(&file).await, Unknown);
        tokio::fs::write(&file, b"SQLite format 3\0").await.unwrap();
        assert_eq!(conversation_availability(&file).await, Present);
        assert_eq!(conversation_availability(root.path()).await, Unknown);

        #[cfg(unix)]
        {
            let link = root.path().join("linked.db");
            tokio::fs::symlink(&file, &link).await.unwrap();
            assert_eq!(conversation_availability(&link).await, Unknown);
            tokio::fs::remove_file(&file).await.unwrap();
            assert_eq!(conversation_availability(&link).await, Unknown);
        }
    }
}
