use std::{collections::HashSet, rc::Rc};

use garcon_base::errors::{DiagnosticError, ErrorInput};
use garcon_contract::chat_command_contracts::{CommandErrorCode, SteerDeliveryOutcome};
use garcon_contract::chat_execution_control::{
    ChatExecutionControlState, parse_chat_execution_control_state,
};
use garcon_contract::error_codes::ErrorCode;
use garcon_contract::queue_state::{
    MAX_RECENTLY_DISPATCHED_QUEUE_ENTRIES, QueuePause, QueuePauseKind, RecentlyDispatchedQueueEntry,
};
use garcon_contract::transcript_notice_details::TranscriptNoticeDetail;
use garcon_contract::ws_requests::AgentCommandImage;
use garcon_execution::chat_execution_control_operations::ChatExecutionControlOperations;
use garcon_execution::chat_execution_control_repository::{
    ChatExecutionControlRepository, InMemoryChatExecutionControlRepository,
};
use garcon_execution::chat_execution_control_transitions::*;
use garcon_execution::control_state::*;
use garcon_execution::types::{
    ExecutionOperationResult, ProjectAdmissionPort, QueuedAttachmentAdmissionPort,
};
use garcon_interface::diagnostics::diagnostic_error_code;
use serde_json::{Value, json};

const NOW: &str = "2026-08-12T00:00:00.000Z";

fn add(
    state: &StoredChatExecutionControlState,
    content: &str,
    images: Vec<AgentCommandImage>,
    id: &str,
) -> ControlTransition<QueueMutationValue> {
    create_queue_entry(
        state,
        &QueueEntryInput {
            owner: None,
            content: content.into(),
            images,
            command: None,
            submission: None,
        },
        &TransitionContext {
            now: NOW,
            new_id: &|| id.to_owned(),
            unsettled_queue_receipt_keys: &HashSet::new,
        },
    )
}

#[test]
fn controller_projection_and_shared_parser_keep_distinct_bun_key_order() {
    let state = add(
        &empty_stored_chat_execution_control("s"),
        "prose",
        vec![AgentCommandImage {
            data: "AAAA".into(),
            name: None,
            mime_type: Some("image/png".into()),
        }],
        "entry",
    )
    .next;
    let projected = to_client_chat_execution_control_state(&state);
    let projected_wire = serde_json::to_string(&projected).unwrap();
    let shared: ChatExecutionControlState = projected.into();
    let parsed =
        parse_chat_execution_control_state(&garcon_js::json::from_str(&projected_wire).unwrap())
            .unwrap();
    assert_eq!(parsed, shared);
    let parser_wire = serde_json::to_string(&parsed).unwrap();
    assert_ne!(projected_wire, parser_wire);
    assert_eq!(
        projected_wire,
        r#"{"serverInstanceId":"s","queue":{"entries":[{"id":"entry","content":"prose","kind":"turn","revision":1,"createdAt":"2026-08-12T00:00:00.000Z","updatedAt":"2026-08-12T00:00:00.000Z","attachments":[{"name":"image-1","mimeType":"image/png"}]}],"steeringEntryId":null,"recentlyDispatched":[],"pause":null,"reorderRevision":0},"version":1,"updatedAt":"2026-08-12T00:00:00.000Z"}"#
    );
    assert_eq!(
        parser_wire,
        r#"{"serverInstanceId":"s","queue":{"entries":[{"id":"entry","content":"prose","kind":"turn","attachments":[{"name":"image-1","mimeType":"image/png"}],"revision":1,"createdAt":"2026-08-12T00:00:00.000Z","updatedAt":"2026-08-12T00:00:00.000Z"}],"steeringEntryId":null,"recentlyDispatched":[],"pause":null,"reorderRevision":0},"version":1,"updatedAt":"2026-08-12T00:00:00.000Z"}"#
    );
}

fn public_snapshot(control: &StoredChatExecutionControlState) -> Value {
    serde_json::to_value(to_client_chat_execution_control_state(control)).unwrap()
}

#[test]
fn projects_editable_entries_in_one_versioned_snapshot() {
    let mut state = add(
        &empty_stored_chat_execution_control("instance"),
        "queued",
        vec![],
        "q1",
    )
    .next;
    state.version = 4;
    state.reorder_revision = 2;
    state.entries[0].revision = 3;
    let public = public_snapshot(&state);
    assert_eq!(public["serverInstanceId"], "instance");
    assert_eq!(public["version"], 4);
    assert_eq!(public["queue"]["reorderRevision"], 2);
    let [entry] = public["queue"]["entries"].as_array().unwrap().as_slice() else {
        panic!("expected a single editable entry");
    };
    assert_eq!(entry["id"], "q1");
    assert_eq!(entry["revision"], 3);
    assert!(entry.get("status").is_none());
}

