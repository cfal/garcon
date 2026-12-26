use super::sessions::limited;
use super::*;

use garcon_contract::executors::AgentExecutionTarget;
use garcon_interface::integration::AgentIntegration;

pub(super) struct Agents;
impl garcon_remote_client::directory::ExecutionIntegrationDirectory for Agents {
    fn require_integration(
        &self,
        target: &AgentExecutionTarget,
    ) -> ExecutionOperationResult<Rc<AgentIntegration>> {
        let mut agent = crate::server::tests::workflow_integration(&target.agent_id);
        Rc::get_mut(&mut agent)
            .unwrap()
            .descriptor
            .supported_permission_modes
            .extend([PermissionMode::Plan, PermissionMode::BypassPermissions]);
        Ok(agent)
    }
    fn known_integration(&self, target: &AgentExecutionTarget) -> Option<Rc<AgentIntegration>> {
        self.require_integration(target).ok()
    }
    fn integrations_for(&self, _: &str) -> ExecutionOperationResult<Vec<Rc<AgentIntegration>>> {
        unreachable!()
    }
    fn is_ready(&self, _: &str) -> bool {
        true
    }
}

type TestResult = Result<(), Box<dyn std::error::Error>>;

pub(super) fn workflow_chat(id: &str) -> garcon_chats::store::NewChatRegistryEntry {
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

fn register_owned_child(
    registry: &Rc<garcon_chats::store::ChatRegistry>,
    child: garcon_chats::store::NewChatRegistryEntry,
) -> TestResult {
    let mut reservation = registry.reserve_workflow_child(child.id.clone(), RUN)?;
    reservation.bind_owner = true;
    registry.register_chat(child, Some(&reservation))?;
    Ok(())
}

fn set_mode(
    registry: &Rc<garcon_chats::store::ChatRegistry>,
    id: &ChatId,
    mode: PermissionMode,
) -> TestResult {
    registry.update_chat(
        id,
        garcon_chats::store::ChatRegistryPatch {
            permission_mode: Some(mode),
            ..Default::default()
        },
    )?;
    Ok(())
}

async fn set_permissions(
    registry: &Rc<garcon_chats::store::ChatRegistry>,
    id: &ChatId,
    permissions: garcon_contract::script_permissions::ScriptPermissions,
) -> TestResult {
    let policy = registry.script_policy(id).unwrap();
    registry
        .set_chat_script_permissions(id, policy.revision, permissions)
        .await?;
    Ok(())
}

async fn start_chat_workflow(h: &Harness, source: &str) -> ChatId {
    let parent = workflow_chat("1700000000000009");
    let chat_id = parent.id.clone();
    h.driver.deps.registry.add_chat(parent).unwrap();
    let mut request = h.start_request(source, 2);
    request.snapshot.chat_rights = Some(h.driver.workflow_ceiling(&chat_id).unwrap());
    h.start_run(request).await;
    chat_id
}

#[test]
fn chat_workflow_without_stored_rights_blocks_before_dispatch() -> TestResult {
    on_local(async {
        let h = Harness::open().await;
        start_chat_workflow(&h, ONE_AGENT).await;
        let path = h
            .dir
            .path()
            .join("workflow-runs")
            .join(RUN)
            .join("journal.sqlite");
        assert_eq!(rusqlite::Connection::open(path)?.execute(
            "UPDATE execution_state SET snapshot_json=json_remove(snapshot_json, '$.chatRights') WHERE id=?",
            [RUN],
        )?, 1);
        h.driver.wake(RUN);
        let run = h
            .until_run("missing rights", |r| r.summary.status == RunStatus::Failed)
            .await;
        assert!(
            matches!(run.terminal, Some(RunTerminal::Failed { diagnostic })
            if diagnostic.message == "The run has no verified starting chat permissions.")
        );
        assert_eq!(h.managed.count(), 0);
        h.close().await;
        Ok(())
    })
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
                register_owned_child(registry, child)?;
            } else {
                registry.add_chat(child)?;
            }
            h.driver.wake(RUN);
            if owned {
                until("the owned resume waits", || {
                    h.driver.deps.sessions.waiting() == 1
                })
                .await;
                set_permissions(
                    registry,
                    &parent,
                    garcon_contract::script_permissions::ScriptPermissions::OFF,
                )
                .await?;
                running.borrow_mut().clear();
                h.driver.deps.sessions.capacity_changed();
            }
            if owned {
                until("paused before claim", || {
                    h.driver.state.borrow().deferred.contains_key(RUN)
                })
                .await;
                assert_eq!(h.run().await.summary.budget.launches_used, 0);
                assert_eq!(h.workspace.resume_calls.get(), 0);
                h.close().await;
                continue;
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
        let slots = h
            .driver
            .workspace_gate
            .acquire_many(super::super::WORKSPACE_CONCURRENCY as u32)
            .await
            .unwrap();
        h.driver.wake(RUN);
        until("workspace queued", || {
            !h.driver.state.borrow().workspace_calls.is_empty()
        })
        .await;
        let original = h.workspace.rules.borrow().limit.clone();
        h.workspace.rules.borrow_mut().limit = ScriptLimit::Preset(ScriptPreset::Off);
        drop(slots);
        until("permission pause", || {
            h.driver
                .state
                .borrow()
                .deferred
                .get(RUN)
                .is_some_and(|d| d.retry == super::super::recovery::Retry::Rights)
        })
        .await;
        assert!(h.attempts().await.is_empty());
        assert!(h.workspace.calls.borrow().is_empty());
        h.workspace.rules.borrow_mut().limit = original;
        h.driver.rights_changed();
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
        for revoked in [false, true] {
            let h = Harness::open().await;
            let parent = start_chat_workflow(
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
            register_owned_child(registry, child)?;
            h.driver.wake(RUN);
            until("guidance delivery", || {
                !h.workspace.resume_inputs.borrow().is_empty()
            })
            .await;
            let turn = h.workspace.resume_inputs.borrow()[0].0.clone();
            assert_eq!(turn.turn_id, "active");
            let original = registry.script_policy(&parent).unwrap();
            if revoked {
                set_permissions(
                    registry,
                    &parent,
                    garcon_contract::script_permissions::ScriptPermissions::OFF,
                )
                .await?;
            }
            h.managed.succeed(&turn, "Synthetic answer");
            h.until_attempts("actual outcome", |attempts| {
                attempts
                    .first()
                    .is_some_and(|a| a.status == AttemptStatus::Succeeded)
            })
            .await;
            if revoked {
                until("permission pause", || {
                    h.driver.state.borrow().deferred.contains_key(RUN)
                })
                .await;
                let run = h.run().await;
                assert!(run.terminal.is_none());
                assert_eq!(
                    h.driver
                        .deferred_diagnostic(RUN, run.summary.journal_version)
                        .unwrap()
                        .code,
                    "workflow-permission-required"
                );
                set_permissions(registry, &parent, original.chat_script_permissions).await?;
            }
            let done = h
                .until_run("resumed", |run| run.summary.status == RunStatus::Completed)
                .await;
            assert_eq!(
                done.terminal,
                Some(RunTerminal::Completed {
                    result: json!("Synthetic answer")
                })
            );
            assert_eq!(h.workspace.resume_calls.get(), 1);
            h.close().await;
        }
        Ok(())
    })
}

