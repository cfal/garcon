use super::super::SessionSlots;
use super::*;
use bounds::parallel_writers;

type TestResult = Result<(), Box<dyn std::error::Error>>;

impl SessionSlots {
    fn is_idle(&self) -> bool {
        self.queue.borrow().reserved.is_empty()
    }

    pub(super) fn waiting(&self) -> usize {
        self.queue
            .borrow()
            .runs
            .iter()
            .map(|run| run.steps.len())
            .sum()
    }

    pub(super) fn capacity_changed(&self) {
        self.queue.borrow().wake();
    }
}

pub(super) async fn limited(
    limit: usize,
    running: Rc<RefCell<Vec<String>>>,
) -> Result<Harness, std::io::Error> {
    let dir = tempfile::tempdir()?;
    let (journal, _) = open_journal(dir.path()).await;
    let sessions = SessionSlots::new(limit, move || running.borrow().clone());
    Ok(Harness::with_sessions(dir, journal, None, sessions).await)
}

#[test]
fn ordinary_sessions_and_pending_claims_share_capacity_without_double_counting() -> TestResult {
    on_local(async {
        let running = Rc::new(RefCell::new(vec!["ordinary".into()]));
        let h = limited(2, running.clone()).await?;
        h.start(&parallel_writers(3), 3).await;
        h.driver.wake(RUN);
        h.until_dispatched(1).await;
        until("two pending steps", || {
            h.driver.deps.sessions.waiting() == 2
        })
        .await;
        assert_eq!(h.attempts().await.len(), 1);
        assert_eq!(h.run().await.summary.budget.launches_used, 1);
        let first = h.managed.dispatched(0).turn;
        running.replace(vec![first.chat_id.to_string()]);
        h.driver.deps.sessions.capacity_changed();
        h.until_dispatched(2).await;
        let second = h.managed.dispatched(1).turn;
        h.managed.emit(
            &second,
            ManagedTurnEvent::Settled {
                evidence: ManagedTurnEvidence::Failed {
                    code: "SYNTHETIC_FAILURE".into(),
                    message: Some("The session failed".into()),
                },
            },
        );
        h.until_dispatched(3).await;
        let attempts = h
            .until_attempts("failed step", |items| {
                items.iter().any(|a| a.status == AttemptStatus::Failed)
            })
            .await;
        assert!(
            attempts.iter().any(|a| a.can_retry
                && a.reason.as_deref() == Some("SYNTHETIC_FAILURE: The session failed"))
        );
        assert_eq!(h.run().await.summary.budget.launches_used, 3);
        h.managed.succeed(&first, "one");
        h.managed.succeed(&h.managed.dispatched(2).turn, "three");
        h.close().await;
        Ok(())
    })
}

#[test]
fn another_run_gets_a_turn_before_a_wide_run_drains() -> TestResult {
    on_local(async {
        let h = limited(1, Rc::default()).await?;
        h.start(&parallel_writers(4), 4).await;
        h.driver.wake(RUN);
        h.until_dispatched(1).await;
        until("three pending steps", || {
            h.driver.deps.sessions.waiting() == 3
        })
        .await;
        let other = "1700000000000099";
        h.driver
            .deps
            .registry
            .register_workflow_run(
                ChatId::parse_str(other)?,
                garcon_chats::registry_contracts::WorkflowRunEntry {
                    parent_chat_id: None,
                    definition_id: Some("other".into()),
                    project_path: "/synthetic/project".into(),
                    executor_id: EXECUTOR.into(),
                    title: "Second".into(),
                },
            )
            .await?;
        let mut request = h.start_request(&ONE_AGENT.replace("Draft.", "Other."), 1);
        request.run_id = other.into();
        request.receipt = receipt("other");
        h.start_run(request).await;
        h.driver.wake(other);
        until("another waiting run", || {
            h.driver.deps.sessions.waiting() == 4
        })
        .await;
        for index in 0..5 {
            h.until_dispatched(index + 1).await;
            let step = h.managed.dispatched(index);
            if index == 2 {
                assert_eq!(step.command, "Other.");
            }
            h.managed.succeed(&step.turn, "done");
        }
        h.until_run("completed wide run", |run| {
            run.summary.status == RunStatus::Completed
        })
        .await;
        h.close().await;
        Ok(())
    })
}

