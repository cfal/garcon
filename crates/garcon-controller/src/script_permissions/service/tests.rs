use std::{cell::Cell, path::Path, task::Poll};

use garcon_base::{event_loop_stalls::ActivityTracker, json_file_store::JsonFileStore};
use garcon_chats::{
    chat_processing_activity::{ChatProcessingActivity, RunningChatSource, TurnReservationSource},
    chat_transient_feed::ChatTransientFeedStore,
    metadata_store::{MetadataIndex, ledger_transcript_source::LedgerMetadataSource},
    registry_contracts::ChatRegistrySnapshot,
    store::{ChatRegistryOptions, NewChatRegistryEntry, RegistryWriteFailure, RegistryWriter},
};
use garcon_contract::{
    executors::LOCAL_EXECUTOR_ID,
    preambles::ChatPreambleSelection,
    script_permissions::{
        ScriptApprovalDecision, ScriptApprovalPresentation, ScriptPermissionValue,
        ScriptPermissions, ScriptRuleConstraint,
    },
};
use garcon_http::server_event_wiring::ServerEventWiringDeps;
use garcon_js::{OptionalNullable, clock::ManualClock};
use garcon_ledger::{contracts::transcript_view_id, store::InitializeViewInput};
use garcon_remote_client::executor_manager_fixture::{ID as OFFLINE_EXECUTOR, fixture};
use tokio::{task::LocalSet, time::Instant};

use super::*;
use crate::script_permissions::broker::{ScriptDisclosure, ScriptOperation, ScriptPolicySnapshot};

const CHAT: &str = "1700000000000001";
const VIEW: &str = "00000000-0000-4000-8000-000000000001";

#[derive(Default)]
struct RegistryDisk {
    disk: JsonFileStore,
    fail_after_write: Cell<bool>,
}

#[async_trait(?Send)]
impl RegistryWriter for RegistryDisk {
    async fn write(
        &self,
        path: &Path,
        snapshot: &ChatRegistrySnapshot,
    ) -> Result<(), RegistryWriteFailure> {
        self.disk.write(path, snapshot).await?;
        if self.fail_after_write.replace(false) {
            return Err(RegistryWriteFailure::new(
                true,
                "Synthetic directory sync failure".into(),
            ));
        }
        Ok(())
    }
}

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
    transcripts: Rc<TranscriptLedgerStore>,
    ledger: Rc<TranscriptLedgerService>,
    wiring: Rc<ServerEventWiring>,
    writer: Rc<RegistryDisk>,
    id: ChatId,
    root: tempfile::TempDir,
}

impl Fixture {
    async fn open(executor: &str) -> Self {
        Self::open_with_discovery(executor, None).await
    }

    async fn open_with_discovery(executor: &str, discovery: Option<bool>) -> Self {
        let (root, executors, _) = fixture().await;
        if let Some(enabled) = discovery {
            tokio::fs::write(
                root.path().join("project-settings.json"),
                serde_json::json!({"features":{"agentCommands":{
                    "enabled":true,"chatIdDiscovery":enabled
                }}})
                .to_string(),
            )
            .await
            .unwrap();
        }
        let writer = Rc::new(RegistryDisk::default());
        let chats = ChatRegistry::open_with_options(
            root.path(),
            ChatRegistryOptions {
                writer: writer.clone(),
                ..Default::default()
            },
        )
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
        if discovery.is_none() {
            let initial = settings.script_policy().unwrap();
            settings
                .set_script_policy(workspace_save(initial, true))
                .await
                .unwrap();
        }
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
            publish: Rc::new(|_| Ok(())),
            publish_execution_control: Rc::new(|_| Ok(())),
        });
        Self {
            chats,
            settings,
            executors,
            transcripts,
            ledger,
            wiring,
            writer,
            id,
            root,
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
            chat_lock: Rc::new(KeyedLock::new()),
            clock: Rc::new(ManualClock::new(300_000)),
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
    ) -> (
        ScriptPolicySnapshot,
        ScriptDisclosure,
        RevokeScriptGrantRequest,
    ) {
        let current = self.snapshot(service).await;
        let policy = service
            .broker
            .snapshot(&origin(&current, LOCAL_EXECUTOR_ID))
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
    scripts_enabled: bool,
) -> SetWorkspaceScriptPermissionsRequest {
    SetWorkspaceScriptPermissionsRequest {
        policy_revision: current.policy_revision,
        configure_script_policy: true,
        scripts_enabled,
        script_defaults: current.script_defaults,
        local_script_limits: current.local_script_limits,
        cli_defaults: current.cli_defaults,
    }
}

