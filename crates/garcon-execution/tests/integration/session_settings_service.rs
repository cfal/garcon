use std::{
    cell::{Cell, RefCell},
    io,
    rc::Rc,
    time::Duration,
};

use async_trait::async_trait;
use garcon_base::{detached_failures::DetachedFailures, keyed_lock::KeyedLock, log::create_logger};
use garcon_cases::{CaseError, replay, text};
use garcon_chats::{
    registry_contracts::ChatRegistryEntry,
    store::{
        ChatIncarnationToken, ChatRegistryPatch, PhasedChatUpdate, RegistryDurability,
        RegistryError, ResolvedChat, WriteOutcome,
    },
};
use garcon_contract::{
    agent_execution::AgentEndpointSelection,
    agent_integration::{AgentSettingDescriptor, AgentSettingsEnvelope},
    api_providers::ApiProtocol,
    chat_modes::{PermissionMode, ThinkingMode},
    error_codes::ErrorCode,
    preambles::ChatPreambleSelection,
    queue_state::QueueEntryKind,
};
use garcon_execution::{
    control_state::{
        StoredChatExecutionControlState, StoredControlInput, StoredControlInputEntry,
        StoredQueueEntry, StoredQueueEntryStatus, empty_stored_chat_execution_control,
    },
    session_settings_service::{
        AgentConfigurationInput, AgentSessionSettingsService, AgentSessionSettingsServiceOptions,
        SettingsChatRegistry, SettingsControlOperation, SettingsEndpointResolver,
        SettingsExecutionPort, SettingsIntegration, SettingsIntegrationDirectory,
        validate_selection_effort,
    },
    session_types::AgentSessionSettingsPatch,
    types::{ExecutionOperationResult, LocalExecutionFuture, TranscriptSnapshotReservation},
};
use garcon_interface::{
    domain_error::as_domain_error,
    execution::{
        AgentConfigurationValidation, AgentSessionConfiguration, AgentSessionConfigurationUpdate,
        AgentSessionConfigurationUpdates,
    },
    resources::{AgentResourceScope, ExecutorCallOptions, ExecutorResult},
    services::AgentSettings,
};
use garcon_js::{OptionalNullable, SystemClock, json::Opaque};
use garcon_stores::api_providers::{
    access::ApiProviderAccess,
    assignments::ApiProviderAssignmentStore,
    endpoint_resolver::{
        ApiProviderEndpointResolver, ModelSelectionError, ModelSelectionErrorCode,
        ModelSelectionInput, PreviousModelSelectionInput, ResolvedModelSelection,
    },
    store::ApiProviderStore,
};
use indexmap::IndexMap;
use serde_json::{Value, json};
use tokio::{sync::Notify, task::LocalSet};

mod registry_outcomes;

#[derive(Debug, thiserror::Error)]
#[error("synthetic settings notification failure")]
struct SettingsNotificationFailure;

const CHAT: &str = "chat-1";
const KEY: &str = "chat:chat-1";
const DEADLINE: f64 = 20_000.0;

mod pending_handoff;

struct Settings;

#[async_trait(?Send)]
impl AgentSettings for Settings {
    fn describe(&self) -> &[AgentSettingDescriptor] {
        &[]
    }

    fn defaults(&self) -> ExecutorResult<AgentSettingsEnvelope> {
        Ok(AgentSettingsEnvelope {
            owner_id: "test".into(),
            schema_version: 2,
            values: Opaque::from_value(json!({})),
        })
    }

    fn parse(&self, input: AgentSettingsEnvelope) -> ExecutorResult<AgentSettingsEnvelope> {
        Ok(input)
    }

    async fn migrate(&self, input: AgentSettingsEnvelope) -> ExecutorResult<AgentSettingsEnvelope> {
        Ok(input)
    }

    fn apply_patch(
        &self,
        mut settings: AgentSettingsEnvelope,
        patch: IndexMap<String, Opaque>,
    ) -> ExecutorResult<AgentSettingsEnvelope> {
        let mut values = settings.values.as_value().clone();
        for (name, value) in patch {
            values[name] = value.as_value().clone();
        }
        settings.values = Opaque::from_value(values);
        Ok(settings)
    }
}

type ApplyObserver = dyn Fn(&str, PermissionMode);

struct Host {
    on_apply: Option<Box<ApplyObserver>>,
    saved: RefCell<ChatRegistryEntry>,
    control: RefCell<StoredChatExecutionControlState>,
    effects: RefCell<Vec<&'static str>>,
    literal: Cell<bool>,
    validation: Cell<bool>,
    live: Cell<bool>,
    worker_instance: Cell<&'static str>,
    admitted: Cell<bool>,
    supported_modes: RefCell<Vec<PermissionMode>>,
    native_turn: Cell<bool>,
    provider_mode: Cell<Option<PermissionMode>>,
    reservation: Cell<bool>,
    control_locked: Cell<bool>,
    late_input: Cell<bool>,
    blocked: Cell<bool>,
    pending: Cell<bool>,
    failure: Cell<Option<&'static str>>,
    apply_waiting: Notify,
    wait_for_worker: Notify,
    save_waiting: Notify,
    wait_for_disk: Notify,
    configurations: RefCell<Vec<(AgentSessionConfigurationUpdate, AgentSessionConfiguration)>>,
    validations: RefCell<Vec<(AgentSessionConfiguration, Option<ExecutorCallOptions>)>>,
    dispatch_deadlines: RefCell<Vec<f64>>,
}

