use super::*;
use futures::FutureExt;
use garcon_contract::chat_command_contracts::{
    CommandStatus, ForkRunCommandRequest, ForkRunCommandResponse, ForkSourceExpectation,
};
use garcon_contract::project_resolution::ProjectUnavailableReason;
use garcon_execution::{
    command_ledger::{CommandLedgerChange, CommandLedgerDetail, CommandLedgerStatus},
    fork_commands::ForkRunOrigin,
};
use garcon_interface::domain_error::DomainError;

impl Harness {
    fn browser_request(&self) -> ForkRunCommandRequest {
        let source = self.chats.get_chat(SOURCE).unwrap();
        ForkRunCommandRequest {
            source_chat_id: id(SOURCE),
            chat_id: id(CHILD),
            client_request_id: "browser-request".into(),
            client_message_id: "browser-message".into(),
            command: "Continue".into(),
            expected_source: Some(ForkSourceExpectation {
                agent_id: source.agent_id,
                agent_ownership_epoch: source.agent_ownership_epoch,
                transcript_view_id: SOURCE_VIEW.into(),
                executor_id: "local".into(),
                project_path: source.project_path,
                permission_mode: source.permission_mode,
                model: source.model,
                api_provider_id: None,
                model_endpoint_id: None,
                model_protocol: None,
                provider_revision: None,
            }),
            allow_handoff_fork: None,
            images: None,
            permission_mode: None,
            thinking_mode: None,
            agent_settings: None,
            model: None,
            routing: CommandRoutingOverrides {
                api_provider_id: OptionalNullable::ABSENT,
                model_endpoint_id: OptionalNullable::ABSENT,
                model_protocol: OptionalNullable::ABSENT,
            },
        }
    }

    async fn submit_browser(
        &self,
        request: ForkRunCommandRequest,
    ) -> ExecutionOperationResult<ForkRunCommandResponse> {
        self.commands
            .submit_fork_run_from(request, ForkRunOrigin::Browser, None)
            .await
    }

    async fn finish_turn(&self, turn: &str) {
        self.ports.released.notify_one();
        self.queue.wait_for_dispatches().await.unwrap();
        self.queue.mark_run_terminal_committed(CHILD, turn);
        self.queue
            .on_agent_turn_terminal(
                CHILD,
                Some(&super::super::turn(turn)),
                super::super::AgentTurnSettlementOutcome::Finished,
            )
            .await
            .unwrap();
        self.queue.check_chat_idle(CHILD).await.unwrap();
    }

    fn inspections(&self) -> usize {
        self.projects.1.get() + self.ports.project_checks.get()
    }

    fn admissions(&self) -> usize {
        self.ports
            .effects
            .borrow()
            .iter()
            .filter(|entry| **entry == json!(["direct-admission"]))
            .count()
    }
}

#[tokio::test]
async fn validation_precedes_project_inspection() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let h = harness(root.path(), "browser-fork").await;
            let mut request = h.browser_request();
            request.chat_id = id(SOURCE);
            let error = h.submit_browser(request).await.unwrap_err();
            assert_eq!(
                error
                    .downcast_ref::<CommandValidationError>()
                    .unwrap()
                    .status,
                400
            );
            let mut request = h.browser_request();
            request.expected_source.as_mut().unwrap().transcript_view_id = "old".into();
            let error = h.submit_browser(request).await.unwrap_err();
            assert_eq!(
                error
                    .downcast_ref::<DomainError>()
                    .unwrap_or_else(|| panic!("{error:?}"))
                    .code,
                ErrorCode::STALE_TRANSCRIPT_VIEW
            );
            h.chats
                .add_chat(NewChatRegistryEntry {
                    id: id(CHILD),
                    entry: h.chats.get_chat(SOURCE).unwrap(),
                })
                .unwrap();
            let error = h.submit_browser(h.browser_request()).await.unwrap_err();
            assert_eq!(
                error.downcast_ref::<CommandValidationError>().unwrap().code,
                ErrorCode::CHAT_ID_COLLISION
            );
            assert_eq!(h.inspections(), 0);
            assert!(h.forks.calls.borrow().is_empty());
        })
        .await;
}

#[tokio::test]
async fn invalid_project_prevents_native_creation_and_registration() {
    LocalSet::new()
        .run_until(async {
            for (resolution, code) in [
                (
                    ProjectResolution::Available {
                        effective_project_key: "/redirected".into(),
                    },
                    ErrorCode::STALE_CHAT_OWNERSHIP,
                ),
                (
                    ProjectResolution::Unavailable {
                        reason: ProjectUnavailableReason::NotFound,
                    },
                    ErrorCode::PROJECT_UNAVAILABLE,
                ),
            ] {
                let root = tempfile::tempdir().unwrap();
                let h = harness(root.path(), "browser-fork").await;
                h.forks.resolution.replace(Some(resolution));
                let revision = h.chats.ownership_revision();
                let error = h.submit_browser(h.browser_request()).await.unwrap_err();
                let domain = error.downcast_ref::<DomainError>().unwrap();
                assert_eq!((domain.status, domain.code), (409, code));
                assert!(h.forks.calls.borrow().is_empty());
                assert!(!h.chats.has_chat(CHILD));
                assert_eq!(h.chats.ownership_revision(), revision);
                assert_eq!(h.inspections(), 0);
                assert_eq!(h.admissions(), 0);
            }
        })
        .await;
}

