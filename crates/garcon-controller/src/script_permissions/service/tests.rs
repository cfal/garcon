use std::{cell::Cell, task::Poll};

use garcon_base::{event_loop_stalls::ActivityTracker, json_file_store::testing::hold_rename};
use garcon_chats::{
    chat_processing_activity::{ChatProcessingActivity, RunningChatSource, TurnReservationSource},
    chat_transient_feed::ChatTransientFeedStore,
    metadata_store::{MetadataIndex, ledger_transcript_source::LedgerMetadataSource},
    store::{ChatRegistryOptions, ChatRegistryPatch, NewChatRegistryEntry},
};
use garcon_contract::{
    chat_activity::ChatActivityStatus,
    executors::LOCAL_EXECUTOR_ID,
    preambles::ChatPreambleSelection,
    script_permissions::{
        ExecutorScope, ScriptApprovalDecision, ScriptApprovalPresentation, ScriptLimit,
        ScriptPermissionKey, ScriptPermissionValue, ScriptPermissions, ScriptPreset,
    },
    ws_events::ServerWsMessage,
};
use garcon_http::server_event_wiring::ServerEventWiringDeps;
use garcon_interface::execution_runtime::ExecutorAvailability;
use garcon_js::{OptionalNullable, clock::ManualClock};
use garcon_ledger::{contracts::transcript_view_id, store::InitializeViewInput};
use garcon_remote_client::executor_manager_fixture::{ID as OFFLINE_EXECUTOR, Runtime, fixture};
use garcon_stores::executors::config_store::ExecutorConfigStore;
use tokio::task::LocalSet;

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
    script_invalidations: Rc<Cell<u32>>,
    id: ChatId,
    _root: tempfile::TempDir,
}

impl Fixture {
    async fn open(executor: &str) -> Self {
        Self::open_with_launch(executor, ScriptPermissions::default()).await
    }

    async fn open_with_launch(executor: &str, launch: ScriptPermissions) -> Self {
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
        entry.entry.script_permissions = launch;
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
        let script_invalidations = Rc::new(Cell::new(0));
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
                let script_invalidations = script_invalidations.clone();
                move |event| match event {
                    ServerWsMessage::ChatActivityUpdated(activity) => {
                        assert_eq!(activity.chat_id, CHAT);
                        last_activity.set(activity.activity_status);
                    }
                    ServerWsMessage::ChatScriptPermissionsInvalidated(invalidation) => {
                        assert_eq!(invalidation.chat_id, CHAT);
                        script_invalidations.set(script_invalidations.get() + 1);
                    }
                    _ => {}
                }
            }),
            publish_execution_control: Rc::new(|_| ()),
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
            script_invalidations,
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
        let mut wait = Box::pin(service.broker.authorize(&policy, op.clone(), signal));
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
    let mut rules = ScriptPermissionKey::ALL
        .into_iter()
        .map(|key| (key, ScriptPermissionValue::Allow))
        .collect::<std::collections::BTreeMap<_, _>>();
    rules.insert(
        ScriptPermissionKey::Schedules,
        if ask {
            ScriptPermissionValue::Ask
        } else {
            ScriptPermissionValue::Deny
        },
    );
    local_script.limit =
        ScriptLimit::Custom(garcon_contract::script_permissions::ScriptRules { rules });
    SetWorkspaceScriptPermissionsRequest {
        policy_revision: current.policy_revision,
        local_script,
        initial_script: current.initial_script,
        initial_cli: current.initial_cli,
    }
}
fn chat_save(current: &ChatScriptPolicySnapshot) -> SetChatScriptPermissionsRequest {
    SetChatScriptPermissionsRequest {
        chat_id: current.chat_id.clone(),
        transcript_view_id: current.transcript_view_id.clone(),
        agent_ownership_epoch: current.agent_ownership_epoch.clone(),
        policy_revision: current.policy_revision.clone(),
        chat_script_permissions: ScriptPermissions::OFF,
    }
}