impl Host {
    fn new() -> Self {
        Self {
            on_apply: None,
            saved: RefCell::new(ChatRegistryEntry {
                executor_id: OptionalNullable::some("local".into()),
                agent_id: "test".into(),
                agent_session_id: Some("native".into()),
                native_session: None,
                agent_ownership_epoch: "owner".into(),
                agent_settings_by_id: IndexMap::new(),
                project_path: "/project".into(),
                tags: vec![],
                model: "medium".into(),
                api_provider_id: None,
                model_endpoint_id: None,
                model_protocol: None,
                last_read_at: OptionalNullable::ABSENT,
                permission_mode: PermissionMode::BypassPermissions,
                script_permissions: Default::default(),
                chat_script_permissions: Default::default(),
                thinking_mode: ThinkingMode::High,
                carry_over_segments: vec![],
                native_seed_receipt: None,
                carry_over_migration_quarantine: None,
                pending_preamble_boundary: None,
                preamble_selection: ChatPreambleSelection {
                    revision: 0,
                    ordered_preamble_ids: vec![],
                },
                parent_chat_id: None,
                script_launch: None,
                lineage: None,
            }),
            control: RefCell::new(empty_stored_chat_execution_control("server")),
            effects: RefCell::default(),
            literal: Cell::default(),
            validation: Cell::new(true),
            live: Cell::new(true),
            worker_instance: Cell::new("first"),
            admitted: Cell::default(),
            supported_modes: RefCell::new(vec![
                PermissionMode::Default,
                PermissionMode::ManualBypass,
                PermissionMode::BypassPermissions,
            ]),
            native_turn: Cell::default(),
            provider_mode: Cell::default(),
            reservation: Cell::default(),
            control_locked: Cell::default(),
            late_input: Cell::default(),
            blocked: Cell::default(),
            pending: Cell::default(),
            failure: Cell::default(),
            apply_waiting: Notify::new(),
            wait_for_worker: Notify::new(),
            save_waiting: Notify::new(),
            wait_for_disk: Notify::new(),
            configurations: RefCell::default(),
            validations: RefCell::default(),
            dispatch_deadlines: RefCell::default(),
        }
    }

    fn effect(&self, value: &'static str) {
        self.effects.borrow_mut().push(value);
    }

    fn fail(&self, phase: &'static str) -> ExecutorResult<()> {
        if self.failure.get() == Some(phase) {
            Err(io::Error::other("synthetic failure").into())
        } else {
            Ok(())
        }
    }

    fn queue(&self, control: bool) {
        let mut state = self.control.borrow_mut();
        if control {
            state.control_entries.push(StoredControlInputEntry {
                id: "pending".into(),
                script_guard: None,
                input: StoredControlInput {
                    content: "input".into(),
                    transcript_view_id: "view".into(),
                    created_at: String::new(),
                    receipt: None,
                    inter_agent_message: None,
                },
            });
        } else {
            state.entries.push(StoredQueueEntry {
                owner: None,
                id: "pending".into(),
                content: "input".into(),
                images: vec![],
                kind: QueueEntryKind::Turn,
                revision: 1,
                status: StoredQueueEntryStatus::Queued,
                created_at: String::new(),
                updated_at: String::new(),
                submission: None,
            });
        }
    }
}

#[async_trait(?Send)]
impl SettingsChatRegistry for Host {
    fn incarnation(&self, _: &str) -> Option<ChatIncarnationToken> {
        None
    }
    async fn reconcile(self: Rc<Self>, _: &str) {
        unreachable!()
    }
    fn confirmed(&self, _: &str) -> bool {
        true
    }
    fn get_chat(&self, chat: &str) -> Option<ChatRegistryEntry> {
        (chat == CHAT).then(|| self.saved.borrow().clone())
    }

    async fn update_chat_flushed(
        self: Rc<Self>,
        chat: &str,
        patch: ChatRegistryPatch,
    ) -> WriteOutcome {
        assert_eq!(chat, CHAT);
        self.effect("save");
        if self.reservation.get() {
            assert!(self.control_locked.get());
        }
        self.save_waiting.notify_one();
        if self.blocked.get() {
            self.wait_for_disk.notified().await;
        }
        if let Err(error) = self.fail("save") {
            return WriteOutcome::Rejected(RegistryError::Invalid(error.to_string()));
        }
        let mut saved = self.saved.borrow_mut();
        saved.model = patch.model.unwrap();
        saved.api_provider_id = patch.api_provider_id.unwrap();
        saved.model_endpoint_id = patch.model_endpoint_id.unwrap();
        saved.model_protocol = patch.model_protocol.unwrap();
        saved.permission_mode = patch.permission_mode.unwrap();
        saved.thinking_mode = patch.thinking_mode.unwrap();
        saved.agent_settings_by_id = patch.agent_settings_by_id.unwrap();
        WriteOutcome::Installed {
            update: Box::new(PhasedChatUpdate {
                entry: ResolvedChat {
                    id: "1783725900000200".parse().unwrap(),
                    entry: saved.clone(),
                },
                durability: RegistryDurability::Durable,
                changed: true,
            }),
            sync_error: None,
            observer_error: None,
        }
    }
}

struct Directory(Rc<Host>);

impl SettingsIntegrationDirectory for Directory {
    fn require_ready_worker(&self, _: &ChatRegistryEntry) -> ExecutionOperationResult<()> {
        self.0.fail("not-ready")
    }

    fn permission_modes(
        &self,
        _: &ChatRegistryEntry,
    ) -> ExecutionOperationResult<Vec<PermissionMode>> {
        Ok(self.0.supported_modes.borrow().clone())
    }

    fn check_session_configuration(
        &self,
        _: &ChatRegistryEntry,
        integration: &SettingsIntegration,
    ) -> ExecutionOperationResult<()> {
        if integration.scope.instance_id != self.0.worker_instance.get() {
            return Err("executor instance changed".into());
        }
        assert_eq!(
            integration.session_configuration.is_some(),
            self.0.live.get()
        );
        Ok(())
    }
    fn require_settings_integration(
        &self,
        _: &str,
        _: Option<&str>,
    ) -> ExecutionOperationResult<SettingsIntegration> {
        let host = &self.0;
        host.effect("require");
        Ok(SettingsIntegration {
            scope: AgentResourceScope {
                executor_id: "local".into(),
                instance_id: host.worker_instance.get().into(),
                integration_id: "test".into(),
            },
            literal_execution: host.literal.get(),
            supported_thinking_modes: vec![],
            endpoints: None,
            configuration_validation: host
                .validation
                .get()
                .then(|| host.clone() as Rc<dyn AgentConfigurationValidation>),
            session_configuration: host
                .live
                .get()
                .then(|| host.clone() as Rc<dyn AgentSessionConfigurationUpdates>),
            settings: Rc::new(Settings),
        })
    }
}

