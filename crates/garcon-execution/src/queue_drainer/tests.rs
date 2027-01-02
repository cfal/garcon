use std::cell::{Cell, RefCell};

use garcon_contract::{
    chat_types::UserMessage, queue_state::QueueEntryKind, script_permissions::ScriptTurnProfile,
    transcript_notice_details::parse_transcript_notice_detail,
};
use garcon_interface::services::{AgentSteerResult, AgentSteerTarget};
use garcon_ledger::{
    contracts::transcript_view_id,
    input_submission::input_detail,
    service::{AppendInput, TranscriptLedgerService},
    store::{
        InitializeViewInput, LedgerAdmissionError, ManagedStagedView, PinInstalledError,
        StageViewInput,
    },
};
use serde_json::json;
use tokio::task::LocalSet;

use super::*;
use crate::{
    control_state::{
        StoredControlInput, StoredControlReceipt, StoredQueueEntry, StoredQueueSubmissionIdentity,
        empty_stored_chat_execution_control,
    },
    registered_execution_commands::append_control_receipt,
    session_types::AgentSteerOptions,
    types::PrepareSteerDelivery,
};

const CHAT: &str = "1795810498301000";
const AT: &str = "2026-11-28T09:00:00.000Z";
const VIEW: &str = "original-view";
const REPLACEMENT: &str = "replacement-view";

#[test]
fn user_dequeue_uses_the_original_submission_profile_not_the_chat_default() {
    for (submission, expected) in [
        (
            Some(ScriptTurnProfile::Interactive),
            ScriptTurnProfile::Interactive,
        ),
        (
            Some(ScriptTurnProfile::Unattended),
            ScriptTurnProfile::Unattended,
        ),
        (None, ScriptTurnProfile::Unattended),
    ] {
        let entry = StoredQueueEntry {
            owner: None,
            id: "synthetic-entry".into(),
            content: "Synthetic prompt".into(),
            kind: QueueEntryKind::Turn,
            images: Vec::new(),
            revision: 1,
            status: crate::control_state::StoredQueueEntryStatus::Queued,
            created_at: AT.into(),
            updated_at: AT.into(),
            submission: submission.map(|script_profile| StoredQueueSubmissionIdentity {
                expected_queue_destination: None,
                handoff: None,
                client_message_id: "synthetic-message".into(),
                transcript_view_id: VIEW.into(),
                excluded_resend_ordinals: None,
                script_profile,
            }),
        };
        assert!(
            !serde_json::to_string(&entry)
                .unwrap()
                .contains("scriptProfile")
        );
        let input = DequeuedTurnInput::User { entry };
        let options = options_for_turn(
            RunAgentTurnOptions {
                script_profile: if expected == ScriptTurnProfile::Interactive {
                    ScriptTurnProfile::Unattended
                } else {
                    ScriptTurnProfile::Interactive
                },
                ..Default::default()
            },
            &input,
            &|| "synthetic-identity".into(),
        );
        assert_eq!(options.script_profile, expected);
    }
}

#[test]
fn script_control_admission_preserves_unattended_managed_provenance() {
    use garcon_chats::script_invocations::ScriptReplyChain;

    let chain = Rc::new(ScriptReplyChain::default());
    let input = DequeuedTurnInput::Control {
        entry: StoredControlInputEntry {
            parent_reply: None,
            id: "synthetic-input".into(),
            input: StoredControlInput {
                content: "Synthetic script result".into(),
                transcript_view_id: VIEW.into(),
                created_at: AT.into(),
                receipt: None,
            },
            script_guard: Some(crate::control_state::ScriptControlCheck::for_reply(
                ScriptTurnProfile::Unattended,
                true,
                chain.clone(),
                || true,
            )),
        },
    };
    let options = options_for_turn(
        RunAgentTurnOptions {
            script_profile: ScriptTurnProfile::Interactive,
            ..Default::default()
        },
        &input,
        &|| "synthetic-identity".into(),
    );
    assert_eq!(options.script_profile, ScriptTurnProfile::Unattended);
    assert!(options.managed_script_origin);
    assert!(options.literal_script_reply);
    let transferred = options.script_control_guard.unwrap().reply_chain().unwrap();
    assert!(Rc::ptr_eq(&chain, &transferred));
    chain.lifetime().cancel();
    assert!(transferred.lifetime().is_cancelled());
}