fn assert_error(error: Box<dyn std::error::Error>, code: ErrorCode, status: u16) {
    let error = garcon_interface::domain_error::as_domain_error(error.as_ref()).unwrap();
    assert_eq!(error.code, code);
    assert_eq!(error.status, status);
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
        rules: vec![ScriptPermissionKey::Schedules],
        exact_digest: [scope; 32],
        session_scope_digest: Some([scope; 32]),
        presentation: ScriptApprovalPresentation {
            workflow: None,
            summary: "Schedule a synthetic prompt".into(),
            details: vec!["Synthetic fixture".into()],
        },
    }
}

#[tokio::test]
async fn archive_before_or_during_planning_cancels_approval_without_telegram() {
    LocalSet::new()
        .run_until(async {
            for already_archived in [true, false] {
                let f = Fixture::open(LOCAL_EXECUTOR_ID).await;
                let service = f.service();
                let (tracker, sent) = crate::attention_tracker::tests::script_probe();
                tracker.watch_script_approvals(&service.broker);
                let archive = || f.settings.set_archived(CHAT.into(), true, |_| true);
                if already_archived {
                    archive().await.unwrap();
                }
                let current = f.snapshot(&service).await;
                let policy = service
                    .broker
                    .snapshot(&origin(&current, LOCAL_EXECUTOR_ID))
                    .unwrap();
                if !already_archived {
                    archive().await.unwrap();
                }
                let signal = CancellationToken::new();
                let mut answer = Box::pin(service.broker.authorize(&policy, operation(1), &signal));
                assert!(matches!(
                    futures::poll!(&mut answer),
                    Poll::Ready(Err(ScriptPolicyError::Stale))
                ));
                assert!(!signal.is_cancelled());
                assert!(f.snapshot(&service).await.approval.is_none());
                tracker.stop();
                tracker.drain().await;
                assert!(sent.is_empty());
                drop(answer);
                f.close().await;
            }
        })
        .await;
}

#[tokio::test]
async fn chat_choice_save_checks_fences_and_invalidates_stale_approvals() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::open(LOCAL_EXECUTOR_ID).await;
            let service = f.service();
            let signal = CancellationToken::new();
            let (policy, disclosure, revoke) =
                f.grant_session(&service, &signal, LOCAL_EXECUTOR_ID).await;
            let mut held = Box::pin(service.broker.authorize(&policy, operation(2), &signal));
            assert!(futures::poll!(&mut held).is_pending());
            let current = f.snapshot(&service).await;
            assert_eq!(
                current.ceiling.rules[&ScriptPermissionKey::Schedules].value,
                ScriptPermissionValue::Ask
            );
            assert_eq!(
                current.chat_script_permissions,
                ScriptPermissions::default()
            );
            let file = f._root.path().join("chats.json");
            let initial = tokio::fs::read(&file).await.unwrap();

            let mut stale_view = chat_save(&current);
            stale_view.transcript_view_id = None;
            assert_error(
                service.set_chat(stale_view).await.unwrap_err(),
                ErrorCode::STALE_TRANSCRIPT_VIEW,
                409,
            );
            let mut stale_owner = chat_save(&current);
            stale_owner.agent_ownership_epoch = "previous-owner".into();
            assert_error(
                service.set_chat(stale_owner).await.unwrap_err(),
                ErrorCode::STALE_CHAT_OWNERSHIP,
                409,
            );
            let mut stale_policy = chat_save(&current);
            stale_policy.policy_revision = "previous-policy".into();
            assert_error(
                service.set_chat(stale_policy).await.unwrap_err(),
                ErrorCode::SCRIPT_POLICY_CHANGED,
                409,
            );
            assert_eq!(tokio::fs::read(&file).await.unwrap(), initial);
            assert!(futures::poll!(&mut held).is_pending());

            let invalidations = f.script_invalidations.get();
            let saved = service.set_chat(chat_save(&current)).await.unwrap();
            assert_eq!(saved.chat_script_permissions, ScriptPermissions::OFF);
            assert_eq!(
                saved.ceiling.rules[&ScriptPermissionKey::Schedules].value,
                ScriptPermissionValue::Ask
            );
            assert_eq!(
                saved.effective.rules[&ScriptPermissionKey::Schedules].value,
                ScriptPermissionValue::Deny
            );
            assert_ne!(saved.policy_revision, current.policy_revision);
            assert!(saved.approval.is_none());
            assert!(saved.session_grants.is_empty());
            assert!(matches!(
                futures::poll!(&mut held),
                Poll::Ready(Err(ScriptPolicyError::Stale))
            ));
            assert_eq!(
                service.broker.recheck_disclosure(&disclosure),
                Err(ScriptPolicyError::Stale)
            );
            assert_eq!(service.broker.revoke(revoke), Err(ScriptPolicyError::Stale));
            assert_error(
                service.set_chat(chat_save(&current)).await.unwrap_err(),
                ErrorCode::SCRIPT_POLICY_CHANGED,
                409,
            );
            let entry = f.chats.get_chat(&f.id).unwrap();
            assert_eq!(entry.chat_script_permissions, ScriptPermissions::OFF);
            assert_eq!(entry.script_permissions, ScriptPermissions::default());
            assert_ne!(tokio::fs::read(&file).await.unwrap(), initial);
            f.wiring.wait_for_idle().await.unwrap();
            assert!(f.script_invalidations.get() > invalidations);

            let mut restore = chat_save(&saved);
            restore.chat_script_permissions = ScriptPermissions::default();
            let restored = service.set_chat(restore).await.unwrap();
            assert_eq!(
                restored.chat_script_permissions,
                ScriptPermissions::default()
            );
            assert_eq!(
                restored.effective.rules[&ScriptPermissionKey::Schedules].value,
                ScriptPermissionValue::Ask
            );
            assert!(restored.session_grants.is_empty());
            assert_eq!(
                service.broker.recheck_disclosure(&disclosure),
                Err(ScriptPolicyError::Stale)
            );
            let fresh_policy = service
                .broker
                .snapshot(&origin(&restored, LOCAL_EXECUTOR_ID))
                .unwrap();
            let mut fresh_approval = Box::pin(service.broker.authorize(
                &fresh_policy,
                operation(3),
                &signal,
            ));
            assert!(futures::poll!(&mut fresh_approval).is_pending());
            drop(fresh_approval);
            service.close();
            f.close().await;
        })
        .await;
}