#[test]
fn stop_and_restart_before_claim_leave_no_attempt_or_launch() -> TestResult {
    on_local(async {
        for stop in [true, false] {
            let h = limited(1, Rc::new(RefCell::new(vec!["ordinary".into()]))).await?;
            h.start(ONE_AGENT, 1).await;
            h.driver.wake(RUN);
            until("session wait", || h.driver.deps.sessions.waiting() == 1).await;
            assert!(h.attempts().await.is_empty());
            assert_eq!(h.run().await.summary.budget.launches_used, 0);
            assert_eq!(
                h.operations().await[0].status,
                WorkflowOperationStatus::Pending
            );
            if stop {
                let claimed = h.stop().await;
                assert!(claimed.is_empty());
                h.driver.cancel_run(RUN, claimed).await;
                until("cancelled waiter", || h.driver.deps.sessions.waiting() == 0).await;
                assert_eq!(h.managed.count(), 0);
                h.close().await;
            } else {
                let running = Rc::new(RefCell::new(vec!["ordinary".into()]));
                let sessions = SessionSlots::new(1, {
                    let running = running.clone();
                    move || running.borrow().clone()
                });
                let (h, opened) = h.restart_with_sessions(sessions).await;
                h.driver.recover(&opened).await;
                h.driver.wake(RUN);
                until("still full", || h.driver.deps.sessions.waiting() == 1).await;
                assert!(h.attempts().await.is_empty());
                assert_eq!(h.run().await.summary.budget.launches_used, 0);
                running.borrow_mut().clear();
                h.driver.deps.sessions.capacity_changed();
                h.until_dispatched(1).await;
                assert_eq!(h.attempts().await.len(), 1);
                h.close().await;
            }
        }
        Ok(())
    })
}

#[test]
fn uncertain_dispatch_releases_capacity_while_its_watch_remains() -> TestResult {
    on_local(async {
        let h = limited(1, Rc::default()).await?;
        h.managed.reply(Reply::Uncertain);
        h.start(&parallel_writers(2), 2).await;
        h.driver.wake(RUN);
        h.until_dispatched(2).await;
        assert!(
            h.attempts()
                .await
                .iter()
                .any(|a| a.status == AttemptStatus::Unknown)
        );
        h.close().await;
        Ok(())
    })
}

#[test]
fn zero_limit_never_waits() -> TestResult {
    on_local(async {
        let h = limited(0, Rc::new(RefCell::new(vec!["ordinary".into()]))).await?;
        h.start(&parallel_writers(4), 4).await;
        h.driver.wake(RUN);
        h.until_dispatched(4).await;
        assert_eq!(h.driver.deps.sessions.waiting(), 0);
        h.close().await;
        Ok(())
    })
}

#[test]
fn ordinary_chat_winning_after_claim_leaves_a_retryable_refusal() -> TestResult {
    on_local(async {
        let running = Rc::new(RefCell::new(Vec::new()));
        let h = limited(1, running.clone()).await?;
        let release = h.managed.hold_before_fence();
        h.managed.reply(Reply::SessionLimit);
        h.start(&parallel_writers(2), 3).await;
        h.driver.wake(RUN);
        h.until_dispatched(1).await;
        assert_eq!(h.run().await.summary.budget.launches_used, 1);
        running.borrow_mut().push("ordinary".into());
        assert!(release.send(()).is_ok());
        let attempts = h
            .until_attempts("capacity refusal", |attempts| {
                attempts.iter().any(|a| a.status == AttemptStatus::Failed)
            })
            .await;
        assert_eq!(attempts.len(), 1);
        assert!(attempts[0].can_retry);
        assert!(
            attempts[0]
                .reason
                .as_deref()
                .is_some_and(|reason| reason.contains("SESSION_LIMIT: Session limit reached"))
        );
        running.borrow_mut().clear();
        h.driver.deps.sessions.capacity_changed();
        h.until_dispatched(2).await;
        h.close().await;
        Ok(())
    })
}