#[test]
fn projects_a_steering_row_separately_from_queued_turns() {
    let state = add(
        &empty_stored_chat_execution_control("s"),
        "guidance",
        vec![],
        "steering",
    )
    .next;
    let mut state = add(&state, "follow-up", vec![], "queued").next;
    state.entries[0].status = StoredQueueEntryStatus::Steering;
    let public = public_snapshot(&state);
    let [steering, queued] = public["queue"]["entries"].as_array().unwrap().as_slice() else {
        panic!("expected both entries to remain visible");
    };
    assert_eq!(steering["id"], "steering");
    assert_eq!(queued["id"], "queued");
    assert_eq!(public["queue"]["steeringEntryId"], "steering");
    assert!(steering.get("status").is_none());
}

#[test]
fn projects_attachment_metadata_without_attachment_payloads() {
    let images = vec![
        AgentCommandImage {
            data: "data:image/png;base64,AAAA".into(),
            name: Some("screen.png".into()),
            mime_type: Some("image/png".into()),
        },
        AgentCommandImage {
            data: "data:application/pdf;base64,AAAA".into(),
            name: None,
            mime_type: None,
        },
    ];
    let state = add(&empty_stored_chat_execution_control("s"), "", images, "q1").next;
    let public = public_snapshot(&state);
    let entry = &public["queue"]["entries"][0];
    assert_eq!(
        entry["attachments"],
        json!([
            {"name": "screen.png", "mimeType": "image/png"},
            {"name": "image-2", "mimeType": "application/octet-stream"}
        ])
    );
    assert!(entry.get("images").is_none());
    assert!(!public.to_string().contains("base64"));
}

#[test]
fn retains_bounded_recently_dispatched_markers_after_dequeue() {
    let mut state = empty_stored_chat_execution_control("s");
    state.recently_dispatched = (0..MAX_RECENTLY_DISPATCHED_QUEUE_ENTRIES + 3)
        .map(|index| RecentlyDispatchedQueueEntry {
            steer_outcome: None,
            handoff_message_id: None,
            entry_id: format!("q{index}"),
            revision: (index + 1) as u64,
            dispatched_at: format!("2026-02-27T00:00:{index:02}.000Z"),
        })
        .collect();
    let public = public_snapshot(&state);
    let markers = public["queue"]["recentlyDispatched"].as_array().unwrap();
    assert_eq!(markers.len(), MAX_RECENTLY_DISPATCHED_QUEUE_ENTRIES);
    assert_eq!(markers[0]["entryId"], "q3");
}

#[test]
fn keeps_command_receipts_and_pause_history_server_only() {
    let mut state = add(
        &empty_stored_chat_execution_control("s"),
        "queued",
        vec![],
        "q1",
    )
    .next;
    state.pause = Some(QueuePause {
        id: "automatic-pause".into(),
        kind: QueuePauseKind::QueuedTurnFailed {
            entry_id: "q1".into(),
            paused_at: NOW.into(),
        },
    });
    state.resume_pauses = Some(vec![QueuePause {
        id: "manual-pause".into(),
        kind: QueuePauseKind::Manual {
            paused_at: NOW.into(),
        },
    }]);
    state.applied_commands.push(StoredAppliedQueueCommand {
        key: "queue-entry-create:chat:req".into(),
        operation: StoredQueueCommandOperation::Create,
        entry_id: "q1".into(),
        applied_at: NOW.into(),
    });
    let public = public_snapshot(&state);
    assert_eq!(public["queue"]["pause"]["id"], "automatic-pause");
    assert!(public.get("appliedCommands").is_none());
    assert!(public.get("resumePauses").is_none());
}

#[test]
fn does_not_project_private_control_input_or_change_the_public_snapshot() {
    let mut state = add(
        &empty_stored_chat_execution_control("s"),
        "queued",
        vec![],
        "q1",
    )
    .next;
    let baseline = public_snapshot(&state);
    state.control_entries.push(StoredControlInputEntry {
        id: "control-1".into(),
        script_guard: None,
        input: StoredControlInput {
            content: "<garcon-message>message</garcon-message>".into(),
            transcript_view_id: "view-1".into(),
            created_at: NOW.into(),
            receipt: Some(StoredControlReceipt {
                title: "Inter-agent message".into(),
                content: "message".into(),
                detail: Box::new(TranscriptNoticeDetail::InterAgentMessageReceived {
                    from_run_id: None,
                    from_chat_id: None,
                    presentation: None,
                }),
            }),
        },
    });
    assert_eq!(public_snapshot(&state), baseline);
}