#[tokio::test]
async fn queued_chat_edit_rechecks_full_policy_revision_at_writer_admission() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::open(LOCAL_EXECUTOR_ID).await;
            let other = ChatId::parse_str("1700000000000002").unwrap();
            assert!(
                f.chats
                    .add_chat(NewChatRegistryEntry::new(
                        other.clone(),
                        "shell".into(),
                        "notes".into(),
                        "/synthetic-other".into(),
                        ChatPreambleSelection {
                            revision: 0,
                            ordered_preamble_ids: Vec::new(),
                        },
                    ))
                    .unwrap()
            );
            f.chats.flush().await.unwrap();
            let service = f.service();
            let gate = hold_rename(f.chats.path(), 0);
            let other_write = f.chats.clone();
            let other_id = other.clone();
            let mut holder = Box::pin(other_write.update_chat_phased(
                &other_id,
                ChatRegistryPatch {
                    tags: Some(vec!["other-writer".into()]),
                    ..Default::default()
                },
            ));
            assert!(futures::poll!(&mut holder).is_pending());
            gate.entered.await.unwrap();

            let current = f.snapshot(&service).await;
            let mut edit = Box::pin(service.set_chat(chat_save(&current)));
            assert!(futures::poll!(&mut edit).is_pending());
            let workspace = service.workspace().unwrap().policy;
            service
                .set_workspace(workspace_save(workspace, false))
                .await
                .unwrap();
            gate.release.send(Ok(())).unwrap();
            holder.await.unwrap().unwrap();
            assert_error(
                edit.await.unwrap_err(),
                ErrorCode::SCRIPT_POLICY_CHANGED,
                409,
            );
            assert_eq!(
                f.chats.get_chat(&f.id).unwrap().chat_script_permissions,
                ScriptPermissions::default()
            );

            let fresh = f.snapshot(&service).await;
            assert_ne!(fresh.policy_revision, current.policy_revision);
            let saved = service.set_chat(chat_save(&fresh)).await.unwrap();
            assert_eq!(saved.chat_script_permissions, ScriptPermissions::OFF);
            service.close();
            f.close().await;
        })
        .await;
}

