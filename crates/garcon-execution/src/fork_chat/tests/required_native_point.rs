use super::*;

fn required(view: &str, anchor_ordinal: u64) -> ForkFidelity {
    ForkFidelity::RequiredNativePoint {
        transcript_view_id: view.into(),
        anchor_ordinal,
    }
}

async fn fork_at(
    service: &ForkChatService,
    source: &NewChatRegistryEntry,
    up_to_ordinal: u64,
    fidelity: ForkFidelity,
) -> ExecutionOperationResult<ForkedChat> {
    service
        .create(ForkChatInput {
            source: &source.entry,
            source_chat_id: &source.id,
            target_chat_id: &parse_chat_id(&json!(TARGET)).unwrap(),
            signal: TranscriptReadSignal::new(&CancellationToken::new()),
            up_to_ordinal: Some(up_to_ordinal),
            fidelity,
        })
        .await
}

fn refusal(result: ExecutionOperationResult<ForkedChat>) -> (ErrorCode, bool) {
    let Err(error) = result else {
        panic!("required native point fork was not refused");
    };
    let error = as_domain_error(error.as_ref()).unwrap();
    (error.code, error.retryable)
}

#[tokio::test]
async fn forks_the_exact_checkpoint_anchor_natively() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let (service, sessions, source) = fixture(root.path(), ForkMode::Native, true).await;
            let fork = fork_at(&service, &source, 3, required("source-view", 2))
                .await
                .unwrap();
            assert_eq!(fork.agent_session_id.as_deref(), Some("forked-session"));
            assert_eq!(
                sessions.calls.borrow()[0],
                json!({"fork": 3, "providerMeta": {"position": "source-position"}})
            );
            let lineage = service.registry.get_chat(TARGET).unwrap().lineage.unwrap();
            assert_eq!(lineage.ordinal, 3);
            assert_eq!(lineage.transcript_view_id, "source-view");
            fork.rollback().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn refuses_every_unmaterialized_point_without_creating_a_child() {
    LocalSet::new()
        .run_until(async {
            let cases = [
                (ForkMode::Native, false, 3, required("source-view", 2)),
                (ForkMode::Native, true, 3, required("source-view", 1)),
                (ForkMode::Native, true, 1, required("source-view", 1)),
                (ForkMode::Native, true, 3, required("other-view", 2)),
                (ForkMode::Unsupported, true, 3, required("source-view", 2)),
                (
                    ForkMode::Unmaterialized,
                    true,
                    3,
                    required("source-view", 2),
                ),
            ];
            let expected = [
                (ErrorCode::NATIVE_SESSION_NOT_FOUND, false, 0),
                (ErrorCode::STALE_TRANSCRIPT_VIEW, false, 0),
                (ErrorCode::STALE_TRANSCRIPT_VIEW, false, 0),
                (ErrorCode::STALE_TRANSCRIPT_VIEW, false, 0),
                (ErrorCode::OPERATION_UNSUPPORTED, false, 1),
                (ErrorCode::TRANSCRIPT_NOT_YET_PERSISTED, true, 1),
            ];
            for ((mode, has_session, ordinal, fidelity), (code, retryable, calls)) in
                cases.into_iter().zip(expected)
            {
                let root = tempfile::tempdir().unwrap();
                let (service, sessions, mut source) = fixture(root.path(), mode, true).await;
                if !has_session {
                    source.entry.agent_session_id = None;
                }
                let result = fork_at(&service, &source, ordinal, fidelity).await;
                assert_eq!(refusal(result), (code, retryable));
                assert_eq!(sessions.calls.borrow().len(), calls);
                assert!(service.registry.get_chat(TARGET).is_none());
                assert!(
                    service
                        .ledger
                        .probe_current_view_for_test(TARGET)
                        .await
                        .unwrap()
                        .is_none()
                );
            }
        })
        .await;
}

#[tokio::test]
async fn ordinary_forks_still_fall_back_to_a_sessionless_child() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let (service, _, source) = fixture(root.path(), ForkMode::Unsupported, true).await;
            let fork = fork_at(
                &service,
                &source,
                3,
                ForkFidelity::Ordinary {
                    allow_handoff_fork: false,
                },
            )
            .await
            .unwrap();
            assert!(fork.agent_session_id.is_none());
            fork.rollback().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn a_lost_or_unconfirmed_native_copy_is_reported_as_possibly_materialized() {
    LocalSet::new()
        .run_until(async {
            for mode in [ForkMode::LostReply, ForkMode::UnconfirmedDiscard] {
                let root = tempfile::tempdir().unwrap();
                let (service, _, source) = fixture(root.path(), mode, true).await;
                let error = fork_at(&service, &source, 3, required("source-view", 2))
                    .await
                    .err()
                    .unwrap();
                assert!(error.is::<NativeForkMaterializationUnknown>(), "{error}");
                assert!(service.registry.get_chat(TARGET).is_none());
            }
        })
        .await;
}

#[tokio::test]
async fn ordinary_forks_keep_their_lost_reply_and_cleanup_errors() {
    LocalSet::new()
        .run_until(async {
            for mode in [ForkMode::LostReply, ForkMode::UnconfirmedDiscard] {
                let root = tempfile::tempdir().unwrap();
                let (service, _, source) = fixture(root.path(), mode, true).await;
                let error = fork_at(
                    &service,
                    &source,
                    3,
                    ForkFidelity::Ordinary {
                        allow_handoff_fork: false,
                    },
                )
                .await
                .err()
                .unwrap();
                assert!(!error.is::<NativeForkMaterializationUnknown>(), "{error}");
            }
        })
        .await;
}
