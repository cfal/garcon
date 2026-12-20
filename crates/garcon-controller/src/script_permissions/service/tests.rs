use std::{cell::Cell, task::Poll};

use garcon_base::event_loop_stalls::ActivityTracker;
use garcon_chats::{
    chat_processing_activity::{ChatProcessingActivity, RunningChatSource, TurnReservationSource},
    chat_transient_feed::ChatTransientFeedStore,
    metadata_store::{MetadataIndex, ledger_transcript_source::LedgerMetadataSource},
    store::{ChatRegistryOptions, NewChatRegistryEntry},
};
use garcon_contract::{
    chat_activity::ChatActivityStatus,
    executors::LOCAL_EXECUTOR_ID,
    preambles::ChatPreambleSelection,
    script_permissions::{
        ExecutorScope, ScriptApprovalDecision, ScriptApprovalPresentation, ScriptPermissionKey,
        ScriptPermissionValue,
    },
    ws_events::ServerWsMessage,
};
use garcon_http::server_event_wiring::ServerEventWiringDeps;
use garcon_interface::execution_runtime::ExecutorAvailability;
use garcon_js::{OptionalNullable, clock::ManualClock};
use garcon_ledger::{contracts::transcript_view_id, store::InitializeViewInput};
use garcon_remote_client::executor_manager_fixture::{ID as OFFLINE_EXECUTOR, Runtime, fixture};
use tokio::{task::LocalSet, time::Instant};

use super::*;
use crate::script_permissions::broker::{ScriptDisclosure, ScriptOperation, ScriptPolicySnapshot};

const CHAT: &str = "1700000000000001";
const VIEW: &str = "00000000-0000-4000-8000-000000000001";

struct Idle;

impl RunningChatSource for Idle {
    fn is_chat_running(&self, _: &str) -> bool {
        false
    }
    fn get_running_chat_ids_snapshot(&self) -> Vec<String> {
        Vec::new()
    }
}

impl TurnReservationSource for Idle {
    fn is_chat_turn_reserved(&self, _: &str) -> bool {
        false
    }
    fn get_turn_reserved_chat_ids(&self) -> Vec<String> {
        Vec::new()
    }
    fn is_chat_stop_in_flight(&self, _: &str) -> bool {
        false
    }
}

struct Fixture {
    chats: Rc<ChatRegistry>,
    settings: Rc<SettingsStore>,
    executors: Rc<ExecutorManager>,
    remote: Rc<Runtime>,
    transcripts: Rc<TranscriptLedgerStore>,
    ledger: Rc<TranscriptLedgerService>,
    wiring: Rc<ServerEventWiring>,
    last_activity: Rc<Cell<Option<ChatActivityStatus>>>,
    id: ChatId,
    _root: tempfile::TempDir,
}

impl Fixture {
    async fn open(executor: &str) -> Self {
        let (root, executors, remote) = fixture().await;
        let chats = ChatRegistry::open_with_options(root.path(), ChatRegistryOptions::default())
            .await
            .unwrap();
        let id = ChatId::parse_str(CHAT).unwrap();
        let mut entry = NewChatRegistryEntry::new(
            id.clone(),
            "shell".into(),
            "notes".into(),
            "/synthetic".into(),
            ChatPreambleSelection {
                revision: 0,
                ordered_preamble_ids: Vec::new(),
            },
        );
        entry.entry.executor_id = OptionalNullable::some(executor.into());
        assert!(chats.add_chat(entry).unwrap());
        chats.flush().await.unwrap();

        let settings = SettingsStore::open(root.path().to_str().unwrap(), Default::default())
            .await
            .unwrap();
        let initial = settings.script_policy().unwrap();
        settings
            .set_script_policy_editor(workspace_save(initial, true))
            .await
            .unwrap();
        let path = root.path().join("transcript-ledgers");
        let transcripts = Rc::new(
            TranscriptLedgerStore::new_managed(path.to_str().unwrap(), Default::default()).unwrap(),
        );
        transcripts
            .seed_view_for_test(
                &id,
                InitializeViewInput {
                    view_id: Some(transcript_view_id(VIEW).unwrap()),
                    content_start_ordinal: 1,
                    rows: &[],
                },
            )
            .await
            .unwrap();
        let ledger = Rc::new(TranscriptLedgerService::new(
            transcripts.clone(),
            Default::default(),
        ));
        let metadata = MetadataIndex::open(
            chats.clone(),
            Rc::new(LedgerMetadataSource::new(transcripts.clone())),
            Default::default(),
        )
        .await;
        let last_activity = Rc::new(Cell::new(None));
        let wiring = ServerEventWiring::new(ServerEventWiringDeps {
            registry: chats.clone(),
            ledger: ledger.clone(),
            metadata,
            processing: Rc::new(ChatProcessingActivity {
                running: Rc::new(Idle),
                reservations: Rc::new(Idle),
                is_chat_executor_reconnecting: Rc::new(|_| false),
            }),
            feeds: Rc::new(ChatTransientFeedStore::new("synthetic-instance".into()).unwrap()),
            activities: Rc::new(ActivityTracker::new(|| 0.0)),
            replace_metadata: Rc::new(|_, _| Box::pin(async { Ok(()) })),
            resend_candidates: Rc::new(|_| Ok(Vec::new())),
            queued_resend_candidates: Rc::new(|_, _| Ok(Vec::new())),
            needs_resend_candidates: Rc::new(|_| false),
            publish: Rc::new({
                let last_activity = last_activity.clone();
                move |event| {
                    if let ServerWsMessage::ChatActivityUpdated(activity) = event {
                        assert_eq!(activity.chat_id, CHAT);
                        last_activity.set(activity.activity_status);
                    }
                    Ok(())
                }
            }),
            publish_execution_control: Rc::new(|_| Ok(())),
        });
        Self {
            chats,
            settings,
            executors,
            remote,
            transcripts,
            ledger,
            wiring,
            last_activity,
            id,
            _root: root,
        }
    }