#[tokio::test]
async fn immutable_launch_restriction_caps_the_editable_chat_choice() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::open_with_launch(LOCAL_EXECUTOR_ID, ScriptPermissions::OFF).await;
            let service = f.service();
            let current = f.snapshot(&service).await;
            assert_eq!(
                current.ceiling.rules[&ScriptPermissionKey::Schedules].value,
                ScriptPermissionValue::Deny
            );
            let mut request = chat_save(&current);
            request.chat_script_permissions = serde_json::from_value(serde_json::json!({
                "rules": {"schedules": "allow"}
            }))
            .unwrap();
            let saved = service.set_chat(request).await.unwrap();
            assert!(matches!(
                saved.chat_script_permissions,
                garcon_contract::script_permissions::ScriptPermissions::Custom(_)
            ));
            assert_eq!(
                saved.ceiling.rules[&ScriptPermissionKey::Schedules].value,
                ScriptPermissionValue::Deny
            );
            assert_eq!(
                saved.effective.rules[&ScriptPermissionKey::Schedules].value,
                ScriptPermissionValue::Deny
            );
            let authority = f.chats.script_policy(&f.id).unwrap();
            assert_eq!(authority.launch_script_restriction, ScriptPermissions::OFF);
            assert_eq!(authority.script_permissions, ScriptPermissions::OFF);
            service.close();
            f.close().await;
        })
        .await;
}

#[tokio::test]
async fn allowed_forks_work_in_unattended_and_interactive_turns() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::open(LOCAL_EXECUTOR_ID).await;
            let service = f.service();
            let current = f.snapshot(&service).await;
            let mut unattended = origin(&current, LOCAL_EXECUTOR_ID);
            unattended.profile = ScriptTurnProfile::Unattended;
            let runtime = service.broker.snapshot(&unattended).unwrap();
            assert_eq!(
                runtime.effective.rules[&ScriptPermissionKey::ForkChat].value,
                ScriptPermissionValue::Allow
            );
            assert_eq!(
                runtime.effective.rules[&ScriptPermissionKey::ForkChat].constraint,
                None
            );
            assert_eq!(
                current.ceiling.rules[&ScriptPermissionKey::ForkChat].value,
                ScriptPermissionValue::Allow
            );
            assert_eq!(
                current.ceiling.rules[&ScriptPermissionKey::ForkChat].constraint,
                None
            );

            let choice: ScriptPermissions = serde_json::from_value(serde_json::json!({
                "rules": {"fork_chat": "allow"}
            }))
            .unwrap();
            let mut request = chat_save(&current);
            request.chat_script_permissions = choice.clone();
            let saved = service.set_chat(request).await.unwrap();
            assert_eq!(saved.chat_script_permissions, choice);
            assert_eq!(
                saved.ceiling.rules[&ScriptPermissionKey::ForkChat].value,
                ScriptPermissionValue::Allow
            );
            assert_eq!(
                saved.ceiling.rules[&ScriptPermissionKey::ForkChat].constraint,
                None
            );
            assert_eq!(
                saved.effective.rules[&ScriptPermissionKey::ForkChat].value,
                ScriptPermissionValue::Allow
            );
            let interactive = origin(&saved, LOCAL_EXECUTOR_ID);
            let runtime = service.broker.snapshot(&interactive).unwrap();
            assert_eq!(
                runtime.effective.rules[&ScriptPermissionKey::ForkChat].value,
                ScriptPermissionValue::Allow
            );
            assert_eq!(
                runtime.effective.rules[&ScriptPermissionKey::ForkChat].constraint,
                None
            );
            service.close();
            f.close().await;
        })
        .await;
}

#[tokio::test]
async fn moving_a_chat_retains_its_editable_choice_under_destination_rules() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::open(LOCAL_EXECUTOR_ID).await;
            let service = f.service();
            let current = f.snapshot(&service).await;
            let saved = service.set_chat(chat_save(&current)).await.unwrap();
            assert_eq!(saved.chat_script_permissions, ScriptPermissions::OFF);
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
            let moved = f.snapshot(&service).await;
            assert_eq!(moved.chat_script_permissions, ScriptPermissions::OFF);
            assert_eq!(
                moved.effective.rules[&ScriptPermissionKey::Schedules].value,
                ScriptPermissionValue::Deny
            );
            let authority = f.chats.script_policy(&f.id).unwrap();
            assert_eq!(authority.executor_id, OFFLINE_EXECUTOR);
            assert_eq!(authority.chat_script_permissions, ScriptPermissions::OFF);
            assert_eq!(
                authority.launch_script_restriction,
                ScriptPermissions::default()
            );
            service.close();
            f.close().await;
        })
        .await;
}