#[tokio::test]
async fn persistent_requires_an_exact_model_after_resolving_the_selected_endpoint() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().to_str().unwrap();
    tokio::fs::write(root.path().join("api-providers.json"), json!({
        "version":2,"legacyProviderIds":[],"apiProviders":[{
            "id":"profile","revision":1,"label":"Synthetic provider","endpoints":[{
                "id":"route","protocol":"openai-compatible","baseUrl":"https://provider.example.invalid/v1",
                "defaultModel":"gpt-6.3-astra","models":[
                    {"value":"gpt-6.3-astra","label":"Astra"},
                    {"value":"other:gpt-6.3-astra","label":"Literal model"}
                ],
            }],
        }],
    }).to_string()).await.unwrap();
    tokio::fs::write(
        root.path().join("api-provider-assignments.json"),
        r#"{"version":1,"revision":1,"assignments":{"local":["profile"]}}"#,
    )
    .await
    .unwrap();
    let resolver = ApiProviderEndpointResolver::new(
        ApiProviderAccess::new(
            ApiProviderStore::open(path, Rc::new(SystemClock))
                .await
                .unwrap(),
            ApiProviderAssignmentStore::open(path).await.unwrap(),
            Rc::new(|executor| executor == "local"),
        ),
        Rc::new(|_, _| Ok(vec![ApiProtocol::OpenAiCompatible])),
    );
    for (model, endpoint, allowed) in [
        ("gpt-6.3-astra", None, true),
        ("route:gpt-6.3-astra", Some("route"), true),
        ("other:gpt-6.3-astra", None, false),
        ("other:gpt-6.3-astra", Some("route"), false),
        ("route:other:gpt-6.3-astra", Some("route"), false),
    ] {
        let result = validate_selection_effort(
            &resolver,
            ModelSelectionInput {
                executor_id: None,
                agent_id: Some("codex"),
                model,
                api_provider_id: endpoint.map(|_| "profile"),
                model_endpoint_id: endpoint,
            },
            ThinkingMode::Persistent,
        );
        assert_eq!(result.is_ok(), allowed, "{model} {endpoint:?}");
        if let Err(error) = result {
            let domain = as_domain_error(error.as_ref()).unwrap();
            assert_eq!(domain.code, ErrorCode::VALIDATION_FAILED);
            assert!(domain.message.contains("Persistent reasoning requires"));
        }
    }
    let refusal = validate_selection_effort(
        &resolver,
        ModelSelectionInput {
            executor_id: None,
            agent_id: Some("codex"),
            model: "unexposed-model",
            api_provider_id: Some("profile"),
            model_endpoint_id: Some("route"),
        },
        ThinkingMode::Persistent,
    )
    .unwrap_err();
    let refusal = refusal.downcast_ref::<ModelSelectionError>().unwrap();
    assert_eq!(refusal.code, ModelSelectionErrorCode::ModelNotFound);
    assert_eq!(
        refusal.message,
        "Model is not exposed by endpoint route: unexposed-model"
    );
}

fn native_route(model: &str) -> ResolvedModelSelection {
    ResolvedModelSelection {
        model: model.into(),
        api_provider_id: None,
        endpoint_id: None,
        protocol: None,
        is_local: false,
        executor_id: None,
        endpoint: None,
    }
}

impl SettingsEndpointResolver for Host {
    fn resolve_selection(
        &self,
        selection: ModelSelectionInput<'_>,
    ) -> ExecutionOperationResult<ResolvedModelSelection> {
        self.effect("resolve");
        self.fail("resolve")?;
        Ok(native_route(selection.model))
    }

    fn describe_previous(
        &self,
        selection: PreviousModelSelectionInput<'_>,
    ) -> ExecutionOperationResult<ResolvedModelSelection> {
        self.effect("previous");
        Ok(native_route(selection.model))
    }

    fn to_agent_endpoint_selection(
        &self,
        route: &ResolvedModelSelection,
    ) -> ExecutionOperationResult<Option<AgentEndpointSelection>> {
        self.effect("endpoint");
        Ok(route.endpoint.clone())
    }

    fn assert_endpoint_reference(
        &self,
        _: &ResolvedModelSelection,
    ) -> ExecutionOperationResult<()> {
        self.effect("reference");
        self.fail("reference")
    }
}

#[async_trait(?Send)]
impl SettingsExecutionPort for Host {
    fn settings_refreshed(&self, _: &str) {}

    fn owns_execution(&self, _: &str) -> bool {
        self.native_turn.get() || self.reservation.get()
    }

    fn reserve_transcript_snapshot(
        &self,
        chat: &str,
    ) -> ExecutionOperationResult<TranscriptSnapshotReservation> {
        self.effect("reserve");
        assert!(!self.reservation.replace(true));
        Ok(TranscriptSnapshotReservation::new(
            chat.into(),
            "reservation".into(),
        ))
    }

    async fn release_transcript_snapshot(
        &self,
        _: &TranscriptSnapshotReservation,
    ) -> ExecutionOperationResult<()> {
        assert!(!self.control_locked.get());
        assert!(self.reservation.replace(false));
        self.effect("release");
        Ok(())
    }

    async fn read_chat_execution_control(
        &self,
        _: &str,
    ) -> ExecutionOperationResult<StoredChatExecutionControlState> {
        self.effect("read-control");
        Ok(self.control.borrow().clone())
    }

