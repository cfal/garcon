use tokio::time::advance;

use super::*;

const STREAM_ENDED: &str = "OpenCode event stream ended";
const PROCESS_EXITED: &str = "OpenCode server process terminated unexpectedly (code 17)";

fn next_subscription(instance: &InstanceFixture) -> oneshot::Receiver<()> {
    let (send, receive) = oneshot::channel();
    assert!(
        instance
            .client
            .next_subscription
            .replace(Some(send))
            .is_none()
    );
    receive
}

#[tokio::test(start_paused = true)]
async fn does_not_leave_a_rejected_turn_waiter_unhandled_while_prompt_submission_is_pending() {
    LocalSet::new()
        .run_until(async {
            let mut instance = InstanceFixture::new(true);
            let runtime = runtime(&[&instance]);
            let provider = stream_for(&instance);
            connect(&provider);
            let prompt = HeldReply::install(&instance.client.prompt_reply);
            let published = Published::default();
            let outcome = published.resume(&runtime, "run-a");
            next_prompt(&mut instance).await;

            drop(provider);
            assert_eq!(
                outcome.await.unwrap().unwrap_err().to_string(),
                STREAM_ENDED
            );
            published.assert_terminal("run-a", Some(STREAM_ENDED));
            prompt
                .send(Err(error(
                    "Error",
                    "prompt submit failed after stream loss",
                )))
                .await;
            published.assert_terminal("run-a", Some(STREAM_ENDED));
            runtime.shutdown().await;
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn cancels_an_older_reconnect_timer_when_user_admission_starts_a_replacement_listener() {
    LocalSet::new()
        .run_until(async {
            let mut instance = InstanceFixture::new(true);
            let runtime = runtime(&[&instance]);
            let provider = stream_for(&instance);
            connect(&provider);
            let first = Published::default();
            let first_turn = first.resume(&runtime, "run-a");
            next_prompt(&mut instance).await;
            drop(provider);
            assert_eq!(
                first_turn.await.unwrap().unwrap_err().to_string(),
                STREAM_ENDED
            );

            advance(Duration::from_millis(30)).await;
            let successor = Published::default();
            let provider = stream_for(&instance);
            connect(&provider);
            let second_turn = successor.resume(&runtime, "run-b");
            next_request(&mut instance, OpenCodeRequest::SessionAbort).await;
            next_prompt(&mut instance).await;
            drop(provider);
            assert_eq!(
                second_turn.await.unwrap().unwrap_err().to_string(),
                STREAM_ENDED
            );

            // Past the old retry deadline but not the new one's.
            advance(Duration::from_millis(79)).await;
            tokio::task::yield_now().await;
            assert_eq!(instance.client.subscriptions.borrow().len(), 2);
            first.assert_terminal("run-a", Some(STREAM_ENDED));
            successor.assert_terminal("run-b", Some(STREAM_ENDED));
            runtime.shutdown().await;
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn replaces_a_dead_instance_after_a_reconnect_cannot_reach_server_connected() {
    LocalSet::new()
        .run_until(async {
            let mut first = InstanceFixture::new(true);
            let second = InstanceFixture::new(true);
            let clock = Rc::new(ManualClock::new(1000));
            let runtime = runtime_with_clock(&[&first, &second], clock.clone());
            let provider = stream_for(&first);
            connect(&provider);
            let published = Published::default();
            let outcome = published.resume(&runtime, "run-a");
            next_prompt(&mut first).await;
            let failed_reconnect = next_subscription(&first);
            drop(stream_for(&first));
            drop(provider);
            assert_eq!(
                outcome.await.unwrap().unwrap_err().to_string(),
                STREAM_ENDED
            );
            failed_reconnect.await.unwrap();
            assert_eq!(first.closed.get(), 1);
            assert!(runtime.get_client_if_initialized().is_none());
            assert_eq!(
                runtime.unavailable_reason(),
                "OpenCode event stream ended before server.connected"
            );

            clock.advance(1000);
            assert!(Rc::ptr_eq(
                &runtime.get_client().await.unwrap(),
                &second.instance.client
            ));
            published.assert_terminal("run-a", Some(STREAM_ENDED));
            runtime.shutdown().await;
            assert_eq!(second.closed.get(), 1);
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn retires_a_dead_instance_and_respawns_on_the_next_demand_without_arming_the_cooldown() {
    LocalSet::new()
        .run_until(async {
            let mut first = InstanceFixture::new(true);
            let second = InstanceFixture::new(true);
            let runtime = runtime(&[&first, &second]);
            let closed = first.closed.clone();
            let published = Published::default();
            let outcome = published.resume(&runtime, "run-a");
            next_prompt(&mut first).await;

            first.exit(&runtime).await;
            assert_eq!(closed.get(), 1);
            assert_eq!(
                outcome.await.unwrap().unwrap_err().to_string(),
                PROCESS_EXITED
            );
            published.assert_terminal("run-a", Some(PROCESS_EXITED));
            assert!(runtime.get_client_if_initialized().is_none());
            assert!(!runtime.is_temporarily_unavailable());
            assert!(Rc::ptr_eq(
                &runtime.get_client().await.unwrap(),
                &second.instance.client
            ));
            runtime.shutdown().await;
            assert_eq!(second.closed.get(), 1);
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn does_not_respawn_when_the_server_retires_before_the_abort_task_polls() {
    LocalSet::new()
        .run_until(async {
            let mut first = InstanceFixture::new(true);
            let second = InstanceFixture::new(true);
            let runtime = runtime(&[&first, &second]);
            let provider = stream_for(&first);
            connect(&provider);
            let published = Published::default();
            let outcome = published.resume(&runtime, "run-a");
            next_prompt(&mut first).await;

            let session = runtime.session(SESSION).unwrap();
            let abort = runtime.abort(SESSION);
            first.exited.set(true);
            runtime.handle_server_termination(&first.instance, first.termination.borrow().clone());
            assert_eq!(first.closed.get(), 1);
            assert!(!abort.await);

            assert_eq!(called(&[&second.client], OpenCodeRequest::SessionAbort), 0);
            assert!(runtime.get_client_if_initialized().is_none());
            assert_eq!(session.borrow().aborting, Some(false));
            assert!(!session.borrow().provider_work_requires_quiescence);
            assert_eq!(
                outcome.await.unwrap().unwrap_err().to_string(),
                PROCESS_EXITED
            );
            published.assert_terminal("run-a", Some(PROCESS_EXITED));
            assert!(Rc::ptr_eq(
                &runtime.get_client().await.unwrap(),
                &second.instance.client
            ));
            runtime.shutdown().await;
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn still_quiesces_a_live_provider_when_stream_loss_precedes_the_abort_task() {
    LocalSet::new()
        .run_until(async {
            let mut instance = InstanceFixture::new(true);
            let runtime = runtime(&[&instance]);
            let provider = stream_for(&instance);
            connect(&provider);
            let published = Published::default();
            let first = published.resume(&runtime, "run-a");
            next_prompt(&mut instance).await;

            let abort = runtime.abort(SESSION);
            runtime.fail_running_turns_for_stream_error(shared_error("Error", STREAM_ENDED));
            assert!(!abort.await);
            assert_eq!(
                called(&[&instance.client], OpenCodeRequest::SessionAbort),
                0
            );
            assert_eq!(first.await.unwrap().unwrap_err().to_string(), STREAM_ENDED);

            let prompt = HeldReply::install(&instance.client.prompt_reply);
            let recovered = Published::default();
            let next = recovered.resume(&runtime, "run-b");
            next_request(&mut instance, OpenCodeRequest::SessionAbort).await;
            next_prompt(&mut instance).await;
            prompt
                .success(response(&completion("assistant-b", "user-b", None)))
                .await;
            next.await.unwrap().unwrap();
            recovered.assert_terminal("run-b", None);
            runtime.shutdown().await;
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn ignores_a_stream_end_that_arrives_after_the_process_exit_already_retired_the_instance() {
    LocalSet::new()
        .run_until(async {
            let mut instance = InstanceFixture::new(true);
            let runtime = runtime(&[&instance]);
            let provider = stream_for(&instance);
            connect(&provider);
            let client = instance.client.clone();
            let published = Published::default();
            let outcome = published.resume(&runtime, "run-a");
            next_prompt(&mut instance).await;
            instance.exit(&runtime).await;
            assert_eq!(
                outcome.await.unwrap().unwrap_err().to_string(),
                PROCESS_EXITED
            );

            drop(provider);
            advance(Duration::from_millis(101)).await;
            tokio::task::yield_now().await;
            assert_eq!(client.subscriptions.borrow().len(), 1);
            published.assert_terminal("run-a", Some(PROCESS_EXITED));
            assert!(!runtime.is_temporarily_unavailable());
            assert!(runtime.get_client_if_initialized().is_none());
            runtime.shutdown().await;
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn creates_exactly_one_replacement_for_concurrent_demand_after_death() {
    LocalSet::new()
        .run_until(async {
            let mut first = InstanceFixture::new(true);
            let replacement = InstanceFixture::new(true);
            let runtime = runtime(&[&first, &replacement]);
            let published = Published::default();
            let outcome = published.resume(&runtime, "run-a");
            next_prompt(&mut first).await;
            first.exit(&runtime).await;
            assert_eq!(
                outcome.await.unwrap().unwrap_err().to_string(),
                PROCESS_EXITED
            );

            let (one, two) = futures::join!(runtime.get_client(), runtime.get_client());
            for client in [one.unwrap(), two.unwrap()] {
                assert!(Rc::ptr_eq(&client, &replacement.instance.client));
            }
            runtime.shutdown().await;
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn rejects_a_resume_that_crosses_instance_retirement_before_prompting() {
    LocalSet::new()
        .run_until(async {
            let turn = StoppingTurn::start().await;
            complete_prompt(
                &turn.runtime,
                &turn.provider,
                turn.prompt,
                &completion("assistant-a", "user-a", None),
            )
            .await;
            turn.published.assert_terminal("run-a", None);
            drop(turn.provider);
            let restarted = next_subscription(&turn.instance);
            let _unready_provider = stream_for(&turn.instance);
            advance(Duration::from_millis(1)).await;
            tokio::task::yield_now().await;

            let published = Published::default();
            let outcome = published.resume(&turn.runtime, "run-b");
            restarted.await.unwrap();
            let mut retired_requests = turn.instance.exit(&turn.runtime).await;
            assert_eq!(
                outcome.await.unwrap().unwrap_err().to_string(),
                "OpenCode event listener closed before it was ready"
            );
            assert!(retired_requests.try_recv().is_err());
            published.assert_no_terminal();
            turn.runtime.shutdown().await;
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn rejects_a_resume_whose_execution_admission_crosses_the_retirement_with_one_terminal() {
    LocalSet::new()
        .run_until(async {
            let turn = StoppingTurn::start().await;
            complete_prompt(
                &turn.runtime,
                &turn.provider,
                turn.prompt,
                &completion("assistant-a", "user-a", None),
            )
            .await;
            let published = Published::default();
            let (entered, wait_entered) = oneshot::channel();
            let (release, wait_release) = oneshot::channel();
            let mut start = published.start("run-b");
            start.execution.execution_admission = Some(Rc::new(Admission {
                signal: CancellationToken::new(),
                entered: RefCell::new(Some(entered)),
                resume: RefCell::new(Some(wait_release)),
            }));
            let admission = spawn_local({
                let runtime = turn.runtime.clone();
                async move {
                    runtime
                        .run_turn(OpenCodeResumeRequest {
                            agent_session_id: SESSION.to_owned(),
                            start,
                        })
                        .await
                }
            });
            wait_entered.await.unwrap();
            assert!(turn.runtime.is_running(SESSION));

            let mut retired_requests = turn.instance.exit(&turn.runtime).await;
            published.assert_terminal("run-b", Some(PROCESS_EXITED));
            release.send(()).unwrap();
            assert_eq!(
                admission.await.unwrap().unwrap_err().to_string(),
                "OpenCode server process was retired while the request was in flight"
            );
            assert!(retired_requests.try_recv().is_err());
            assert!(!turn.runtime.is_running(SESSION));
            published.assert_terminal("run-b", Some(PROCESS_EXITED));
            turn.runtime.shutdown().await;
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn ignores_termination_caused_by_a_deliberate_shutdown_close() {
    LocalSet::new()
        .run_until(async {
            let mut instance = InstanceFixture::new(true);
            let runtime = runtime(&[&instance]);
            let published = Published::default();
            runtime
                .start_session(published.start("run-a"))
                .await
                .unwrap();
            next_request(&mut instance, OpenCodeRequest::SessionCreate).await;
            next_prompt(&mut instance).await;

            let closed = instance.closed.clone();
            runtime.shutdown().await;
            assert_eq!(closed.get(), 1);
            instance.exit(&runtime).await;
            published.assert_no_terminal();
            assert_eq!(closed.get(), 1);
            assert!(runtime.get_client_if_initialized().is_none());
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn fails_an_active_turn_exactly_once_when_the_stream_ends_and_the_process_exits_together() {
    LocalSet::new()
        .run_until(async {
            let mut instance = InstanceFixture::new(true);
            let runtime = runtime(&[&instance]);
            let provider = stream_for(&instance);
            connect(&provider);
            let client = instance.client.clone();
            let published = Published::default();
            let outcome = published.resume(&runtime, "run-a");
            next_prompt(&mut instance).await;

            drop(provider);
            instance.exit(&runtime).await;
            assert_eq!(
                outcome.await.unwrap().unwrap_err().to_string(),
                PROCESS_EXITED
            );
            advance(Duration::from_millis(101)).await;
            tokio::task::yield_now().await;
            published.assert_terminal("run-a", Some(PROCESS_EXITED));
            assert_eq!(client.subscriptions.borrow().len(), 1);
            assert!(!runtime.is_temporarily_unavailable());
            runtime.shutdown().await;
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn disarms_a_cooldown_that_an_in_flight_start_armed_during_the_death_window() {
    LocalSet::new()
        .run_until(async {
            let mut first = InstanceFixture::new(true);
            let second = InstanceFixture::new(true);
            let runtime = runtime(&[&first, &second]);
            let provider = stream_for(&first);
            connect(&provider);
            let prompt = HeldReply::install(&first.client.prompt_reply);
            let published = Published::default();
            let outcome = published.resume(&runtime, "run-a");
            next_prompt(&mut first).await;

            drop(provider);
            assert_eq!(
                outcome.await.unwrap().unwrap_err().to_string(),
                STREAM_ENDED
            );
            drop(stream_for(&first));
            let stale = Published::default();
            assert_eq!(
                runtime
                    .start_session(stale.start("run-b"))
                    .await
                    .unwrap_err()
                    .to_string(),
                "OpenCode event stream ended before server.connected"
            );
            assert!(runtime.is_temporarily_unavailable());
            stale.assert_no_terminal();
            assert!(first.requests.try_recv().is_err());

            first.exit(&runtime).await;
            assert!(!runtime.is_temporarily_unavailable());
            assert!(Rc::ptr_eq(
                &runtime.get_client().await.unwrap(),
                &second.instance.client
            ));
            prompt.send(Err(error("Error", "retired prompt"))).await;
            published.assert_terminal("run-a", Some(STREAM_ENDED));
            runtime.shutdown().await;
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn retains_a_stream_failed_turn_through_idle_purging_until_successor_quiescence() {
    LocalSet::new()
        .run_until(async {
            let mut instance = InstanceFixture::new(true);
            let clock = Rc::new(ManualClock::new(1000));
            let runtime = runtime_with_clock(&[&instance], clock.clone());
            let provider = stream_for(&instance);
            connect(&provider);
            instance.client.prompt.replace(Some(response(&completion(
                "control-assistant",
                "control-user",
                None,
            ))));
            runtime
                .run_turn(OpenCodeResumeRequest {
                    agent_session_id: "purge-control".to_owned(),
                    start: request(|_| {}),
                })
                .await
                .unwrap();
            next_prompt(&mut instance).await;

            let retired = Published::default();
            let first_turn = retired.resume(&runtime, "run-a");
            let old_parameters = next_prompt(&mut instance).await;
            drop(provider);
            assert_eq!(
                first_turn.await.unwrap().unwrap_err().to_string(),
                STREAM_ENDED
            );

            let provider = stream_for(&instance);
            connect(&provider);
            let subscribed = next_subscription(&instance);
            runtime.start_purge_timer();
            clock.advance(31 * 60 * 1000);
            advance(Duration::from_secs(5 * 60)).await;
            subscribed.await.unwrap();
            flush_events(&runtime, &provider).await;
            assert!(runtime.session("purge-control").is_none());

            let abort = HeldReply::install(&instance.client.abort_reply);
            let prompt = HeldReply::install(&instance.client.prompt_reply);
            let successor = Published::default();
            let outcome = successor.resume(&runtime, "run-b");
            next_request(&mut instance, OpenCodeRequest::SessionAbort).await;
            provider
                .send(prompt_part(&old_parameters, "user-a"))
                .unwrap();
            for event in assistant_text("assistant-a", "user-a", "part-a", "stale") {
                provider.send(event).unwrap();
            }
            provider.send(idle()).unwrap();
            flush_events(&runtime, &provider).await;
            assert!(!runtime.is_running(SESSION));
            retired.assert_terminal("run-a", Some(STREAM_ENDED));
            retired.assert_text(&["stale"]);
            successor.assert_text(&[]);
            successor.assert_no_terminal();
            assert!(instance.requests.try_recv().is_err());

            abort.success(json!(true)).await;
            let parameters = next_prompt(&mut instance).await;
            provider.send(prompt_part(&parameters, "user-b")).unwrap();
            for event in assistant_text("assistant-b", "user-b", "part-b", "current") {
                provider.send(event).unwrap();
            }
            complete_prompt(
                &runtime,
                &provider,
                prompt,
                &completion("assistant-b", "user-b", None),
            )
            .await;
            outcome.await.unwrap().unwrap();
            retired.assert_text(&["stale"]);
            successor.assert_text(&["current"]);
            successor.assert_terminal("run-b", None);
            runtime.shutdown().await;
        })
        .await;
}
