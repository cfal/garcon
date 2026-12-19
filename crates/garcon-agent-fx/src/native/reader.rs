use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use garcon_agents_acp::{
    client::{AcpClient, AcpClientOptions, AcpLoadSessionParams},
    protocol::{AcpJsonRpcMessage, garcon_initialize_params},
    transport::{AcpRequestOptions, AcpSpawnSpec, AcpTransport, AcpTransportOptions},
};
use garcon_agents_common::{
    execution::provider_proxy::launch_proxy, shared::shared_probe::wait_unless_aborted,
};
use garcon_interface::{diagnostics::is_abort_error, resources::ExecutorResult};
use garcon_js::{is_safe_integer, json::as_number};
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

use crate::{
    FxNativeContext,
    config::{acp_args, child_environment},
};

use super::{
    history::{
        FX_PAGE_UPDATES, FxHistoryProblem, HISTORY_PAGE_METHOD, decode_newest_page,
        decode_older_page, history_pages_meta, load_problem, page_problem,
    },
    spool::{FxHistorySpool, MAX_PAGE_BYTES},
};

const MAX_NEWEST_NOTIFICATIONS: usize = FX_PAGE_UPDATES * 2 + 16;

pub(crate) struct FxHistoryReader {
    client: Rc<AcpClient>,
}

fn reader_options() -> ExecutorResult<AcpClientOptions> {
    Ok(AcpClientOptions {
        initialize: garcon_initialize_params(Some(&json!({
            "clientCapabilities": {"session": {"notices": {}}}
        })))?,
        authenticate_method_id: None,
    })
}

impl FxHistoryReader {
    pub(crate) async fn connect(
        context: &FxNativeContext,
        project_path: &str,
        signal: &CancellationToken,
    ) -> ExecutorResult<Self> {
        let (command, _) = context.probes.status(Some(signal)).await?;
        let transport = AcpTransport::new(AcpTransportOptions::default())
            .with_strict_frames()
            .with_shutdown(context.runtime.shutdown_scope());
        let spec = AcpSpawnSpec {
            proxy: launch_proxy(None, context.probes.config.proxy.as_ref(), signal).await?,
            command,
            args: acp_args(),
            cwd: project_path.to_owned(),
            env: child_environment(&Default::default()),
        };
        Self::from_client(Rc::new(AcpClient::new(transport, reader_options()?)))
            .initialize(&spec, signal)
            .await
    }

    async fn initialize(
        self,
        spec: &AcpSpawnSpec,
        signal: &CancellationToken,
    ) -> ExecutorResult<Self> {
        if let Err(error) = wait_unless_aborted(self.client.connect(spec), Some(signal)).await {
            let _ = wait_unless_aborted(self.client.close_confirmed(), Some(signal)).await;
            return Err(error);
        }
        Ok(self)
    }

    pub(crate) fn from_client(client: Rc<AcpClient>) -> Self {
        Self { client }
    }

    pub(crate) async fn read_and_close(
        self,
        session_id: &str,
        project_path: &str,
        spool: &mut FxHistorySpool,
        signal: &CancellationToken,
    ) -> ExecutorResult<()> {
        let result = self.read(session_id, project_path, spool, signal).await;
        let closed = wait_unless_aborted(self.client.close_confirmed(), Some(signal)).await;
        match (result, closed) {
            (Err(error), _) => Err(error),
            (Ok(()), Err(error)) if is_abort_error(error.as_ref()) => Err(error),
            (Ok(()), Err(error)) => Err(FxHistoryProblem::Interrupted(error.to_string()).into()),
            (Ok(()), Ok(())) => Ok(()),
        }
    }