    fn with_chat_execution_control<'a>(
        &'a self,
        _: &'a str,
        operation: SettingsControlOperation<'a>,
    ) -> LocalExecutionFuture<'a, ChatRegistryEntry> {
        Box::pin(async move {
            if self.late_input.get() {
                self.queue(true);
            }
            assert!(!self.control_locked.replace(true));
            self.effect("lock-control");
            let state = self.control.borrow().clone();
            let result = operation(state).await;
            self.control_locked.set(false);
            self.effect("unlock-control");
            result
        })
    }
}

#[async_trait(?Send)]
impl AgentConfigurationValidation for Host {
    async fn validate(
        &self,
        configuration: AgentSessionConfiguration,
        session_id: Option<&str>,
        options: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<()> {
        self.effect("validate");
        if self.failure.get() == Some("hold-validation") {
            self.wait_for_worker.notified().await;
        }
        if self.failure.get() == Some("admission-race") {
            let active = self.admitted.get();
            self.wait_for_worker.notified().await;
            if active {
                return Err(io::Error::other("full access active").into());
            }
        }
        if session_id == Some("native") {
            self.fail("session")?;
        }
        if let Some(deadline) = options
            .as_ref()
            .and_then(|options| options.dispatch_deadline)
        {
            self.dispatch_deadlines.borrow_mut().push(deadline);
            assert!(options.as_ref().unwrap().timeout_ms.is_some());
        }
        self.validations.borrow_mut().push((configuration, options));
        self.fail("validate")
    }
}

#[async_trait(?Send)]
impl AgentSessionConfigurationUpdates for Host {
    async fn apply(
        &self,
        session: &str,
        configuration: AgentSessionConfigurationUpdate,
        previous: AgentSessionConfiguration,
        options: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<()> {
        assert_eq!(session, "native");
        let options = options.unwrap();
        self.dispatch_deadlines
            .borrow_mut()
            .push(options.dispatch_deadline.unwrap());
        assert!(options.timeout_ms.is_none() && options.signal.is_none());
        self.effect("apply");
        if self.failure.get() == Some("admission-race") && self.admitted.get() {
            return Err(io::Error::other("full access active").into());
        }
        use garcon_interface::errors::{
            AgentCallError, AgentDeliveryOutcome, AgentIntegrationError, AgentIntegrationErrorCode,
        };
        let delivery = match self.failure.get() {
            Some("before-send") => Some(AgentDeliveryOutcome::NotDispatched),
            Some("refused") => Some(AgentDeliveryOutcome::Rejected),
            Some("ambiguous") => Some(AgentDeliveryOutcome::Unknown),
            Some("incompatible") => {
                return Err(AgentIntegrationError::new(
                    AgentIntegrationErrorCode::INVALID_ENDPOINT,
                    "Synthetic refusal",
                    false,
                    None,
                )
                .into());
            }
            _ => None,
        };
        if let Some(outcome) = delivery {
            return Err(AgentCallError::new(outcome, "Synthetic delivery error").into());
        }
        let mode = configuration.configuration.permission_mode;
        let permission_changed = mode != previous.permission_mode;
        if let Some(observe) = &self.on_apply {
            observe(session, mode);
        }
        self.configurations
            .borrow_mut()
            .push((configuration, previous));
        self.apply_waiting.notify_one();
        if self.blocked.get() {
            self.wait_for_worker.notified().await;
        }
        self.fail("apply")?;
        if permission_changed {
            self.provider_mode.set(Some(mode));
        }
        self.fail("reply")
    }
}

struct Fixture {
    recovery: Rc<garcon_execution::session_settings_service::SessionSettingsRecovery>,
    host: Rc<Host>,
    service: Rc<AgentSessionSettingsService>,
    chat_mutation: Rc<KeyedLock>,
    selection_admission: Rc<KeyedLock>,
}

impl Fixture {
    fn new() -> Self {
        Self::with_deadline(|| DEADLINE)
    }

    fn with_deadline(deadline: impl Fn() -> f64 + 'static) -> Self {
        let host = Rc::new(Host::new());
        Self::with_registry(host.clone(), host, deadline)
    }

    fn with_registry(
        host: Rc<Host>,
        registry: Rc<dyn SettingsChatRegistry>,
        deadline: impl Fn() -> f64 + 'static,
    ) -> Self {
        Self::with_recovery(host, registry, deadline, Rc::default())
    }

    fn with_recovery(
        host: Rc<Host>,
        registry: Rc<dyn SettingsChatRegistry>,
        deadline: impl Fn() -> f64 + 'static,
        recovery: Rc<garcon_execution::session_settings_service::SessionSettingsRecovery>,
    ) -> Self {
        Self::with_execution(
            host.clone(),
            registry,
            deadline,
            recovery,
            host,
            Rc::new(KeyedLock::new()),
        )
    }

    fn with_execution(
        host: Rc<Host>,
        registry: Rc<dyn SettingsChatRegistry>,
        deadline: impl Fn() -> f64 + 'static,
        recovery: Rc<garcon_execution::session_settings_service::SessionSettingsRecovery>,
        execution: Rc<dyn SettingsExecutionPort>,
        selection_admission: Rc<KeyedLock>,
    ) -> Self {
        let chat_mutation = Rc::new(KeyedLock::new());
        let service = Rc::new(AgentSessionSettingsService::with_deadline(
            AgentSessionSettingsServiceOptions {
                recovery: recovery.clone(),
                registry,
                directory: Rc::new(Directory(host.clone())),
                endpoint_resolver: host.clone(),
                get_execution: Rc::new(move || execution.clone()),
                has_admitted_provider_turn: Rc::new({
                    let host = host.clone();
                    move |_| host.admitted.get()
                }),
                ownership_transfer_pending: Rc::new({
                    let host = host.clone();
                    move |_| host.pending.get()
                }),
                chat_mutation_lock: chat_mutation.clone(),
                selection_admission_lock: selection_admission.clone(),
                on_committed: Some(Rc::new({
                    let host = host.clone();
                    move |_| {
                        host.effect("committed");
                        host.fail("committed")
                            .map_err(|_| SettingsNotificationFailure.into())
                    }
                })),
                detached_failures: Rc::new(DetachedFailures::new(Rc::new(create_logger(
                    "settings-test",
                )))),
            },
            deadline,
        ));
        Self {
            recovery,
            host,
            service,
            chat_mutation,
            selection_admission,
        }
    }