#[test]
fn queued_message_is_unattended_without_script_reply_handling() {
    let input = DequeuedTurnInput::Control {
        entry: StoredControlInputEntry {
            parent_reply: None,
            id: "synthetic-message".into(),
            input: StoredControlInput {
                content: "Synthetic message".into(),
                transcript_view_id: VIEW.into(),
                created_at: AT.into(),
                receipt: None,
            },
            script_guard: None,
        },
    };
    let options = options_for_turn(
        RunAgentTurnOptions {
            script_profile: ScriptTurnProfile::Interactive,
            ..Default::default()
        },
        &input,
        &|| "synthetic-identity".into(),
    );
    assert_eq!(options.script_profile, ScriptTurnProfile::Unattended);
    assert!(!options.literal_script_reply);
    assert!(options.script_control_guard.is_none());
    assert!(options.workflow_control_guard.is_none());
}

struct Harness {
    store: Rc<TranscriptLedgerStore>,
    key: LedgerKey,
    transcript: Rc<TranscriptLedgerService>,
    ownership: Rc<ExecutionOwnership>,
    locked: Cell<bool>,
    recovery: Cell<bool>,
    started: Cell<bool>,
    control: RefCell<StoredChatExecutionControlState>,
    replacement: RefCell<Option<ManagedStagedView>>,
    duplicate: bool,
    proof: RefCell<Option<(TranscriptViewId, TranscriptViewId)>>,
    recorded_rows: Cell<Option<usize>>,
    dispatched: Cell<bool>,
    failed: Cell<bool>,
    _root: tempfile::TempDir,
}

impl Harness {
    fn after_commit(&self, kind: Option<&str>) -> ExecutionOperationResult<()> {
        let rows = self.store.current_rows(CHAT)?;
        match kind {
            Some(kind) => {
                let [row] = rows.as_slice() else {
                    panic!("expected one committed {kind} row");
                };
                assert_eq!((row.data.kind(), row.ordinal), (kind, 1));
            }
            None => assert!(rows.is_empty()),
        }
        if let Some(mut replacement) = self.replacement.take() {
            let pin = self.store.pin_installed(&self.key)?;
            self.transcript
                .replace_managed_current_view(&mut replacement, &pin)?;
        }
        Ok(())
    }
}

#[async_trait(?Send)]
impl QueueSelectionAdmission for Harness {
    async fn run_selection_admission_exclusive(
        &self,
        _: &str,
        operation: SelectionAdmissionOperation<'_>,
    ) -> ExecutionOperationResult<Option<DequeuedTurn>> {
        if !self.started.get() && self.replacement.borrow().is_none() {
            assert!(
                matches!(
                    self.store.pin_installed(&self.key),
                    Err(PinInstalledError::Admission(
                        LedgerAdmissionError::NotInstalled
                    ))
                ),
                "cold writer opened before selection admission"
            );
        }
        self.locked.set(true);
        let result = operation().await;
        self.locked.set(false);
        result
    }
}

#[async_trait(?Send)]
impl QueueDispatchControls for Harness {
    async fn read(&self, _: &str) -> ExecutionOperationResult<Rc<StoredChatExecutionControlState>> {
        Ok(Rc::new(self.control.borrow().clone()))
    }

    async fn dequeue_next_turn(
        &self,
        _: &str,
        admit: QueueDequeueAdmission<'_>,
    ) -> ExecutionOperationResult<Option<DequeuedTurn>> {
        assert!(self.locked.get());
        let mut current = self.control.borrow_mut();
        let next = if let Some(entry) = current.control_entries.first() {
            DequeuedTurnInput::Control {
                entry: entry.clone(),
            }
        } else if let Some(entry) = current.entries.first() {
            DequeuedTurnInput::User {
                entry: entry.clone(),
            }
        } else {
            return Ok(None);
        };
        let admitted = admit(&next)?;
        if current.control_entries.is_empty() {
            current.entries.remove(0);
        } else {
            current.control_entries.remove(0);
        }
        Ok(Some(DequeuedTurn {
            input: next,
            control: current.clone(),
            inserted: admitted == DequeuedTurnAdmission::Inserted,
        }))
    }

    async fn pause_for_unavailable_project(
        &self,
        _: &str,
    ) -> ExecutionOperationResult<ControlChangeResult> {
        unreachable!("fixture has an available project")
    }

    async fn pause_after_failure(
        &self,
        _: &str,
        _: &FailurePauseCause,
    ) -> ExecutionOperationResult<()> {
        Ok(())
    }
}

#[async_trait(?Send)]
impl QueueDispatchCallbacks for Harness {
    fn queue_settings_current(&self, _: &str) -> bool {
        !(self.locked.get() && self.recovery.get())
    }