#[test]
fn an_existing_session_resumes_at_capacity_and_reserves_one_place() -> TestResult {
    on_local(async {
        let chat = "1700000000000001";
        let running = Rc::new(RefCell::new(vec!["one".into(), "two".into()]));
        let h = limited(2, running.clone()).await?;
        h.workspace.session_id.set(Some("existing"));
        let (release, held) = oneshot::channel();
        h.workspace.resume_hold.replace(Some(held));
        h.start(
            r#"
async def run(wf, inputs):
    async def resume(branch):
        return await branch.resume_chat_blocking("1700000000000001", "Review.")
    async def start(branch):
        return await branch.start_chat_blocking("Draft.", name="write")
    return await wf.parallel({"a":resume, "b":start})
workflow(name="Resume", run=run)
"#,
            2,
        )
        .await;
        h.driver.wake(RUN);
        until("resume at capacity", || {
            h.workspace.resume_calls.get() == 1 && h.driver.deps.sessions.waiting() == 1
        })
        .await;
        assert!(!h.driver.deps.sessions.is_idle());
        running.replace(vec!["one".into()]);
        h.driver.deps.sessions.capacity_changed();
        settle_quietly().await;
        assert_eq!(h.run().await.summary.budget.launches_used, 1);
        running.replace(vec![chat.into()]);
        h.driver.deps.sessions.capacity_changed();
        h.until_dispatched(1).await;
        release.send(()).unwrap();
        let claimed = h.stop().await;
        h.driver.cancel_run(RUN, claimed).await;
        h.close().await;
        Ok(())
    })
}

#[test]
fn a_waiting_resume_uses_the_current_chat_before_claim() -> TestResult {
    on_local(async {
        let running = Rc::new(RefCell::new(vec!["ordinary".into()]));
        let h = limited(1, running.clone()).await?;
        h.start(
            r#"
async def run(wf, inputs):
    return await wf.resume_chat_blocking("1700000000000001", "Continue.")
workflow(name="Edited target", run=run)
"#,
            1,
        )
        .await;
        h.driver.wake(RUN);
        until("queued resume", || h.driver.deps.sessions.waiting() == 1).await;
        h.workspace.resume_executor.set(Some("remote-b"));
        running.borrow_mut().clear();
        h.driver.deps.sessions.capacity_changed();
        let attempts = h
            .until_attempts("resume claim", |items| !items.is_empty())
            .await;
        assert_eq!(
            attempts[0].reservation.as_ref().unwrap().executor_id,
            "remote-b"
        );
        until("resume delivered", || {
            h.workspace.resume_inputs.borrow().len() == 1
        })
        .await;
        assert_eq!(h.run().await.summary.budget.launches_used, 1);
        let claimed = h.stop().await;
        h.driver.cancel_run(RUN, claimed).await;
        h.close().await;
        Ok(())
    })
}

#[test]
fn a_new_session_frees_a_queued_resume_behind_a_long_child() -> TestResult {
    on_local(async {
        let chat = "1700000000000001";
        let (h, ledger) = with_ledger(chat).await?;
        let lease = ledger.open_producer(chat, "synthetic")?;
        ledger.begin_run(chat, Some("first"))?;
        h.start(
            r#"
async def run(wf, inputs):
    async def start(branch):
        return await branch.start_chat_blocking("Draft.", name="write")
    async def resume(branch):
        return await branch.resume_chat_blocking("1700000000000001", "Continue.")
    return await wf.parallel({"a":start, "b":resume})
workflow(name="New session", run=run)
"#,
            2,
        )
        .await;
        h.driver.wake(RUN);
        until("both waiting", || h.driver.deps.sessions.waiting() == 2).await;
        h.workspace.session_id.set(Some("now-established"));
        ledger.fail_run(chat, "first", None)?;
        h.until_dispatched(1).await;
        until("resume during child", || {
            h.workspace.resume_inputs.borrow().len() == 1
        })
        .await;
        assert_eq!(h.run().await.summary.budget.launches_used, 2);
        let claimed = h.stop().await;
        h.driver.cancel_run(RUN, claimed).await;
        lease.close()?;
        ledger.drain_managed_for_shutdown().await?;
        h.close().await;
        Ok(())
    })
}

