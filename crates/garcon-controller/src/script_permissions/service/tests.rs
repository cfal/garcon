use std::{cell::Cell, collections::BTreeMap, path::Path, task::Poll};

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
        ScriptApprovalDecision, ScriptApprovalPresentation, ScriptDefaults, ScriptPermissionKey,
        ScriptPermissionProfile, ScriptPermissionProfileChange, ScriptPermissionValue,
        ScriptPermissions, ScriptProfileRules, ScriptRuleConstraint, ScriptRuleOverride,
        SetScriptPermissionProfileRequest,
    },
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
    remote: Rc<Runtime>,
    transcripts: Rc<TranscriptLedgerStore>,
    ledger: Rc<TranscriptLedgerService>,
    wiring: Rc<ServerEventWiring>,
    writer: Rc<RegistryDisk>,
    id: ChatId,
    root: tempfile::TempDir,
}

impl Fixture {
    async fn open(executor: &str) -> Self {
        let (root, executors, remote) = fixture().await;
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
            remote,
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

fn assert_error(error: Box<dyn std::error::Error>, code: ErrorCode, status: u16) {
    let domain = error.downcast_ref::<DomainError>().unwrap();
    assert_eq!(
        (domain.code, domain.status, domain.retryable),
        (code, status, status == 503)
    );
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
            assert!(current.session_grants.is_empty());
            service.close();
            f.close().await;
        })
        .await;
}

fn revision_segments(snapshot: &ChatScriptPolicySnapshot) -> Vec<&str> {
    snapshot.policy_revision.split(':').collect()
}

fn assert_policy_except_revision(
    actual: &WorkspaceScriptPolicySnapshot,
    expected: &WorkspaceScriptPolicySnapshot,
) {
    assert_eq!(actual.master_enabled, expected.master_enabled);
    assert_eq!(
        actual.script_policy_configured,
        expected.script_policy_configured
    );
    assert_eq!(actual.scripts_enabled, expected.scripts_enabled);
    assert_eq!(actual.script_defaults, expected.script_defaults);
    assert_eq!(actual.local_script_limits, expected.local_script_limits);
    assert_eq!(actual.cli_defaults, expected.cli_defaults);
}

fn custom_profile(id: &str, name: &str, rules: &ScriptProfileRules) -> ScriptPermissionProfile {
    ScriptPermissionProfile {
        id: id.into(),
        name: name.into(),
        rules: rules.clone(),
    }
}

fn profile_request(
    policy_revision: &str,
    change: ScriptPermissionProfileChange,
) -> SetScriptPermissionProfileRequest {
    SetScriptPermissionProfileRequest {
        policy_revision: policy_revision.into(),
        change,
    }
}

#[tokio::test]
async fn workspace_editor_exposes_built_in_profiles_and_resolved_defaults() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::open(LOCAL_EXECUTOR_ID).await;
            let service = f.service();
            let editor = service.workspace().unwrap();
            assert_eq!(
                editor
                    .built_in_profiles
                    .iter()
                    .map(|profile| profile.id.as_str())
                    .collect::<Vec<_>>(),
                ["read-only", "user", "delegator", "admin"]
            );
            assert!(editor.profiles.is_empty());
            assert_eq!(editor.policy, f.settings.script_policy().unwrap());
            assert_eq!(
                editor.resolved_script_defaults.rules().len(),
                ScriptPermissionKey::ALL.len()
            );
            for key in ScriptPermissionKey::ALL {
                assert_eq!(
                    editor.resolved_script_defaults.get(key),
                    editor.policy.script_defaults.get(key)
                );
            }
            assert_eq!(
                editor.built_in_profiles[0]
                    .rules
                    .get(ScriptPermissionKey::ReadTickets),
                ScriptPermissionValue::Allow
            );
            assert_eq!(
                editor.built_in_profiles[0]
                    .rules
                    .get(ScriptPermissionKey::Persist),
                ScriptPermissionValue::Deny
            );
            assert_eq!(
                editor.built_in_profiles[3]
                    .rules
                    .get(ScriptPermissionKey::ForkChat),
                ScriptPermissionValue::Allow
            );
            service.close();
            f.close().await;
        })
        .await;
}