fn chat_save(current: &ChatScriptPolicySnapshot) -> SetChatScriptPermissionsRequest {
    SetChatScriptPermissionsRequest {
        chat_id: current.chat_id.clone(),
        transcript_view_id: current.transcript_view_id.clone(),
        agent_ownership_epoch: current.agent_ownership_epoch.clone(),
        policy_revision: current.policy_revision.clone(),
        script_permissions: ScriptPermissions::OFF,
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

fn assert_error(error: Box<dyn std::error::Error>, code: ErrorCode, status: u16) {
    let domain = error.downcast_ref::<DomainError>().unwrap();
    assert_eq!(
        (domain.code, domain.status, domain.retryable),
        (code, status, status == 503)
    );
}

#[tokio::test]
async fn unconfigured_preview_uses_discovery_for_global_and_honors_custom_chat_id() {
    use garcon_contract::script_permissions::{ScriptPermissionMode, ScriptRuleOverride};

    LocalSet::new()
        .run_until(async {
            for discovery in [true, false] {
                let f = Fixture::open_with_discovery(LOCAL_EXECUTOR_ID, Some(discovery)).await;
                let service = f.service();
                let workspace = service.workspace().unwrap();
                assert!(workspace.master_enabled);
                assert!(!workspace.script_policy_configured);
                assert!(!workspace.scripts_enabled);
                let global = f.snapshot(&service).await;
                assert_eq!(
                    global.script_permissions.mode(),
                    ScriptPermissionMode::Global
                );
                let key = ScriptPermissionKey::ChatId;
                let expected = if discovery {
                    ScriptPermissionValue::Allow
                } else {
                    ScriptPermissionValue::Deny
                };
                assert_eq!(global.effective[&key].value, expected);
                assert_eq!(global.effective[&key].constraint, None);
                let mut request = chat_save(&global);
                request.script_permissions =
                    ScriptPermissions::custom([(key, ScriptRuleOverride::Allow)].into()).unwrap();
                let custom = service.set_chat(request).await.unwrap();
                assert_eq!(custom.effective[&key].value, ScriptPermissionValue::Allow);
                assert_eq!(custom.effective[&key].constraint, None);
                service.close();
                f.close().await;
            }
        })
        .await;
}

#[tokio::test]
async fn chat_policy_cas_checks_view_owner_revision_and_editor_epoch() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::open(LOCAL_EXECUTOR_ID).await;
            let service = f.service();
            let original = f.snapshot(&service).await;
            let file = f.root.path().join("chats.json");
            let initial = tokio::fs::read(&file).await.unwrap();

            let mut stale_view = chat_save(&original);
            stale_view.transcript_view_id = None;
            assert_error(
                service.set_chat(stale_view).await.unwrap_err(),
                ErrorCode::STALE_TRANSCRIPT_VIEW,
                409,
            );
            let mut stale_owner = chat_save(&original);
            stale_owner.agent_ownership_epoch = "previous-owner".into();
            assert_error(
                service.set_chat(stale_owner).await.unwrap_err(),
                ErrorCode::STALE_CHAT_OWNERSHIP,
                409,
            );
            assert_eq!(tokio::fs::read(&file).await.unwrap(), initial);

            let saved = service.set_chat(chat_save(&original)).await.unwrap();
            assert_eq!(saved.script_permissions, ScriptPermissions::OFF);
            assert_ne!(saved.policy_revision, original.policy_revision);
            let persisted = tokio::fs::read(&file).await.unwrap();
            assert_ne!(persisted, initial);
            assert_error(
                service.set_chat(chat_save(&original)).await.unwrap_err(),
                ErrorCode::SCRIPT_POLICY_CHANGED,
                409,
            );

            let reopened = f.service();
            let current = f.snapshot(&reopened).await;
            assert_ne!(current.policy_revision, saved.policy_revision);
            assert_eq!(
                current.policy_revision.rsplit(':').next(),
                saved.policy_revision.rsplit(':').next()
            );
            let mut stale_editor = chat_save(&saved);
            stale_editor.script_permissions = original.script_permissions;
            assert_error(
                reopened.set_chat(stale_editor).await.unwrap_err(),
                ErrorCode::SCRIPT_POLICY_CHANGED,
                409,
            );
            assert_eq!(tokio::fs::read(&file).await.unwrap(), persisted);
            service.close();
            reopened.close();
            f.close().await;
        })
        .await;
}

#[tokio::test]
async fn uncertain_chat_policy_save_refuses_authority_and_retires_live_approvals() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::open(LOCAL_EXECUTOR_ID).await;
            let service = f.service();
            let signal = CancellationToken::new();
            let (policy, disclosure, revoke) = f.grant_session(&service, &signal).await;
            let mut held = Box::pin(service.broker.authorize(
                &policy,
                operation(2),
                deadline(),
                &signal,
            ));
            assert!(futures::poll!(&mut held).is_pending());
            let current = f.snapshot(&service).await;
            assert!(current.approval.is_some());

            f.writer.fail_after_write.set(true);
            assert_error(
                service.set_chat(chat_save(&current)).await.unwrap_err(),
                ErrorCode::SCRIPT_POLICY_UNAVAILABLE,
                503,
            );
            assert!(f.chats.script_policy(&f.id).is_none());
            assert_eq!(
                f.chats.get_chat(&f.id).unwrap().script_permissions,
                current.script_permissions
            );
            assert_error(
                service.chat(&f.id, &signal).await.unwrap_err(),
                ErrorCode::SCRIPT_POLICY_UNAVAILABLE,
                503,
            );
            assert!(matches!(
                futures::poll!(&mut held),
                Poll::Ready(Err(ScriptPolicyError::Stale))
            ));
            assert_eq!(service.broker.revoke(revoke), Err(ScriptPolicyError::Stale));
            assert_eq!(
                service.broker.recheck_disclosure(&disclosure),
                Err(ScriptPolicyError::Stale)
            );
            service.close();
            f.close().await;
        })
        .await;
}