    async fn update(&self, model: &str) -> ExecutionOperationResult<ChatRegistryEntry> {
        self.service
            .update_session_settings(
                CHAT,
                AgentSessionSettingsPatch {
                    model: Some(model.into()),
                    ..Default::default()
                },
                None,
                None,
            )
            .await
    }
}

fn configuration_input() -> AgentConfigurationInput {
    AgentConfigurationInput {
        executor_id: Some("remote".into()),
        agent_id: "test".into(),
        model: "model".into(),
        api_provider_id: Some("provider".into()),
        model_endpoint_id: Some("endpoint".into()),
        permission_mode: PermissionMode::Default,
        thinking_mode: ThinkingMode::None,
        agent_settings: Settings.defaults().unwrap(),
    }
}

async fn trace(scenario: &str) -> Value {
    let fixture = Fixture::new();
    fixture.host.literal.set(!matches!(
        scenario,
        "conversation" | "stale" | "assignment" | "thinking" | "reference-fails" | "plan" | "mode"
    ));
    match scenario {
        "public-input" => fixture.host.queue(false),
        "control-input" => fixture.host.queue(true),
        "late-input" => fixture.host.late_input.set(true),
        "validate-fails" => fixture.host.failure.set(Some("validate")),
        "apply-fails" => fixture.host.failure.set(Some("apply")),
        "save-fails" => fixture.host.failure.set(Some("save")),
        "reference-fails" => fixture.host.failure.set(Some("reference")),
        "assignment" => {
            fixture.host.validation.set(false);
            fixture.host.failure.set(Some("resolve"));
        }
        "conversation" | "literal" | "stale" | "thinking" | "plan" | "mode" => {}
        _ => panic!("unrecognized session settings scenario {scenario}"),
    }
    let result = if scenario == "assignment" {
        fixture
            .service
            .validate_configuration(configuration_input(), None)
            .await
            .map(|()| Value::Null)
    } else {
        let patch = AgentSessionSettingsPatch {
            model: Some("next".into()),
            thinking_mode: (scenario == "thinking").then_some(ThinkingMode::High),
            permission_mode: match scenario {
                "plan" => Some(PermissionMode::Plan),
                "mode" => Some(PermissionMode::AcceptEdits),
                _ => None,
            },
            ..Default::default()
        };
        fixture.service.update_session_settings(CHAT, patch, (scenario == "stale").then_some("previous"), None).await.map(|entry| {
            json!({ "model": entry.model, "permissionMode": entry.permission_mode, "thinkingMode": entry.thinking_mode })
        })
    };
    let result = result.unwrap_or_else(|error| {
        let domain = as_domain_error(error.as_ref());
        json!({ "message": error.to_string(), "code": domain.map(|error| error.code.as_str()), "status": domain.map(|error| error.status), "retryable": domain.map(|error| error.retryable) })
    });
    json!({ "result": result, "effects": *fixture.host.effects.borrow() })
}

#[test]
fn session_settings_recordings() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let local = LocalSet::new();
    replay(
        concat!(env!("CARGO_MANIFEST_DIR"), "/tests/cases/session-settings"),
        |function, args| {
            if function != "sessionSettingsTrace" {
                return Err(CaseError::unhandled(function));
            }
            let scenario = text(function, args.first())?
                .ok_or_else(|| CaseError::undeliverable("missing settings scenario"))?;
            local
                .block_on(&runtime, async {
                    tokio::time::timeout(Duration::from_secs(2), trace(scenario)).await
                })
                .map_err(|error| CaseError::undeliverable(error.to_string()))
        },
    );
}

#[tokio::test]
async fn serializes_queue_admission_with_native_confirmation_and_durable_settings_publication() {
    LocalSet::new().run_until(async {
        let fixture = Fixture::new();
        fixture.host.blocked.set(true);
        let update = fixture.update("model-next");
        tokio::pin!(update);
        tokio::select! {
            biased;
            _ = &mut update => panic!("settings resolved before native confirmation"),
            () = fixture.host.apply_waiting.notified() => {},
        }
        let admission = fixture.selection_admission.run_exclusive(KEY, || async {
            assert!(fixture.host.effects.borrow().contains(&"committed"));
        }, None);
        tokio::pin!(admission);
        tokio::select! {
            biased;
            _ = &mut admission => panic!("admission proceeded while native settings were pending"),
            () = std::future::ready(()) => {},
        }
        assert!(!fixture.host.effects.borrow().contains(&"save"));
        fixture.host.wait_for_worker.notify_one();
        fixture.host.save_waiting.notified().await;
        tokio::select! {
            biased;
            _ = &mut admission => panic!("admission proceeded while durable settings were pending"),
            () = std::future::ready(()) => {},
        }
        assert!(!fixture.host.effects.borrow().contains(&"committed"));
        fixture.host.wait_for_disk.notify_one();
        admission.await.unwrap();
        assert_eq!(update.await.unwrap().model, "model-next");
    }).await;
}

#[tokio::test]
async fn validates_a_permission_reset_after_the_dispatched_turn_is_admitted() -> ExecutorResult<()>
{
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new();
            let host = &fixture.host;
            host.saved.borrow_mut().permission_mode = PermissionMode::BypassPermissions;
            host.failure.set(Some("admission-race"));
            host.native_turn.set(true);
            let reset = fixture.service.update_session_settings(
                CHAT,
                AgentSessionSettingsPatch {
                    permission_mode: Some(PermissionMode::Default),
                    ..Default::default()
                },
                None,
                None,
            );
            tokio::pin!(reset);
            fixture.selection_admission.run_exclusive(KEY, || async {
            tokio::select! {
                biased;
                _ = &mut reset => return Err(io::Error::other("reset bypassed admission")),
                () = std::future::ready(()) => {},
            }
            host.admitted.set(true);
            host.wait_for_worker.notify_one();
            Ok(())
        }, None).await??;
            let error = reset.await.err().ok_or("reset unexpectedly accepted")?;
            assert_eq!(error.to_string(), "full access active");
            assert_eq!(
                host.saved.borrow().permission_mode,
                PermissionMode::BypassPermissions
            );
            let effects = host.effects.borrow();
            assert_eq!(
                effects.iter().filter(|event| **event == "validate").count(),
                1
            );
            assert!(!effects.contains(&"save"));
            assert!(!effects.contains(&"apply"));
            Ok(())
        })
        .await
}