    fn service(&self) -> Rc<ScriptPermissionService> {
        ScriptPermissionService::new(ScriptPermissionServiceDeps {
            chats: self.chats.clone(),
            settings: self.settings.clone(),
            executors: self.executors.clone(),
            transcripts: self.transcripts.clone(),
            ledger: &self.ledger,
            wiring: &self.wiring,

            clock: Rc::new(ManualClock::new(300_000)),
            activities: garcon_chats::script_activities::ScriptActivityStore::no_notify(),
        })
    }

    async fn snapshot(&self, service: &ScriptPermissionService) -> ChatScriptPolicySnapshot {
        service
            .chat(&self.id, &CancellationToken::new())
            .await
            .unwrap()
    }

    async fn grant_session(
        &self,
        service: &ScriptPermissionService,
        signal: &CancellationToken,
        executor: &str,
    ) -> (
        ScriptPolicySnapshot,
        ScriptDisclosure,
        RevokeScriptGrantRequest,
    ) {
        let current = self.snapshot(service).await;
        let policy = service
            .broker
            .snapshot(&origin(&current, executor))
            .unwrap();
        let op = operation(1);
        let mut wait = Box::pin(
            service
                .broker
                .authorize(&policy, op.clone(), deadline(), signal),
        );
        assert!(futures::poll!(&mut wait).is_pending());
        let card = self.snapshot(service).await.approval.unwrap();
        assert!(card.allows_session);
        service
            .decide(DecideScriptApprovalRequest {
                chat_id: self.id.clone(),
                approval_id: card.approval_id,
                decision: ScriptApprovalDecision::AllowSession,
            })
            .await
            .unwrap();
        let disclosure = service
            .broker
            .recheck((&mut wait).await.unwrap(), &op)
            .unwrap();
        drop(wait);
        let grant = self.snapshot(service).await.session_grants.pop().unwrap();
        (
            policy,
            disclosure,
            RevokeScriptGrantRequest {
                chat_id: self.id.clone(),
                grant_id: grant.grant_id,
            },
        )
    }

    async fn close(self) {
        self.ledger.drain_commit_notifications().await;
        self.wiring.wait_for_idle().await.unwrap();
        self.executors.dispose().await.unwrap();
        self.settings.drain_catalog_mutations().await;
        self.chats.drain().await;
        self.transcripts.close_for_test().await.unwrap();
    }
}

fn workspace_save(
    current: WorkspaceScriptPolicySnapshot,
    ask: bool,
) -> SetWorkspaceScriptPermissionsRequest {
    let mut local_script = current.local_script;
    local_script.rules.insert(
        ScriptPermissionKey::Schedule,
        if ask {
            ScriptPermissionValue::Ask
        } else {
            ScriptPermissionValue::Deny
        },
    );
    SetWorkspaceScriptPermissionsRequest {
        policy_revision: current.policy_revision,
        local_script,
        initial_script: current.initial_script,
        initial_cli: current.initial_cli,
    }
}
fn origin(current: &ChatScriptPolicySnapshot, executor: &str) -> ScriptOrigin {
    ScriptOrigin {
        chat_id: current.chat_id.clone(),
        transcript_view_id: current.transcript_view_id.clone().unwrap(),
        agent_ownership_epoch: current.agent_ownership_epoch.clone(),
        executor_id: executor.into(),
        turn_id: "synthetic-turn".into(),
        profile: ScriptTurnProfile::Interactive,
        legacy: false,
    }
}