    async fn read(
        &self,
        session_id: &str,
        project_path: &str,
        spool: &mut FxHistorySpool,
        signal: &CancellationToken,
    ) -> ExecutorResult<()> {
        verify_history_capability(&self.client)?;
        let notifications = Rc::new(RefCell::new(NewestCapture::default()));
        let subscription = self.client.on_rpc_message({
            let notifications = Rc::clone(&notifications);
            move |message| {
                if message.method() == Some("session/update") {
                    notifications.borrow_mut().push(message)?;
                }
                Ok(())
            }
        });
        let subscription = Cell::new(Some(subscription));
        let loaded = wait_unless_aborted(
            self.client.load_session_with_meta(
                &AcpLoadSessionParams {
                    cwd: project_path,
                    mcp_servers: None,
                    session_id,
                },
                &history_pages_meta(),
                AcpRequestOptions {
                    on_reply: Some(Rc::new(move |_| {
                        drop(subscription.take());
                        Ok(())
                    })),
                    ..Default::default()
                },
            ),
            Some(signal),
        )
        .await
        .map_err(load_problem);
        let captured = notifications.take();
        if let Some(problem) = captured.problem {
            return Err(problem.into());
        }
        let loaded = loaded?;
        let updates = captured
            .updates
            .into_iter()
            .map(|message| match message.into_params() {
                Some(Value::Object(params)) => Ok(params),
                _ => Err(FxHistoryProblem::Malformed("update")),
            })
            .collect::<Result<Vec<_>, _>>()?;
        let newest = decode_newest_page(updates, &loaded, session_id)
            .map_err(Into::<Box<dyn std::error::Error>>::into)?;
        if newest.damaged {
            return Err(FxHistoryProblem::Damaged("newest-page").into());
        }
        let mut cursor = newest.page.cursor;
        spool.append(newest.page).await?;
        while let Some(above) = cursor {
            let result = wait_unless_aborted(
                self.client.provider_request(
                    HISTORY_PAGE_METHOD,
                    json!({"sessionId": session_id, "cursor": above.to_value()}),
                ),
                Some(signal),
            )
            .await
            .map_err(page_problem)?;
            let page = decode_older_page(result, session_id, above)
                .map_err(Into::<Box<dyn std::error::Error>>::into)?;
            cursor = page.cursor;
            if !page.updates.is_empty() {
                spool.append(page).await?;
            }
        }
        Ok(())
    }
}

fn verify_history_capability(client: &AcpClient) -> ExecutorResult<()> {
    let initialized = client
        .initialize_result()
        .ok_or(FxHistoryProblem::Unsupported("initialization"))?;
    let protocol = initialized.get("protocolVersion").and_then(as_number);
    if !protocol.is_some_and(|version| is_safe_integer(version) && version == 1.0) {
        return Err(FxHistoryProblem::Unsupported("protocol").into());
    }
    let agent = initialized
        .get("agentInfo")
        .and_then(Value::as_object)
        .ok_or(FxHistoryProblem::Unsupported("agent"))?;
    if agent.get("name").and_then(Value::as_str) != Some("fx")
        || agent.get("title").and_then(Value::as_str) != Some("fx")
    {
        return Err(FxHistoryProblem::Unsupported("agent").into());
    }
    if agent.get("version").and_then(Value::as_str) != Some("0.0.20") {
        return Err(FxHistoryProblem::Unsupported("version").into());
    }
    let history_pages = initialized
        .get("agentCapabilities")
        .and_then(|capabilities| capabilities.get("_meta"))
        .and_then(|meta| meta.get("fx"))
        .and_then(|fx| fx.get("historyPages"))
        .and_then(Value::as_bool);
    if history_pages != Some(true) {
        return Err(FxHistoryProblem::Unsupported("history-pages").into());
    }
    Ok(())
}

impl Drop for FxHistoryReader {
    fn drop(&mut self) {
        self.client.close();
    }
}

#[derive(Default)]
struct NewestCapture {
    updates: Vec<AcpJsonRpcMessage>,
    bytes: usize,
    problem: Option<FxHistoryProblem>,
}

impl NewestCapture {
    fn push(&mut self, message: &AcpJsonRpcMessage) -> ExecutorResult<()> {
        if let Some(problem) = &self.problem {
            return Err(problem.clone().into());
        }
        if self.updates.len() >= MAX_NEWEST_NOTIFICATIONS {
            return Err(self.fail(FxHistoryProblem::Limit("newest-notifications")));
        }
        if !message.params().is_object() {
            return Err(self.fail(FxHistoryProblem::Malformed("update")));
        }
        let Some(total) = self
            .bytes
            .checked_add(message.frame_bytes())
            .filter(|total| *total <= MAX_PAGE_BYTES)
        else {
            return Err(self.fail(FxHistoryProblem::Limit("page-bytes")));
        };
        self.bytes = total;
        self.updates.push(message.clone());
        Ok(())
    }

    fn fail(&mut self, problem: FxHistoryProblem) -> Box<dyn std::error::Error> {
        let error = problem.clone().into();
        self.problem = Some(problem);
        error
    }
}