#[tokio::test]
async fn a_permission_reset_waits_for_provider_admission_even_when_the_saved_mode_is_default() {
    LocalSet::new()
        .run_until(async {
            for saved in [PermissionMode::Default, PermissionMode::BypassPermissions] {
                let f = Fixture::new();
                f.host.saved.borrow_mut().permission_mode = saved;
                f.host.native_turn.set(true);
                let reset = || {
                    f.service.update_session_settings(
                        CHAT,
                        AgentSessionSettingsPatch {
                            permission_mode: Some(PermissionMode::Default),
                            ..Default::default()
                        },
                        None,
                        None,
                    )
                };

                let error = reset().await.unwrap_err();
                let error = as_domain_error(error.as_ref()).unwrap();
                assert_eq!(error.code, ErrorCode::SESSION_BUSY);
                assert_eq!(error.status, 409);
                assert!(error.retryable);
                assert!(f.host.configurations.borrow().is_empty());
                assert_eq!(f.host.saved.borrow().permission_mode, saved);

                f.host.admitted.set(true);
                assert_eq!(
                    reset().await.unwrap().permission_mode,
                    PermissionMode::Default
                );
                let configurations = f.host.configurations.borrow();
                assert_eq!(configurations.len(), 1);
                assert!(configurations[0].0.permission_mode_explicit);
                assert_eq!(configurations[0].1.permission_mode, saved);
            }
        })
        .await;
}

#[tokio::test]
async fn rejects_literal_mode_changes_with_pending_public_or_control_input() {
    for pending_control in [false, true] {
        let fixture = Fixture::new();
        fixture.host.literal.set(true);
        fixture.host.queue(pending_control);
        let error = fixture.update("next").await.unwrap_err();
        assert_eq!(
            as_domain_error(error.as_ref()).unwrap().code,
            ErrorCode::SESSION_BUSY
        );
        assert_eq!(
            *fixture.host.effects.borrow(),
            [
                "require",
                "previous",
                "resolve",
                "reserve",
                "read-control",
                "release"
            ]
        );
    }
}

#[tokio::test]
async fn rejects_late_control_input_before_live_application_and_releases_outside_the_queue_lock() {
    let fixture = Fixture::new();
    fixture.host.literal.set(true);
    fixture.host.late_input.set(true);
    let error = fixture.update("next").await.unwrap_err();
    assert_eq!(
        as_domain_error(error.as_ref()).unwrap().code,
        ErrorCode::SESSION_BUSY
    );
    let effects = fixture.host.effects.borrow();
    assert!(!effects.contains(&"apply"));
    assert!(!effects.contains(&"save"));
    assert!(effects.ends_with(&["lock-control", "unlock-control", "release"]));
}

#[tokio::test]
async fn releases_a_mode_reservation_after_validation_application_and_persistence_failure() {
    for phase in ["validate", "apply", "save"] {
        let fixture = Fixture::new();
        fixture.host.literal.set(true);
        fixture.host.failure.set(Some(phase));
        let error = fixture.update("next").await.unwrap_err();
        assert_eq!(error.to_string(), "synthetic failure");
        assert!(!fixture.host.reservation.get());
        let effects = fixture.host.effects.borrow();
        assert_eq!(effects.last(), Some(&"release"));
        assert!(!effects.contains(&"committed"));
    }
}

#[tokio::test]
async fn rejects_settings_from_a_superseded_owner_before_touching_the_integration_or_registry() {
    let fixture = Fixture::new();
    let error = fixture
        .service
        .update_session_settings(
            CHAT,
            AgentSessionSettingsPatch::default(),
            Some("previous"),
            None,
        )
        .await
        .unwrap_err();
    assert_eq!(
        as_domain_error(error.as_ref()).unwrap().code,
        ErrorCode::STALE_CHAT_OWNERSHIP
    );
    assert!(fixture.host.effects.borrow().is_empty());
}

#[tokio::test]
async fn enforces_assignment_policy_even_without_an_integration_configuration_validation_facet() {
    let fixture = Fixture::new();
    fixture.host.validation.set(false);
    fixture.host.failure.set(Some("resolve"));
    let error = fixture
        .service
        .validate_configuration(configuration_input(), None)
        .await
        .unwrap_err();
    assert_eq!(error.to_string(), "synthetic failure");
    assert_eq!(*fixture.host.effects.borrow(), ["require", "resolve"]);
}