#[test]
fn chat_workflow_commands_require_same_executor_bypass_or_exact_approval() {
    on_local(async {
        for (mode, executor, revoke, allowed) in [
            (PermissionMode::Default, EXECUTOR, false, false),
            (PermissionMode::BypassPermissions, "remote-b", false, false),
            (PermissionMode::BypassPermissions, EXECUTOR, false, true),
            (PermissionMode::BypassPermissions, EXECUTOR, true, false),
        ] {
            let h = Harness::open().await;
            let mut parent = workflow_chat("1700000000000009");
            parent.entry.permission_mode = mode;
            let chat_id = parent.id.clone();
            h.driver.deps.registry.add_chat(parent).unwrap();
            let mut request = h.start_request(SHELL, 1);
            request.snapshot.chat_rights = Some(h.driver.workflow_ceiling(&chat_id).unwrap());
            if revoke {
                set_mode(&h.driver.deps.registry, &chat_id, PermissionMode::Default).unwrap();
            }
            let stored = request.snapshot.chat_rights.as_ref().unwrap();
            assert_eq!(
                h.driver
                    .rights(stored)
                    .unwrap()
                    .command_needs_approval(executor),
                !allowed
            );
            h.start_run(request).await;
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

#[test]
fn chat_workflow_get_turn_refusal_never_replays_saved_text() -> TestResult {
    on_local(async {
        let h = Harness::open().await;
        start_chat_workflow(
            &h,
            r#"
async def run(wf, inputs):
    receipt = await wf.resume_chat("1700000000000001", "Continue.")
    await wf.ask("Read?", name="gate", choices=[{"id":"yes"}])
    return (await wf.get_turn(receipt))["text"]
workflow(name="Delayed read", run=run)
"#,
        )
        .await;
        let registry = &h.driver.deps.registry;
        let child = workflow_chat("1700000000000001");
        register_owned_child(registry, child)?;
        h.driver.wake(RUN);
        let ops = h
            .until_operations("gate", |ops| pending_decisions(ops).len() == 1)
            .await;
        let turn = h.workspace.resume_inputs.borrow()[0].0.clone();
        h.managed.succeed(&turn, "Private answer");
        until("answer saved", || h.managed.watches.borrow().is_empty()).await;
        assert!(h.attempts().await[0].turn.is_some());
        registry.remove_chat(
            &turn.chat_id,
            garcon_chats::store::ChatRemovalReason::UserDeletion,
        )?;
        h.decide(&pending_decisions(&ops)[0].id, "yes", WorkflowData::new())
            .await;
        h.until_operations("refused read", |ops| {
            ops.iter().any(|op| {
                op.kind == WorkflowOperationKind::GetTurn
                    && op.status == WorkflowOperationStatus::Failed
            })
        })
        .await;
        until("replay finished", || {
            !h.driver.state.borrow().passes.contains_key(RUN)
        })
        .await;
        let run = h.run().await;
        assert_ne!(run.summary.status, RunStatus::Completed);
        assert!(!format!("{:?}", run.terminal).contains("Private answer"));
        assert!(!h.driver.state.borrow().deferred.contains_key(RUN));
        h.close().await;
        Ok(())
    })
}

#[test]
fn chat_workflow_start_and_fork_keep_the_original_limits_after_reopening() -> TestResult {
    use garcon_contract::script_permissions::{ExecutorScope, ScriptLimit, ScriptPreset};
    on_local(async {
        let h = Harness::open().await;
        use garcon_contract::script_permissions::ScriptPermissionKey as Key;
        h.workspace.rules.borrow_mut().limit = ScriptLimit::Preset(ScriptPreset::Standard);
        let parent = workflow_chat("1700000000000009");
        let chat_id = parent.id.clone();
        h.driver.deps.registry.add_chat(parent)?;
        let mut request = h.start_request(REVIEW, 2);
        let mut rights = h.driver.workflow_ceiling(&chat_id)?;
        rights.approved.extend([Key::RunChildChats, Key::ForkChat]);
        for (action, prompt, fork) in [("write", "Draft.", false), ("fix", "Revise.", true)] {
            rights
                .approved_launches
                .insert(super::super::rights::approval_key(
                    action,
                    &launch(EXECUTOR, "synthetic-model"),
                    Some(prompt),
                    fork,
                    fork,
                ));
        }
        request.snapshot.chat_rights = Some(rights);
        h.start_run(request).await;
        let limits = h.run().await.snapshot.chat_rights.unwrap().permissions;
        h.workspace.rules.borrow_mut().scope = ExecutorScope::AllExecutors;
        h.driver.wake(RUN);
        h.until_dispatched(1).await;
        let first = h.managed.dispatched(0);
        assert_eq!(
            h.driver
                .deps
                .registry
                .get_chat(&first.turn.chat_id)
                .unwrap()
                .script_permissions,
            limits
        );
        h.managed.succeed(&first.turn, "First");
        let ops = h
            .until_operations("review", |ops| pending_decisions(ops).len() == 1)
            .await;
        h.driver.deps.registry.flush().await?;
        let (h, _) = h.restart().await;
        assert_eq!(
            h.driver
                .deps
                .registry
                .get_chat(&first.turn.chat_id)
                .unwrap()
                .script_permissions,
            limits
        );
        h.decide(
            &pending_decisions(&ops)[0].id,
            "revise",
            WorkflowData::from([("feedback".into(), json!("Revise"))]),
        )
        .await;
        h.until_dispatched(1).await;
        let fork = h.managed.dispatched(0);
        assert!(fork.checkpoint.is_some());
        assert_eq!(
            h.driver
                .deps
                .registry
                .get_chat(&fork.turn.chat_id)
                .unwrap()
                .script_permissions,
            limits
        );
        h.managed.succeed(&fork.turn, "Next");
        h.until_operations("review again", |ops| pending_decisions(ops).len() == 1)
            .await;
        h.close().await;
        Ok(())
    })
}

#[test]
fn chat_workflow_step_permissions_follow_the_live_chat_even_without_a_parent_link() -> TestResult {
    use WorkflowWorkspaceCall as Call;
    use garcon_contract::{
        chat_search::ChatSearchSort,
        scheduled_prompts::{ScheduleForChatFirstRun, ScheduledPromptBusyBehavior},
        script::ScriptSchedule,
        script_permissions::{ScriptPermissions, ScriptPreset},
        ticket_commands::{TicketMutationPayload, TicketMutationTarget, TicketReadPayload},
        workspace_reads::{ReadChatRequest, SearchTranscriptsRequest},
    };
    on_local(async {
        let h = Harness::open().await;
        let parent = start_chat_workflow(&h, ONE_AGENT).await;
        let registry = &h.driver.deps.registry;
        let child = workflow_chat("1700000000000001");
        let id = child.id.clone();
        register_owned_child(registry, child)?;
        let stored = h.run().await.snapshot.chat_rights.unwrap();
        let calls = [
            Call::ListChats {
                filter: None,
                limit: 1,
                offset: 0,
            },
            Call::SearchTranscripts {
                request: SearchTranscriptsRequest {
                    role: None,
                    query: "note".into(),
                    filter: None,
                    sort: ChatSearchSort::Activity,
                    offset: 0,
                    limit: 1,
                    snippet_limit: 1,
                },
            },
            Call::ReadChat {
                request: ReadChatRequest {
                    text_limit: None,
                    chat_id: id.clone(),
                    ordinal: None,
                    before: 0,
                    after: 0,
                    limit: Some(1),
                    included_categories: vec![],
                    transcript_view_id: None,
                },
            },
            Call::CaptureCheckpoint {
                chat_id: id.clone(),
            },
            Call::StopAgent {
                chat_id: id.clone(),
                turn_id: None,
            },
            Call::TicketRead {
                payload: TicketReadPayload::List {
                    query: Default::default(),
                },
            },
            Call::TicketWrite {
                payload: TicketMutationPayload::Claim(TicketMutationTarget {
                    ticket_id: "test".into(),
                    expected_revision: 1,
                }),
            },
            Call::SchedulePrompt {
                chat_id: id.clone(),
                schedule: ScriptSchedule {
                    first_run: ScheduleForChatFirstRun::AfterInterval,
                    interval_minutes: Some(10),
                    end_at: None,
                    busy: ScheduledPromptBusyBehavior::Skip,
                    body: "Test".into(),
                },
            },
        ];
        let resume = || h.driver.authorize_resume(RUN, Some(&stored), &id, false);
        assert!(resume().is_ok());
        h.workspace.archived.replace(Some(id.clone()));
        assert!(resume().is_err());
        h.workspace.archived.replace(Some(parent.clone()));
        assert!(resume().is_ok());
        assert!(
            h.driver
                .authorize_resume(RUN, Some(&stored), &id, true)
                .is_err()
        );
        h.workspace.archived.take();
        set_mode(registry, &id, PermissionMode::BypassPermissions)?;
        assert!(resume().is_err());
        set_mode(registry, &id, PermissionMode::Default)?;
        let mut prior = stored.clone();
        prior.source.permission_mode = PermissionMode::BypassPermissions;
        set_mode(registry, &id, PermissionMode::ManualBypass)?;
        assert!(
            h.driver
                .authorize_resume(RUN, Some(&prior), &id, false)
                .is_err()
        );
        set_mode(registry, &id, PermissionMode::Default)?;
        set_mode(registry, &parent, PermissionMode::BypassPermissions)?;
        let mut run = super::super::pass::RunContext {
            run_id: RUN.into(),
            snapshot: h.run().await.snapshot,
            origin: garcon_contract::workflows::WorkflowRunOriginKind::Chat,
            version: 1,
            pending_bypass: Default::default(),
            approved_scopes: vec![],
            script_profile: Default::default(),
            fork_permissions: ManagedForkPermissionPolicy::SourceCeiling,
        };
        let source = garcon_stores::workflows::records::CheckpointCapture {
            chat_id: id.to_string(),
            executor_id: EXECUTOR.into(),
            route: checkpoint(&ManagedTurnKey {
                chat_id: id.clone(),
                turn_id: "turn".into(),
            })
            .route,
            view_id: "view".into(),
            ordinal: 3,
            source_turn_id: "turn".into(),
            anchor_ordinal: 1,
            agent_ownership_epoch: registry.get_chat(&id).unwrap().agent_ownership_epoch,
        };
        h.workspace.rules.borrow_mut().scope =
            garcon_contract::script_permissions::ExecutorScope::AllExecutors;
        run.snapshot.chat_rights.as_mut().unwrap().scope =
            garcon_contract::script_permissions::ExecutorScope::Direct;
        let mut remote = super::super::attempt::Prepared {
            run_only: false,
            approved_command: false,
            operation_id: "remote".into(),
            kind: WorkflowOperationKind::StartAgent,
            signal: None,
            action_index: 0,
            data: Default::default(),
            source: None,
            launch: launch("remote-a", "synthetic-model"),
        };
        assert_eq!(
            h.driver.authorize_launch(&run, &remote).unwrap_err(),
            "The child would have broader script rights than the starting chat."
        );
        remote.launch.script_permissions = Some(
            garcon_contract::script_permissions::ScriptLimit::Preset(ScriptPreset::Off),
        );
        assert_eq!(
            h.driver.authorize_launch(&run, &remote).unwrap_err(),
            "This step requires approval that the workflow did not receive."
        );
        remote.launch = launch(EXECUTOR, "synthetic-model");
        assert!(h.driver.authorize_launch(&run, &remote).is_ok());
        {
            let mut pinned = run.snapshot.chat_rights.clone().unwrap();
            let action = &run.snapshot.program.actions[0];
            let prompt = action.prompt.as_deref().or(action.script.as_deref());
            remote.launch.project_path = "/approved".into();
            assert!(h.driver.authorize_launch(&run, &remote).is_err());
            pinned
                .approved_launches
                .insert(super::super::rights::approval_key(
                    &action.id,
                    &remote.launch,
                    prompt,
                    false,
                    false,
                ));
            let baseline = run.snapshot.chat_rights.replace(pinned);
            assert!(h.driver.authorize_launch(&run, &remote).is_ok());
            let approved = remote.launch.clone();
            for field in [
                "executor", "folder", "agent", "model", "provider", "endpoint", "mode", "scripts",
                "revision", "effort", "prompt", "data",
            ] {
                match field {
                    "executor" => remote.launch.executor_id = "remote-b".into(),
                    "folder" => remote.launch.project_path = "/other".into(),
                    "agent" => remote.launch.agent_id = "other".into(),
                    "model" => remote.launch.selection.model_selection.model = "different".into(),
                    "provider" => {
                        remote.launch.selection.model_selection.api_provider_id =
                            Some("provider".into())
                    }
                    "endpoint" => {
                        remote.launch.selection.model_selection.model_endpoint_id =
                            Some("endpoint".into())
                    }
                    "mode" => {
                        remote.launch.selection.permission_mode = PermissionMode::BypassPermissions
                    }
                    "scripts" => {
                        remote.launch.script_permissions =
                            Some(garcon_contract::script_permissions::ScriptLimit::Preset(
                                ScriptPreset::Off,
                            ))
                    }
                    "revision" => remote.launch.provider_revision = Some(9),
                    "effort" => remote.launch.selection.thinking_mode = ThinkingMode::High,
                    "prompt" => {
                        remote.data.insert("prompt".into(), json!("Other"));
                    }
                    "data" => {
                        remote.data.insert("data".into(), json!({"extra":true}));
                    }
                    _ => unreachable!(),
                }
                assert!(h.driver.authorize_launch(&run, &remote).is_err(), "{field}");
                remote.launch = approved.clone();
                remote.data.clear();
            }
            remote.run_only = true;
            remote.data.insert("data".into(), json!({"extra":true}));
            assert!(h.driver.authorize_launch(&run, &remote).is_ok());
            remote.run_only = false;
            remote.data.clear();
            remote.launch = launch(EXECUTOR, "answer-model");
            assert!(h.driver.authorize_launch(&run, &remote).is_ok());
            remote.launch = launch(EXECUTOR, "synthetic-model");
            run.snapshot.chat_rights = baseline;
        }
        registry
            .install_agent_ownership(
                &parent,
                Some(uuid::Uuid::new_v4().to_string()),
                "/other".into(),
                Default::default(),
            )
            .await?;
        assert_eq!(
            h.driver.authorize_launch(&run, &remote).unwrap_err(),
            "The child would have broader script rights than the starting chat."
        );
        registry
            .install_agent_ownership(
                &parent,
                None,
                "/synthetic/project".into(),
                Default::default(),
            )
            .await?;
        for preset in [
            ScriptPreset::Privileged,
            ScriptPreset::Standard,
            ScriptPreset::Off,
        ] {
            set_permissions(registry, &parent, ScriptPermissions::Preset(preset)).await?;
            let mut handed = stored.clone();
            handed.epoch = "previous".into();
            handed
                .approved
                .insert(garcon_contract::script_permissions::ScriptPermissionKey::RunChildChats);
            handed.source.permission_mode = PermissionMode::BypassPermissions;
            run.snapshot.chat_rights = Some(handed.clone());
            for (kind, signal) in [
                (WorkflowOperationKind::StartAgent, None),
                (WorkflowOperationKind::Fork, None),
                (WorkflowOperationKind::Shell, None),
                (WorkflowOperationKind::Agent, Some("finding".to_owned())),
            ] {
                let prepared = super::super::attempt::Prepared {
                    run_only: false,
                    approved_command: false,
                    operation_id: "step".into(),
                    kind,
                    signal,
                    action_index: 0,
                    data: Default::default(),
                    source: (kind == WorkflowOperationKind::Fork).then(|| source.clone()),
                    launch: if kind == WorkflowOperationKind::Shell {
                        agent_launch(EXECUTOR, "shell", "shell")
                    } else {
                        launch(EXECUTOR, "synthetic-model")
                    },
                };
                assert_eq!(
                    h.driver.authorize_launch(&run, &prepared).is_ok(),
                    preset == ScriptPreset::Privileged,
                    "{kind:?} {preset:?}"
                );
            }
            assert_eq!(
                h.driver
                    .authorize_resume(RUN, Some(&handed), &id, false)
                    .is_ok(),
                preset != ScriptPreset::Off
            );
            for call in &calls {
                let allowed = h
                    .driver
                    .rights(&handed)
                    .and_then(|r| r.workspace(RUN, call))
                    .is_ok();
                let expected = match call {
                    Call::TicketWrite { .. } | Call::SchedulePrompt { .. } => false,
                    Call::CaptureCheckpoint { .. } => preset == ScriptPreset::Privileged,
                    _ => preset != ScriptPreset::Off,
                };
                assert_eq!(allowed, expected, "{preset:?} {call:?}");
            }
        }
        h.close().await;
        Ok(())
    })
}

#[test]
fn chat_workflow_refuses_out_of_scope_targets_before_readiness_or_launch_checks() {
    on_local(async {
        for source in [ONE_AGENT, signals::SIGNAL_FAN_OUT] {
            let h = Harness::open().await;
            let remote = if source == ONE_AGENT {
                source.replace("name=\"write\"","name=\"write\", project=create_project_spec(executor_id=\"remote-a\", project_path=\"/test\")")
            } else {
                source.replace("name=\"producer\"","name=\"producer\", project=create_project_spec(executor_id=\"remote-a\", project_path=\"/test\")")
            };
            start_chat_workflow(&h, &remote).await;
            h.driver.wake(RUN);
            h.until_attempts("outside scope", |a| {
                a.first().is_some_and(|a| a.status == AttemptStatus::Failed)
            })
            .await;
            assert_eq!(h.admission.probes.get(), 0);
            assert_eq!(h.admission.calls.get(), 0);
            assert_eq!(h.managed.count(), 0);
            h.close().await;
        }
    });
}

#[test]
fn chat_workflow_signal_producer_records_real_outcome_after_revocation() {
    use garcon_contract::script_permissions::{ScriptLimit, ScriptPreset};
    on_local(async {
        for uncertain in [false, true] {
            let h = Harness::open().await;
            start_chat_workflow(&h, signals::SIGNAL_FAN_OUT).await;
            h.driver.wake(RUN);
            h.until_dispatched(1).await;
            let turn = h.managed.dispatched(0).turn;
            h.until_attempts("producer confirmed", |a| a[0].chat_confirmed)
                .await;
            h.workspace.rules.borrow_mut().limit = ScriptLimit::Preset(ScriptPreset::Off);
            if uncertain {
                h.managed.emit(
                    &turn,
                    ManagedTurnEvent::Settled {
                        evidence: ManagedTurnEvidence::Unknown {
                            reason: ManagedUnknownReason::PublicationGap,
                        },
                    },
                );
            } else {
                h.managed.succeed(&turn, "Private");
            }
            let attempts = h
                .until_attempts("outcome preserved", |a| {
                    a[0].status != AttemptStatus::Claimed
                })
                .await;
            assert_eq!(
                attempts[0].status,
                if uncertain {
                    AttemptStatus::Unknown
                } else {
                    AttemptStatus::Succeeded
                }
            );
            assert!(!attempts[0].can_retry);
            if !uncertain {
                until("results held", || {
                    h.driver.state.borrow().deferred.contains_key(RUN)
                })
                .await;
                h.workspace.rules.borrow_mut().limit =
                    ScriptLimit::Preset(ScriptPreset::Privileged);
                h.driver.rights_changed();
                h.until_run("allowed again", |r| {
                    r.summary.status == RunStatus::Completed
                })
                .await;
                assert_eq!(h.managed.count(), 1);
            }
            h.close().await;
        }
    });
}

#[test]
fn chat_workflow_resume_requires_a_matching_plan_when_child_chats_needed_approval() -> TestResult {
    use garcon_contract::script_permissions::ScriptPermissionKey;
    on_local(async {
        let h = Harness::open().await;
        let registry = &h.driver.deps.registry;
        let parent = workflow_chat("1700000000000009");
        let chat_id = parent.id.clone();
        registry.add_chat(parent)?;
        let mut request = h.start_request(
            r#"
async def run(wf, inputs):
    return await wf.resume_chat("1700000000000001", "Continue.")
workflow(name="Resume", run=run)
"#,
            1,
        );
        let mut rights = h.driver.workflow_ceiling(&chat_id).unwrap();
        rights.approved.insert(ScriptPermissionKey::RunChildChats);
        request.snapshot.chat_rights = Some(rights);
        h.start_run(request).await;
        register_owned_child(registry, workflow_chat("1700000000000001"))?;
        h.driver.wake(RUN);
        let attempts = h
            .until_attempts("unapproved resume", |items| {
                items
                    .first()
                    .is_some_and(|a| a.status == AttemptStatus::Failed)
            })
            .await;
        assert_eq!(
            attempts[0].reason.as_deref(),
            Some("This resume does not match the approved prompt, data or child chat settings.")
        );
        assert_eq!(h.workspace.resume_calls.get(), 0);
        h.close().await;
        Ok(())
    })
}

#[test]
fn chat_workflow_resume_and_steer_check_mode_and_archive_at_claim_and_dispatch() -> TestResult {
    on_local(async {
        for (steer, late) in [(true, true), (false, true), (true, false), (false, false)] {
            let h = Harness::open().await;
            let source = format!(
                r#"
async def run(wf, inputs):
    return await wf.resume_chat("1700000000000001", "Continue.", allow_steer={})
workflow(name="Resume", run=run)
"#,
                if steer { "True" } else { "False" }
            );
            start_chat_workflow(&h, &source).await;
            let registry = &h.driver.deps.registry;
            let child = workflow_chat("1700000000000001");
            let id = child.id.clone();
            register_owned_child(registry, child)?;
            let revoke = || {
                if steer {
                    h.workspace.archived.replace(Some(id.clone()));
                } else {
                    set_mode(registry, &id, PermissionMode::ManualBypass).unwrap();
                }
            };
            if late {
                let (release, held) = oneshot::channel();
                h.workspace.resume_hold.replace(Some(held));
                h.driver.wake(RUN);
                until("waiting to dispatch", || {
                    h.workspace.resume_calls.get() == 1
                })
                .await;
                revoke();
                release.send(()).unwrap();
            } else {
                revoke();
                h.driver.wake(RUN);
            }
            h.until_attempts("refused", |a| {
                a.first().is_some_and(|a| a.status == AttemptStatus::Failed)
            })
            .await;
            assert_eq!(h.workspace.resume_calls.get(), usize::from(late));
            assert!(h.workspace.resume_inputs.borrow().is_empty());
            h.close().await;
        }
        Ok(())
    })
}

#[test]
fn chat_workflow_replays_the_result_that_preceded_a_child_change() -> TestResult {
    use garcon_chats::store::{ChatRegistryPatch, ChatRemovalReason};
    on_local(async {
        for change in ["handoff", "move", "delete"] {
            let h = Harness::open().await;
            start_chat_workflow(&h, REVIEW).await;
            h.driver.wake(RUN);
            h.until_dispatched(1).await;
            let turn = h.managed.dispatched(0).turn;
            h.managed.succeed(&turn, "Original");
            let ops = h
                .until_operations("review", |ops| pending_decisions(ops).len() == 1)
                .await;
            let registry = &h.driver.deps.registry;
            match change {
                "delete" => {
                    registry.remove_chat(&turn.chat_id, ChatRemovalReason::UserDeletion)?;
                }
                "move" => {
                    registry
                        .install_agent_ownership(
                            &turn.chat_id,
                            Some(uuid::Uuid::new_v4().to_string()),
                            "/other".into(),
                            Default::default(),
                        )
                        .await?;
                }
                _ => {
                    registry
                        .install_agent_ownership(
                            &turn.chat_id,
                            None,
                            "/synthetic/project".into(),
                            ChatRegistryPatch {
                                agent_ownership_epoch: Some(uuid::Uuid::new_v4().to_string()),
                                ..Default::default()
                            },
                        )
                        .await?;
                }
            }
            assert!(
                registry
                    .snapshot()
                    .workflow_child(RUN, &turn.chat_id)
                    .is_err()
            );
            h.decide(
                &pending_decisions(&ops)[0].id,
                "approve",
                Default::default(),
            )
            .await;
            let run = h
                .until_run("approved original", |r| {
                    r.summary.status == RunStatus::Completed
                })
                .await;
            assert_eq!(
                run.terminal,
                Some(RunTerminal::Completed {
                    result: json!("Original")
                })
            );
            assert_eq!(h.managed.count(), 1);
            h.close().await;
        }
        Ok(())
    })
}

#[test]
fn chat_workflow_pauses_offline_probes_until_scripts_return() -> TestResult {
    use garcon_contract::script_permissions::ScriptPermissions;
    on_local(async {
        let h = Harness::open().await;
        let parent = start_chat_workflow(&h, signals::SIGNAL_FAN_OUT).await;
        h.admission.script_down.set(true);
        h.driver.wake(RUN);
        until("waiting on executor", || {
            h.driver.state.borrow().deferred.contains_key(RUN)
        })
        .await;
        let count = h.admission.probes.get();
        let registry = &h.driver.deps.registry;
        let policy = registry.script_policy(&parent).unwrap();
        set_permissions(registry, &parent, ScriptPermissions::OFF).await?;
        until("permission pause", || {
            h.driver
                .state
                .borrow()
                .deferred
                .get(RUN)
                .is_some_and(|d| d.retry == super::super::recovery::Retry::Rights)
        })
        .await;
        assert_eq!(h.admission.probes.get(), count);
        h.admission.script_down.set(false);
        set_permissions(registry, &parent, policy.chat_script_permissions).await?;
        h.until_dispatched(1).await;
        h.managed.succeed(&h.managed.dispatched(0).turn, "Done");
        h.until_run("complete", |r| r.summary.status == RunStatus::Completed)
            .await;
        h.close().await;
        Ok(())
    })
}

#[test]
fn chat_workflow_bypass_uses_the_same_authority_for_literal_and_computed_folders() {
    on_local(async {
        let source = r#"
async def run(wf, inputs):
    await wf.start_chat("Static.", name="static")
    return await wf.start_chat("Dynamic.", name="dynamic", project=inputs["folder"])
workflow(name="Start", inputs={"folder":"project"}, run=run)
"#;
        for mode in [PermissionMode::Default, PermissionMode::BypassPermissions] {
            let context = Rc::new(super::super::super::test_support::FakeLaunchContext::new());
            context
                .permission_mode
                .replace(PermissionMode::BypassPermissions);
            let inputs = WorkflowData::from([(
                "folder".into(),
                json!({"kind":"project","executorId":EXECUTOR,"projectPath":"/synthetic/project"}),
            )]);
            let (h, mut request) =
                super::mixed_executors::prepare_with_admission(context, source, 2, inputs).await;
            let mut parent = workflow_chat("1700000000000009");
            parent.entry.permission_mode = mode;
            let chat_id = parent.id.clone();
            h.driver.deps.registry.add_chat(parent).unwrap();
            request.snapshot.chat_rights = Some(h.driver.workflow_ceiling(&chat_id).unwrap());
            h.start_run(request).await;
            h.driver.wake(RUN);
            if mode == PermissionMode::Default {
                h.until_attempts("mode refused", |a| {
                    a.first().is_some_and(|a| a.status == AttemptStatus::Failed)
                })
                .await;
                assert_eq!(h.managed.count(), 0);
            } else {
                h.until_dispatched(2).await;
                for i in 0..2 {
                    h.managed.succeed(&h.managed.dispatched(i).turn, "Done");
                }
                h.until_run("both authorized", |r| {
                    r.summary.status == RunStatus::Completed
                })
                .await;
            }
            h.close().await;
        }
    });
}

#[test]
fn a_command_retry_approval_after_leaving_bypass_covers_one_attempt() {
    on_local(async {
        let h = Harness::open().await;
        let mut parent = workflow_chat("1700000000000009");
        parent.entry.permission_mode = PermissionMode::BypassPermissions;
        let chat_id = parent.id.clone();
        h.driver.deps.registry.add_chat(parent).unwrap();
        let mut request = h.start_request(SHELL, 3);
        request.snapshot.chat_rights = Some(h.driver.workflow_ceiling(&chat_id).unwrap());
        h.start_run(request).await;
        h.admission
            .for_action("print", agent_launch(EXECUTOR, "shell", "shell"));
        h.driver.wake(RUN);
        for i in 0..2 {
            h.until_dispatched(i + 1).await;
            h.until_attempts("confirmed command", |items| {
                items.get(i).is_some_and(|a| a.receipt.is_some())
            })
            .await;
            super::command_outcomes::settle(
                &h,
                &h.managed.dispatched(i).turn,
                CommandOutcomeKind::Failed,
                CommandCapture::Complete,
                "",
            );
            h.until_attempts("failed command", |items| {
                items[i].status == AttemptStatus::Failed
            })
            .await;
            use garcon_contract::script_permissions::{
                ScriptLimit, ScriptPermissionKey, ScriptPermissionValue, ScriptRules,
            };
            if i == 0 {
                h.workspace.rules.borrow_mut().limit = ScriptLimit::Custom(ScriptRules {
                    rules: [(
                        ScriptPermissionKey::RunChildChats,
                        ScriptPermissionValue::Ask,
                    )]
                    .into(),
                });
                let stored = h.run().await.snapshot.chat_rights.unwrap();
                assert!(
                    h.driver
                        .command_rights(&stored)
                        .unwrap()
                        .command_needs_approval(EXECUTOR)
                );
                set_mode(&h.driver.deps.registry, &chat_id, PermissionMode::Default).unwrap();
            } else {
                h.workspace.rules.borrow_mut().limit = ScriptLimit::Custom(ScriptRules {
                    rules: [(
                        ScriptPermissionKey::RunChildChats,
                        ScriptPermissionValue::Allow,
                    )]
                    .into(),
                });
            }
            let mut actor = receipt(&format!("retry-{i}"));
            actor.actor = format!("chat:{chat_id}");
            let request = RetryRequest {
                receipt: actor,
                run_id: RUN.into(),
                operation_id: h.attempts().await[i].operation_id.clone(),
                attempt: i as u32 + 1,
            };
            if i == 0 {
                h.journal.retry_approved_command(request).await.unwrap();
            } else {
                h.journal.retry(request).await.unwrap();
            }
            h.driver.wake(RUN);
        }
        h.until_attempts("unapproved retry", |items| {
            items
                .get(2)
                .is_some_and(|a| a.status == AttemptStatus::Failed)
        })
        .await;
        assert_eq!(h.managed.count(), 2);
        h.close().await;
    });
}
