use std::path::Path;

use garcon_cases::{CaseError, replay, round_tripped, text};
use garcon_contract::{
    chat_command_contracts::parse_fork_run_command_request,
    chat_fork_command_parsing::parse_fork_chat_command_request, chat_id::parse_chat_id,
};
use tokio::task::LocalSet;

use crate::{
    command_ledger::CommandLedger,
    fork_chat::tests::{ForkMode, TARGET, fixture},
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
                Some("fork") => {
                    fork_chat_payload(&parse_fork_chat_command_request(&input).unwrap())
                }
                Some("fork-run") => {
                    let request = parse_fork_run_command_request(&input).unwrap();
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

#[test]
fn fork_run_identity_preserves_lone_surrogates_without_hashing_escape_spelling() {
    let request = parse_fork_run_command_request(&json!({
        "sourceChatId": "1000000000000001", "chatId": "1000000000000002",
        "clientRequestId": "request", "clientMessageId": "input", "command": "# \u{fffd}",
    }))
    .unwrap();
    let hash = |raw| {
        let payload = fork_run_payload(&request, &request.client_message_id, raw).unwrap();
        crate::command_ledger::command_payload_hash(&payload)
    };
    let lone = hash(Some(r##""# \udC01""##));
    assert_eq!(lone, hash(Some(r#""\u0023 \uDC01""#)));
    assert_ne!(lone, hash(Some(r##""# \udc02""##)));
    assert_ne!(lone, hash(None));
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
                    allow_handoff_fork: false,
                },
                already_created: false,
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