#[tokio::test]
async fn starts_each_changes_interactive_deadline_when_it_asks_for_the_chat_lock() {
    LocalSet::new()
        .run_until(async {
            let now = Rc::new(Cell::new(DEADLINE));
            let fixture = Fixture::with_deadline({
                let now = now.clone();
                move || now.get()
            });
            let held = Notify::new();
            let release = Notify::new();
            let holder = fixture.chat_mutation.run_exclusive(
                KEY,
                || async {
                    held.notify_one();
                    release.notified().await;
                },
                None,
            );
            let update = async {
                held.notified().await;
                let request = fixture.update("next");
                tokio::pin!(request);
                tokio::select! {
                    biased;
                    _ = &mut request => panic!("settings must wait for the chat mutation lock"),
                    () = std::future::ready(()) => {},
                }
                assert!(fixture.host.effects.borrow().is_empty());
                now.set(DEADLINE + 5_000.0);
                release.notify_one();
                request.await.unwrap();
            };
            let (held, ()) = tokio::join!(holder, update);
            held.unwrap();
            assert_eq!(
                *fixture.host.dispatch_deadlines.borrow(),
                [DEADLINE, DEADLINE]
            );
        })
        .await;
}

#[tokio::test]
async fn dropping_the_settings_waiter_keeps_admission_locked_until_durable_publication() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new();
            fixture.host.blocked.set(true);
            {
                let update = fixture.update("next");
                tokio::pin!(update);
                tokio::select! {
                    biased;
                    _ = &mut update => panic!("settings resolved before native confirmation"),
                    () = fixture.host.apply_waiting.notified() => {},
                }
            }
            fixture.host.wait_for_worker.notify_one();
            fixture.host.save_waiting.notified().await;
            let admission = fixture.selection_admission.run_exclusive(
                KEY,
                || async {
                    assert_eq!(fixture.host.saved.borrow().model, "next");
                    assert!(fixture.host.effects.borrow().contains(&"committed"));
                },
                None,
            );
            tokio::pin!(admission);
            tokio::select! {
                biased;
                _ = &mut admission => panic!("dropping the request released admission before save"),
                () = std::future::ready(()) => {},
            }
            fixture.host.wait_for_disk.notify_one();
            admission.await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn passes_complete_next_and_previous_configurations_before_persistence() {
    let fixture = Fixture::new();
    fixture
        .service
        .update_session_settings(
            CHAT,
            AgentSessionSettingsPatch {
                model: Some("next".into()),
                permission_mode: Some(PermissionMode::Default),
                thinking_mode: Some(ThinkingMode::None),
                ..Default::default()
            },
            None,
            None,
        )
        .await
        .unwrap();
    let applied = fixture.host.configurations.borrow();
    let (next, previous) = &applied[0];
    assert!(next.permission_mode_explicit);
    assert_eq!(next.configuration.model, "next");
    assert_eq!(next.configuration.permission_mode, PermissionMode::Default);
    assert_eq!(next.configuration.thinking_mode, ThinkingMode::None);
    assert_eq!(next.configuration.settings, previous.settings);
    assert_eq!(previous.model, "medium");
    assert_eq!(previous.permission_mode, PermissionMode::BypassPermissions);
    assert_eq!(previous.thinking_mode, ThinkingMode::None);
    assert_eq!(previous.endpoint, None);
    assert!(
        fixture
            .host
            .effects
            .borrow()
            .ends_with(&["apply", "reference", "save", "committed"])
    );
}