#[tokio::test]
async fn profile_crud_preserves_authority_chat_revision_and_session_grants() {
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
            let before = f.snapshot(&service).await;
            assert!(before.approval.is_some());
            assert_eq!(before.session_grants.len(), 1);
            let workspace = service.workspace().unwrap();
            let generation = f.settings.script_authority_generation().unwrap();
            let custom_id = "00000000-0000-4000-8000-0000000000a1";
            let created = custom_profile(
                custom_id,
                "Synthetic support",
                &workspace.built_in_profiles[1].rules,
            );
            let after_create = service
                .set_profile(profile_request(
                    &workspace.policy.policy_revision,
                    ScriptPermissionProfileChange::Create(created.clone()),
                ))
                .await
                .unwrap();
            assert_eq!(after_create.profiles, vec![created.clone()]);
            assert_eq!(after_create.built_in_profiles, workspace.built_in_profiles);
            assert_ne!(
                after_create.policy.policy_revision,
                workspace.policy.policy_revision
            );
            assert_policy_except_revision(&after_create.policy, &workspace.policy);
            assert_eq!(
                f.settings.script_authority_generation().unwrap(),
                generation
            );
            let after_create_chat = f.snapshot(&service).await;
            assert_eq!(after_create_chat.policy_revision, before.policy_revision);
            assert_eq!(after_create_chat.effective, before.effective);
            assert_eq!(after_create_chat.approval, before.approval);
            assert_eq!(after_create_chat.session_grants, before.session_grants);
            assert!(futures::poll!(&mut held).is_pending());
            assert!(service.broker.recheck_disclosure(&disclosure).is_ok());

            let mut rules = workspace.built_in_profiles[1].rules.rules().clone();
            rules.insert(ScriptPermissionKey::Schedule, ScriptPermissionValue::Allow);
            let mut updated = created.clone();
            updated.name = "Synthetic support updated".into();
            updated.rules = ScriptProfileRules::try_from(rules).unwrap();
            let after_update = service
                .set_profile(profile_request(
                    &after_create.policy.policy_revision,
                    ScriptPermissionProfileChange::Update(updated.clone()),
                ))
                .await
                .unwrap();
            assert_eq!(after_update.profiles, vec![updated.clone()]);
            assert_eq!(after_update.built_in_profiles, workspace.built_in_profiles);
            assert_ne!(
                after_update.policy.policy_revision,
                after_create.policy.policy_revision
            );
            assert_policy_except_revision(&after_update.policy, &workspace.policy);
            assert_eq!(
                f.settings.script_authority_generation().unwrap(),
                generation
            );
            let after_update_chat = f.snapshot(&service).await;
            assert_eq!(after_update_chat.policy_revision, before.policy_revision);
            assert_eq!(after_update_chat.effective, before.effective);
            assert_eq!(after_update_chat.approval, before.approval);
            assert_eq!(after_update_chat.session_grants, before.session_grants);
            assert!(futures::poll!(&mut held).is_pending());
            assert!(service.broker.recheck_disclosure(&disclosure).is_ok());

            assert_error(
                service
                    .set_profile(profile_request(
                        &workspace.policy.policy_revision,
                        ScriptPermissionProfileChange::Delete(custom_id.into()),
                    ))
                    .await
                    .unwrap_err(),
                ErrorCode::SCRIPT_POLICY_CHANGED,
                409,
            );
            assert_eq!(service.workspace().unwrap().profiles, vec![updated.clone()]);

            let after_delete = service
                .set_profile(profile_request(
                    &after_update.policy.policy_revision,
                    ScriptPermissionProfileChange::Delete(custom_id.into()),
                ))
                .await
                .unwrap();
            assert!(after_delete.profiles.is_empty());
            assert_eq!(after_delete.built_in_profiles, workspace.built_in_profiles);
            assert_ne!(
                after_delete.policy.policy_revision,
                after_update.policy.policy_revision
            );
            assert_policy_except_revision(&after_delete.policy, &workspace.policy);
            assert_eq!(
                f.settings.script_authority_generation().unwrap(),
                generation
            );
            let after_delete_chat = f.snapshot(&service).await;
            assert_eq!(after_delete_chat.policy_revision, before.policy_revision);
            assert_eq!(after_delete_chat.effective, before.effective);
            assert_eq!(after_delete_chat.approval, before.approval);
            assert_eq!(after_delete_chat.session_grants, before.session_grants);
            assert!(futures::poll!(&mut held).is_pending());
            assert!(service.broker.recheck_disclosure(&disclosure).is_ok());
            assert_eq!(service.broker.revoke(revoke), Ok(()));
            drop(held);
            service.close();
            f.close().await;
        })
        .await;
}