    fn is_shutting_down(&self) -> bool {
        false
    }

    fn register_queued_with_view(
        &self,
        chat: &str,
        content: &str,
        options: &RunAgentTurnOptions,
        _presentation: Option<garcon_contract::user_message_presentation::UserMessagePresentation>,
    ) -> ExecutionOperationResult<QueuedInputTranscriptResult> {
        assert!(self.locked.get());
        if content == "Broken reply" {
            return Err(DomainError::new(
                garcon_contract::error_codes::ErrorCode::PREAMBLE_SELECTION_COMPOSITION_INVALID,
                "Broken snippets",
                400,
                false,
            )
            .into());
        }
        let view = transcript_view_id(VIEW)?;
        let detail = input_detail(
            UserMessage {
                timestamp: AT.into(),
                content: content.into(),
                images: None,
                metadata: None,
                presentation: None,
            },
            vec![],
            options.client_message_id.clone(),
            false,
        );
        let append = || {
            self.transcript.append_queued_input_and_compose(
                chat,
                AppendInput {
                    view_id: &view,
                    detail: &detail,
                    excluded_ordinals: None,
                    preamble_boundary: None,
                    preambles: &[],
                },
            )
        };
        if self.duplicate {
            assert!(append()?.inserted);
        }
        let inserted = append()?.inserted;
        self.after_commit(Some("user-input"))?;
        Ok(QueuedInputTranscriptResult {
            inserted,
            view: inserted.then_some(view),
        })
    }

    fn append_control_receipt(
        &self,
        chat: &str,
        entry: &StoredControlInputEntry,
    ) -> ExecutionOperationResult<()> {
        assert!(self.locked.get());
        append_control_receipt(self.transcript.as_ref(), chat, entry)?;
        if matches!(
            entry.parent_reply,
            Some(crate::control_state::ParentReply::Recorded)
        ) {
            self.recorded_rows
                .set(Some(self.store.current_rows(chat)?.len()));
        }
        self.after_commit(entry.input.receipt.as_ref().map(|_| "notice"))
    }

    fn is_control_input_view_current(&self, _: &str, _: &str) -> ExecutionOperationResult<bool> {
        Ok(true)
    }

    fn discard_prepared_input(&self, chat: &str, id: Option<&str>) -> ExecutionOperationResult<()> {
        self.transcript.discard_prepared_input(chat, id);
        Ok(())
    }

    fn publish_idle(&self, _: &str) -> ExecutionOperationResult<()> {
        Ok(())
    }
    fn publish_project_unavailable(
        &self,
        _: &str,
        _: &DomainError,
    ) -> ExecutionOperationResult<()> {
        unreachable!()
    }
    async fn wait_for_transcript_commit_dispatch(&self, _: &str) -> ExecutionOperationResult<()> {
        Ok(())
    }
    fn publish_turn_failed(
        &self,
        _: &str,
        text: &str,
        _: &RunAgentTurnOptions,
    ) -> ExecutionOperationResult<()> {
        assert!(text == "stale prepared view" || text == "Broken snippets");
        self.failed.set(true);
        Ok(())
    }
    fn publish_turn_started(&self, _: &str, _: &str) -> ExecutionOperationResult<()> {
        self.started.set(true);
        Ok(())
    }
    fn retire_attempt(
        &self,
        chat: &str,
        attempt: &Rc<QueueExecutionAttempt>,
    ) -> ExecutionOperationResult<()> {
        self.ownership.retire_attempt(chat, attempt, None);
        Ok(())
    }
}

#[async_trait(?Send)]
impl AgentTurnRunnerPort for Harness {
    async fn run_prepared_agent_turn(
        &self,
        _: &str,
        _: RunAgentTurnOptions,
        proof: PreparedTurnLedger,
    ) -> ExecutionOperationResult<()> {
        assert!(!self.locked.get());
        let current = self
            .store
            .current_view_for_pin(&proof.key, &proof.pin)?
            .unwrap();
        self.proof
            .replace(Some((proof.view.clone(), current.view_id.clone())));
        if proof.view != current.view_id {
            return Err("stale prepared view".into());
        }
        self.dispatched.set(true);
        self.retire_attempt(CHAT, &self.ownership.attempt(CHAT).unwrap())
    }