async fn assert_unsupported_mode(fixture: &Fixture, patch: AgentSessionSettingsPatch) {
    let saves =
        |effects: &[&'static str]| effects.iter().filter(|&&effect| effect == "save").count();
    let before = fixture.host.effects.borrow().len();
    let prior_saves = saves(&fixture.host.effects.borrow());
    let configurations = fixture.host.configurations.borrow().len();
    let error = fixture
        .service
        .update_session_settings(CHAT, patch, None, None)
        .await
        .unwrap_err();
    assert_eq!(
        as_domain_error(error.as_ref()).unwrap().code,
        ErrorCode::VALIDATION_FAILED
    );
    assert_eq!(
        error.to_string(),
        "Permission mode acceptEdits is not supported by the target agent"
    );
    let effects = fixture.host.effects.borrow();
    assert_eq!(
        effects[before..],
        ["require", "previous", "resolve", "endpoint"]
    );
    assert_eq!(saves(&effects), prior_saves);
    assert_eq!(fixture.host.configurations.borrow().len(), configurations);
}

#[tokio::test]
async fn storing_or_retaining_plan_needs_no_execution_support_but_other_unsupported_modes_are_refused()
 {
    let fixture = Fixture::new();
    let update = |patch| {
        fixture
            .service
            .update_session_settings(CHAT, patch, None, None)
    };
    let saved = update(AgentSessionSettingsPatch {
        permission_mode: Some(PermissionMode::Plan),
        ..Default::default()
    })
    .await
    .unwrap();
    assert_eq!(saved.permission_mode, PermissionMode::Plan);
    assert_eq!(fixture.host.provider_mode.get(), Some(PermissionMode::Plan));
    for patch in [
        AgentSessionSettingsPatch {
            model: Some("next".into()),
            ..Default::default()
        },
        AgentSessionSettingsPatch {
            thinking_mode: Some(ThinkingMode::None),
            ..Default::default()
        },
    ] {
        assert_eq!(
            update(patch).await.unwrap().permission_mode,
            PermissionMode::Plan
        );
    }
    assert_eq!(fixture.host.configurations.borrow().len(), 3);
    assert_unsupported_mode(
        &fixture,
        AgentSessionSettingsPatch {
            permission_mode: Some(PermissionMode::AcceptEdits),
            ..Default::default()
        },
    )
    .await;
    assert_eq!(
        fixture.host.saved.borrow().permission_mode,
        PermissionMode::Plan
    );
    fixture.host.saved.borrow_mut().permission_mode = PermissionMode::AcceptEdits;
    assert_unsupported_mode(
        &fixture,
        AgentSessionSettingsPatch {
            model: Some("other".into()),
            ..Default::default()
        },
    )
    .await;
    assert_eq!(fixture.host.saved.borrow().model, "next");
    assert_eq!(fixture.host.configurations.borrow().len(), 3);
}

#[tokio::test]
async fn does_not_reserve_unchanged_literal_modes_or_conversational_settings() {
    let fixture = Fixture::new();
    fixture.update("other").await.unwrap();
    fixture.host.literal.set(true);
    fixture.host.queue(false);
    let result = fixture.update("other").await.unwrap();
    assert_eq!(result.model, "other");
    assert_eq!(fixture.host.control.borrow().entries.len(), 1);
    let effects = fixture.host.effects.borrow();
    assert_eq!(
        effects.iter().filter(|effect| **effect == "save").count(),
        2
    );
    assert!(!effects.contains(&"reserve") && !effects.contains(&"lock-control"));
}

#[tokio::test]
async fn preflights_a_new_configuration_without_applying_settings_or_saving_a_chat() {
    let fixture = Fixture::new();
    let settings = Settings.defaults().unwrap();
    fixture
        .service
        .validate_configuration(
            AgentConfigurationInput {
                model: "next-model".into(),
                api_provider_id: None,
                model_endpoint_id: None,
                agent_settings: settings.clone(),
                ..configuration_input()
            },
            Some(ExecutorCallOptions {
                timeout_ms: Some(5_000.0),
                ..Default::default()
            }),
        )
        .await
        .unwrap();
    let validations = fixture.host.validations.borrow();
    assert_eq!(validations.len(), 1);
    let (configuration, options) = &validations[0];
    assert_eq!(configuration.model, "next-model");
    assert_eq!(configuration.permission_mode, PermissionMode::Default);
    assert_eq!(configuration.thinking_mode, ThinkingMode::None);
    assert_eq!(configuration.settings, settings);
    assert!(configuration.endpoint.is_none());
    let options = options.as_ref().unwrap();
    assert_eq!(options.timeout_ms, Some(5_000.0));
    assert!(options.dispatch_deadline.is_none());
    assert_eq!(
        *fixture.host.effects.borrow(),
        ["require", "resolve", "endpoint", "validate"]
    );
}

#[tokio::test]
async fn validates_before_live_changes_or_persistence_with_or_without_a_native_session() {
    for agent_session_id in [None, Some("native".into())] {
        let fixture = Fixture::new();
        fixture.host.saved.borrow_mut().agent_session_id = agent_session_id;
        fixture.host.failure.set(Some("validate"));
        assert_eq!(
            fixture.update("invalid").await.unwrap_err().to_string(),
            "synthetic failure"
        );
        let validated = fixture.host.validations.borrow();
        assert_eq!(validated.len(), 1);
        let (configuration, read) = &validated[0];
        assert_eq!(configuration.model, "invalid");
        assert_eq!(
            configuration.permission_mode,
            PermissionMode::BypassPermissions
        );
        assert_eq!(configuration.thinking_mode, ThinkingMode::None);
        assert_eq!(configuration.settings, Settings.defaults().unwrap());
        assert!(configuration.endpoint.is_none());
        assert!(read.as_ref().unwrap().timeout_ms.is_some());
        assert!(
            !fixture
                .host
                .effects
                .borrow()
                .iter()
                .any(|effect| matches!(*effect, "apply" | "save" | "committed"))
        );
    }
}

#[tokio::test]
async fn accepts_neutral_and_canonicalizes_stale_inherited_thinking_mode() {
    for thinking_mode in [Some(ThinkingMode::None), None] {
        let fixture = Fixture::new();
        assert_eq!(
            fixture.host.saved.borrow().thinking_mode,
            ThinkingMode::High
        );
        let result = fixture
            .service
            .update_session_settings(
                CHAT,
                AgentSessionSettingsPatch {
                    model: Some("next".into()),
                    thinking_mode,
                    ..Default::default()
                },
                None,
                None,
            )
            .await
            .unwrap();
        assert_eq!(result.thinking_mode, ThinkingMode::None);
        assert_eq!(result.model, "next");
        assert!(
            result.api_provider_id.is_none()
                && result.model_endpoint_id.is_none()
                && result.model_protocol.is_none()
        );
        assert_eq!(
            fixture.host.saved.borrow().thinking_mode,
            ThinkingMode::None
        );
    }
}

#[tokio::test]
async fn bounds_its_executor_calls_by_one_interactive_deadline() {
    use garcon_base::interactive_deadline::{SENT_READ_GRACE_MS, interactive_deadline_at};
    use tokio_util::sync::CancellationToken;

    let before = garcon_base::performance_clock::performance_now_ms();
    let reads = Rc::new(Cell::new(0));
    let deadline = interactive_deadline_at(before);
    let fixture = Fixture::with_deadline({
        let reads = reads.clone();
        move || {
            let prior = reads.get();
            reads.set(prior + 1);
            interactive_deadline_at(before + 5_000.0 * f64::from(prior))
        }
    });
    let signal = CancellationToken::new();
    fixture
        .service
        .update_session_settings(
            CHAT,
            AgentSessionSettingsPatch {
                model: Some("next".into()),
                ..Default::default()
            },
            None,
            Some(signal.clone()),
        )
        .await
        .unwrap();
    assert_eq!(reads.get(), 1);
    assert_eq!(
        *fixture.host.dispatch_deadlines.borrow(),
        [deadline, deadline]
    );
    let after = garcon_base::performance_clock::performance_now_ms();
    let validations = fixture.host.validations.borrow();
    let read = validations[0].1.as_ref().unwrap();
    let range = (deadline + SENT_READ_GRACE_MS - after).ceil()
        ..=(deadline + SENT_READ_GRACE_MS - before).ceil();
    assert!(range.contains(&read.timeout_ms.unwrap()));
    signal.cancel();
    assert!(read.signal.as_ref().unwrap().is_cancelled());
}