#[test]
fn provider_edit_while_waiting_spends_no_launch() -> TestResult {
    on_local(async {
        let running = Rc::new(RefCell::new(vec!["ordinary".into()]));
        let h = limited(1, running.clone()).await?;
        h.start(ONE_AGENT, 1).await;
        let mut edited = launch(EXECUTOR, "synthetic-model");
        let model = &mut edited.selection.model_selection;
        model.api_provider_id = Some("draft-provider".into());
        model.model_endpoint_id = Some("draft-endpoint".into());
        model.model_protocol = Some(garcon_contract::api_providers::ApiProtocol::OpenAiCompatible);
        edited.provider_revision = Some(1);
        h.admission.for_action("write", edited.clone());
        h.driver.wake(RUN);
        for revision in 2..=3 {
            until("waiting", || h.driver.deps.sessions.waiting() == 1).await;
            edited.provider_revision = Some(revision);
            h.admission
                .generation
                .set(AdmissionGeneration(revision as u64));
            h.admission.for_action("write", edited.clone());
            let release = h.admission.hold_call(revision as usize);
            running.borrow_mut().clear();
            h.driver.deps.sessions.capacity_changed();
            until("fresh admission", || {
                h.admission.calls.get() == revision as usize
            })
            .await;
            assert_eq!(h.run().await.summary.budget.launches_used, 0);
            assert!(h.attempts().await.is_empty());
            if revision == 2 {
                running.borrow_mut().push("ordinary".into());
            }
            release.send(()).unwrap();
        }
        h.until_dispatched(1).await;
        assert_eq!(h.admission.calls.get(), 4);
        assert_eq!(h.run().await.summary.budget.launches_used, 1);
        assert_eq!(
            h.managed
                .dispatched(0)
                .fence
                .approved_endpoint()
                .unwrap()
                .revision,
            3
        );
        h.close().await;
        Ok(())
    })
}

#[test]
fn failed_claim_returns_its_place_to_other_steps() -> TestResult {
    on_local(async {
        let h = limited(1, Rc::default()).await?;
        h.start(&parallel_writers(2), 2).await;
        h.driver.wake(RUN);
        h.until_dispatched(1).await;
        until("second waiting step", || {
            h.driver.deps.sessions.waiting() == 1
        })
        .await;
        let claimed = h.stop().await;
        assert_eq!(claimed.len(), 1);
        h.managed.succeed(&h.managed.dispatched(0).turn, "done");
        until("claim rejected by stopped journal", || {
            h.driver.state.borrow().attempts.is_empty()
        })
        .await;
        assert_eq!(h.attempts().await.len(), 1);
        assert_eq!(h.run().await.summary.budget.launches_used, 1);
        assert_eq!(h.driver.deps.sessions.waiting(), 0);
        assert!(h.driver.deps.sessions.is_idle());
        h.close().await;
        Ok(())
    })
}

#[test]
fn only_the_front_step_rechecks_capacity_after_a_wake() -> TestResult {
    use super::super::{attempt::LiveAttempt, sessions::SessionDemand};
    use futures::future::join_all;

    on_local(async {
        let probes = Rc::new(Cell::new(0));
        let sessions = SessionSlots::new(1, {
            let probes = probes.clone();
            move || {
                probes.set(probes.get() + 1);
                vec!["ordinary".into()]
            }
        });
        let dir = tempfile::tempdir()?;
        let (journal, _) = open_journal(dir.path()).await;
        let h = Harness::with_sessions(dir, journal, None, sessions).await;
        {
            let live = LiveAttempt::default();
            let pending = join_all((0..200).map(|_| {
                h.driver.wait_for_session(
                    RUN,
                    None,
                    SessionDemand::Child(AdmissionGeneration::default()),
                    &live,
                )
            }));
            tokio::pin!(pending);
            assert!(futures::poll!(&mut pending).is_pending());
            assert_eq!(h.driver.deps.sessions.waiting(), 200);
            assert_eq!(probes.get(), 1);
            h.driver.deps.sessions.capacity_changed();
            assert!(futures::poll!(&mut pending).is_pending());
            assert_eq!(probes.get(), 2);
            live.cancel();
            assert!(pending.await.into_iter().all(|granted| !granted));
        }
        assert_eq!(h.driver.deps.sessions.waiting(), 0);
        h.close().await;
        Ok(())
    })
}