fn operation(scope: u8) -> ScriptOperation {
    ScriptOperation {
        request_ordinal: u64::from(scope),
        call_index: 0,
        rules: vec![ScriptPermissionKey::Schedule],
        exact_digest: [scope; 32],
        session_scope_digest: Some([scope; 32]),
        presentation: ScriptApprovalPresentation {
            summary: "Schedule a synthetic prompt".into(),
            details: vec!["Synthetic fixture".into()],
        },
    }
}

fn deadline() -> Instant {
    Instant::now() + Duration::from_secs(30)
}

#[tokio::test]
async fn pin_preserves_approvals_but_changing_the_executor_rule_retires_them() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::open(LOCAL_EXECUTOR_ID).await;
            let service = f.service();
            let signal = CancellationToken::new();
            let (policy, disclosure, revoke) =
                f.grant_session(&service, &signal, LOCAL_EXECUTOR_ID).await;
            let mut held = Box::pin(service.broker.authorize(
                &policy,
                operation(2),
                deadline(),
                &signal,
            ));
            assert!(futures::poll!(&mut held).is_pending());
            let current = f.snapshot(&service).await;
            assert!(current.approval.is_some());
            f.wiring.wait_for_idle().await.unwrap();
            assert_eq!(
                f.last_activity.get(),
                Some(ChatActivityStatus::PendingUserAction)
            );
            assert_eq!(current.session_grants.len(), 1);

            let workspace = service.workspace().unwrap();
            f.settings
                .set_pinned_with_authority(f.id.to_string(), true, |_| true, None)
                .await
                .unwrap();
            let pinned = service.workspace().unwrap();
            assert_ne!(
                workspace.policy.policy_revision,
                pinned.policy.policy_revision
            );
            assert!(
                service
                    .set_workspace(workspace_save(workspace.policy, false))
                    .await
                    .is_err()
            );
            assert!(futures::poll!(&mut held).is_pending());
            assert!(service.broker.recheck_disclosure(&disclosure).is_ok());
            let after_pin = f.snapshot(&service).await;
            assert_eq!(after_pin.approval, current.approval);
            assert_eq!(after_pin.session_grants, current.session_grants);

            let saved = service
                .set_workspace(workspace_save(pinned.policy.clone(), false))
                .await
                .unwrap();
            assert_ne!(saved.policy.policy_revision, pinned.policy.policy_revision);
            assert!(matches!(
                futures::poll!(&mut held),
                Poll::Ready(Err(ScriptPolicyError::Stale))
            ));
            service
                .set_workspace(workspace_save(saved.policy, true))
                .await
                .unwrap();
            assert_eq!(service.broker.revoke(revoke), Err(ScriptPolicyError::Stale));
            assert_eq!(
                service.broker.recheck_disclosure(&disclosure),
                Err(ScriptPolicyError::Stale)
            );
            let current = f.snapshot(&service).await;
            assert!(current.approval.is_none());
            f.wiring.wait_for_idle().await.unwrap();
            assert_eq!(f.last_activity.get(), None);
            assert!(current.session_grants.is_empty());
            service.close();
            f.close().await;
        })
        .await;
}

#[tokio::test]
async fn interactive_grants_never_authorize_unattended_or_stale_origins() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::open(LOCAL_EXECUTOR_ID).await;
            let service = f.service();
            let signal = CancellationToken::new();
            let (_, disclosure, _) = f.grant_session(&service, &signal, LOCAL_EXECUTOR_ID).await;
            let current = f.snapshot(&service).await;
            let mut source = origin(&current, LOCAL_EXECUTOR_ID);
            for profile in [ScriptTurnProfile::Unattended, ScriptTurnProfile::EmitOnly] {
                source.profile = profile;
                let snapshot = service.broker.snapshot(&source).unwrap();
                assert!(matches!(
                    service
                        .broker
                        .authorize(&snapshot, operation(1), deadline(), &signal)
                        .await,
                    Err(ScriptPolicyError::PermissionDenied(_))
                ));
            }
            source.profile = ScriptTurnProfile::Interactive;
            for field in 0..3 {
                let mut stale = source.clone();
                match field {
                    0 => stale.transcript_view_id.clear(),
                    1 => stale.agent_ownership_epoch.clear(),
                    _ => stale.executor_id = OFFLINE_EXECUTOR.into(),
                }
                assert!(matches!(
                    service.broker.snapshot(&stale),
                    Err(ScriptPolicyError::Stale)
                ));
            }
            let mut policy = service.workspace().unwrap().policy;
            policy.initial_script.scope = ExecutorScope::Direct;
            let mut policy = service.set_workspace(policy).await.unwrap().policy;
            assert!(service.broker.recheck_disclosure(&disclosure).is_ok());
            policy.local_script.scope = ExecutorScope::Direct;
            service.set_workspace(policy).await.unwrap();
            assert_eq!(
                service.broker.recheck_disclosure(&disclosure),
                Err(ScriptPolicyError::Stale)
            );
            assert!(f.snapshot(&service).await.session_grants.is_empty());
            service.close();
            f.close().await;
        })
        .await;
}