#[tokio::test]
async fn profile_validation_rejects_built_ins_duplicates_and_missing_profiles() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::open(LOCAL_EXECUTOR_ID).await;
            let service = f.service();
            let workspace = service.workspace().unwrap();
            let revision = workspace.policy.policy_revision.clone();
            let built_in = workspace.built_in_profiles[0].clone();
            assert_error(
                service
                    .set_profile(profile_request(
                        &revision,
                        ScriptPermissionProfileChange::Create(built_in.clone()),
                    ))
                    .await
                    .unwrap_err(),
                ErrorCode::VALIDATION_FAILED,
                400,
            );
            let mut built_in_update = built_in.clone();
            built_in_update.name = "Changed".into();
            assert_error(
                service
                    .set_profile(profile_request(
                        &revision,
                        ScriptPermissionProfileChange::Update(built_in_update),
                    ))
                    .await
                    .unwrap_err(),
                ErrorCode::VALIDATION_FAILED,
                400,
            );
            let missing_id = "00000000-0000-4000-8000-0000000000ff";
            assert_error(
                service
                    .set_profile(profile_request(
                        &revision,
                        ScriptPermissionProfileChange::Update(custom_profile(
                            missing_id,
                            "Missing",
                            &built_in.rules,
                        )),
                    ))
                    .await
                    .unwrap_err(),
                ErrorCode::VALIDATION_FAILED,
                400,
            );
            assert_error(
                service
                    .set_profile(profile_request(
                        &revision,
                        ScriptPermissionProfileChange::Delete(missing_id.into()),
                    ))
                    .await
                    .unwrap_err(),
                ErrorCode::VALIDATION_FAILED,
                400,
            );
            let first_id = "00000000-0000-4000-8000-0000000000b1";
            let second_id = "00000000-0000-4000-8000-0000000000b2";
            let created = service
                .set_profile(profile_request(
                    &revision,
                    ScriptPermissionProfileChange::Create(custom_profile(
                        first_id,
                        "Support",
                        &built_in.rules,
                    )),
                ))
                .await
                .unwrap();
            assert_eq!(created.profiles.len(), 1);
            assert_error(
                service
                    .set_profile(profile_request(
                        &created.policy.policy_revision,
                        ScriptPermissionProfileChange::Create(custom_profile(
                            second_id,
                            "support",
                            &built_in.rules,
                        )),
                    ))
                    .await
                    .unwrap_err(),
                ErrorCode::VALIDATION_FAILED,
                400,
            );
            assert_error(
                service
                    .set_profile(profile_request(
                        &created.policy.policy_revision,
                        ScriptPermissionProfileChange::Create(custom_profile(
                            first_id,
                            "Different name",
                            &built_in.rules,
                        )),
                    ))
                    .await
                    .unwrap_err(),
                ErrorCode::VALIDATION_FAILED,
                400,
            );
            let unchanged = service.workspace().unwrap();
            assert_eq!(unchanged.profiles, created.profiles);
            assert_eq!(
                unchanged.policy.policy_revision,
                created.policy.policy_revision
            );
            service.close();
            f.close().await;
        })
        .await;
}

