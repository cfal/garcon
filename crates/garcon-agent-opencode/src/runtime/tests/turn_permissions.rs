use super::{
    abort::{completion, response},
    *,
};
use crate::permissions::map_permission_mode;

const SESSION: &str = "existing";

fn resume(
    runtime: &Rc<OpenCodeRuntime>,
    mode: PermissionMode,
) -> tokio::task::JoinHandle<ExecutorResult<()>> {
    let runtime = runtime.clone();
    let mut start = request(|_| {});
    start.execution.permission_mode = mode;
    spawn_local(async move {
        runtime
            .run_turn(OpenCodeResumeRequest {
                agent_session_id: SESSION.to_owned(),
                start,
            })
            .await
    })
}

fn session(rules: Value) -> Value {
    json!({"id":SESSION,"permission":rules})
}

async fn read_rules(endpoint: &mut ScriptedEndpoint, rules: Value) {
    endpoint
        .request(OpenCodeRequest::SessionGet)
        .await
        .success(session(rules));
}

async fn default_update(endpoint: &mut ScriptedEndpoint) -> ObservedRequest {
    endpoint
        .request(OpenCodeRequest::ConfigGet)
        .await
        .success(json!({}));
    endpoint
        .request(OpenCodeRequest::AgentList)
        .await
        .success(test_agents());
    endpoint.request(OpenCodeRequest::SessionUpdate).await
}

#[tokio::test(start_paused = true)]
async fn stop_drains_the_permission_write_before_another_turn_can_dispatch() -> ExecutorResult<()> {
    LocalSet::new()
        .run_until(async {
            let mut endpoint = ScriptedEndpoint::new();
            let runtime = runtime(&[&endpoint.instance]);
            let first = resume(&runtime, PermissionMode::BypassPermissions);
            read_rules(&mut endpoint, json!([])).await;
            let held = endpoint.request(OpenCodeRequest::SessionUpdate).await;
            let bypass = held.parameters["permission"].clone();
            let stop = runtime.abort(SESSION);
            endpoint
                .request(OpenCodeRequest::SessionAbort)
                .await
                .success(json!(true));
            assert!(stop.await);
            let next = resume(&runtime, PermissionMode::Default);
            tokio::task::yield_now().await;
            assert!(endpoint.requests.try_recv().is_err());
            held.success(session(bypass.clone()));
            assert!(first.await?.is_err());
            read_rules(&mut endpoint, bypass).await;
            let update = default_update(&mut endpoint).await;
            let rules = update.parameters["permission"].clone();
            assert_eq!(rules[2]["action"], "ask");
            update.success(session(rules));
            endpoint
                .request(OpenCodeRequest::SessionPrompt)
                .await
                .success(response(&completion("reply", "input", None)));
            next.await??;
            assert!(endpoint.requests.try_recv().is_err());
            runtime.shutdown().await;
            Ok(())
        })
        .await
}

#[tokio::test(start_paused = true)]
async fn unconfirmed_updates_never_dispatch_or_cache_the_mode() -> ExecutorResult<()> {
    LocalSet::new()
        .run_until(async {
            let mut endpoint = ScriptedEndpoint::new();
            let runtime = runtime(&[&endpoint.instance]);
            for (index, reply) in [
                json!({}),
                session(json!([])),
                json!({"id":"other","permission":map_permission_mode("bypassPermissions")}),
            ]
            .into_iter()
            .enumerate()
            {
                let turn = resume(&runtime, PermissionMode::BypassPermissions);
                if index > 0 {
                    endpoint
                        .request(OpenCodeRequest::SessionAbort)
                        .await
                        .success(json!(true));
                }
                read_rules(&mut endpoint, json!([])).await;
                endpoint
                    .request(OpenCodeRequest::SessionUpdate)
                    .await
                    .success(reply);
                assert!(turn.await?.is_err());
                assert!(endpoint.requests.try_recv().is_err());
            }
            runtime.shutdown().await;
            Ok(())
        })
        .await
}