    async fn run_agent_turn(
        &self,
        _: &str,
        _: &str,
        _: RunAgentTurnOptions,
    ) -> ExecutionOperationResult<()> {
        unreachable!("managed dequeue must pass proof")
    }
    async fn capture_steer_target(
        &self,
        _: &str,
        _: Option<f64>,
    ) -> ExecutionOperationResult<Option<AgentSteerTarget>> {
        unreachable!()
    }
    async fn steer_input(
        &self,
        _: &str,
        _: &str,
        _: &AgentSteerOptions,
        _: Option<&AgentSteerTarget>,
        _: PrepareSteerDelivery<'_>,
        _: Option<f64>,
    ) -> ExecutionOperationResult<AgentSteerResult> {
        unreachable!()
    }
    async fn abort_session(&self, _: &str) -> ExecutionOperationResult<bool> {
        unreachable!()
    }
    fn is_chat_running(&self, _: &str) -> bool {
        false
    }
}

#[async_trait(?Send)]
impl ProjectAdmissionPort for Harness {
    async fn resolve_available(&self, _: &str, _: Option<f64>) -> ExecutionOperationResult<String> {
        Ok("/workspace".into())
    }
}

impl QueuedAttachmentAdmissionPort for Harness {
    fn assert_supported(
        &self,
        _: &str,
        _: &[garcon_contract::ws_requests::AgentCommandImage],
    ) -> ExecutionOperationResult<()> {
        unreachable!()
    }
}