#[tokio::test]
async fn applied_workspace_copy_is_independent_of_profile_edits_and_deletes() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::open(LOCAL_EXECUTOR_ID).await;
            let service = f.service();
            let workspace = service.workspace().unwrap();
            let rules = workspace.built_in_profiles[1].rules.clone();
            let defaults = ScriptDefaults::try_from(rules.rules().clone()).unwrap();
            let applied = service
                .set_workspace(SetWorkspaceScriptPermissionsRequest {
                    policy_revision: workspace.policy.policy_revision.clone(),
                    configure_script_policy: false,
                    scripts_enabled: workspace.policy.scripts_enabled,
                    script_defaults: defaults.clone(),
                    local_script_limits: workspace.policy.local_script_limits,
                    cli_defaults: workspace.policy.cli_defaults.clone(),
                })
                .await
                .unwrap();
            assert_eq!(applied.policy.script_defaults, defaults);
            assert_eq!(applied.resolved_script_defaults.rules(), rules.rules());
            let generation = f.settings.script_authority_generation().unwrap();
            let chat = f.snapshot(&service).await;
            let custom_id = "00000000-0000-4000-8000-0000000000c1";
            let created = service
                .set_profile(profile_request(
                    &applied.policy.policy_revision,
                    ScriptPermissionProfileChange::Create(custom_profile(
                        custom_id,
                        "Applied copy",
                        &rules,
                    )),
                ))
                .await
                .unwrap();
            let mut changed_rules = rules.rules().clone();
            changed_rules.insert(ScriptPermissionKey::Schedule, ScriptPermissionValue::Deny);
            let mut edited = created.profiles[0].clone();
            edited.rules = ScriptProfileRules::try_from(changed_rules).unwrap();
            let updated = service
                .set_profile(profile_request(
                    &created.policy.policy_revision,
                    ScriptPermissionProfileChange::Update(edited),
                ))
                .await
                .unwrap();
            let deleted = service
                .set_profile(profile_request(
                    &updated.policy.policy_revision,
                    ScriptPermissionProfileChange::Delete(custom_id.into()),
                ))
                .await
                .unwrap();
            assert!(deleted.profiles.is_empty());
            assert_eq!(deleted.policy.script_defaults, defaults);
            assert_eq!(deleted.resolved_script_defaults.rules(), rules.rules());
            assert_eq!(
                f.settings.script_authority_generation().unwrap(),
                generation
            );
            let after = f.snapshot(&service).await;
            assert_eq!(after.policy_revision, chat.policy_revision);
            assert_eq!(after.effective, chat.effective);
            assert_eq!(after.script_permissions, chat.script_permissions);
            service.close();
            f.close().await;
        })
        .await;
}

#[tokio::test]
async fn chat_policy_revision_binds_local_workspace_and_chat_generations() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::open(LOCAL_EXECUTOR_ID).await;
            let service = f.service();
            let current = f.snapshot(&service).await;
            let segments = revision_segments(&current);
            assert_eq!(segments.len(), 4);
            assert!(!segments[0].is_empty());
            assert_eq!(
                segments[1],
                f.settings.script_authority_generation().unwrap()
            );
            assert_eq!(segments[2], "");
            assert_eq!(
                segments[3],
                f.chats.script_policy(&f.id).unwrap().revision.to_string()
            );
            let workspace = service.workspace().unwrap();
            let changed = service
                .set_workspace(workspace_save(workspace.policy, false))
                .await
                .unwrap();
            assert!(!changed.policy.scripts_enabled);
            let after = f.snapshot(&service).await;
            let after_segments = revision_segments(&after);
            assert_eq!(after_segments.len(), 4);
            assert_eq!(after_segments[0], segments[0]);
            assert_ne!(after_segments[1], segments[1]);
            assert_eq!(
                after_segments[1],
                f.settings.script_authority_generation().unwrap()
            );
            assert_eq!(after_segments[2], "");
            assert_eq!(after_segments[3], segments[3]);
            assert_error(
                service.set_chat(chat_save(&current)).await.unwrap_err(),
                ErrorCode::SCRIPT_POLICY_CHANGED,
                409,
            );
            let saved = service.set_chat(chat_save(&after)).await.unwrap();
            let saved_segments = revision_segments(&saved);
            assert_eq!(saved_segments[0], segments[0]);
            assert_eq!(saved_segments[1], after_segments[1]);
            assert_eq!(saved_segments[2], "");
            assert_eq!(
                saved_segments[3],
                f.chats.script_policy(&f.id).unwrap().revision.to_string()
            );
            assert_ne!(saved_segments[3], after_segments[3]);
            service.close();
            f.close().await;
        })
        .await;
}