#[tokio::test]
async fn moving_to_an_offline_executor_drops_grants_and_uses_destination_rules() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::open(LOCAL_EXECUTOR_ID).await;
            let service = f.service();
            let signal = CancellationToken::new();
            let (_, disclosure, revoke) =
                f.grant_session(&service, &signal, LOCAL_EXECUTOR_ID).await;
            let before = f.snapshot(&service).await;
            f.chats
                .install_agent_ownership(
                    CHAT,
                    Some(OFFLINE_EXECUTOR.into()),
                    "/synthetic".into(),
                    Default::default(),
                )
                .await
                .unwrap()
                .unwrap();
            let after = f.snapshot(&service).await;
            assert_ne!(before.policy_revision, after.policy_revision);
            assert_eq!(
                after.effective[&ScriptPermissionKey::Schedule].value,
                ScriptPermissionValue::Deny
            );
            assert!(after.session_grants.is_empty());
            assert_eq!(
                service.broker.recheck_disclosure(&disclosure),
                Err(ScriptPolicyError::Stale)
            );
            assert_eq!(service.broker.revoke(revoke), Err(ScriptPolicyError::Stale));
            assert!(matches!(
                service.broker.snapshot(&origin(&after, OFFLINE_EXECUTOR)),
                Err(ScriptPolicyError::Stale)
            ));
            service.close();
            f.close().await;
        })
        .await;
}

#[tokio::test]
async fn offline_rule_edits_are_live_and_reconnection_retires_approvals() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::open(OFFLINE_EXECUTOR).await;
            f.executors.set_cli_permission_settings(f.settings.clone());
            let service = f.service();
            let initial = service.executor(OFFLINE_EXECUTOR).unwrap();
            let mut script = initial.script;
            script
                .rules
                .insert(ScriptPermissionKey::Schedule, ScriptPermissionValue::Ask);
            let request = SetExecutorScriptPermissionsRequest {
                policy_revision: initial.policy_revision,
                script,
                cli_permissions: initial.cli_permissions,
                allow_executor_management: initial.allow_executor_management,
            };
            let committed = service
                .set_executor(OFFLINE_EXECUTOR.into(), request.clone())
                .await
                .unwrap();
            assert!(
                service
                    .set_executor(OFFLINE_EXECUTOR.into(), request)
                    .await
                    .is_err()
            );
            let offline = f.snapshot(&service).await;
            assert!(offline.policy_revision.contains(&committed.policy_revision));
            assert_eq!(
                offline.effective[&ScriptPermissionKey::Schedule].value,
                ScriptPermissionValue::Ask
            );
            assert!(matches!(
                service.broker.snapshot(&origin(&offline, OFFLINE_EXECUTOR)),
                Err(ScriptPolicyError::Stale)
            ));
            f.remote.set_availability(ExecutorAvailability::Ready);
            for _ in 0..4 {
                tokio::task::yield_now().await;
            }
            assert!(f.executors.is_ready(OFFLINE_EXECUTOR));
            let first_instance = f.executors.ready_instance_id(OFFLINE_EXECUTOR).unwrap();
            assert!(!first_instance.is_empty());
            let ready = f.snapshot(&service).await;
            assert_eq!(ready.policy_revision, offline.policy_revision);

            let signal = CancellationToken::new();
            let (policy, disclosure, revoke) =
                f.grant_session(&service, &signal, OFFLINE_EXECUTOR).await;
            let mut held = Box::pin(service.broker.authorize(
                &policy,
                operation(2),
                deadline(),
                &signal,
            ));
            assert!(futures::poll!(&mut held).is_pending());
            let before = f.snapshot(&service).await;
            assert!(before.approval.is_some());
            assert_eq!(before.session_grants.len(), 1);

            f.remote.info.borrow_mut().instance_id = "reconnected-instance".into();
            f.remote.set_availability(ExecutorAvailability::Ready);
            for _ in 0..4 {
                tokio::task::yield_now().await;
            }
            assert_eq!(
                f.executors.ready_instance_id(OFFLINE_EXECUTOR).unwrap(),
                "reconnected-instance"
            );
            assert_ne!(first_instance, "reconnected-instance");
            let after = f.snapshot(&service).await;
            assert_eq!(after.policy_revision, before.policy_revision);
            assert_eq!(after.effective, before.effective);
            assert!(matches!(
                futures::poll!(&mut held),
                Poll::Ready(Err(ScriptPolicyError::Stale))
            ));
            assert_eq!(
                service.broker.recheck_disclosure(&disclosure),
                Err(ScriptPolicyError::Stale)
            );
            assert_eq!(service.broker.revoke(revoke), Err(ScriptPolicyError::Stale));

            service.close();
            f.close().await;
        })
        .await;
}
