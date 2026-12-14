use std::path::Path;

use garcon_cases::{CaseError, replay, round_tripped, text};
use garcon_contract::{
    chat_command_contracts::{ForkChatCommandRequest, ForkRunCommandRequest},
    chat_id::parse_chat_id,
};
use tokio::task::LocalSet;

use crate::{
    command_ledger::CommandLedger,
    fork_chat::tests::{ForkMode, TARGET, fixture},
    managed_operation::ManagedAttemptFence,
};

use super::*;

#[test]
fn fork_command_identities_match_bun_without_handoff_consent() {
    replay(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/cases/fork-commands"),
        |name, args| {
            if name != "forkCommandIdentity" {
                return Err(CaseError::unhandled(name));
            }
            let input = round_tripped(name, args.get(1))?
                .ok_or_else(|| CaseError::undeliverable("missing fork input"))?;
            let payload = match text(name, args.first())? {
                Some("fork") => fork_chat_payload(
                    &serde_json::from_value::<ForkChatCommandRequest>(input.into_owned()).unwrap(),
                ),
                Some("fork-run") => {
                    let request: ForkRunCommandRequest =
                        serde_json::from_value(input.into_owned()).unwrap();
                    fork_run_payload(&request, &request.client_message_id, None).unwrap()
                }
                _ => return Err(CaseError::undeliverable("unknown fork request")),
            };
            Ok(
                json!({ "payload": payload, "wire": garcon_js::json::stringify(payload.as_value()) }),
            )
        },
    );
}

#[tokio::test]
async fn fork_run_retry_defers_cleanup_to_the_recorded_native_instance_without_reforking() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let (fork, sessions, source) = fixture(root.path(), ForkMode::Native, true).await;
            let fork = Rc::new(fork);
            let ledger =
                Rc::new(CommandLedger::new(Default::default(), fork.clock.clone()).unwrap());
            let target = parse_chat_id(&json!(TARGET)).unwrap();
            let (record, duplicate) = accepted_record(
                ledger
                    .accept(&LedgerAcceptInput {
                        command_type: "fork-run".into(),
                        chat_id: TARGET.into(),
                        client_request_id: "fixture-request".into(),
                        payload: json!({}).into(),
                        turn_id: Some("fixture-turn".into()),
                        entry_id: None,
                    })
                    .await
                    .unwrap(),
            )
            .unwrap();
            assert!(!duplicate);
            let preparation = ForkRunPreparation {
                fork: fork.clone(),
                ledger: ledger.clone(),
                command_key: record.key,
                selection: ForkSelection {
                    source_chat_id: source.id,
                    target_chat_id: target,
                    source: source.entry,
                    up_to_ordinal: None,
                    fidelity: ForkFidelity::Ordinary {
                        allow_handoff_fork: false,
                    },
                },
                already_created: false,
                fence: None,
                project: None,
                authority: None,
                materialization_unknown: Cell::new(false),
                result: RefCell::default(),
                native_cleanup: RefCell::default(),
            };
            let stop = CancellationToken::new();
            let context = || DirectInputPreparationContext {
                signal: &stop,
                assert_admission_active: &|| Ok(()),
            };
            preparation.prepare(context()).await.unwrap();
            let stored = ledger.get_record(&preparation.command_key).await.unwrap();
            let state = stored.fork_preparation().unwrap();
            assert_eq!(state.phase, ForkPreparationPhase::Created);
            assert_eq!(
                state.native_cleanup.as_option().unwrap().scope.instance_id,
                "fork-fixture"
            );
            let retry = ForkRunPreparation {
                already_created: true,
                result: RefCell::default(),
                native_cleanup: RefCell::new(state.native_cleanup.as_option().cloned()),
                ..preparation
            };
            retry.prepare(context()).await.unwrap();
            assert_eq!(sessions.calls.borrow().len(), 2);
            retry.compensate().await.unwrap();
            assert!(!fork.registry.has_chat(TARGET));
            assert!(
                fork.ledger
                    .probe_current_view_for_test(TARGET)
                    .await
                    .unwrap()
                    .is_none()
            );
            assert_eq!(
                sessions.calls.borrow()[2],
                json!({"discard":"forked-session","instance":"fork-fixture"})
            );
        })
        .await;
}

async fn managed_preparation(
    root: &Path,
    mode: ForkMode,
    fence: ManagedAttemptFence,
) -> (ForkRunPreparation, Rc<crate::fork_chat::tests::Sessions>) {
    let (fork, sessions, source) = fixture(root, mode, true).await;
    let fork = Rc::new(fork);
    let ledger = Rc::new(CommandLedger::new(Default::default(), fork.clock.clone()).unwrap());
    let (record, _) = accepted_record(
        ledger
            .accept(&LedgerAcceptInput {
                command_type: "fork-run".into(),
                chat_id: TARGET.into(),
                client_request_id: "managed-request".into(),
                payload: json!({}).into(),
                turn_id: Some("managed-turn".into()),
                entry_id: None,
            })
            .await
            .unwrap(),
    )
    .unwrap();
    let preparation = ForkRunPreparation {
        fork,
        ledger,
        command_key: record.key,
        selection: ForkSelection {
            source_chat_id: source.id,
            target_chat_id: parse_chat_id(&json!(TARGET)).unwrap(),
            source: source.entry,
            up_to_ordinal: Some(3),
            fidelity: ForkFidelity::RequiredNativePoint {
                transcript_view_id: "source-view".into(),
                anchor_ordinal: 2,
            },
        },
        already_created: false,
        fence: Some(fence),
        project: None,
        authority: None,
        materialization_unknown: Cell::new(false),
        result: RefCell::default(),
        native_cleanup: RefCell::default(),
    };
    (preparation, sessions)
}

#[tokio::test]
async fn a_closed_fence_stops_a_managed_fork_before_native_creation() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let fence = ManagedAttemptFence::new();
            let (preparation, sessions) =
                managed_preparation(root.path(), ForkMode::Native, fence.clone()).await;
            fence.close();
            let stop = CancellationToken::new();
            let error = preparation
                .prepare(DirectInputPreparationContext {
                    signal: &stop,
                    assert_admission_active: &|| Ok(()),
                })
                .await
                .unwrap_err();
            assert!(error.is::<crate::managed_operation::ManagedAttemptFenced>());
            assert!(sessions.calls.borrow().is_empty());
            preparation.compensate().await.unwrap();
            assert!(!preparation.fork.registry.has_chat(TARGET));
        })
        .await;
}

#[tokio::test]
async fn a_lost_native_fork_reply_leaves_compensation_unresolved() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let (preparation, sessions) =
                managed_preparation(root.path(), ForkMode::LostReply, ManagedAttemptFence::new())
                    .await;
            let stop = CancellationToken::new();
            let error = preparation
                .prepare(DirectInputPreparationContext {
                    signal: &stop,
                    assert_admission_active: &|| Ok(()),
                })
                .await
                .unwrap_err();
            assert!(error.is::<NativeForkMaterializationUnknown>());
            assert_eq!(sessions.calls.borrow().len(), 1);
            let unresolved = preparation.compensate().await.unwrap_err();
            assert!(unresolved.is::<UnresolvedNativeFork>());
            assert!(!preparation.fork.registry.has_chat(TARGET));
        })
        .await;
}