#[cfg(test)]
mod tests {
    use garcon_agents_acp::testing::{Deferred, FakeAcpControl, FakeAcpProcess};
    use garcon_interface::errors::AgentIntegrationError;
    use serde_json::{Map, Value};
    use tokio::{
        fs,
        sync::mpsc::{UnboundedReceiver, unbounded_channel},
        task::LocalSet,
    };

    use super::*;
    use crate::native::fixtures::{self, Storage};
    use crate::native::history::{FxHistoryCursor, tests::history_reason_of};

    const SESSION: &str = "synthetic-session";
    const PROJECT: &str = "/synthetic/project";

    fn client() -> (Rc<AcpClient>, FakeAcpControl, UnboundedReceiver<String>) {
        let (process, control) = FakeAcpProcess::create();
        let (sent, received) = unbounded_channel();
        control.on_write(move |line| {
            sent.send(line.to_owned()).unwrap();
            line.len()
        });
        let process = RefCell::new(Some(process));
        let transport = AcpTransport::new(AcpTransportOptions {
            spawn: Some(Rc::new(move |_| {
                process
                    .borrow_mut()
                    .take()
                    .ok_or_else(|| "already spawned".into())
            })),
            request_timeout_ms: Some(1_000.0),
        })
        .with_strict_frames();
        let client = Rc::new(AcpClient::new(transport, reader_options().unwrap()));
        (client, control, received)
    }

    async fn frame(received: &mut UnboundedReceiver<String>) -> Value {
        let line = tokio::time::timeout(std::time::Duration::from_secs(1), received.recv())
            .await
            .unwrap()
            .unwrap();
        garcon_js::json::from_str(&line).unwrap()
    }

    #[tokio::test]
    async fn dropping_initialization_retires_the_reader_process() {
        LocalSet::new()
            .run_until(async {
                let (client, control, mut received) = client();
                let reader = FxHistoryReader::from_client(client);
                let spec = AcpSpawnSpec::default();
                let signal = CancellationToken::new();
                let mut pending = Box::pin(reader.initialize(&spec, &signal));
                tokio::select! {
                    _ = &mut pending => panic!("unexpected handshake completion"),
                    request = frame(&mut received) => assert_eq!(request["method"], "initialize"),
                }
                assert!(control.kills().is_empty());
                drop(pending);
                assert_eq!(
                    control.kills(),
                    [garcon_agents_acp::transport::AcpSignal::Sigterm]
                );
            })
            .await;
    }

    fn initialization() -> Value {
        json!({
            "protocolVersion": 1,
            "agentInfo": {"name": "fx", "title": "fx", "version": "0.0.20"},
            "agentCapabilities": {
                "loadSession": true,
                "_meta": {"fx": {"historyPages": true}},
            },
            "authMethods": [],
        })
    }

    async fn initialize(
        client: &AcpClient,
        control: &FakeAcpControl,
        received: &mut UnboundedReceiver<String>,
        initialized: Value,
    ) {
        let spec = AcpSpawnSpec::default();
        let (connected, ()) = tokio::join!(client.connect(&spec), async {
            let request = frame(received).await;
            assert_eq!(request["method"], "initialize");
            assert_eq!(
                request["params"]["clientCapabilities"]["session"]["notices"],
                json!({})
            );
            control.write_stdout_line(
                &json!({"jsonrpc": "2.0", "id": request["id"], "result": initialized}),
            );
            let request = frame(received).await;
            assert_eq!(request["method"], "notifications/initialized");
        });
        connected.unwrap();
    }

    fn update(id: &str, text: &str) -> Map<String, Value> {
        fixtures::update(SESSION, "user_message_chunk", id, text)
    }

    fn marker() -> Map<String, Value> {
        json!({
            "sessionId": SESSION,
            "update": {"sessionUpdate": "session_info_update"},
            "_meta": {"fx": {"historyNewestEnd": true}},
        })
        .as_object()
        .cloned()
        .unwrap()
    }

    fn notify(control: &FakeAcpControl, params: Map<String, Value>) {
        control.write_stdout_line(&json!({
            "jsonrpc": "2.0",
            "method": "session/update",
            "params": params,
        }));
    }

    fn cursor() -> FxHistoryCursor {
        FxHistoryCursor {
            offset: 100,
            seq: 2,
            part: 0,
            end: 900,
            end_seq: 10,
        }
    }