#[tokio::test]
async fn executor_reply_keeps_the_effective_policy_at_commit() {
    use garcon_contract::script_permissions::{
        CliPermissionKey, CliPermissionValue, CliTargetScope,
    };
    LocalSet::new()
        .run_until(async {
            let f = Fixture::open(OFFLINE_EXECUTOR).await;
            f.executors.set_cli_permission_settings(f.settings.clone());
            let service = f.service();
            let initial = service.executor(OFFLINE_EXECUTOR).unwrap();
            let mut reviewed = f.settings.cli_defaults().unwrap();
            reviewed
                .rules
                .insert(CliPermissionKey::Control, CliPermissionValue::Deny);
            let mut request = SetExecutorScriptPermissionsRequest {
                policy_revision: initial.policy_revision,
                script_limits: initial.script_limits,
                cli_permissions: serde_json::from_value(serde_json::json!({"mode":"global"}))
                    .unwrap(),
                allow_executor_management: false,
                reviewed_cli_defaults: Some(reviewed.clone()),
            };
            reviewed.scope = CliTargetScope::AllExecutors;
            let mut stale = request.clone();
            stale.reviewed_cli_defaults = Some(reviewed);
            assert_error(
                service
                    .set_executor(OFFLINE_EXECUTOR.into(), stale)
                    .await
                    .unwrap_err(),
                ErrorCode::SCRIPT_POLICY_CHANGED,
                409,
            );
            let changed = Rc::new(tokio::sync::Notify::new());
            let _subscription = f.executors.on_changed(Rc::new({
                let changed = changed.clone();
                move || changed.notify_one()
            }));
            let mut response = service.set_executor(OFFLINE_EXECUTOR.into(), request.clone());
            assert!(futures::poll!(&mut response).is_pending());
            changed.notified().await;
            let committed = service.executor(OFFLINE_EXECUTOR).unwrap();
            assert_ne!(committed.policy_revision, request.policy_revision);
            let mut change = workspace_save(f.settings.script_policy().unwrap(), true);
            change
                .cli_defaults
                .rules
                .insert(CliPermissionKey::Control, CliPermissionValue::Allow);
            f.settings.set_script_policy(change).await.unwrap();
            assert!(
                service
                    .executor(OFFLINE_EXECUTOR)
                    .unwrap()
                    .effective_cli_permissions
                    .allows(CliPermissionKey::Control)
            );
            request.policy_revision = committed.policy_revision.clone();
            request.cli_permissions = Default::default();
            request.reviewed_cli_defaults = None;
            let revoked = service
                .set_executor(OFFLINE_EXECUTOR.into(), request)
                .await
                .unwrap();
            assert_ne!(revoked.policy_revision, committed.policy_revision);
            assert_eq!(response.await.unwrap(), committed);
            service.close();
            f.close().await;
        })
        .await;
}