async fn with_ledger(
    chat: &str,
) -> Result<
    (Harness, Rc<garcon_ledger::service::TranscriptLedgerService>),
    Box<dyn std::error::Error>,
> {
    use garcon_ledger::{
        service::TranscriptLedgerService,
        store::{InitializeViewInput, TranscriptLedgerStore},
    };
    let dir = tempfile::tempdir()?;
    let store = Rc::new(TranscriptLedgerStore::new_managed(
        dir.path().to_str().ok_or("invalid test path")?,
        Default::default(),
    )?);
    let key = store.register_chat_key(chat)?;
    let pin = store.ensure_open_pinned(&key).await?;
    store.initialize_current_view(
        chat,
        InitializeViewInput {
            view_id: None,
            content_start_ordinal: 1,
            rows: &[],
        },
    )?;
    drop(pin);
    let ledger = Rc::new(TranscriptLedgerService::new(store, Default::default()));
    let sessions = SessionSlots::new(1, {
        let ledger = ledger.clone();
        move || ledger.active_chat_ids()
    })
    .observe(&ledger);
    let (journal, _) = open_journal(dir.path()).await;
    let h = Harness::with_sessions(dir, journal, None, sessions).await;
    h.workspace.resume_ledger.replace(Some(ledger.clone()));
    Ok((h, ledger))
}

#[test]
fn producer_close_and_chat_deletion_wake_a_waiting_step() -> TestResult {
    on_local(async {
        for delete in [false, true] {
            let (h, ledger) = with_ledger("ordinary").await?;
            let key = ledger.capture_chat_key("ordinary")?;
            let lease = ledger.open_producer("ordinary", "synthetic")?;
            ledger.begin_run("ordinary", Some("turn"))?;
            h.start(ONE_AGENT, 1).await;
            h.driver.wake(RUN);
            until("waiting for ledger", || {
                h.driver.deps.sessions.waiting() == 1
            })
            .await;
            if delete {
                ledger.delete_managed_chat(&key).await?;
            } else {
                lease.close()?;
            }
            h.until_dispatched(1).await;
            ledger.drain_managed_for_shutdown().await?;
            h.close().await;
        }
        Ok(())
    })
}

#[test]
fn blocking_a_run_retires_waiters_without_pending_children() -> TestResult {
    on_local(async {
        let h = limited(1, Rc::new(RefCell::new(vec!["ordinary".into()]))).await?;
        h.start(ONE_AGENT, 1).await;
        h.driver.wake(RUN);
        until("waiting", || h.driver.deps.sessions.waiting() == 1).await;
        let version = h.run().await.summary.journal_version;
        h.driver
            .block(RUN, version, super::super::blocked("synthetic"))
            .await;
        h.driver
            .deps
            .registry
            .remove_workflow_run(&ChatId::parse_str(RUN)?)
            .await?;
        until("retired waiter", || h.driver.deps.sessions.waiting() == 0).await;
        assert!(h.attempts().await.is_empty());
        h.close().await;
        Ok(())
    })
}

#[test]
fn a_fence_arriving_during_a_wait_does_not_hold_capacity() -> TestResult {
    on_local(async {
        let running = Rc::new(RefCell::new(vec!["ordinary".into()]));
        let h = limited(1, running.clone()).await?;
        h.start(ONE_AGENT, 1).await;
        h.driver.wake(RUN);
        until("waiting", || h.driver.deps.sessions.waiting() == 1).await;
        let fence = h.driver.fence(RUN);
        running.borrow_mut().clear();
        h.driver.deps.sessions.capacity_changed();
        until("unreserved", || h.driver.deps.sessions.waiting() == 0).await;
        assert!(h.driver.deps.sessions.is_idle());
        assert!(h.attempts().await.is_empty());
        drop(fence);
        h.until_dispatched(1).await;
        h.close().await;
        Ok(())
    })
}