#[tokio::test(start_paused = true)]
async fn failed_permission_reads_prevent_prompts() -> ExecutorResult<()> {
    LocalSet::new()
        .run_until(async {
            for operation in [
                OpenCodeRequest::SessionGet,
                OpenCodeRequest::ConfigGet,
                OpenCodeRequest::AgentList,
            ] {
                let instance = InstanceFixture::new(true);
                let runtime = runtime(&[&instance]);
                instance
                    .client
                    .answer(operation, Answer::Reject("read failed".to_owned()));
                instance
                    .client
                    .prompt
                    .replace(Some(response(&completion("reply", "input", None))));
                assert!(resume(&runtime, PermissionMode::Default).await?.is_err());
                assert_eq!(
                    abort::called(&[&instance.client], OpenCodeRequest::SessionPrompt),
                    0
                );
                runtime.shutdown().await;
            }
            Ok(())
        })
        .await
}

#[tokio::test(start_paused = true)]
async fn reuses_fresh_and_restored_rules_after_instance_retirement() -> ExecutorResult<()> {
    LocalSet::new()
        .run_until(async {
            let mut first = ScriptedEndpoint::new();
            let mut second = ScriptedEndpoint::new();
            let runtime = runtime(&[&first.instance, &second.instance]);
            let initial = resume(&runtime, PermissionMode::Default);
            read_rules(&mut first, json!(map_permission_mode("default"))).await;
            first
                .request(OpenCodeRequest::SessionPrompt)
                .await
                .success(response(&completion("one", "input", None)));
            initial.await??;
            let change = resume(&runtime, PermissionMode::ManualBypass);
            first
                .request(OpenCodeRequest::SessionPrompt)
                .await
                .success(response(&completion("two", "second", None)));
            change.await??;
            let _retired = first.exit(&runtime).await;
            let next = resume(&runtime, PermissionMode::Default);
            let mut rules = vec![test_agents()[0]["permission"][0].clone()];
            rules.extend(map_permission_mode("default").into_iter().map(|r| json!(r)));
            read_rules(&mut second, json!(rules)).await;
            second
                .request(OpenCodeRequest::ConfigGet)
                .await
                .success(json!({}));
            second
                .request(OpenCodeRequest::AgentList)
                .await
                .success(test_agents());
            second
                .request(OpenCodeRequest::SessionPrompt)
                .await
                .success(response(&completion("three", "third", None)));
            next.await??;
            runtime.shutdown().await;
            Ok(())
        })
        .await
}

#[tokio::test(start_paused = true)]
async fn start_and_unchanged_resume_need_no_permission_requests_until_relocation()
-> ExecutorResult<()> {
    LocalSet::new()
        .run_until(async {
            let instance = InstanceFixture::new(true);
            let runtime = runtime(&[&instance]);
            instance
                .client
                .prompt
                .replace(Some(response(&completion("first", "input", None))));
            let id = runtime.start_session(request(|_| {})).await?;
            abort::wait_for(|| !runtime.is_running(&id)).await;
            instance
                .client
                .prompt
                .replace(Some(response(&completion("next", "second", None))));
            runtime
                .run_turn(OpenCodeResumeRequest {
                    agent_session_id: id.clone(),
                    start: request(|_| {}),
                })
                .await?;
            for operation in [OpenCodeRequest::SessionGet, OpenCodeRequest::SessionUpdate] {
                assert_eq!(abort::called(&[&instance.client], operation), 0);
            }
            let resident = runtime
                .session(&id)
                .ok_or_else(|| error("Error", "missing resident session"))?;
            assert!(resident.borrow().installed_permissions.is_some());
            crate::turn_events::relocate_open_code_session(&resident, "/other", 1.0);
            assert!(resident.borrow().installed_permissions.is_none());
            runtime.shutdown().await;
            Ok(())
        })
        .await
}

