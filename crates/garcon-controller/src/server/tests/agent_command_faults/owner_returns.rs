use futures::poll;
use garcon_contract::command_output::CommandWorkingDirectory;
use garcon_interface::producer::AgentRunOutcome;
use garcon_ledger::contracts::LedgerPermissionLifecycle;

use super::{owner_settlement::subscribe, transcript_publication::Browser, *};

#[tokio::test]
async fn same_id_recreation_while_earlier_terminal_projections_are_held() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::open(false).await;
            timeout(WAIT, check_terminal_recreation(&f)).await.unwrap();
            f.close().await;
        })
        .await;
}

async fn check_terminal_recreation(f: &Fixture) {
    let surface = f.controller.chats();
    let wiring = surface.wiring_for_test();
    let registry = surface.registry();
    let owners = &surface.execution.runtime.chat_owners;
    let sessions = surface.execution.runtime.registry.runtime_sessions();
    let lock = &surface.execution.start_commands.support.chat_mutation_lock;
    let chat = ChatId::parse_str(CHAT).unwrap();
    let (observe, run) = oneshot::channel();
    f.provider.start.set(Some(observe));
    let (status, _, reply) = f.http("POST", "run", json!({
        "chatId": CHAT, "transcriptViewId": f.view.as_str(), "clientRequestId": "original-run",
        "clientMessageId": "original-message", "command": "Synthetic original run",
    })).await;
    assert_eq!(status, 202, "{reply}");
    let mut run = run.await.unwrap().run;
    let mut view = f.view.clone();
    let base = f._root.path().to_path_buf();
    let stale_cwd = base.join("old-terminal-directory");
    std::fs::create_dir(&stale_cwd).unwrap();
    let mut browsers = [
        Browser::connect(&f.controller).await,
        Browser::connect(&f.controller).await,
    ];
    wiring.wait_for_idle().await.unwrap();

    for generation in 1..=3 {
        let (entered, holding) = oneshot::channel();
        let (release, hold) = oneshot::channel();
        wiring.schedule_chat_task_for_test(CHAT, async move {
            entered.send(()).unwrap();
            hold.await.unwrap();
            Ok(())
        });
        holding.await.unwrap();
        let retired = owners.slot_liveness_probe_for_test(&chat).unwrap();
        let lease = sessions.producer(CHAT).unwrap();
        lease
            .sink()
            .publish(AgentProducerEvent::RunEnded {
                run_id: run.clone(),
                outcome: AgentRunOutcome::Finished {
                    final_response: None,
                },
                working_directory: Some(CommandWorkingDirectory::Reported {
                    path: stale_cwd.to_str().unwrap().into(),
                }),
            })
            .unwrap();
        f.ledger.capture_after_commit_dispatch(CHAT, || ()).await;
        assert!(matches!(
            f.store.current_rows(CHAT).unwrap().last().unwrap().data,
            LedgerRowData::RunEnded {
                outcome: RunOutcome::Finished,
                ..
            }
        ));
        let mut prior_fanout = wiring.capture_commit_fanout(CHAT);
        assert!(poll!(&mut prior_fanout).is_pending());

        let (status, _, reply) = http_runs::request_response_at(
            &f.controller,
            "DELETE",
            "/fixture/api/v1/chats",
            &json!({"chatId": CHAT}).to_string(),
        )
        .await;
        assert_eq!(status, 200, "{reply}");
        assert!(!registry.has_chat(CHAT));
        assert!(lease.closed());
        while owners.tracked_owner_tasks_for_test() != 0 {
            tokio::task::yield_now().await;
        }
        assert_eq!(owners.active_slots_for_test(), 0);
        assert!(
            retired(),
            "the real Q2 continuation was not retained across retirement"
        );

        let (observe, next) = oneshot::channel();
        f.provider.start.set(Some(observe));
        let request = format!("replacement-{generation}");
        let caption = format!("Synthetic replacement {generation}");
        f.provider.before_start.set(Some(Box::new({
            let base = base.clone();
            move |request| {
                assert_eq!(PathBuf::from(&request.context.project_path), base);
                assert_eq!(request.context.producer_binding.scope.integration_id, AGENT);
                assert_eq!(request.context.producer_binding.scope.executor_id, "local");
                Ok(())
            }
        })));
        let mut start = Box::pin(f.http(
            "POST",
            "start",
            json!({
                "chatId": CHAT, "origin": "interactive", "clientRequestId": request,
                "clientMessageId": request, "command": caption, "projectPath": base,
                "agentId": AGENT, "model": MODEL, "title": caption, "agentSettings": settings(),
            }),
        ));
        let successor = tokio::select! {
            reply = &mut start => panic!("start returned before Q2 release and provider entry: {reply:?}"),
            next = next => next.unwrap().run,
        };
        let next_view = f.store.high_watermark(CHAT).unwrap().view_id;
        assert_ne!(run, successor);
        assert_ne!(view, next_view);
        assert_eq!(
            f.ledger.active_run_id(CHAT).as_deref(),
            Some(successor.as_str())
        );
        assert!(poll!(&mut start).is_pending());
        assert_eq!(owners.active_slots_for_test(), 1);
        assert!(retired());
        let key = format!("chat:{CHAT}");
        let mut next_mutation = Box::pin(lock.run_exclusive(&key, || ready(()), None));
        assert!(
            poll!(&mut next_mutation).is_pending(),
            "successor released its keyed workflow before Q2"
        );
        drop(next_mutation);

        release.send(()).unwrap();
        let (status, _, reply) = start.await;
        assert_eq!(status, 202, "{reply}");
        assert_eq!(reply["turnId"], successor);
        prior_fanout.await;
        wiring.wait_for_idle().await.unwrap();
        assert!(
            !retired(),
            "the obsolete return kept a retired slot after Q2 drained"
        );
        assert!(f.execution().owns_execution(CHAT));
        assert_eq!(
            f.ledger.active_run_id(CHAT).as_deref(),
            Some(successor.as_str())
        );
        assert_eq!(
            PathBuf::from(registry.get_chat(CHAT).unwrap().project_path),
            base
        );

        let frontier = f.store.current_rows(CHAT).unwrap().len();
        for socket in &mut browsers {
            loop {
                let frame = socket.receive().await;
                if frame["chatId"] != CHAT {
                    continue;
                }
                assert_ne!(frame["type"], "chat-project-path-updated", "{frame}");
                if frame["type"] == "chat-session-deleted" {
                    break;
                }
            }
            subscribe(socket, CHAT, &next_view, frontier).await;
        }
        let marker = format!("Synthetic live successor row {generation}");
        sessions
            .producer(CHAT)
            .unwrap()
            .sink()
            .publish(AgentProducerEvent::Rows {
                rows: vec![AgentProducedRow {
                    message: message("assistant-message", AT, &marker),
                    provider_meta: None,
                }],
            })
            .unwrap();
        for socket in &mut browsers {
            let frame = socket
                .next_matching(&[
                    "chat-messages",
                    "chat-project-path-updated",
                    "agent-run-finished",
                    "agent-run-failed",
                ])
                .await;
            assert_eq!(frame["type"], "chat-messages", "{frame}");
            assert_eq!(frame["transcriptViewId"], next_view.as_str());
            assert_eq!(frame["firstOrdinal"], frontier + 1);
            assert_eq!(frame["lastOrdinal"], frontier + 1);
            assert_eq!(frame["messages"][0]["message"]["content"], marker);
        }
        run = successor;
        view = next_view;
    }
}