#[tokio::test]
async fn project_drift_after_native_creation_rolls_back_child() {
    LocalSet::new()
        .run_until(async {
            for (scenario, code) in [
                ("redirected", ErrorCode::STALE_CHAT_OWNERSHIP),
                ("project-unavailable", ErrorCode::PROJECT_UNAVAILABLE),
            ] {
                let root = tempfile::tempdir().unwrap();
                let h = harness(root.path(), scenario).await;
                let error = h.submit_browser(h.browser_request()).await.unwrap_err();
                let domain = error
                    .downcast_ref::<DomainError>()
                    .unwrap_or_else(|| panic!("{error:?}"));
                assert_eq!((domain.status, domain.code), (409, code));
                assert_eq!(h.inspections(), 1);
                assert_eq!(h.admissions(), 0);
                assert!(!h.chats.has_chat(CHILD));
                assert_eq!(h.forks.calls.borrow().len(), 2);
                assert_eq!(
                    h.forks.calls.borrow()[1],
                    json!({"discard":"child-native-session"})
                );
            }
        })
        .await;
}

#[tokio::test]
async fn duplicate_waits_for_admission_and_preserves_public_receipt() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let h = harness(root.path(), "browser-fork").await;
            h.ports.hold_project_check.set(true);
            let request = h.browser_request();
            let mut first = std::pin::pin!(h.submit_browser(request.clone()));
            tokio::select! {
                result = &mut first => panic!("{result:?}"),
                () = h.ports.checking_project.notified() => {}
            }
            let mut duplicate = std::pin::pin!(h.submit_browser(request));
            assert!(duplicate.as_mut().now_or_never().is_none());
            for chat in [SOURCE, CHILD] {
                assert!(
                    h.lock
                        .run_exclusive_many(&[&format!("chat:{chat}")], || async {})
                        .now_or_never()
                        .is_none()
                );
            }
            let target = format!("chat:{CHILD}");
            let refs = [target.as_str()];
            let mut contender = std::pin::pin!(h.lock.run_exclusive_many(&refs, || async {
                assert_eq!(h.admissions(), 1);
            }));
            assert!(contender.as_mut().now_or_never().is_none());
            assert_eq!(h.admissions(), 0);
            h.ports.project_checked.notify_one();
            let original = first.await.unwrap().accepted;
            let (retry, ()) = tokio::join!(duplicate, contender);
            let retry = retry.unwrap().accepted;
            assert_eq!(original.status, CommandStatus::Accepted);
            assert_eq!(retry.status, CommandStatus::Duplicate);
            assert_eq!(original.turn_id, retry.turn_id);
            assert_eq!(original.accepted_at, retry.accepted_at);
            assert_eq!(h.inspections(), 1);
            assert_eq!(h.admissions(), 1);
            h.finish_turn(&original.turn_id).await;
            let ledger = &h.commands.session.ledger;
            let record = ledger
                .get_record(&command_ledger_key("fork-run", CHILD, "browser-request"))
                .await
                .unwrap();
            assert!(record.retained_private_terminal().is_none());
            ledger
                .mark_public_terminal(CHILD, &original.turn_id, None)
                .await
                .unwrap();
            assert!(ledger.latest_public_terminal_is(CHILD, &original.turn_id));
        })
        .await;
}

#[tokio::test]
async fn retry_with_registered_child_rechecks_project_before_admission() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let h = harness(root.path(), "browser-fork").await;
            h.ports.hold_project_check.set(true);
            let request = h.browser_request();
            let mut first = std::pin::pin!(h.submit_browser(request.clone()));
            tokio::select! {
                result = &mut first => panic!("{result:?}"),
                () = h.ports.checking_project.notified() => {}
            }
            let ledger = &h.commands.session.ledger;
            let key = command_ledger_key("fork-run", CHILD, "browser-request");
            let prepared = ledger.get_record(&key).await.unwrap();
            h.ports.project_checked.notify_one();
            let original = first.await.unwrap().accepted;
            h.finish_turn(&original.turn_id).await;
            ledger
                .update(
                    &key,
                    [
                        CommandLedgerChange::Status(CommandLedgerStatus::Accepted),
                        CommandLedgerChange::Detail(CommandLedgerDetail::ForkPreparation(
                            prepared.fork_preparation().cloned(),
                        )),
                    ],
                )
                .await
                .unwrap();
            let error = h.submit_browser(request).await.unwrap_err();
            let domain = error
                .downcast_ref::<DomainError>()
                .unwrap_or_else(|| panic!("{error:?}"));
            assert_eq!(
                (domain.status, domain.code),
                (409, ErrorCode::STALE_CHAT_OWNERSHIP)
            );
            assert_eq!(h.inspections(), 2);
            assert_eq!(h.admissions(), 1);
            assert_eq!(runs(&h.ports), 1);
        })
        .await;
}