#[tokio::test]
async fn chat_policy_revision_tracks_remote_executor_policy_without_worker_instance() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::open(OFFLINE_EXECUTOR).await;
            let service = f.service();
            let offline = f.snapshot(&service).await;
            let config = f.executors.config.require(OFFLINE_EXECUTOR).unwrap();
            let segments = revision_segments(&offline);
            assert_eq!(segments.len(), 4);
            assert_eq!(
                segments[1],
                f.settings.script_authority_generation().unwrap()
            );
            assert_eq!(segments[2], config.script_policy_revision);
            assert!(!segments[2].is_empty());
            assert_eq!(
                segments[3],
                f.chats.script_policy(&f.id).unwrap().revision.to_string()
            );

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

            let config = f.executors.config.require(OFFLINE_EXECUTOR).unwrap();
            let updated = f
                .executors
                .config
                .set_script_policy(
                    OFFLINE_EXECUTOR.to_string(),
                    SetExecutorScriptPermissionsRequest {
                        reviewed_cli_defaults: None,
                        policy_revision: config.script_policy_revision.clone(),
                        script_limits: ExecutorScriptLimits {
                            allow_workspace_reads: true,
                        },
                        cli_permissions: Default::default(),
                        allow_executor_management: false,
                    },
                    None,
                )
                .await
                .unwrap();
            assert_ne!(updated.policy_revision, config.script_policy_revision);
            let changed = f.snapshot(&service).await;
            let changed_segments = revision_segments(&changed);
            assert_eq!(changed_segments[2], updated.policy_revision);
            assert_ne!(changed.policy_revision, after.policy_revision);
            assert_eq!(changed_segments[0], segments[0]);
            assert_eq!(changed_segments[1], segments[1]);
            assert_eq!(changed_segments[3], segments[3]);
            assert_error(
                service.set_chat(chat_save(&after)).await.unwrap_err(),
                ErrorCode::SCRIPT_POLICY_CHANGED,
                409,
            );
            let saved = service.set_chat(chat_save(&changed)).await.unwrap();
            assert_eq!(revision_segments(&saved)[2], updated.policy_revision);
            drop(held);
            service.close();
            f.close().await;
        })
        .await;
}

#[tokio::test]
async fn chat_policy_revision_tracks_disabled_executor_configuration_and_rejects_stale_draft() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::open(OFFLINE_EXECUTOR).await;
            let service = f.service();
            let disabled = f
                .executors
                .config
                .update(
                    OFFLINE_EXECUTOR.to_string(),
                    serde_json::json!({"enabled": false}),
                    None,
                )
                .await
                .unwrap();
            assert!(!disabled.enabled);
            let before = f.snapshot(&service).await;
            let before_segments = revision_segments(&before);
            assert_eq!(before_segments.len(), 4);
            assert_eq!(
                before_segments[1],
                f.settings.script_authority_generation().unwrap()
            );
            assert_eq!(
                before_segments[2],
                format!("disabled-{}", disabled.script_policy_revision)
            );
            assert!(!before_segments[2].is_empty());
            assert!(matches!(
                service.broker.snapshot(&origin(&before, OFFLINE_EXECUTOR)),
                Err(ScriptPolicyError::Stale)
            ));

            let updated = f
                .executors
                .config
                .set_script_policy(
                    OFFLINE_EXECUTOR.to_string(),
                    SetExecutorScriptPermissionsRequest {
                        reviewed_cli_defaults: None,
                        policy_revision: disabled.script_policy_revision.clone(),
                        script_limits: ExecutorScriptLimits {
                            allow_workspace_reads: true,
                        },
                        cli_permissions: Default::default(),
                        allow_executor_management: false,
                    },
                    None,
                )
                .await
                .unwrap();
            assert_ne!(updated.policy_revision, disabled.script_policy_revision);
            let after = f.snapshot(&service).await;
            let after_segments = revision_segments(&after);
            assert_eq!(after_segments.len(), 4);
            assert_eq!(
                after_segments[2],
                format!("disabled-{}", updated.policy_revision)
            );
            assert_ne!(after.policy_revision, before.policy_revision);
            assert_eq!(after_segments[0], before_segments[0]);
            assert_eq!(after_segments[1], before_segments[1]);
            assert_eq!(after_segments[3], before_segments[3]);
            assert!(matches!(
                service.broker.snapshot(&origin(&after, OFFLINE_EXECUTOR)),
                Err(ScriptPolicyError::Stale)
            ));
            let chat_revision = f.chats.script_policy(&f.id).unwrap().revision;
            assert_error(
                service.set_chat(chat_save(&before)).await.unwrap_err(),
                ErrorCode::SCRIPT_POLICY_CHANGED,
                409,
            );
            assert_eq!(
                f.chats.script_policy(&f.id).unwrap().revision,
                chat_revision
            );
            let saved = service.set_chat(chat_save(&after)).await.unwrap();
            let saved_segments = revision_segments(&saved);
            assert_eq!(saved_segments.len(), 4);
            assert_eq!(
                saved_segments[2],
                format!("disabled-{}", updated.policy_revision)
            );
            service.close();
            f.close().await;
        })
        .await;
}

