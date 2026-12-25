use super::sessions::limited;
use super::*;

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn workflow_chat(id: &str) -> garcon_chats::store::NewChatRegistryEntry {
    garcon_chats::store::NewChatRegistryEntry::new(
        ChatId::parse_str(id).unwrap(),
        "claude".into(),
        "synthetic-model".into(),
        "/synthetic/project".into(),
        garcon_contract::preambles::ChatPreambleSelection {
            revision: 0,
            ordered_preamble_ids: vec![],
        },
    )
}

async fn start_chat_workflow(h: &Harness, source: &str) -> ChatId {
    let parent = workflow_chat("1700000000000009");
    let chat_id = parent.id.clone();
    h.driver.deps.registry.add_chat(parent).unwrap();
    let mut request = h.start_request(source, 1);
    request.snapshot.chat_rights = Some(h.driver.capture_rights(&chat_id).unwrap());
    h.journal
        .start_run(
            garcon_contract::workflows::WorkflowRunOrigin::Chat {
                chat_id: chat_id.clone(),
            },
            request,
        )
        .await
        .unwrap();
    chat_id
}

#[test]
fn chat_workflow_checks_ownership_and_policy_again_after_waiting() -> TestResult {
    on_local(async {
        for owned in [false, true] {
            let running = Rc::new(RefCell::new(vec!["ordinary".into()]));
            let h = limited(1, running.clone()).await?;
            let parent = start_chat_workflow(
                &h,
                r#"
async def run(wf, inputs):
    return await wf.resume_chat_blocking("1700000000000001", "Continue.")
workflow(name="Owned resume", run=run)
"#,
            )
            .await;
            let registry = &h.driver.deps.registry;
            let child = workflow_chat("1700000000000001");
            if owned {
                let mut reservation = registry.reserve_workflow_child(child.id.clone(), RUN)?;
                reservation.bind_owner = true;
                registry.register_chat(child, Some(&reservation))?;
            } else {
                registry.add_chat(child)?;
            }
            h.driver.wake(RUN);
            if owned {
                until("the owned resume waits", || {
                    h.driver.deps.sessions.waiting() == 1
                })
                .await;
                let policy = registry.script_policy(&parent).unwrap();
                registry
                    .set_chat_script_permissions(
                        &parent,
                        policy.revision,
                        garcon_contract::script_permissions::ScriptPermissions::OFF,
                    )
                    .await?;
                running.borrow_mut().clear();
                h.driver.deps.sessions.capacity_changed();
            }
            h.until_attempts("refused before dispatch", |items| {
                items
                    .first()
                    .is_some_and(|a| a.status == AttemptStatus::Failed)
            })
            .await;
            assert_eq!(h.run().await.summary.budget.launches_used, 1);
            assert_eq!(h.workspace.resume_calls.get(), 0);
            h.close().await;
        }
        Ok(())
    })
}

#[test]
fn chat_workflow_discards_reads_on_revocation_and_keeps_the_original_scope() {
    use garcon_contract::script_permissions::{ExecutorScope, ScriptLimit, ScriptPreset};
    on_local(async {
        let h = Harness::open().await;
        h.workspace.rules.borrow_mut().scope = ExecutorScope::Direct;
        let parent = start_chat_workflow(
            &h,
            r#"
async def run(wf, inputs):
    return await wf.list_chats(limit=1)
workflow(name="Read", run=run)
"#,
        )
        .await;
        h.driver
            .deps
            .registry
            .remove_chat(
                &parent,
                garcon_chats::store::ChatRemovalReason::UserDeletion,
            )
            .unwrap();
        h.workspace.rules.borrow_mut().scope = ExecutorScope::AllExecutors;
        let (release, held) = oneshot::channel();
        h.workspace.hold.replace(Some(held));
        h.driver.wake(RUN);
        until("read started", || !h.workspace.calls.borrow().is_empty()).await;
        assert_eq!(h.workspace.read_scope.borrow().as_deref(), Some(EXECUTOR));
        h.workspace.rules.borrow_mut().limit = ScriptLimit::Preset(ScriptPreset::Off);
        release.send(()).unwrap();
        h.until_attempts("discard after executor revocation", |items| {
            items
                .first()
                .is_some_and(|a| a.status == AttemptStatus::Failed)
        })
        .await;
        h.close().await;
    });
}

#[test]
fn chat_workflow_steers_its_own_chat_and_rechecks_ownership_before_reading() -> TestResult {
    on_local(async {
        for removed in [false, true] {
            let h = Harness::open().await;
            start_chat_workflow(
                &h,
                r#"
async def run(wf, inputs):
    return (await wf.resume_chat_blocking("1700000000000001", "Guide.", allow_steer=True))["text"]
workflow(name="Guide", run=run)
"#,
            )
            .await;
            let registry = &h.driver.deps.registry;
            let child = workflow_chat("1700000000000001");
            let mut reservation = registry.reserve_workflow_child(child.id.clone(), RUN)?;
            reservation.bind_owner = true;
            registry.register_chat(child, Some(&reservation))?;
            h.driver.wake(RUN);
            until("guidance delivery", || {
                !h.workspace.resume_inputs.borrow().is_empty()
            })
            .await;
            let turn = h.workspace.resume_inputs.borrow()[0].0.clone();
            assert_eq!(turn.turn_id, "active");
            if removed {
                registry.remove_chat(
                    &turn.chat_id,
                    garcon_chats::store::ChatRemovalReason::UserDeletion,
                )?;
            }
            h.managed.succeed(&turn, "Synthetic answer");
            let expected = if removed {
                AttemptStatus::Failed
            } else {
                AttemptStatus::Succeeded
            };
            h.until_attempts("checked answer", |attempts| {
                attempts.first().is_some_and(|a| a.status == expected)
            })
            .await;
            h.close().await;
        }
        Ok(())
    })
}

#[test]
fn chat_workflow_commands_require_same_executor_bypass_or_exact_approval() {
    on_local(async {
        for (mode, executor, allowed) in [
            (PermissionMode::Default, EXECUTOR, false),
            (PermissionMode::BypassPermissions, "remote-b", false),
            (PermissionMode::BypassPermissions, EXECUTOR, true),
        ] {
            let h = Harness::open().await;
            let mut parent = workflow_chat("1700000000000009");
            parent.entry.permission_mode = mode;
            let chat_id = parent.id.clone();
            h.driver.deps.registry.add_chat(parent).unwrap();
            let mut request = h.start_request(SHELL, 1);
            request.snapshot.chat_rights = Some(h.driver.capture_rights(&chat_id).unwrap());
            h.journal
                .start_run(
                    garcon_contract::workflows::WorkflowRunOrigin::Chat { chat_id },
                    request,
                )
                .await
                .unwrap();
            h.admission
                .for_action("print", agent_launch(executor, "shell", "shell"));
            h.driver.wake(RUN);
            if allowed {
                h.until_dispatched(1).await;
                let command = h.managed.dispatched(0);
                assert!(!command.fence.is_closed());
                h.workspace.rules.borrow_mut().limit =
                    garcon_contract::script_permissions::ScriptLimit::Preset(
                        garcon_contract::script_permissions::ScriptPreset::Off,
                    );
                assert!(command.fence.is_closed());
                let claimed = h.stop().await;
                h.driver.cancel_run(RUN, claimed).await;
            } else {
                h.until_attempts("denied command", |attempts| {
                    attempts
                        .first()
                        .is_some_and(|a| a.status == AttemptStatus::Failed)
                })
                .await;
                assert_eq!(h.managed.count(), 0);
            }
            h.close().await;
        }
    });
}