#[derive(Clone, Copy)]
enum Input {
    User,
    Control { receipt: bool, view: &'static str },
}

async fn managed_fixture(
    input: Input,
    rotate: bool,
    duplicate: bool,
) -> (Rc<Harness>, QueueDrainer, QueueDrainLedger) {
    let root = tempfile::tempdir().unwrap();
    let store = Rc::new(
        TranscriptLedgerStore::new_managed(root.path().to_str().unwrap(), Default::default())
            .unwrap(),
    );
    let key = store.register_chat_key(CHAT).unwrap();
    let view = transcript_view_id(VIEW).unwrap();
    store
        .seed_current_view(
            &key,
            InitializeViewInput {
                view_id: Some(view.clone()),
                content_start_ordinal: 1,
                rows: &[],
            },
        )
        .await
        .unwrap();
    let replacement = if rotate {
        Some(
            store
                .stage_view_for_key(
                    &key,
                    &view,
                    StageViewInput {
                        view_id: transcript_view_id(REPLACEMENT).unwrap(),
                        content_start_ordinal: 1,
                        rows: &[],
                    },
                    None,
                )
                .await
                .unwrap(),
        )
    } else {
        None
    };
    if !rotate {
        store.evict_if_idle(&key).await.unwrap();
    }
    let mut control = empty_stored_chat_execution_control("server");
    match input {
        Input::User => control.entries.push(StoredQueueEntry {
            owner: None,
            id: "user-entry".into(),
            content: "Synthetic user input".into(),
            kind: QueueEntryKind::Turn,
            images: vec![],
            revision: 1,
            status: StoredQueueEntryStatus::Queued,
            created_at: AT.into(),
            updated_at: AT.into(),
            submission: None,
        }),
        Input::Control { receipt, view } => control.control_entries.push(StoredControlInputEntry {
            id: "control-entry".into(),
            parent_reply: None,
            script_guard: None,
            input: StoredControlInput {
                content: "Synthetic control input".into(),
                transcript_view_id: view.into(),
                created_at: AT.into(),
                receipt: receipt.then(|| StoredControlReceipt {
                    title: "Inter-agent message".into(),
                    content: "Synthetic notice".into(),
                    detail: Box::new(
                        parse_transcript_notice_detail(
                            &json!({"type":"inter-agent-message-received","fromChatId":null}),
                        )
                        .unwrap(),
                    ),
                }),
            },
        }),
    }
    let ownership = Rc::new(ExecutionOwnership::new(|| uuid::Uuid::new_v4().to_string()));
    ownership.begin_drain(CHAT).unwrap();
    let harness = Rc::new(Harness {
        transcript: Rc::new(TranscriptLedgerService::new(
            store.clone(),
            Default::default(),
        )),
        store: store.clone(),
        key,
        ownership: ownership.clone(),
        locked: Cell::default(),
        recovery: Cell::default(),
        started: Cell::default(),
        control: RefCell::new(control),
        replacement: RefCell::new(replacement),
        duplicate,
        proof: RefCell::default(),
        recorded_rows: Cell::default(),
        dispatched: Cell::default(),
        failed: Cell::default(),
        _root: root,
    });
    let drainer = QueueDrainer::new(
        QueueDispatchDeps {
            ownership,
            controls: harness.clone(),
            turn_runner: harness.clone(),
            get_drain_options: Box::new(|_| Ok(RunAgentTurnOptions::default())),
            selection_admission: harness.clone(),
            project_admission: harness.clone(),
            attachment_admission: harness.clone(),
            callbacks: harness.clone(),
        },
        || uuid::Uuid::new_v4().to_string(),
    );
    let ledger = QueueDrainLedger::capture(store, CHAT).unwrap();
    (harness, drainer, ledger)
}

#[tokio::test]
async fn recovery_at_selection_admission_preserves_users_and_controls_until_refresh() {
    LocalSet::new()
        .run_until(async {
            for input in [
                Input::User,
                Input::Control {
                    receipt: true,
                    view: VIEW,
                },
            ] {
                let (harness, drainer, ledger) = managed_fixture(input, false, false).await;
                let before = harness.control.borrow().clone();
                harness.recovery.set(true);
                drainer.run(CHAT, Some(&ledger)).await.unwrap();
                assert_eq!(*harness.control.borrow(), before);
                assert!(!harness.started.get());
                assert!(!harness.dispatched.get());
                assert!(!harness.failed.get());
                harness.recovery.set(false);
                drainer.run(CHAT, Some(&ledger)).await.unwrap();
                assert!(harness.started.get());
                assert!(harness.dispatched.get());
                assert!(!has_pending_turn_input(&harness.control.borrow()));
            }
        })
        .await;
}

async fn managed_drain(input: Input, rotate: bool, duplicate: bool) -> Rc<Harness> {
    let (harness, drainer, ledger) = managed_fixture(input, rotate, duplicate).await;
    drainer.run(CHAT, Some(&ledger)).await.unwrap();
    assert!(!has_pending_turn_input(&harness.control.borrow()));
    harness
}

async fn assert_managed_commit_view(input: Input) {
    LocalSet::new()
        .run_until(async {
            for rotate in [false, true] {
                let harness = managed_drain(input, rotate, false).await;
                let proof = harness.proof.take().unwrap();
                assert_eq!(proof.0.as_str(), VIEW);
                assert_eq!(proof.1.as_str(), if rotate { REPLACEMENT } else { VIEW });
                assert_eq!(harness.dispatched.get(), !rotate);
                assert_eq!(harness.failed.get(), rotate);
            }
        })
        .await;
}

#[tokio::test]
async fn broken_parent_reply_is_reported_and_discarded() {
    LocalSet::new()
        .run_until(async {
            let (harness, drainer, ledger) = managed_fixture(
                Input::Control {
                    receipt: false,
                    view: VIEW,
                },
                false,
                false,
            )
            .await;
            {
                let mut state = harness.control.borrow_mut();
                let entry = &mut state.control_entries[0];
                entry.input.content = "Broken reply".into();
                entry.parent_reply = Some(crate::control_state::ParentReply::Pending(
                    garcon_contract::user_message_presentation::UserMessagePresentation::Collapsed,
                ));
                let mut recorded = entry.clone();
                recorded.id = "recorded".into();
                recorded.input.content = "Already shown before steering".into();
                recorded.parent_reply = Some(crate::control_state::ParentReply::Recorded);
                state.control_entries.push(recorded);
            }
            drainer.run(CHAT, Some(&ledger)).await.unwrap();
            assert!(harness.failed.get());
            assert_eq!(harness.recorded_rows.get(), Some(0));
            assert!(harness.dispatched.get());
            assert!(!has_pending_turn_input(&harness.control.borrow()));
        })
        .await;
}

#[tokio::test]
async fn managed_dequeue_carries_user_commit_view_after_selection() {
    assert_managed_commit_view(Input::User).await;
}

#[tokio::test]
async fn managed_dequeue_carries_control_receipt_view_after_selection() {
    assert_managed_commit_view(Input::Control {
        receipt: true,
        view: VIEW,
    })
    .await;
}

#[tokio::test]
async fn managed_dequeue_carries_receiptless_control_view_after_selection() {
    assert_managed_commit_view(Input::Control {
        receipt: false,
        view: VIEW,
    })
    .await;
}

#[tokio::test]
async fn managed_dequeue_does_not_dispatch_duplicate_inputs_or_stale_controls() {
    LocalSet::new()
        .run_until(async {
            for (input, duplicate) in [
                (Input::User, true),
                (
                    Input::Control {
                        receipt: true,
                        view: "stale-view",
                    },
                    false,
                ),
            ] {
                let harness = managed_drain(input, false, duplicate).await;
                assert!(harness.proof.borrow().is_none());
                assert!(!harness.dispatched.get() && !harness.failed.get());
            }
        })
        .await;
}