#[tokio::test]
async fn enabling_disabled_executor_changes_chat_revision_and_keeps_instance_reconnect_stable() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::open(OFFLINE_EXECUTOR).await;
            let service = f.service();
            let workspace = service.workspace().unwrap();
            let mut workspace_request = workspace_save(workspace.policy.clone(), true);
            workspace_request.script_defaults = ScriptDefaults::try_from(BTreeMap::from([(
                ScriptPermissionKey::ReadChat,
                ScriptPermissionValue::Allow,
            )]))
            .unwrap();
            let configured = service.set_workspace(workspace_request).await.unwrap();
            assert_eq!(
                configured
                    .resolved_script_defaults
                    .get(ScriptPermissionKey::ReadChat),
                ScriptPermissionValue::Allow
            );

            let initial = f.executors.config.require(OFFLINE_EXECUTOR).unwrap();
            let reads_on = f
                .executors
                .config
                .set_script_policy(
                    OFFLINE_EXECUTOR.to_string(),
                    SetExecutorScriptPermissionsRequest {
                        reviewed_cli_defaults: None,
                        policy_revision: initial.script_policy_revision.clone(),
                        script_limits: ExecutorScriptLimits {
                            allow_workspace_reads: true,
                        },
                        cli_permissions: Default::default(),
                        allow_executor_management: false,
                    },
                    None,
                )
                .await
                .unwrap();
            assert!(
                f.executors
                    .config
                    .require(OFFLINE_EXECUTOR)
                    .unwrap()
                    .enabled
            );
            assert!(reads_on.script_limits.allow_workspace_reads);

            let disabled = f
                .executors
                .config
                .update(
                    OFFLINE_EXECUTOR.to_string(),
                    serde_json::json!({"enabled": false}),
                    None,
                )
                .await
                .unwrap();
            assert!(!disabled.enabled);
            assert!(disabled.script_limits.allow_workspace_reads);
            assert_eq!(disabled.script_policy_revision, reads_on.policy_revision);
            let disabled_snapshot = f.snapshot(&service).await;
            let disabled_segments = revision_segments(&disabled_snapshot);
            assert_eq!(disabled_segments.len(), 4);
            assert_eq!(
                disabled_segments[2],
                format!("disabled-{}", reads_on.policy_revision)
            );
            let disabled_read = &disabled_snapshot.effective[&ScriptPermissionKey::ReadChat];
            assert_eq!(disabled_read.value, ScriptPermissionValue::Deny);
            assert_eq!(disabled_read.global_value, ScriptPermissionValue::Allow);
            assert_eq!(
                disabled_read.constraint,
                Some(ScriptRuleConstraint::ExecutorLimit)
            );
            assert!(matches!(
                service
                    .broker
                    .snapshot(&origin(&disabled_snapshot, OFFLINE_EXECUTOR)),
                Err(ScriptPolicyError::Stale)
            ));

            let enabled = f
                .executors
                .config
                .update(
                    OFFLINE_EXECUTOR.to_string(),
                    serde_json::json!({"enabled": true}),
                    None,
                )
                .await
                .unwrap();
            assert!(enabled.enabled);
            assert!(enabled.script_limits.allow_workspace_reads);
            assert_eq!(enabled.script_policy_revision, reads_on.policy_revision);
            let enabled_snapshot = f.snapshot(&service).await;
            let enabled_segments = revision_segments(&enabled_snapshot);
            assert_eq!(enabled_segments.len(), 4);
            assert_eq!(enabled_segments[0], disabled_segments[0]);
            assert_eq!(enabled_segments[1], disabled_segments[1]);
            assert_eq!(enabled_segments[2], reads_on.policy_revision);
            assert_eq!(enabled_segments[3], disabled_segments[3]);
            assert_ne!(
                enabled_snapshot.policy_revision,
                disabled_snapshot.policy_revision
            );
            let enabled_read = &enabled_snapshot.effective[&ScriptPermissionKey::ReadChat];
            assert_eq!(enabled_read.value, ScriptPermissionValue::Allow);
            assert_eq!(enabled_read.global_value, ScriptPermissionValue::Allow);
            assert_eq!(enabled_read.constraint, None);

            let chat = f.chats.script_policy(&f.id).unwrap();
            let chat_revision = chat.revision;
            let chat_permissions = chat.script_permissions;
            let file = f.root.path().join("chats.json");
            let before_stale = tokio::fs::read(&file).await.unwrap();
            assert_error(
                service
                    .set_chat(chat_save(&disabled_snapshot))
                    .await
                    .unwrap_err(),
                ErrorCode::SCRIPT_POLICY_CHANGED,
                409,
            );
            let unchanged = f.chats.script_policy(&f.id).unwrap();
            assert_eq!(unchanged.revision, chat_revision);
            assert_eq!(unchanged.script_permissions, chat_permissions);
            assert_eq!(tokio::fs::read(&file).await.unwrap(), before_stale);

            let mut fresh = chat_save(&enabled_snapshot);
            fresh.script_permissions = ScriptPermissions::custom(BTreeMap::from([(
                ScriptPermissionKey::ReadChat,
                ScriptRuleOverride::Allow,
            )]))
            .unwrap();
            let saved = service.set_chat(fresh).await.unwrap();
            let saved_segments = revision_segments(&saved);
            assert_eq!(saved_segments.len(), 4);
            assert_eq!(saved_segments[2], reads_on.policy_revision);
            assert_eq!(
                saved_segments[3],
                f.chats.script_policy(&f.id).unwrap().revision.to_string()
            );
            assert_ne!(saved_segments[3], enabled_segments[3]);
            let saved_read = &saved.effective[&ScriptPermissionKey::ReadChat];
            assert_eq!(saved_read.value, ScriptPermissionValue::Allow);
            assert_eq!(saved_read.constraint, None);

            f.remote.set_availability(ExecutorAvailability::Ready);
            for _ in 0..4 {
                tokio::task::yield_now().await;
            }
            assert!(f.executors.is_ready(OFFLINE_EXECUTOR));
            let first_instance = f.executors.ready_instance_id(OFFLINE_EXECUTOR).unwrap();
            let ready = f.snapshot(&service).await;
            assert_eq!(ready.policy_revision, saved.policy_revision);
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
            let before_reconnect = f.snapshot(&service).await;
            assert!(before_reconnect.approval.is_some());
            assert_eq!(before_reconnect.session_grants.len(), 1);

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
            let after_reconnect = f.snapshot(&service).await;
            assert_eq!(
                after_reconnect.policy_revision,
                before_reconnect.policy_revision
            );
            assert_eq!(after_reconnect.effective, before_reconnect.effective);
            assert!(matches!(
                futures::poll!(&mut held),
                Poll::Ready(Err(ScriptPolicyError::Stale))
            ));
            assert_eq!(
                service.broker.recheck_disclosure(&disclosure),
                Err(ScriptPolicyError::Stale)
            );
            assert_eq!(service.broker.revoke(revoke), Err(ScriptPolicyError::Stale));
            drop(held);
            service.close();
            f.close().await;
        })
        .await;
}