    async fn initialized_reader() -> (FxHistoryReader, FakeAcpControl, UnboundedReceiver<String>) {
        let (client, control, mut received) = client();
        initialize(&client, &control, &mut received, initialization()).await;
        (FxHistoryReader::from_client(client), control, received)
    }

    async fn spool_with_sentinel() -> (tempfile::TempDir, std::path::PathBuf, FxHistorySpool) {
        let root = tempfile::tempdir().unwrap();
        let sentinel = root.path().join("existing-history");
        fs::write(&sentinel, b"preserved").await.unwrap();
        let storage = Storage(root.path().to_string_lossy().into_owned());
        let spool = FxHistorySpool::create(&storage, &Default::default())
            .await
            .unwrap();
        (root, sentinel, spool)
    }

    #[tokio::test]
    async fn capture_ends_at_the_load_reply_even_with_another_update_in_the_same_chunk() {
        LocalSet::new()
            .run_until(async {
                let (reader, control, mut received) = initialized_reader().await;
                let (_root, _sentinel, mut spool) = spool_with_sentinel().await;
                let signal = CancellationToken::new();
                let (result, ()) = tokio::join!(
                    reader.read_and_close(SESSION, PROJECT, &mut spool, &signal),
                    async {
                        let request = frame(&mut received).await;
                        notify(&control, update("before", "kept"));
                        notify(&control, marker());
                        let reply = json!({"jsonrpc":"2.0","id": request["id"],"result":{}});
                        let after =
                            json!({"jsonrpc":"2.0","method":"session/update","params":marker()});
                        control.write_stdout(format!("{reply}\n{after}\n").as_bytes());
                    }
                );
                result.unwrap();
                let page = spool.read_oldest(SESSION).await.unwrap().unwrap();
                assert_eq!(page.updates, [update("before", "kept")]);
                spool.close().await.unwrap();
            })
            .await;
    }

    #[tokio::test]
    async fn cancellation_while_confirming_reader_exit_remains_an_abort() {
        LocalSet::new()
            .run_until(async {
                let (reader, control, mut received) = initialized_reader().await;
                let (_root, _sentinel, mut spool) = spool_with_sentinel().await;
                let signal = CancellationToken::new();
                let exited = Deferred::new();
                control.exit_after_kill(&exited);
                let (result, ()) = tokio::join!(
                    reader.read_and_close(SESSION, PROJECT, &mut spool, &signal),
                    async {
                        let request = frame(&mut received).await;
                        notify(&control, marker());
                        control.write_stdout_line(
                            &json!({"jsonrpc":"2.0","id":request["id"],"result":{}}),
                        );
                        tokio::time::timeout(std::time::Duration::from_secs(2), async {
                            while control.kills().is_empty() {
                                tokio::task::yield_now().await;
                            }
                        })
                        .await
                        .unwrap();
                        signal.cancel();
                    }
                );
                exited.resolve(());
                assert!(is_abort_error(result.unwrap_err().as_ref()));
                spool.close().await.unwrap();
            })
            .await;
    }

