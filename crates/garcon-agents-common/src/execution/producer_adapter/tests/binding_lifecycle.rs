use super::*;

#[tokio::test]
async fn aborts_the_active_operation_before_retiring_its_binding() {
    let fixture = Fixture::new().await;
    let handle = fixture.start().await.unwrap();
    let (entered, mut aborted) = oneshot::channel();
    let (release, wait) = oneshot::channel();
    fixture.runtime.abort.replace(Rc::new({
        let hold = RefCell::new(Some((entered, wait)));
        move |session| {
            let (entered, wait) = hold.take().unwrap();
            Box::pin(async move {
                entered.send(session).unwrap();
                wait.await.unwrap();
                Ok(true)
            })
        }
    }));

    let mut closing = pin!(fixture.close());
    assert!(futures::poll!(&mut closing).is_pending());
    assert_eq!(aborted.try_recv().unwrap(), "session-1");
    release.send(()).unwrap();
    closing.await;
    assert_code(
        fixture.adapter.abort(handle, None).await,
        AgentIntegrationErrorCode::STALE_RESOURCE,
    );
    assert!(fixture.logger.warnings().is_empty());
}

#[tokio::test]
async fn does_not_abort_a_replacement_when_a_closed_pending_start_settles_with_its_session() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new().await;
            let (complete, wait) = oneshot::channel();
            fixture.runtime.start.replace(Rc::new({
                let wait = RefCell::new(Some(wait));
                move |_, _| {
                    let wait = wait.take().unwrap();
                    Box::pin(async move {
                        wait.await.unwrap();
                        Ok(session("session-1"))
                    })
                }
            }));
            let mut old = pin!(fixture.start());
            assert!(futures::poll!(&mut old).is_pending());
            fixture.close().await;
            let replacement = fixture.replacement().await;
            let handle = fixture
                .adapter
                .resume(resume(&replacement), None)
                .await
                .unwrap();
            complete.send(()).unwrap();
            assert_code(old.await, AgentIntegrationErrorCode::STALE_RESOURCE);
            assert!(fixture.abortions.borrow().is_empty());
            assert!(fixture.events.borrow().is_empty());
            assert!(fixture.adapter.abort(handle, None).await.unwrap());
            assert_eq!(*fixture.abortions.borrow(), ["session-1"]);
        })
        .await;
}

#[tokio::test]
async fn aborts_a_closed_startup_even_while_a_replacement_startup_has_no_session_yet() {
    let fixture = Fixture::new().await;
    let (complete_old, old_wait) = oneshot::channel();
    let (complete_next, next_wait) = oneshot::channel();
    fixture.runtime.start.replace(Rc::new({
        let gates = RefCell::new([Some(old_wait), Some(next_wait)]);
        move |request, _| {
            let next = usize::from(request.context.run_id == "replacement");
            let gate = gates.borrow_mut()[next].take().unwrap();
            Box::pin(async move {
                gate.await.unwrap();
                Ok(session(if next == 0 {
                    "session-old"
                } else {
                    "session-next"
                }))
            })
        }
    }));
    let mut old = pin!(fixture.start());
    assert!(futures::poll!(&mut old).is_pending());
    fixture.close().await;
    let next = fixture.replacement().await;
    let mut replacement = pin!(fixture.adapter.start(next, None));
    assert!(futures::poll!(&mut replacement).is_pending());
    assert!(fixture.abortions.borrow().is_empty());
    complete_old.send(()).unwrap();
    assert_code(old.await, AgentIntegrationErrorCode::STALE_RESOURCE);
    assert_eq!(*fixture.abortions.borrow(), ["session-old"]);
    assert!(fixture.events.borrow().is_empty());
    complete_next.send(()).unwrap();
    let handle = replacement.await.unwrap();
    assert_eq!(
        fixture.wire_events()[0]["session"]["agentSessionId"],
        "session-next"
    );
    assert!(fixture.adapter.abort(handle, None).await.unwrap());
    assert_eq!(*fixture.abortions.borrow(), ["session-old", "session-next"]);
}

#[tokio::test]
async fn publishes_an_asynchronous_resume_launch_failure() {
    LocalSet::new()
        .run_until(timeout(Duration::from_secs(5), async {
            let fixture = Fixture::new().await;
            let (release, wait) = oneshot::channel();
            fixture.runtime.resume.replace(Rc::new({
                let wait = RefCell::new(Some(wait));
                move |_, _| {
                    let wait = wait.take().unwrap();
                    Box::pin(async move {
                        wait.await.unwrap();
                        Err(io::Error::other("resume failed").into())
                    })
                }
            }));
            let (send, receive) = oneshot::channel();
            let send = RefCell::new(Some(send));
            let remove_listener = fixture.adapter.subscribe(Rc::new(move |notice| {
                if matches!(
                    notice.event,
                    AgentProducerNotificationEvent::Provider(AgentProducerEvent::RunEnded { .. })
                ) {
                    send.take().unwrap().send(()).unwrap();
                }
                Ok(())
            }));
            let handle = fixture
                .adapter
                .resume(resume(&fixture.source), None)
                .await
                .unwrap();
            assert!(fixture.events.borrow().is_empty());
            release.send(()).unwrap();
            receive.await.unwrap();
            drop(remove_listener);
            assert_eq!(
                fixture.wire_events(),
                [json!({
                    "type":"run-ended", "runId":"run-1", "outcome":"failed",
                    "error":{"code":"PROVIDER_FAILURE", "message":"resume failed"}
                })]
            );
            assert_code(
                fixture.adapter.abort(handle, None).await,
                AgentIntegrationErrorCode::STALE_RESOURCE,
            );
        }))
        .await
        .unwrap();
}

#[tokio::test]
async fn keeps_a_delayed_callback_on_its_own_sink_after_a_replacement_takes_over_the_chat() {
    let fixture = Fixture::new().await;
    let publishers = Rc::new(RefCell::new(Vec::new()));
    fixture.runtime.start.replace(Rc::new({
        let publishers = publishers.clone();
        move |request, publish| {
            let run = request.context.run_id;
            publishers.borrow_mut().push(publish);
            Box::pin(async move { Ok(session(&run)) })
        }
    }));
    fixture.start().await.unwrap();
    fixture.close().await;
    let new_binding = fixture.replacement().await;
    let reference = new_binding.context.producer_binding.clone();
    fixture.adapter.start(new_binding, None).await.unwrap();
    fixture.events.borrow_mut().clear();
    let publishers = publishers.borrow();
    publishers[0](row("stale output"));
    assert!(fixture.events.borrow().is_empty());
    publishers[1](row("current output"));
    let events = fixture.events.borrow();
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].binding, reference);
    assert_eq!(
        wire(&events[0].event)["rows"][0]["message"]["content"],
        "current output"
    );
    let warnings = fixture.logger.warnings();
    assert_eq!(warnings.len(), 1);
    assert_eq!(
        warnings[0].0,
        "Dropped a provider event for an unavailable transcript sink"
    );
    assert_eq!(warnings[0].1["eventType"].as_str(), Some("rows"));
}
