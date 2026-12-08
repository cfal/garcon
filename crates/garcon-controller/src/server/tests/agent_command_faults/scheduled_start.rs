use garcon_contract::scheduled_prompts::{
    ScheduleForChatFirstRun, ScheduleForChatRequest, ScheduledPromptBusyBehavior,
};
use garcon_js::{
    Clock,
    clock::{ManualClock, SystemClock, to_iso_string},
};

use super::*;
use crate::server::{ControllerResources, bind_listener};

#[tokio::test]
async fn installs_terminal_consumers_before_scheduled_producers_start() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::open(true).await;
            let fire_at = (SystemClock.now_ms().div_euclid(60_000) + 2) * 60_000;
            let scheduled = fixture
                .controller
                .resources
                .scheduled
                .as_ref()
                .unwrap()
                .agent_scheduler()
                .schedule_for_chat(ScheduleForChatRequest {
                    chat_id: CHAT.into(),
                    first_run: ScheduleForChatFirstRun::At {
                        at_utc: to_iso_string(fire_at).unwrap(),
                    },
                    interval_minutes: None,
                    end_at_utc: None,
                    busy_behavior: ScheduledPromptBusyBehavior::Queue,
                    prompt: "Synthetic startup schedule".into(),
                })
                .await;
            assert!(scheduled.is_ok(), "startup schedule fixture must be saved");

            let Fixture {
                controller,
                provider,
                _root: root,
                ..
            } = fixture;
            controller.shutdown().await.unwrap();

            let mut config = config(root.path());
            config.auth_disabled = true;
            let base = root.path().to_str().unwrap().to_owned();
            config.project_base_path = base.clone();
            let store = Rc::new(
                TranscriptLedgerStore::new_managed(
                    &PathBuf::from(&config.workspace_dir)
                        .join("transcript-ledgers")
                        .to_string_lossy(),
                    Default::default(),
                )
                .unwrap(),
            );
            let local = Rc::new(Local::new(base, &provider));
            let clock = Rc::new(ManualClock::new(fire_at - 1));
            let (resumed, launch) = oneshot::channel();
            provider.before_resume.set(Some(Box::new(move |request| {
                assert_eq!(request.prompt, "Synthetic startup schedule");
                resumed.send(request.context.run_id.clone()).unwrap();
            })));
            let turn = Rc::new(RefCell::new(None));
            let observed = turn.clone();
            let mut resources = ControllerResources::default();
            resources.test.clock.replace(clock.clone());
            let controller = Controller::start_with_resources(
                config,
                async move |_| {
                    Ok(Some(
                        local as Rc<dyn garcon_interface::execution_runtime::ExecutionRuntimeApi>,
                    ))
                },
                resources,
                Rc::new(garcon_base::log::create_logger("server")),
                async move |config| {
                    // The first tick completes a provider run while startup is still before bind.
                    clock.set(fire_at);
                    let run = timeout(WAIT, launch).await??;
                    timeout(WAIT, async {
                        loop {
                            let rows = store
                                .with_pin_for_test(CHAT, |pinned| pinned.current_rows(CHAT))
                                .await
                                .unwrap();
                            if rows.iter().any(|row| {
                                matches!(
                                    &row.data,
                                    LedgerRowData::RunEnded {
                                        outcome: RunOutcome::Finished,
                                        ..
                                    }
                                )
                            }) {
                                break;
                            }
                            tokio::time::sleep(Duration::from_millis(5)).await;
                        }
                    })
                    .await?;
                    store.close_for_test().await?;
                    observed.replace(Some(run));
                    bind_listener(config).await
                },
            )
            .await
            .unwrap();

            let turn = turn.take().unwrap();
            let ledger = &controller.chats().execution.runtime.command_ledger;
            let receipt = timeout(WAIT, async {
                loop {
                    if let Some(record) = ledger.get_turn_record(CHAT, &turn).await
                        && record.status == CommandLedgerStatus::Finished
                    {
                        break record;
                    }
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
            })
            .await
            .expect("the scheduled terminal must settle its real command receipt");
            assert_eq!(receipt.turn_id.as_deref(), Some(turn.as_str()));
            controller.shutdown().await.unwrap();
        })
        .await;
}