    #[tokio::test]
    async fn real_acp_client_reads_and_spools_every_page_oldest_first() {
        LocalSet::new()
            .run_until(async {
                let (reader, control, mut received) = initialized_reader().await;
                let (_root, sentinel, mut spool) = spool_with_sentinel().await;
                let signal = CancellationToken::new();
                let (result, ()) = tokio::join!(
                    reader.read_and_close(SESSION, PROJECT, &mut spool, &signal),
                    async {
                        let request = frame(&mut received).await;
                        assert_eq!(request["method"], "session/load");
                        assert_eq!(request["params"]["sessionId"], SESSION);
                        assert_eq!(
                            request["params"]["_meta"],
                            json!({"fx": {"historyPages": true}})
                        );
                        let mut notice = update("notice", "converting");
                        notice["update"]["sessionUpdate"] = "notice".into();
                        notify(&control, notice);
                        notify(&control, update("new", "newest"));
                        notify(&control, marker());
                        control.write_stdout_line(&json!({
                            "jsonrpc": "2.0",
                            "id": request["id"],
                            "result": {"_meta": {"fx": {"historyCursor": cursor().to_value()}}},
                        }));
                        let request = frame(&mut received).await;
                        assert_eq!(request["method"], HISTORY_PAGE_METHOD);
                        assert_eq!(
                            request["params"],
                            json!({"sessionId": SESSION, "cursor": cursor().to_value()})
                        );
                        control.write_stdout_line(&json!({
                        "jsonrpc": "2.0",
                        "id": request["id"],
                        "result": {
                            "updates": [update("old", "oldest")],
                            "cursor": FxHistoryCursor { offset: 50, seq: 1, ..cursor() }.to_value(),
                            "damaged": false,
                            "continues": false,
                        },
                    }));
                        let request = frame(&mut received).await;
                        assert_eq!(request["method"], HISTORY_PAGE_METHOD);
                        control.write_stdout_line(&json!({
                            "jsonrpc": "2.0",
                            "id": request["id"],
                            "result": {
                                "updates": [],
                                "cursor": Value::Null,
                                "damaged": false,
                                "continues": false,
                            },
                        }));
                    }
                );
                result.unwrap();
                assert_eq!(spool.page_count(), 2);
                let oldest = spool.read_oldest(SESSION).await.unwrap().unwrap();
                assert_eq!(oldest.updates[0]["update"]["messageId"], "old");
                let newest = spool.read_oldest(SESSION).await.unwrap().unwrap();
                assert_eq!(newest.updates[0]["update"]["messageId"], "new");
                spool.close().await.unwrap();
                assert_eq!(fs::read(&sentinel).await.unwrap(), b"preserved");
                assert!(received.try_recv().is_err());
            })
            .await;
    }

    #[tokio::test]
    async fn external_busy_preserves_the_owner_and_existing_history_and_yields_no_pages() {
        LocalSet::new()
            .run_until(async {
                let (reader, control, mut received) = initialized_reader().await;
                let (_external_process, external) = FakeAcpProcess::create();
                let (_root, sentinel, mut spool) = spool_with_sentinel().await;
                let signal = CancellationToken::new();
                let (result, ()) = tokio::join!(
                    reader.read_and_close(SESSION, PROJECT, &mut spool, &signal),
                    async {
                        let request = frame(&mut received).await;
                        assert_eq!(request["method"], "session/load");
                        control.write_stdout_line(&json!({
                            "jsonrpc": "2.0",
                            "id": request["id"],
                            "error": {
                                "code": -32603,
                                "message": "Session is busy",
                                "data": {"_meta": {"fx": {"holderPid": 4242}}},
                            },
                        }));
                    }
                );
                let error = result.unwrap_err();
                let typed = error.downcast_ref::<AgentIntegrationError>().unwrap();
                assert_eq!(
                    typed.code,
                    garcon_interface::errors::AgentIntegrationErrorCode::SESSION_BUSY
                );
                assert!(typed.retryable);
                assert_eq!(history_reason_of(error.as_ref()), Some("busy"));
                assert_eq!(spool.page_count(), 0);
                assert!(external.kills().is_empty());
                assert_eq!(fs::read(&sentinel).await.unwrap(), b"preserved");
                assert!(received.try_recv().is_err());
                spool.close().await.unwrap();
                assert_eq!(fs::read(&sentinel).await.unwrap(), b"preserved");
            })
            .await;
    }

    #[tokio::test]
    async fn malformed_newest_metadata_yields_no_import_and_preserves_existing_history() {
        LocalSet::new()
            .run_until(async {
                let (reader, control, mut received) = initialized_reader().await;
                let (_root, sentinel, mut spool) = spool_with_sentinel().await;
                let signal = CancellationToken::new();
                let (result, ()) = tokio::join!(
                    reader.read_and_close(SESSION, PROJECT, &mut spool, &signal),
                    async {
                        let request = frame(&mut received).await;
                        assert_eq!(request["method"], "session/load");
                        notify(&control, update("new", "newest"));
                        notify(&control, marker());
                        control.write_stdout_line(&json!({
                            "jsonrpc": "2.0",
                            "id": request["id"],
                            "result": {"_meta": []},
                        }));
                    }
                );
                let error = result.unwrap_err();
                assert_eq!(history_reason_of(error.as_ref()), Some("invalid-page"));
                assert_eq!(spool.page_count(), 0);
                spool.close().await.unwrap();
                assert_eq!(fs::read(&sentinel).await.unwrap(), b"preserved");
            })
            .await;
    }