#[tokio::test]
async fn offline_executor_allows_editing_but_cannot_authorize_script_execution() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::open(OFFLINE_EXECUTOR).await;
            let service = f.service();
            assert!(f.executors.ready_instance_id(OFFLINE_EXECUTOR).is_err());
            assert_eq!(
                service.executor(OFFLINE_EXECUTOR).unwrap().executor_id,
                OFFLINE_EXECUTOR
            );
            let current = f.snapshot(&service).await;
            assert_eq!(
                current.effective[&ScriptPermissionKey::Schedule].value,
                ScriptPermissionValue::Ask
            );
            assert!(matches!(
                service.broker.snapshot(&origin(&current, OFFLINE_EXECUTOR)),
                Err(ScriptPolicyError::Stale)
            ));
            let saved = service.set_chat(chat_save(&current)).await.unwrap();
            assert_eq!(saved.script_permissions, ScriptPermissions::OFF);
            assert_eq!(saved.transcript_view_id, current.transcript_view_id);
            service.close();
            f.close().await;
        })
        .await;
}

#[tokio::test]
async fn pin_preserves_approvals_but_disabling_and_reenabling_scripts_retires_them() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::open(LOCAL_EXECUTOR_ID).await;
            let service = f.service();
            let signal = CancellationToken::new();
            let (policy, disclosure, revoke) = f.grant_session(&service, &signal).await;
            let mut held = Box::pin(service.broker.authorize(
                &policy,
                operation(2),
                deadline(),
                &signal,
            ));
            assert!(futures::poll!(&mut held).is_pending());
            let current = f.snapshot(&service).await;
            assert!(current.approval.is_some());
            assert_eq!(current.session_grants.len(), 1);

            let workspace = service.workspace().unwrap();
            f.settings
                .set_pinned(f.id.to_string(), true, |_| true)
                .await
                .unwrap();
            let pinned = service.workspace().unwrap();
            assert_ne!(workspace.policy_revision, pinned.policy_revision);
            assert!(
                service
                    .set_workspace(workspace_save(workspace, false))
                    .await
                    .is_err()
            );
            assert!(futures::poll!(&mut held).is_pending());
            assert!(service.broker.recheck_disclosure(&disclosure).is_ok());
            let after_pin = f.snapshot(&service).await;
            assert_eq!(after_pin.approval, current.approval);
            assert_eq!(after_pin.session_grants, current.session_grants);

            let saved = service
                .set_workspace(workspace_save(pinned.clone(), false))
                .await
                .unwrap();
            assert_ne!(saved.policy_revision, pinned.policy_revision);
            assert!(matches!(
                futures::poll!(&mut held),
                Poll::Ready(Err(ScriptPolicyError::Stale))
            ));
            let disabled = f.snapshot(&service).await;
            assert!(disabled.approval.is_none());
            assert!(disabled.session_grants.is_empty());
            for key in ScriptPermissionKey::ALL {
                let rule = disabled.effective[&key];
                if key == ScriptPermissionKey::ChatId {
                    assert_eq!(rule.value, ScriptPermissionValue::Allow);
                    assert_eq!(rule.constraint, None);
                } else {
                    assert_eq!(rule.value, ScriptPermissionValue::Deny, "{key:?}");
                    assert_eq!(
                        rule.constraint,
                        Some(ScriptRuleConstraint::WorkspaceDisabled),
                        "{key:?}"
                    );
                }
            }
            let execution = service
                .broker
                .snapshot(&origin(&disabled, LOCAL_EXECUTOR_ID))
                .unwrap();
            assert!(
                execution
                    .effective
                    .values()
                    .all(|rule| rule.value == ScriptPermissionValue::Deny)
            );
            service
                .set_workspace(workspace_save(saved, true))
                .await
                .unwrap();
            assert_eq!(service.broker.revoke(revoke), Err(ScriptPolicyError::Stale));
            assert_eq!(
                service.broker.recheck_disclosure(&disclosure),
                Err(ScriptPolicyError::Stale)
            );
            let current = f.snapshot(&service).await;
            assert!(current.approval.is_none());
            assert!(current.session_grants.is_empty());
            service.close();
            f.close().await;
        })
        .await;
}