#[tokio::test]
async fn turning_script_off_denies_local_and_remote_reads() {
    LocalSet::new()
        .run_until(async {
            for executor in [LOCAL_EXECUTOR_ID, OFFLINE_EXECUTOR] {
                let f = Fixture::open(executor).await;
                let service = f.service();
                let initial = f.snapshot(&service).await;
                assert_eq!(
                    initial.effective.rules[&ScriptPermissionKey::ReadChats].value,
                    ScriptPermissionValue::Allow
                );
                assert_eq!(
                    initial.effective.rules[&ScriptPermissionKey::DeleteChildChat].value,
                    ScriptPermissionValue::Allow
                );
                if executor == LOCAL_EXECUTOR_ID {
                    let mut workspace = service.workspace().unwrap().policy;
                    workspace.local_script.limit = ScriptLimit::Preset(ScriptPreset::Off);
                    service.set_workspace(workspace).await.unwrap();
                } else {
                    let current = service.executor(executor).unwrap();
                    let mut script = current.script;
                    script.limit = ScriptLimit::Preset(ScriptPreset::Off);
                    service
                        .set_executor(
                            executor.into(),
                            SetExecutorScriptPermissionsRequest {
                                policy_revision: current.policy_revision,
                                script,
                                cli_permissions: current.cli_permissions,
                                allow_executor_management: current.allow_executor_management,
                            },
                        )
                        .await
                        .unwrap();
                }
                let denied = f.snapshot(&service).await;
                assert_eq!(
                    denied.effective.rules[&ScriptPermissionKey::ReadChats].value,
                    ScriptPermissionValue::Deny
                );
                service.close();
                f.close().await;
            }
        })
        .await;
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
            let mut held = Box::pin(service.broker.authorize(&policy, operation(2), &signal));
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
                        .authorize(&snapshot, operation(1), &signal)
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
            f.executors.set_cli_permission_settings(f.settings.clone());
            let destination = service.executor(OFFLINE_EXECUTOR).unwrap();
            assert_eq!(
                destination
                    .script
                    .limit
                    .value(ScriptPermissionKey::Schedules),
                ScriptPermissionValue::Allow
            );
            let mut script = destination.script;
            script.limit = ScriptLimit::Preset(ScriptPreset::Off);
            let saved_destination = service
                .set_executor(
                    OFFLINE_EXECUTOR.into(),
                    SetExecutorScriptPermissionsRequest {
                        policy_revision: destination.policy_revision,
                        script,
                        cli_permissions: destination.cli_permissions,
                        allow_executor_management: destination.allow_executor_management,
                    },
                )
                .await
                .unwrap();
            assert_eq!(
                saved_destination
                    .script
                    .limit
                    .value(ScriptPermissionKey::Schedules),
                ScriptPermissionValue::Deny
            );
            assert_eq!(
                service
                    .executor(OFFLINE_EXECUTOR)
                    .unwrap()
                    .script
                    .limit
                    .value(ScriptPermissionKey::Schedules),
                ScriptPermissionValue::Deny
            );
            let persisted = ExecutorConfigStore::open(f._root.path().to_str().unwrap())
                .await
                .unwrap();
            assert_eq!(
                persisted
                    .require(OFFLINE_EXECUTOR)
                    .unwrap()
                    .script
                    .limit
                    .value(ScriptPermissionKey::Schedules),
                ScriptPermissionValue::Deny
            );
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
                after.effective.rules[&ScriptPermissionKey::Schedules].value,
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
            script.limit = ScriptLimit::Preset(ScriptPreset::Standard);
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
                offline.effective.rules[&ScriptPermissionKey::Schedules].value,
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
            let mut held = Box::pin(service.broker.authorize(&policy, operation(2), &signal));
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