#[test]
fn scheduled_resume_refused_by_session_limit_is_uncertain() -> TestResult {
    on_local(async {
        let h = limited(1, Rc::default()).await?;
        h.start(
            r#"
async def run(wf, inputs):
    return await wf.resume_chat_blocking("1700000000000001", "Review.")
workflow(name="Resume", run=run)
"#,
            1,
        )
        .await;
        h.driver.wake(RUN);
        until("resume", || !h.workspace.resume_inputs.borrow().is_empty()).await;
        let turn = h.workspace.resume_inputs.borrow()[0].0.clone();
        h.managed.emit(
            &turn,
            ManagedTurnEvent::Settled {
                evidence: ManagedTurnEvidence::Failed {
                    code: "SESSION_LIMIT".into(),
                    message: Some("Session limit reached".into()),
                },
            },
        );
        let attempts = h
            .until_attempts("uncertain", |items| {
                items.iter().any(|a| a.status == AttemptStatus::Unknown)
            })
            .await;
        assert!(!attempts[0].can_retry);
        assert_eq!(
            attempts[0].reason.as_deref(),
            Some("SESSION_LIMIT: Session limit reached")
        );
        h.close().await;
        Ok(())
    })
}

#[test]
fn failure_keeps_the_started_turn_watched_until_stop_is_confirmed() -> TestResult {
    use garcon_contract::workflows::WorkflowTurnStatus;
    use garcon_stores::workflows::records::ArchiveRequest;

    on_local(async {
        let h = limited(1, Rc::default()).await?;
        let release = h.admission.hold_call(3);
        h.start(
            r#"
async def run(wf, inputs):
    await wf.start_chat("First.", name="first")
    return await wf.start_chat("Second.", name="second")
workflow(name="Block after receipt", run=run)
"#,
            2,
        )
        .await;
        h.driver.wake(RUN);
        until("second admission", || h.admission.calls.get() == 3).await;
        let turn = h.managed.dispatched(0).turn;
        h.admission.refuse();
        assert!(release.send(()).is_ok());
        h.until_run("failed", |r| r.summary.status == RunStatus::Failed)
            .await;
        assert!(!h.run().await.outstanding.can_archive);
        assert!(h.managed.stops().is_empty());
        let claimed = h.stop().await;
        h.driver.cancel_run(RUN, claimed).await;
        assert_eq!(h.managed.stops(), std::slice::from_ref(&turn));
        assert!(!h.run().await.outstanding.can_archive);
        h.managed.emit(
            &turn,
            ManagedTurnEvent::Settled {
                evidence: ManagedTurnEvidence::Interrupted,
            },
        );
        h.until_run("archivable", |r| r.outstanding.can_archive)
            .await;
        assert!(
            h.attempts().await[0]
                .turn
                .as_ref()
                .is_some_and(|result| result.status() == WorkflowTurnStatus::Interrupted)
        );
        h.journal
            .archive(ArchiveRequest {
                receipt: receipt("archive"),
                run_id: RUN.into(),
            })
            .await?;
        h.close().await;
        Ok(())
    })
}

#[test]
fn stop_during_first_admission_never_registers_a_waiter() -> TestResult {
    on_local(async {
        let h = limited(1, Rc::new(RefCell::new(vec!["ordinary".into()]))).await?;
        let release = h.admission.hold_call(1);
        h.start(ONE_AGENT, 1).await;
        h.driver.wake(RUN);
        until("first admission", || h.admission.calls.get() == 1).await;
        let fence = h.driver.fence(RUN);
        let claimed = h.stop().await;
        h.driver.retire_evaluation(RUN);
        h.driver.cancel_run(RUN, claimed).await;
        drop(fence);
        assert!(release.send(()).is_ok());
        until("pass finished", || {
            h.driver.state.borrow().passes.is_empty()
        })
        .await;
        assert!(h.driver.state.borrow().attempts.is_empty());
        assert_eq!(h.driver.deps.sessions.waiting(), 0);
        assert!(h.attempts().await.is_empty());
        h.close().await;
        Ok(())
    })
}