#[tokio::test]
async fn keyed_permission_returns_do_not_accumulate_across_terminal_and_reused_occurrence() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::open(true).await;
            timeout(WAIT, check_permission_returns(&f)).await.unwrap();
            f.close().await;
        })
        .await;
}

async fn check_permission_returns(f: &Fixture) {
    let surface = f.controller.chats();
    let wiring = surface.wiring_for_test();
    let owners = &surface.execution.runtime.chat_owners;
    let lock = &surface.execution.start_commands.support.chat_mutation_lock;
    let chat = ChatId::parse_str(CHAT).unwrap();
    let key = format!("chat:{CHAT}");
    let instance = http_queue::control(f).await["serverInstanceId"].clone();
    let start = |id| async move {
        let (observe, run) = oneshot::channel();
        f.provider.held_terminal.set(Some(observe));
        let (status, _, body) = f
            .http(
                "POST",
                "run",
                json!({
                    "chatId": CHAT, "transcriptViewId": f.view.as_str(), "clientRequestId": id,
                    "clientMessageId": id, "command": "Synthetic permission run",
                }),
            )
            .await;
        assert_eq!(status, 202, "{body}");
        run.await.unwrap()
    };
    let answer = |run: &str, occurrence: &str, id: &str| {
        f.http(
            "POST",
            "permissions/decision",
            json!({
                "chatId": CHAT, "clientRequestId": id, "permissionOccurrenceId": occurrence,
                "allow": true, "alwaysAllow": false,
                "control": {"serverInstanceId": instance, "chatId": CHAT, "runId": run,
                            "permissionOccurrenceId": occurrence},
            }),
        )
    };
    let resolved = || {
        f.store
            .current_rows(CHAT)
            .unwrap()
            .into_iter()
            .filter_map(|row| match row.data {
                LedgerRowData::PermissionResolved {
                    lifecycle:
                        LedgerPermissionLifecycle::Resolved {
                            permission_occurrence_id,
                            ..
                        },
                } => Some(permission_occurrence_id),
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    let run = start("permission-return-original").await;
    run.request_permission("first-occurrence").unwrap();
    run.request_permission("reused-occurrence").unwrap();
    f.ledger.capture_after_commit_dispatch(CHAT, || ()).await;
    wiring.wait_for_idle().await.unwrap();

    let (observe_first, entered_first) = oneshot::channel();
    let (release_first, hold_first) = oneshot::channel();
    f.provider
        .permission_barrier
        .set(Some((observe_first, hold_first)));
    let mut first = Box::pin(answer(run.run_id(), "first-occurrence", "first-answer"));
    tokio::select! {
        reply = &mut first => panic!("first response did not reach provider: {reply:?}"),
        entered = entered_first => entered.unwrap(),
    }
    assert_eq!(owners.waiting_returns_for_test(&chat), 1);
    assert_eq!(f.provider.decisions.borrow().len(), 1);
    drop(first);

    let (observe_second, entered_second) = oneshot::channel();
    let (release_second, hold_second) = oneshot::channel();
    f.provider
        .permission_barrier
        .set(Some((observe_second, hold_second)));
    let mut second = Box::pin(answer(run.run_id(), "reused-occurrence", "second-answer"));
    tokio::select! {
        reply = &mut second => panic!("second response bypassed keyed first response: {reply:?}"),
        () = async { while lock.contenders_for_test(&key) != 2 { tokio::task::yield_now().await; } } => {},
    }
    assert_eq!(owners.waiting_returns_for_test(&chat), 1);
    assert_eq!(f.provider.decisions.borrow().len(), 1);
    assert!(resolved().is_empty());
    release_first.send(()).unwrap();
    tokio::select! {
        reply = &mut second => panic!("second response did not reach provider: {reply:?}"),
        entered = entered_second => entered.unwrap(),
    }
    assert_eq!(owners.waiting_returns_for_test(&chat), 1);
    assert_eq!(f.provider.decisions.borrow().len(), 2);
    assert_eq!(resolved(), ["first-occurrence"]);

    let (entered, holding) = oneshot::channel();
    let (release_terminal, hold_terminal) = oneshot::channel();
    wiring.schedule_chat_task_for_test(CHAT, async move {
        entered.send(()).unwrap();
        hold_terminal.await.unwrap();
        Ok(())
    });
    holding.await.unwrap();
    let prior = run.run_id().to_owned();
    run.finish().unwrap();
    f.ledger.capture_after_commit_dispatch(CHAT, || ()).await;
    assert_eq!(
        owners.waiting_returns_for_test(&chat),
        2,
        "one terminal and one external permission return"
    );
    release_second.send(()).unwrap();
    let (status, _, reply) = second.await;
    assert_eq!(status, 409, "{reply}");
    assert_eq!(reply["errorCode"], "PERMISSION_NOT_ACTIONABLE");
    assert_eq!(resolved(), ["first-occurrence"]);
    assert_eq!(owners.waiting_returns_for_test(&chat), 1);
    release_terminal.send(()).unwrap();
    wiring.wait_for_idle().await.unwrap();
    assert_eq!(owners.waiting_returns_for_test(&chat), 0);

    let successor = start("permission-return-successor").await;
    assert_ne!(successor.run_id(), prior);
    f.ledger.capture_after_commit_dispatch(CHAT, || ()).await;
    wiring.wait_for_idle().await.unwrap();
    let frontier = f.store.current_rows(CHAT).unwrap().len();
    let mut browsers = [
        Browser::connect(&f.controller).await,
        Browser::connect(&f.controller).await,
    ];
    for socket in &mut browsers {
        subscribe(socket, CHAT, &f.view, frontier).await;
    }
    successor.request_permission("reused-occurrence").unwrap();
    f.ledger.capture_after_commit_dispatch(CHAT, || ()).await;
    wiring.wait_for_idle().await.unwrap();
    let (status, _, reply) =
        answer(successor.run_id(), "reused-occurrence", "successor-answer").await;
    assert_eq!(status, 200, "{reply}");
    assert_eq!(f.provider.decisions.borrow().len(), 3);
    assert!(f.provider.decisions.borrow().iter().all(|call| {
        call.response.scope.executor_id == "local" && call.response.scope.integration_id == AGENT
    }));
    assert_eq!(resolved(), ["first-occurrence", "reused-occurrence"]);
    f.ledger.capture_after_commit_dispatch(CHAT, || ()).await;
    const SENTINEL: u64 = 873;
    wiring.notify_chat_preambles_invalidated(&chat, SENTINEL);
    for (index, socket) in browsers.iter_mut().enumerate() {
        let mut history = Vec::new();
        loop {
            let frame = socket.receive().await;
            let end = frame["type"] == "chat-preambles-invalidated"
                && frame["chatId"] == CHAT
                && frame["revision"] == SENTINEL;
            history.push(frame);
            if end {
                break;
            }
        }
        let feed: Vec<_> = history
            .iter()
            .filter(|frame| {
                frame["type"] == "chat-transient-feed-mutation" && frame["chatId"] == CHAT
            })
            .collect();
        let [upsert, remove] = feed.as_slice() else {
            panic!("socket {}: {history:?}", index + 1)
        };
        assert_eq!(upsert["mutation"]["kind"], "upsert");
        assert_eq!(upsert["mutation"]["row"]["runId"], successor.run_id());
        assert_eq!(
            upsert["mutation"]["row"]["permissionOccurrenceId"],
            "reused-occurrence"
        );
        assert_eq!(
            remove["mutation"],
            json!({"kind":"remove", "permissionOccurrenceId":"reused-occurrence"})
        );
        let rows: Vec<_> = history
            .iter()
            .filter(|frame| frame["type"] == "chat-messages" && frame["chatId"] == CHAT)
            .collect();
        let [request, resolution] = rows.as_slice() else {
            panic!("socket {}: {history:?}", index + 1)
        };
        assert_eq!(request["firstOrdinal"], frontier + 1);
        assert_eq!(resolution["firstOrdinal"], frontier + 2);
        assert_eq!(
            resolution["messages"][0]["message"]["type"],
            "permission-resolved"
        );
        assert_eq!(
            resolution["messages"][0]["message"]["permissionOccurrenceId"],
            "reused-occurrence"
        );
        eprintln!(
            "successor permission socket {}: {}",
            index + 1,
            json!(history)
        );
    }
    successor.finish().unwrap();
    f.ledger.capture_after_commit_dispatch(CHAT, || ()).await;
    wiring.wait_for_idle().await.unwrap();
    assert_eq!(owners.waiting_returns_for_test(&chat), 0);
    assert_eq!(lock.contenders_for_test(&key), 0);
}