#[test]
fn bounds_the_attachment_bytes_a_chat_may_hold_in_its_queue() {
    let large = AgentCommandImage {
        data: format!("data:image/png;base64,{}", "A".repeat(35_000_000)),
        name: Some("large.png".into()),
        mime_type: Some("image/png".into()),
    };
    let small = AgentCommandImage {
        data: "data:image/png;base64,AAAA".into(),
        name: Some("small.png".into()),
        mime_type: Some("image/png".into()),
    };
    assert_eq!(
        queued_attachment_bytes(std::slice::from_ref(&large)),
        26_250_000
    );
    let first = add(
        &empty_stored_chat_execution_control("s"),
        "first",
        vec![large.clone()],
        "first",
    );
    let full = add(&first.next, "second", vec![large], "second");
    assert_eq!(
        full.outcome,
        TransitionOutcome::Rejected {
            rejection: TransitionRejection::QueueAttachmentsFull
        }
    );
    assert_eq!(full.next, first.next);
    drop(full);
    assert!(
        matches!(add(&first.next, "small", vec![small], "small").outcome,
        TransitionOutcome::Ok { value } if !value.duplicate)
    );
    assert!(
        matches!(add(&first.next, "text only", Vec::new(), "text").outcome,
        TransitionOutcome::Ok { value } if !value.duplicate)
    );
}

#[test]
fn prioritizes_the_private_lane_without_advancing_the_public_version() {
    let state = add(
        &empty_stored_chat_execution_control("s"),
        "user",
        Vec::new(),
        "user",
    )
    .next;
    let context = TransitionContext {
        now: NOW,
        new_id: &|| "control".into(),
        unsettled_queue_receipt_keys: &HashSet::new,
    };
    let private = enqueue_control_input(
        &state,
        &StoredControlInput {
            content: "control".into(),
            transcript_view_id: "view".into(),
            created_at: NOW.into(),
            receipt: None,
        },
        &context,
    );
    assert!(private.changed);
    assert!(!private.public_changed);
    let next = dequeue_next_turn(&private.next, &context);
    assert!(matches!(
        next.outcome,
        TransitionOutcome::Ok {
            value: Some(DequeuedTurnInput::Control { .. })
        }
    ));
    assert!(next.changed);
    assert!(!next.public_changed);
    assert_eq!(next.next, state);
}

#[test]
fn protects_unsettled_receipts_over_the_terminal_receipt_capacity() {
    let mut state = empty_stored_chat_execution_control("s");
    state.applied_commands = (0..1_005)
        .map(|index| StoredAppliedQueueCommand {
            key: format!("key-{index}"),
            operation: StoredQueueCommandOperation::Create,
            entry_id: format!("entry-{index}"),
            applied_at: NOW.into(),
        })
        .collect();
    let context = TransitionContext {
        now: NOW,
        new_id: &|| panic!("a command provides its entry ID"),
        unsettled_queue_receipt_keys: &|| (0..1_002).map(|index| format!("key-{index}")).collect(),
    };
    let result = create_queue_entry(
        &state,
        &QueueEntryInput {
            owner: None,
            content: "next".into(),
            images: Vec::new(),
            submission: None,
            command: Some(QueueCommandIdentity {
                key: "new-key".into(),
                entry_id: "new-entry".into(),
            }),
        },
        &context,
    );
    let keys: Vec<_> = result
        .next
        .applied_commands
        .iter()
        .map(|receipt| receipt.key.as_str())
        .collect();
    assert_eq!(keys.len(), 1_003);
    assert_eq!(keys[0], "key-0");
    assert_eq!(keys[1_001], "key-1001");
    assert_eq!(keys[1_002], "new-key");
}

#[test]
fn loads_missing_state_isolates_returned_values_and_deletes() {
    let repository = InMemoryChatExecutionControlRepository::new("s".into());
    let missing = repository.load("chat");
    assert_eq!(missing.as_ref(), &empty_stored_chat_execution_control("s"));
    let state = add(&missing, "queued", Vec::new(), "entry").next;
    let saved = repository.save("chat", Rc::new(state)).unwrap();
    let mut saved_edit = Rc::clone(&saved);
    Rc::make_mut(&mut saved_edit).entries[0].content = "save result".into();
    assert_eq!(saved.entries[0].content, "queued");
    let loaded = repository.load("chat");
    let mut loaded_edit = Rc::clone(&loaded);
    Rc::make_mut(&mut loaded_edit).entries[0].content = "load result".into();
    assert_eq!(loaded.entries[0].content, "queued");
    assert_eq!(repository.load("chat").entries[0].content, "queued");
    repository.delete("chat");
    assert_eq!(repository.load("chat").as_ref(), missing.as_ref());
}