    #[tokio::test]
    async fn a_corrupt_frame_mixed_with_valid_history_yields_no_import_and_preserves_existing_history()
     {
        LocalSet::new()
            .run_until(async {
                let (reader, control, mut received) = initialized_reader().await;
                let (_root, sentinel, mut spool) = spool_with_sentinel().await;
                let signal = CancellationToken::new();
                let (result, ()) = tokio::join!(
                    reader.read_and_close(SESSION, PROJECT, &mut spool, &signal),
                    async {
                        let request = frame(&mut received).await;
                        assert_eq!(request["method"], "session/load");
                        notify(&control, update("new", "newest"));
                        control.write_stdout(b"{definitely-not-json}\n");
                        notify(&control, marker());
                        control.write_stdout_line(&json!({
                            "jsonrpc": "2.0",
                            "id": request["id"],
                            "result": {"_meta": {"fx": {}}},
                        }));
                    }
                );
                let error = result.unwrap_err();
                assert!(error.to_string().contains("invalid JSON"), "{error}");
                assert_eq!(spool.page_count(), 0);
                spool.close().await.unwrap();
                assert_eq!(fs::read(&sentinel).await.unwrap(), b"preserved");
            })
            .await;
    }

    #[tokio::test]
    async fn malformed_capture_params_keep_their_typed_history_failure_and_yield_no_pages() {
        LocalSet::new()
            .run_until(async {
                let (reader, control, mut received) = initialized_reader().await;
                let (_root, sentinel, mut spool) = spool_with_sentinel().await;
                let signal = CancellationToken::new();
                let (result, ()) = tokio::join!(
                    reader.read_and_close(SESSION, PROJECT, &mut spool, &signal),
                    async {
                        let request = frame(&mut received).await;
                        assert_eq!(request["method"], "session/load");
                        notify(&control, update("new", "newest"));
                        control.write_stdout_line(&json!({
                            "jsonrpc": "2.0",
                            "method": "session/update",
                            "params": [],
                        }));
                        notify(&control, marker());
                        control.write_stdout_line(&json!({
                            "jsonrpc": "2.0",
                            "id": request["id"],
                            "result": {"_meta": {"fx": {}}},
                        }));
                    }
                );
                let error = result.unwrap_err();
                let typed = error.downcast_ref::<AgentIntegrationError>().unwrap();
                assert_eq!(
                    typed.code,
                    garcon_interface::errors::AgentIntegrationErrorCode::TRANSCRIPT_UNAVAILABLE
                );
                assert_eq!(history_reason_of(error.as_ref()), Some("invalid-page"));
                assert_eq!(spool.page_count(), 0);
                spool.close().await.unwrap();
                assert_eq!(fs::read(&sentinel).await.unwrap(), b"preserved");
            })
            .await;
    }

    #[tokio::test]
    async fn refuses_a_wrong_agent_version_or_missing_page_capability_before_load() {
        LocalSet::new()
            .run_until(async {
                let mut wrong_agent = initialization();
                wrong_agent["agentInfo"]["name"] = "other".into();
                let mut wrong_version = initialization();
                wrong_version["agentInfo"]["version"] = "0.0.21".into();
                let mut no_pages = initialization();
                no_pages["agentCapabilities"]["_meta"]["fx"]["historyPages"] = Value::Bool(false);
                let mut no_page_field = initialization();
                no_page_field["agentCapabilities"]["_meta"]["fx"]
                    .as_object_mut()
                    .unwrap()
                    .remove("historyPages");
                for initialized in [wrong_agent, wrong_version, no_pages, no_page_field] {
                    let (client, control, mut received) = client();
                    initialize(&client, &control, &mut received, initialized).await;
                    let root = tempfile::tempdir().unwrap();
                    let storage = Storage(root.path().to_string_lossy().into_owned());
                    let mut spool = FxHistorySpool::create(&storage, &Default::default())
                        .await
                        .unwrap();
                    let signal = CancellationToken::new();
                    let reader = FxHistoryReader::from_client(client);
                    let error = reader
                        .read_and_close(SESSION, PROJECT, &mut spool, &signal)
                        .await
                        .unwrap_err();
                    assert_eq!(
                        history_reason_of(error.as_ref()),
                        Some("paging-unsupported")
                    );
                    assert_eq!(spool.page_count(), 0);
                    assert!(received.try_recv().is_err());
                    spool.close().await.unwrap();
                }
            })
            .await;
    }
}