#[tokio::test(start_paused = true)]
async fn a_timed_out_update_remains_pending_until_the_request_settles() -> ExecutorResult<()> {
    LocalSet::new()
        .run_until(async {
            let mut endpoint = ScriptedEndpoint::new();
            let runtime = runtime_with_options(
                &[&endpoint.instance],
                OpenCodeRuntimeOptions {
                    request_timeout: Some(Duration::from_millis(10)),
                    ..Default::default()
                },
            );
            let turn = resume(&runtime, PermissionMode::BypassPermissions);
            read_rules(&mut endpoint, json!([])).await;
            let held = endpoint.request(OpenCodeRequest::SessionUpdate).await;
            tokio::time::advance(Duration::from_millis(20)).await;
            assert!(
                turn.await?
                    .is_err_and(|failure| failure.to_string().contains("timed out"))
            );
            assert!(!held.signal.aborted());
            let resident = runtime
                .session(SESSION)
                .ok_or_else(|| error("Error", "missing session"))?;
            assert!(resident.borrow().installed_permissions.is_none());
            assert!(
                runtime
                    .state
                    .borrow()
                    .permission_writes
                    .contains_key(SESSION)
            );
            held.success(session(json!(map_permission_mode("bypassPermissions"))));
            abort::wait_for(|| {
                !runtime
                    .state
                    .borrow()
                    .permission_writes
                    .contains_key(SESSION)
            })
            .await;
            assert!(resident.borrow().installed_permissions.is_none());
            assert!(endpoint.requests.try_recv().is_err());
            runtime.shutdown().await;
            Ok(())
        })
        .await
}

#[tokio::test(start_paused = true)]
async fn creation_requires_confirmed_rules_before_prompt_delivery() -> ExecutorResult<()> {
    LocalSet::new()
        .run_until(async {
            for data in [
                json!({"id":SESSION}),
                session(json!(map_permission_mode("bypassPermissions"))),
            ] {
                let instance = InstanceFixture::new(true);
                let runtime = runtime(&[&instance]);
                let (send, receive) = oneshot::channel();
                instance.client.create.replace(Some(receive));
                assert!(send.send(data).is_ok());
                assert!(runtime.start_session(request(|_| {})).await.is_err());
                assert_eq!(
                    abort::called(&[&instance.client], OpenCodeRequest::SessionPrompt),
                    0
                );
                assert_eq!(
                    abort::called(&[&instance.client], OpenCodeRequest::SessionDelete),
                    1
                );
                runtime.shutdown().await;
            }
            Ok(())
        })
        .await
}

#[tokio::test(start_paused = true)]
async fn accept_edits_can_switch_to_manual_bypass_but_not_default() -> ExecutorResult<()> {
    LocalSet::new()
        .run_until(async {
            let instance = InstanceFixture::new(true);
            let runtime = runtime(&[&instance]);
            let mut start = request(|_| {});
            start.execution.permission_mode = PermissionMode::AcceptEdits;
            let id = runtime.start_session(start).await?;
            runtime.validate_permission_mode(&id, PermissionMode::ManualBypass)?;
            assert!(
                runtime
                    .validate_permission_mode(&id, PermissionMode::Default)
                    .is_err()
            );
            runtime.shutdown().await;
            Ok(())
        })
        .await
}

async fn read_permission_patch(
    stream: tokio::net::TcpStream,
) -> ExecutorResult<(tokio::net::TcpStream, Value)> {
    use tokio::io::{AsyncBufReadExt, AsyncReadExt, BufReader};
    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    reader.read_line(&mut line).await?;
    assert!(line.starts_with("PATCH /session/existing"));
    let mut length = 0;
    loop {
        line.clear();
        assert_ne!(reader.read_line(&mut line).await?, 0);
        if line == "\r\n" {
            break;
        }
        if let Some(raw) = line.to_ascii_lowercase().strip_prefix("content-length:") {
            length = raw.trim().parse::<usize>()?;
        }
    }
    let mut body = vec![0; length];
    reader.read_exact(&mut body).await?;
    let sent: Value = garcon_js::json::from_slice(&body)?;
    Ok((reader.into_inner(), sent))
}