#[test]
fn repeated_reads_share_the_saved_allocation() {
    let repository = InMemoryChatExecutionControlRepository::new("s".into());
    let state = add(
        &empty_stored_chat_execution_control("s"),
        "queued",
        Vec::new(),
        "entry",
    )
    .next;
    let saved = repository.save("chat", Rc::new(state)).unwrap();
    let first = repository.load("chat");
    let second = repository.load("chat");
    assert!(Rc::ptr_eq(&saved, &first));
    assert!(Rc::ptr_eq(&first, &second));

    let other = add(
        &repository.load("other"),
        "other",
        Vec::new(),
        "other-entry",
    )
    .next;
    repository.save("other", Rc::new(other)).unwrap();
    assert!(Rc::ptr_eq(&first, &repository.load("chat")));
}

#[test]
fn a_held_state_survives_a_later_save_and_unsaved_edits_stay_private() {
    let repository = InMemoryChatExecutionControlRepository::new("s".into());
    let state = add(
        &empty_stored_chat_execution_control("s"),
        "original",
        Vec::new(),
        "entry",
    )
    .next;
    let saved = repository.save("chat", Rc::new(state)).unwrap();
    let held = repository.load("chat");

    let mut edited = Rc::clone(&held);
    Rc::make_mut(&mut edited).entries[0].content = "edited".into();
    Rc::make_mut(&mut edited).pause = Some(QueuePause {
        id: "pause".into(),
        kind: QueuePauseKind::Manual {
            paused_at: NOW.into(),
        },
    });

    assert_eq!(held.entries[0].content, "original");
    assert!(held.pause.is_none());
    assert!(Rc::ptr_eq(&held, &repository.load("chat")));

    let next_saved = repository.save("chat", edited).unwrap();
    assert!(!Rc::ptr_eq(&held, &next_saved));
    assert!(Rc::ptr_eq(&next_saved, &repository.load("chat")));
    assert_eq!(held.entries[0].content, "original");
    assert!(held.pause.is_none());
    assert_eq!(saved.entries[0].content, "original");
    assert!(saved.pause.is_none());
    assert_eq!(repository.load("chat").entries[0].content, "edited");
    assert_eq!(next_saved.version, held.version);
}

struct ReadTestPorts;

impl garcon_execution::chat_execution_control_operations::ChatExecutionControlOperationsHost
    for ReadTestPorts
{
    fn chat_exists(&self, _: &str) -> bool {
        true
    }

    fn unsettled_queue_receipt_keys(&self, _: &str) -> HashSet<String> {
        HashSet::new()
    }

    fn publish(
        &self,
        _: &str,
        _: &StoredChatExecutionControlState,
    ) -> ExecutionOperationResult<()> {
        Ok(())
    }

    fn input_accepted(&self, _: &str) -> ExecutionOperationResult<()> {
        Ok(())
    }
}

#[async_trait::async_trait(?Send)]
impl ProjectAdmissionPort for ReadTestPorts {
    async fn resolve_available(&self, _: &str, _: Option<f64>) -> ExecutionOperationResult<String> {
        Ok("/workspace".into())
    }
}

impl QueuedAttachmentAdmissionPort for ReadTestPorts {
    fn assert_supported(&self, _: &str, _: &[AgentCommandImage]) -> ExecutionOperationResult<()> {
        Ok(())
    }
}

#[tokio::test]
async fn operations_read_returns_the_repository_allocation() {
    let repository = Rc::new(InMemoryChatExecutionControlRepository::new("s".into()));
    let ports = Rc::new(ReadTestPorts);
    let operations = ChatExecutionControlOperations::new(
        repository.clone(),
        Rc::new(garcon_base::keyed_lock::KeyedLock::new()),
        ports.clone(),
        ports.clone(),
        ports,
        Rc::new(garcon_js::clock::ManualClock::new(1_000)),
        || "synthetic-id".to_owned(),
    );
    operations
        .create(
            "chat",
            &QueueEntryInput {
                owner: None,
                content: "synthetic queued input".to_owned(),
                images: Vec::new(),
                command: None,
                submission: None,
            },
            None,
        )
        .await
        .unwrap();

    let stored = repository.load("chat");
    let read = operations.read("chat").await.unwrap();
    assert!(Rc::ptr_eq(&stored, &read));
    assert!(Rc::ptr_eq(&read, &operations.read("chat").await.unwrap()));
}

