use std::task::Poll;

use super::*;

fn assert_pending_refusal(error: &(dyn std::error::Error + 'static)) {
    let domain = as_domain_error(error).unwrap();
    assert_eq!(domain.code, ErrorCode::OWNERSHIP_TRANSFER_PENDING);
    assert_eq!(
        domain.message,
        "This chat is completing an agent handoff. Try again shortly."
    );
    assert_eq!(domain.status, 409);
    assert!(domain.retryable);
}

async fn refused_update(
    service: &Rc<AgentSessionSettingsService>,
    patch: AgentSessionSettingsPatch,
    epoch: Option<&str>,
) -> Box<dyn std::error::Error> {
    service
        .update_session_settings(CHAT, patch, epoch, None)
        .await
        .unwrap_err()
}

#[tokio::test]
async fn refuses_a_pending_handoff_before_waiting_for_the_chat_lock_without_effects() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new();
            fixture.host.pending.set(true);
            let update = fixture.update("next");
            tokio::pin!(update);
            let polled = fixture
                .chat_mutation
                .run_exclusive(KEY, || async { futures::poll!(update.as_mut()) }, None)
                .await
                .unwrap();
            let Poll::Ready(result) = polled else {
                panic!("settings waited for the chat lock of a pending handoff");
            };
            assert_pending_refusal(result.unwrap_err().as_ref());
            assert!(fixture.host.effects.borrow().is_empty());
            assert_eq!(fixture.host.saved.borrow().model, "medium");
        })
        .await;
}

#[tokio::test]
async fn refuses_a_handoff_decided_while_settings_wait_for_the_chat_lock_and_accepts_the_edit_after_discharge()
 {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new();
            let update = fixture.update("next");
            tokio::pin!(update);
            fixture
                .chat_mutation
                .run_exclusive(
                    KEY,
                    || async {
                        assert!(futures::poll!(update.as_mut()).is_pending());
                        assert!(fixture.host.effects.borrow().is_empty());
                        fixture.host.pending.set(true);
                    },
                    None,
                )
                .await
                .unwrap();
            assert_pending_refusal(update.await.unwrap_err().as_ref());
            assert!(fixture.host.effects.borrow().is_empty());
            assert_eq!(fixture.host.saved.borrow().model, "medium");
            fixture.host.pending.set(false);
            assert_eq!(fixture.update("next").await.unwrap().model, "next");
            assert!(
                fixture
                    .host
                    .effects
                    .borrow()
                    .ends_with(&["apply", "save", "committed"])
            );
        })
        .await;
}

#[tokio::test]
async fn refuses_current_chat_edits_ahead_of_stale_checks_and_validation_while_a_handoff_is_pending()
 {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new();
            fixture.host.pending.set(true);
            for (patch, epoch) in [
                (
                    AgentSessionSettingsPatch {
                        model: Some("next".into()),
                        ..Default::default()
                    },
                    None,
                ),
                (
                    AgentSessionSettingsPatch {
                        permission_mode: Some(PermissionMode::Default),
                        ..Default::default()
                    },
                    None,
                ),
                (
                    AgentSessionSettingsPatch {
                        thinking_mode: Some(ThinkingMode::Ultra),
                        ..Default::default()
                    },
                    None,
                ),
                (AgentSessionSettingsPatch::default(), None),
                (AgentSessionSettingsPatch::default(), Some("previous")),
            ] {
                let error = refused_update(&fixture.service, patch, epoch).await;
                assert_pending_refusal(error.as_ref());
            }
            assert!(fixture.host.effects.borrow().is_empty());
            assert!(fixture.host.configurations.borrow().is_empty());
            assert_eq!(fixture.host.saved.borrow().model, "medium");
            assert_eq!(
                fixture.host.saved.borrow().permission_mode,
                PermissionMode::BypassPermissions
            );
            assert_eq!(
                fixture.host.saved.borrow().thinking_mode,
                ThinkingMode::High
            );

            fixture.host.pending.set(false);
            let stale = refused_update(
                &fixture.service,
                AgentSessionSettingsPatch::default(),
                Some("previous"),
            )
            .await;
            let domain = as_domain_error(stale.as_ref()).unwrap();
            assert_eq!(domain.code, ErrorCode::STALE_CHAT_OWNERSHIP);
            assert!(fixture.host.effects.borrow().is_empty());
            let invalid = refused_update(
                &fixture.service,
                AgentSessionSettingsPatch {
                    thinking_mode: Some(ThinkingMode::Ultra),
                    ..Default::default()
                },
                None,
            )
            .await;
            let domain = as_domain_error(invalid.as_ref()).unwrap();
            assert_eq!(domain.code, ErrorCode::VALIDATION_FAILED);
            assert_eq!(
                *fixture.host.effects.borrow(),
                ["require", "previous", "resolve", "endpoint"]
            );
        })
        .await;
}

#[tokio::test]
async fn preserves_the_missing_chat_response_while_a_handoff_is_pending() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new();
            for pending in [false, true] {
                fixture.host.pending.set(pending);
                let error = fixture
                    .service
                    .update_session_settings(
                        "missing",
                        AgentSessionSettingsPatch::default(),
                        None,
                        None,
                    )
                    .await
                    .unwrap_err();
                assert_eq!(error.to_string(), "Session not found: missing");
                assert!(as_domain_error(error.as_ref()).is_none());
            }
            assert!(fixture.host.effects.borrow().is_empty());
        })
        .await;
}