#[tokio::test]
async fn a_delayed_sdk_write_outlives_both_turn_timeouts_while_a_peer_is_running()
-> ExecutorResult<()> {
    use garcon_interface::errors::AgentIntegrationError;
    use tokio::io::AsyncWriteExt;
    LocalSet::new().run_until(async {
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await?;
        let instance = InstanceFixture::new(true);
        let runtime = runtime_with_options(&[&instance], OpenCodeRuntimeOptions {
            request_timeout: Some(Duration::from_millis(500)),
            sse_heartbeat_timeout: Some(Duration::from_secs(30)),
            ..Default::default()
        });
        let peer = runtime.start_session(request(|_| {})).await?;
        instance.client.update_sdk.set(Some(OpenCodeSdkClient::new(&format!("http://{}",listener.local_addr()?))));
        let first = resume(&runtime, PermissionMode::BypassPermissions);
        let (stream, _) = tokio::time::timeout(Duration::from_secs(3),listener.accept()).await??;
        let (mut stream, sent) = read_permission_patch(stream).await?;
        assert_eq!(sent["permission"], json!(map_permission_mode("bypassPermissions")));
        assert!(first.await?.is_err_and(|e| e.to_string().contains("timed out")));
        let before = instance.client.calls.borrow().len();
        let second = resume(&runtime, PermissionMode::Default);
        let outcome = tokio::time::timeout(Duration::from_secs(2),second).await??;
        assert!(outcome.is_err_and(|e| e.downcast_ref::<AgentIntegrationError>().is_some_and(|e| e.retryable)));
        assert_eq!(instance.client.calls.borrow().len(), before);
        assert!(runtime.is_running(&peer));
        assert!(stream.try_read(&mut [0]).is_err_and(|e| e.kind()==std::io::ErrorKind::WouldBlock));
        let answer = session(sent["permission"].clone()).to_string();
        let headers = format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",answer.len());
        stream.write_all(headers.as_bytes()).await?;
        stream.write_all(answer.as_bytes()).await?;
        instance.client.prompt.replace(Some(response(&completion("reply","input",None))));
        resume(&runtime, PermissionMode::Default).await??;
        assert_eq!(abort::called(&[&instance.client], OpenCodeRequest::SessionUpdate),2);
        runtime.shutdown().await;
        Ok(())
    }).await
}

#[tokio::test(start_paused = true)]
async fn dropping_a_turn_leaves_its_write_fenced_but_does_not_pin_the_server_forever()
-> ExecutorResult<()> {
    LocalSet::new()
        .run_until(async {
            let mut endpoint = ScriptedEndpoint::new();
            let runtime = runtime_with_options(
                &[&endpoint.instance],
                OpenCodeRuntimeOptions {
                    request_timeout: Some(Duration::from_millis(100)),
                    ..Default::default()
                },
            );
            let first = resume(&runtime, PermissionMode::BypassPermissions);
            read_rules(&mut endpoint, json!([])).await;
            let held = endpoint.request(OpenCodeRequest::SessionUpdate).await;
            first.abort();
            assert!(first.await.is_err_and(|failure| failure.is_cancelled()));
            assert!(!runtime.is_running(SESSION));
            assert!(!runtime.idle.close_instance_if_idle());
            tokio::time::advance(Duration::from_millis(110)).await;
            assert!(!held.signal.aborted());
            assert!(runtime.idle.close_instance_if_idle());
            assert_eq!(endpoint.instance.closed.get(), 1);
            let _retired = endpoint.exit(&runtime).await;
            runtime.shutdown().await;
            Ok(())
        })
        .await
}

#[tokio::test(start_paused = true)]
async fn releasing_a_session_preserves_its_fence_until_idle_retirement() -> ExecutorResult<()> {
    LocalSet::new()
        .run_until(async {
            let mut endpoint = ScriptedEndpoint::new();
            let idle = idle_retirement::IdleRuntime::start_instances(
                &[&endpoint.instance],
                Some(30_000),
                100,
            );
            let first = resume(&idle.runtime, PermissionMode::BypassPermissions);
            read_rules(&mut endpoint, json!([])).await;
            let held = endpoint.request(OpenCodeRequest::SessionUpdate).await;
            first.abort();
            assert!(first.await.is_err_and(|failure| failure.is_cancelled()));
            tokio::time::timeout(
                Duration::from_millis(20),
                idle.runtime.release_session("chat", Some(SESSION)),
            )
            .await??;
            assert!(idle.runtime.session(SESSION).is_none());
            assert!(!idle.runtime.idle.close_instance_if_idle());
            idle.check_at(100).await;
            assert_eq!(endpoint.instance.closed.get(), 0);
            tokio::time::advance(Duration::from_millis(1000)).await;
            idle.check_at(1200).await;
            assert_eq!(endpoint.instance.closed.get(), 1);
            assert!(!held.signal.aborted());
            assert!(
                idle.runtime
                    .state
                    .borrow()
                    .permission_writes
                    .contains_key(SESSION)
            );
            let _retired = endpoint.exit(&idle.runtime).await;
            abort::wait_for(|| idle.runtime.state.borrow().permission_writes.is_empty()).await;
            idle.runtime.shutdown().await;
            Ok(())
        })
        .await
}