#[test]
fn preserves_every_applied_receipt_while_cloning_storage() {
    let repository = InMemoryChatExecutionControlRepository::new("s".into());
    let mut state = empty_stored_chat_execution_control("s");
    state.applied_commands = (0..1_005)
        .map(|index| StoredAppliedQueueCommand {
            key: format!("key-{index}"),
            operation: StoredQueueCommandOperation::Create,
            entry_id: format!("entry-{index}"),
            applied_at: NOW.into(),
        })
        .collect();
    let state = Rc::new(state);
    repository.save("chat", Rc::clone(&state)).unwrap();
    assert_eq!(
        repository.load("chat").applied_commands,
        state.applied_commands
    );
}

#[test]
fn uses_one_identity_until_the_repository_is_replaced() {
    let repository = InMemoryChatExecutionControlRepository::new("server-a".into());
    let state = add(&repository.load("chat-1"), "queued", Vec::new(), "entry").next;
    repository.save("chat-1", Rc::new(state)).unwrap();
    assert_eq!(repository.load("chat-2").server_instance_id, "server-a");
    let replacement = InMemoryChatExecutionControlRepository::new("server-b".into());
    assert_eq!(
        replacement.load("chat-1").as_ref(),
        &empty_stored_chat_execution_control("server-b")
    );
}

#[test]
fn rejects_controls_owned_by_another_repository_instance() {
    let repository = InMemoryChatExecutionControlRepository::new("server-a".into());
    let error = repository
        .save(
            "chat",
            Rc::new(empty_stored_chat_execution_control("server-b")),
        )
        .unwrap_err();
    assert_eq!(
        error.to_string(),
        "Cannot save execution controls from another server instance"
    );
    assert_eq!(
        repository.load("chat").as_ref(),
        &empty_stored_chat_execution_control("server-a")
    );
}

#[test]
fn transition_errors_keep_their_control_snapshot_and_diagnostic_class() {
    use garcon_execution::types::{ControlTransitionError, transition_error};
    let mut source = add(
        &empty_stored_chat_execution_control("s"),
        "queued",
        Vec::new(),
        "entry",
    )
    .next;
    let error = transition_error(
        &TransitionRejection::QueueEntryRevisionConflict {
            entry_id: "entry".into(),
            actual_revision: 1,
        },
        &source,
    );
    source.entries.clear();
    assert_eq!(error.domain_error().status, 409);
    assert_eq!(
        error.to_string(),
        "This queued message changed before it could be saved"
    );
    assert_eq!(error.diagnostic_metadata().name, "QueueEntryMutationError");
    assert_eq!(
        diagnostic_error_code(ErrorInput::Diagnostic(&error)),
        "QUEUE_ENTRY_REVISION_CONFLICT"
    );
    let ControlTransitionError::Mutation(error) = error else {
        panic!("expected queue mutation error")
    };
    assert_eq!(error.control.entries[0].id, "entry");
}

#[test]
fn steering_errors_keep_the_cause_delivery_outcome_and_retry_policy() {
    use garcon_execution::execution_errors::*;
    use garcon_execution::queue_steer_error::QueueEntrySteerError;
    use garcon_execution::steering_errors::*;
    let code = CommandErrorCode::try_from(ErrorCode::STEER_OUTCOME_UNKNOWN).unwrap();
    let queued = QueueEntrySteerError::new(
        code,
        STEER_OUTCOME_UNKNOWN_MESSAGE,
        500,
        SteerDeliveryOutcome::Unknown,
        Some(&empty_stored_chat_execution_control("s")),
        None,
    );
    let delivery = SteerDeliveryError::new(Box::new(queued), SteerDeliveryFailureOutcome::Unknown);
    assert_eq!(delivery.domain.code, ErrorCode::STEER_OUTCOME_UNKNOWN);
    assert_eq!(delivery.diagnostic_metadata().name, "SteerDeliveryError");
    assert!(!delivery.domain.retryable);
    assert!(
        delivery
            .domain
            .cause
            .as_ref()
            .unwrap()
            .is::<QueueEntrySteerError>()
    );
    assert!(control_input_blocked_error().retryable);
    assert_eq!(server_shutting_down_error().status, 503);
    assert_eq!(chat_not_found_error().status, 404);
    assert_eq!(steering_unsupported_error().status, 422);
    assert_eq!(steer_turn_changed_error().status, 409);
}
