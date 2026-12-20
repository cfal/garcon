use garcon_contract::script_permissions::ScriptActivityPhase;
use garcon_contract::script_result::{
    ScriptOutcomeStored, ScriptRequestStored, ScriptResultStatus, ScriptReturnKind,
};

use super::{
    script_policy_denials::{
        enable_workspace_scripts, publish_active_batch, script_notices, script_request,
    },
    workflow_signal_handoff::{apply_marker, decide, install_target},
    *,
};

#[derive(Clone, Copy, PartialEq)]
enum Decision {
    Switch,
    Abort,
}

async fn exercise(decision: Decision) {
    let root = tempfile::tempdir().unwrap();
    enable_workspace_scripts(root.path()).await;
    let provider = Rc::new(Provider::default());
    let target = Rc::new(Provider::default());
    let f = Fixture::open_in(root, true, provider, Some((&target, "codex")), None).await;
    let chats = f.controller.chats();
    let (_, end_turn) = http_queue::start_held_run(&f).await;
    if decision == Decision::Abort {
        http_queue::enqueue(&f, "hold the error follow-up").await;
        let (status, _, paused) = f.http("POST", "queue/pause", json!({"chatId":CHAT})).await;
        assert_eq!(status, 200, "{paused}");
        assert_eq!(paused["control"]["queue"]["pause"]["kind"], "manual");
    }
    let mut scripts = LocalSet::new();
    {
        let _entered = scripts.enter();
        publish_active_batch(&f, &[script_request("")]);
    }
    let phase = || {
        let activities = chats
            .script_activities
            .snapshot(CHAT, f.view.as_str(), "synthetic-epoch");
        assert_eq!(activities.len(), 1);
        activities[0].phase
    };
    assert_eq!(phase(), ScriptActivityPhase::Queued);
    let (idle, settled) = oneshot::channel();
    let _listener = idle_once(f.execution(), idle);
    let (ended, committed) = oneshot::channel();
    let ended = Cell::new(Some(ended));
    let _terminal = f.ledger.subscribe_run_ended_committed(Rc::new(move |run| {
        if run.chat_id == CHAT
            && let Some(send) = ended.take()
        {
            send.send(()).unwrap();
        }
        Ok(())
    }));
    end_turn.send(()).unwrap();
    committed.await.unwrap();
    assert!(f.ledger.active_run_id(CHAT).is_none());
    assert_eq!(chats.script_activities.len(), 1);
    let key = f.store.capture_chat_key(CHAT).unwrap();
    let lock = &chats.execution.start_commands.support.chat_mutation_lock;
    let prefix = lock
        .run_exclusive(
            &format!("chat:{CHAT}"),
            || async {
                let pin = probe_fixture_writer(&f.store, CHAT).await;
                f.ledger.close_producer(CHAT).unwrap();
                let prefix = f.rows(CHAT).unwrap();
                assert_eq!(script_notices(&prefix, "script-request").len(), 1);
                assert!(script_notices(&prefix, "script-outcome").is_empty());
                let watermark = f.watermark(CHAT).unwrap();
                drop(pin);
                let checkpoint = f
                    .store
                    .checkpoint_managed_for_handoff(&key, watermark)
                    .await
                    .unwrap();
                let writer = f.store.pin_installed(&key).unwrap();
                assert_eq!(checkpoint.ordinal, prefix.last().unwrap().ordinal);
                assert!(!chats.ownership.has_pending(CHAT));
                assert_eq!(phase(), ScriptActivityPhase::Queued);
                assert!(futures::poll!(&mut scripts).is_pending());
                assert_eq!(f.rows(CHAT).unwrap(), prefix);
                assert_eq!(phase(), ScriptActivityPhase::Running);
                scripts.run_until(settled).await.unwrap();
                assert!(!f.execution().owns_execution(CHAT));
                assert_eq!(f.rows(CHAT).unwrap(), prefix);
                if decision == Decision::Switch {
                    decide(&f, checkpoint).await;
                    drop(writer);
                    apply_marker(&f).await;
                    install_target(&f).await;
                }
                prefix
            },
            None,
        )
        .await
        .unwrap();
    scripts
        .run_until(async {
            while !chats.script_activities.is_empty() {
                tokio::task::yield_now().await;
            }
        })
        .await;
    let reader = probe_fixture_writer(&f.store, CHAT).await;
    let rows = f.rows(CHAT).unwrap();
    assert_eq!(&rows[..prefix.len()], prefix.as_slice());
    assert_eq!(rows.len(), prefix.len() + 1);
    let last = rows.last().unwrap();
    assert_eq!(last.ordinal, prefix.last().unwrap().ordinal + 1);
    assert_eq!(last.view_id, f.view);
    match decision {
        Decision::Switch => {
            assert_eq!(chats.registry().get_chat(CHAT).unwrap().agent_id, "codex");
            assert!(
                matches!(&last.data, LedgerRowData::AgentSwitch { detail } if detail.from_agent_id == AGENT && detail.to_agent_id == "codex")
            );
        }
        Decision::Abort => {
            let request = script_notices(&prefix, "script-request")[0];
            let stored =
                ScriptRequestStored::parse_detail_value(&notice_value(request).unwrap()).unwrap();
            let outcome =
                ScriptOutcomeStored::parse_detail_value(&notice_value(last).unwrap()).unwrap();
            assert!(stored.invocation_id().is_some());
            assert_eq!(outcome.invocation_id.as_deref(), stored.invocation_id());
            assert_eq!(outcome.request_view_id, f.view.as_str());
            assert_eq!(outcome.request_ordinal, request.ordinal);
            assert_eq!(outcome.status, ScriptResultStatus::Error);
            assert_eq!(outcome.code.as_deref(), Some("INVALID_SCRIPT_FRAME"));
            assert_eq!(outcome.return_kind, ScriptReturnKind::Silent);
        }
    }
    assert_eq!(f.provider.resumed.borrow().len(), 1);
    assert_eq!(f.provider.start_count.get(), 0);
    assert_eq!(target.start_count.get(), 0);
    assert!(target.resumed.borrow().is_empty());
    drop(reader);
    scripts.run_until(f.close()).await;
}

#[tokio::test]
async fn ordinary_script_cannot_append_between_checkpoint_and_switch() {
    LocalSet::new()
        .run_until(timeout(WAIT, exercise(Decision::Switch)))
        .await
        .unwrap();
}

#[tokio::test]
async fn ordinary_script_records_one_frame_error_after_aborted_handoff() {
    LocalSet::new()
        .run_until(timeout(WAIT, exercise(Decision::Abort)))
        .await
        .unwrap();
}