#[tokio::test(start_paused = true)]
async fn one_shot_deletes_an_unconfirmed_session_without_prompting() -> ExecutorResult<()> {
    LocalSet::new()
        .run_until(async {
            let instance = InstanceFixture::new(true);
            let runtime = runtime(&[&instance]);
            let (send, receive) = oneshot::channel();
            instance.client.create.replace(Some(receive));
            assert!(send.send(json!({"id":SESSION})).is_ok());
            let result = runtime
                .run_single_query(crate::runtime::single_query::OpenCodeSingleQueryRequest {
                    prompt: "query".to_owned(),
                    project_path: "/query".to_owned(),
                    model: "provider/model".to_owned(),
                    permission_mode: "default".to_owned(),
                    thinking_mode: garcon_contract::chat_modes::ThinkingMode::None,
                    timeout_ms: None,
                    signal: AbortSignal::new(),
                })
                .await;
            assert!(result.is_err());
            assert_eq!(
                abort::called(&[&instance.client], OpenCodeRequest::SessionPrompt),
                0
            );
            assert_eq!(
                abort::called(&[&instance.client], OpenCodeRequest::SessionDelete),
                1
            );
            runtime.shutdown().await;
            Ok(())
        })
        .await
}

#[tokio::test(start_paused = true)]
async fn a_retry_allows_retirement_and_waits_for_the_old_server_to_exit() -> ExecutorResult<()> {
    LocalSet::new()
        .run_until(async {
            let mut first = ScriptedEndpoint::new();
            let mut second = ScriptedEndpoint::new();
            let idle = idle_retirement::IdleRuntime::start_instances(
                &[&first.instance, &second.instance],
                Some(30_000),
                100,
            );
            let runtime = &idle.runtime;
            let attempt = resume(runtime, PermissionMode::BypassPermissions);
            read_rules(&mut first, json!([])).await;
            let _held = first.request(OpenCodeRequest::SessionUpdate).await;
            attempt.abort();
            assert!(attempt.await.is_err_and(|failure| failure.is_cancelled()));
            tokio::time::advance(Duration::from_millis(930)).await;
            assert_eq!(first.instance.closed.get(), 0);
            let retry = resume(runtime, PermissionMode::Default);
            tokio::task::yield_now().await;
            idle.check_at(1030).await;
            assert!(!retry.is_finished());
            assert_eq!(first.instance.closed.get(), 1);
            runtime.get_client().await?;
            idle.check_at(1200).await;
            assert_eq!(second.instance.closed.get(), 0);
            assert!(second.requests.try_recv().is_err());
            let _retired = first.exit(runtime).await;
            read_rules(&mut second, json!(map_permission_mode("default"))).await;
            second
                .request(OpenCodeRequest::SessionPrompt)
                .await
                .success(response(&completion("reply", "input", None)));
            retry.await??;
            runtime.shutdown().await;
            Ok(())
        })
        .await
}

#[tokio::test(start_paused = true)]
async fn an_old_write_neither_pins_nor_retires_a_replacement() -> ExecutorResult<()> {
    use crate::idle_lifecycle::OpenCodeIdleLifecycleHost;
    LocalSet::new()
        .run_until(async {
            let mut first = ScriptedEndpoint::new();
            let second = ScriptedEndpoint::new();
            let runtime = runtime(&[&first.instance, &second.instance]);
            let attempt = resume(&runtime, PermissionMode::BypassPermissions);
            read_rules(&mut first, json!([])).await;
            let _held = first.request(OpenCodeRequest::SessionUpdate).await;
            attempt.abort();
            assert!(attempt.await.is_err_and(|error| error.is_cancelled()));
            runtime.close_instance();
            runtime.get_client().await?;
            assert!(!runtime.has_pending_work());
            tokio::time::advance(Duration::from_millis(1100)).await;
            assert!(!runtime.has_overdue_permission_write());
            assert!(
                runtime
                    .state
                    .borrow()
                    .permission_writes
                    .contains_key(SESSION)
            );
            let _retired = first.exit(&runtime).await;
            runtime.shutdown().await;
            Ok(())
        })
        .await
}