#[test]
fn waiting_guidance_joins_a_turn_when_the_target_starts() -> TestResult {
    on_local(async {
        for (starts_count, credits) in [(1, 2), (63, 65)] {
            let chat = "1700000000000001";
            let (h, ledger) = with_ledger(chat).await?;
            let lease = ledger.open_producer(chat, "synthetic")?;
            let (release, held) = oneshot::channel();
            h.workspace.resume_hold.replace(Some(held));
            let starts = (0..starts_count)
                .map(|index| format!(r#""m{index}": start"#))
                .collect::<Vec<_>>()
                .join(", ");
            let source = format!(
                r#"
async def run(wf, inputs):
    async def first(branch):
        return await branch.resume_chat_blocking("{chat}", "Draft.")
    async def start(branch):
        return await branch.start_chat_blocking("Draft.", name="write")
    async def guide(branch):
        return await branch.resume_chat_blocking("{chat}", "Guide.", allow_steer=True)
    return await wf.parallel({{"a": first, {starts}, "z": guide}})
workflow(name="Concurrent guidance", run=run)
"#
            );
            h.start(&source, credits).await;
            h.driver.wake(RUN);
            until("first resume held", || {
                h.workspace.resume_calls.get() == 1
                    && h.driver.deps.sessions.waiting() == starts_count
            })
            .await;
            assert_eq!(h.run().await.summary.budget.launches_used, 1);
            ledger.begin_run(chat, Some("held-guidance-turn"))?;
            until("guidance delivered", || {
                !h.workspace.resume_inputs.borrow().is_empty()
            })
            .await;
            assert_eq!(
                h.workspace.resume_inputs.borrow().as_slice(),
                &[(
                    ManagedTurnKey {
                        chat_id: ChatId::parse_str(chat)?,
                        turn_id: "held-guidance-turn".into(),
                    },
                    "Guide.".into()
                )]
            );
            assert_eq!(h.run().await.summary.budget.launches_used, 2);
            assert_eq!(h.managed.count(), 0);
            let claimed = h.stop().await;
            h.driver.cancel_run(RUN, claimed).await;
            assert!(release.send(()).is_ok());
            lease.close()?;
            ledger.drain_managed_for_shutdown().await?;
            h.close().await;
        }
        Ok(())
    })
}

#[test]
fn guidance_beyond_a_full_preparation_batch_reaches_the_running_turn() -> TestResult {
    on_local(check_wide_guidance(
        r#"start_chat_blocking("Draft.", name="write")"#,
        63,
    ))
}

#[test]
fn guidance_for_an_active_chat_precedes_a_full_batch_of_idle_resumes() -> TestResult {
    on_local(check_wide_guidance(
        r#"resume_chat_blocking("1700000000000002", "Draft.", allow_steer=True)"#,
        64,
    ))
}

async fn check_wide_guidance(call: &str, waiting: usize) -> TestResult {
    let chat = "1700000000000001";
    let (h, ledger) = with_ledger(chat).await?;
    let lease = ledger.open_producer(chat, "synthetic")?;
    ledger.begin_run(chat, Some("waiting-for-guidance"))?;
    let starts = (0..super::super::pass::MAX_PREPARED_PER_PASS)
        .map(|index| format!(r#""m{index}": start"#))
        .collect::<Vec<_>>()
        .join(", ");
    let source = format!(
        r#"
async def run(wf, inputs):
    async def start(branch):
        return await branch.{call}
    async def guide(branch):
        return await branch.resume_chat_blocking("{chat}", "Continue.", allow_steer=True)
    return await wf.parallel({{{starts}, "z": guide}})
workflow(name="Wide guidance", run=run)
"#
    );
    h.start(&source, 65).await;
    h.driver.wake(RUN);
    until("guidance beyond the batch", || {
        !h.workspace.resume_inputs.borrow().is_empty()
            && h.driver.deps.sessions.waiting() == waiting
    })
    .await;
    assert_eq!(
        h.workspace.resume_inputs.borrow().as_slice(),
        &[(
            ManagedTurnKey {
                chat_id: ChatId::parse_str(chat)?,
                turn_id: "waiting-for-guidance".into(),
            },
            "Continue.".into()
        )]
    );
    assert_eq!(h.managed.count(), 0);
    assert_eq!(h.attempts().await.len(), 1);
    assert_eq!(h.run().await.summary.budget.launches_used, 1);
    assert_eq!(
        h.operations()
            .await
            .iter()
            .filter(|op| op.status == WorkflowOperationStatus::Pending && op.attempts == 0)
            .count(),
        64
    );
    let claimed = h.stop().await;
    h.driver.cancel_run(RUN, claimed).await;
    lease.close()?;
    ledger.drain_managed_for_shutdown().await?;
    h.close().await;
    Ok(())
}

#[test]
fn a_retry_with_a_receipt_yields_the_last_launch_to_guidance() -> TestResult {
    use garcon_stores::workflows::records::ExtendBudgetRequest;

    on_local(async {
        let chat = "1700000000000001";
        let (h, ledger) = with_ledger(chat).await?;
        let lease = ledger.open_producer(chat, "synthetic")?;
        h.start(
            r#"
async def run(wf, inputs):
    async def first(branch):
        return await branch.resume_chat_blocking("1700000000000001", "First.", allow_steer=True)
    async def second(branch):
        return await branch.resume_chat_blocking("1700000000000001", "Guide.", allow_steer=True)
    return await wf.parallel({"a": first, "b": second})
workflow(name="Retry and guidance", run=run)
"#,
            1,
        )
        .await;
        h.driver.wake(RUN);
        until("first resume", || {
            h.workspace.resume_inputs.borrow().len() == 1
        })
        .await;
        let (turn, prompt) = h.workspace.resume_inputs.borrow()[0].clone();
        assert_eq!(prompt, "First.");
        h.managed.emit(
            &turn,
            ManagedTurnEvent::Settled {
                evidence: ManagedTurnEvidence::Failed {
                    code: "SYNTHETIC_FAILURE".into(),
                    message: Some("First turn failed".into()),
                },
            },
        );
        let attempts = h
            .until_attempts("failed first turn", |items| {
                items.iter().any(|a| a.can_retry)
            })
            .await;
        assert!(attempts[0].receipt.is_some());
        until("first pass settled", || {
            let driver = h.driver.state.borrow();
            driver.passes.is_empty() && driver.attempts.is_empty()
        })
        .await;
        let first = attempts[0].operation_id.clone();
        h.journal
            .retry(RetryRequest {
                receipt: receipt("retry"),
                run_id: RUN.into(),
                operation_id: first.clone(),
                attempt: 1,
            })
            .await?;
        ledger.begin_run(chat, Some("ordinary-turn"))?;
        let run = h.run().await;
        h.journal
            .extend_budget(ExtendBudgetRequest {
                receipt: receipt("extend"),
                run_id: RUN.into(),
                expected_version: run.summary.journal_version,
                budget: RunBudget {
                    launches: 2,
                    per_action: BTreeMap::new(),
                },
                consent: run.snapshot.consent,
            })
            .await?;
        h.driver.wake(RUN);
        until("guidance before retry", || {
            h.workspace.resume_inputs.borrow().len() == 2
        })
        .await;
        assert_eq!(
            h.workspace.resume_inputs.borrow()[1],
            (
                ManagedTurnKey {
                    chat_id: ChatId::parse_str(chat)?,
                    turn_id: "ordinary-turn".into(),
                },
                "Guide.".into()
            )
        );
        assert_eq!(
            h.attempts()
                .await
                .iter()
                .filter(|a| a.operation_id == first)
                .count(),
            1
        );
        assert_eq!(h.run().await.summary.budget.launches_used, 2);
        let claimed = h.stop().await;
        h.driver.cancel_run(RUN, claimed).await;
        lease.close()?;
        ledger.drain_managed_for_shutdown().await?;
        h.close().await;
        Ok(())
    })
}