#[tokio::test(start_paused = true)]
async fn a_lost_reply_immediately_allows_retirement_but_keeps_the_session_fenced()
-> ExecutorResult<()> {
    use crate::idle_lifecycle::OpenCodeIdleLifecycleHost;
    LocalSet::new()
        .run_until(async {
            let mut endpoint = ScriptedEndpoint::new();
            let runtime = runtime(&[&endpoint.instance]);
            let turn = resume(&runtime, PermissionMode::BypassPermissions);
            read_rules(&mut endpoint, json!([])).await;
            endpoint
                .request(OpenCodeRequest::SessionUpdate)
                .await
                .settle(Ok(OpenCodeSdkResult::thrown(
                    json!({"message":"connection lost"}),
                )));
            assert!(turn.await?.is_err());
            assert!(runtime.has_overdue_permission_write());
            assert!(runtime.idle.close_instance_if_idle());
            assert!(
                runtime
                    .state
                    .borrow()
                    .permission_writes
                    .contains_key(SESSION)
            );
            let _retired = endpoint.exit(&runtime).await;
            runtime.shutdown().await;
            Ok(())
        })
        .await
}

#[tokio::test]
async fn invalid_json_in_a_complete_reply_ends_the_write_without_confirming_it()
-> ExecutorResult<()> {
    LocalSet::new()
        .run_until(async {
            let instance = InstanceFixture::new(true);
            let runtime = runtime(&[&instance]);
            let (sdk, received) =
                crate::sdk_client::tests::serve_once("200 OK", Some("application/json"), "{").await;
            instance.client.update_sdk.set(Some(sdk));
            assert!(
                resume(&runtime, PermissionMode::BypassPermissions)
                    .await?
                    .is_err()
            );
            assert!(received.await?.starts_with("PATCH "));
            assert!(runtime.state.borrow().permission_writes.is_empty());
            assert_eq!(
                abort::called(&[&instance.client], OpenCodeRequest::SessionPrompt),
                0
            );
            instance
                .client
                .prompt
                .replace(Some(response(&completion("reply", "input", None))));
            resume(&runtime, PermissionMode::Default).await??;
            assert_eq!(
                abort::called(&[&instance.client], OpenCodeRequest::SessionGet),
                2
            );
            runtime.shutdown().await;
            Ok(())
        })
        .await
}

#[tokio::test(start_paused = true)]
async fn a_write_started_during_model_discovery_blocks_the_earlier_admission() -> ExecutorResult<()>
{
    LocalSet::new()
        .run_until(async {
            let mut endpoint = ScriptedEndpoint::new();
            let runtime = runtime(&[&endpoint.instance]);
            let earlier = spawn_local({
                let runtime = runtime.clone();
                async move {
                    let mut start = request(|_| {});
                    start.execution.model = Some("provider/model".to_owned());
                    start.execution.thinking_mode =
                        Some(garcon_contract::chat_modes::ThinkingMode::High);
                    runtime
                        .run_turn(OpenCodeResumeRequest {
                            agent_session_id: SESSION.to_owned(),
                            start,
                        })
                        .await
                }
            });
            let discovery = endpoint.request(OpenCodeRequest::ProviderList).await;
            let later = resume(&runtime, PermissionMode::BypassPermissions);
            read_rules(&mut endpoint, json!([])).await;
            let _held = endpoint.request(OpenCodeRequest::SessionUpdate).await;
            runtime.release_session("chat", Some(SESSION)).await?;
            discovery.success(json!({"connected":[],"all":[]}));
            assert!(earlier.await?.is_err());
            assert!(endpoint.requests.try_recv().is_err());
            let _retired = endpoint.exit(&runtime).await;
            assert!(later.await?.is_err());
            runtime.shutdown().await;
            Ok(())
        })
        .await
}
