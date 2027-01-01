use std::cell::Cell;

use garcon_contract::{
    agent_execution::AgentAuthSource,
    error_codes::ErrorCode,
    preambles::{PREAMBLE_FILE_CONTEXT_SEPARATOR, PreamblesSnapshot},
    script_permissions::ScriptTurnProfile,
};
use garcon_execution::{
    catalog_service::AgentCatalogService, generation_config_source::AgentGenerationSource,
};
use garcon_interface::integration::AgentIntegration;
use garcon_interface::resources::ExecutorResult;
use garcon_ledger::contracts::LedgerRow;
use garcon_remote_client::directory::ExecutionIntegrationDirectory;
use garcon_stores::preambles::selection::{
    assert_preamble_selection_composition, resolve_preamble_selection,
};

use super::*;

const SECOND: &str = "3502b645-222b-49d2-ac39-1c91f9fb1175";
const MISSING: &str = "3502b645-222b-49d2-ac39-1c91f9fb1176";

#[derive(Default)]
struct Catalog {
    entries: RefCell<Vec<Preamble>>,
    reads: Cell<usize>,
}

impl InputPreambleSelection for Catalog {
    fn resolve(&self, session: &ChatRegistryEntry) -> Vec<Preamble> {
        self.reads.set(self.reads.get() + 1);
        resolve_preamble_selection(
            &session.preamble_selection,
            &PreamblesSnapshot {
                restorable_preambles: Default::default(),
                revision: 1,
                preambles: self.entries.borrow().clone(),
            },
            &session.project_path,
            session.executor_id.as_deref(),
        )
        .eligible
    }

    fn assert_composition(
        &self,
        chat: &str,
        eligible: &[Preamble],
    ) -> ExecutionOperationResult<()> {
        Ok(assert_preamble_selection_composition(chat, eligible)?)
    }
}

fn preamble(id: &str, body: &str, enabled: bool) -> Preamble {
    Preamble {
        id: id.into(),
        built_in: false,
        definition: PreambleDefinition {
            text_error: None,
            script: None,
            enabled,
            title: body.into(),
            snippet_short_name: None,
            content: body.into(),
            scope: PreambleScope::Global,
            agent_ids: vec![],
            tag_filter: PreambleTagFilter {
                mode: PreambleTagMatchMode::Any,
                tags: vec![],
            },
        },
        created_at: AT.into(),
        updated_at: AT.into(),
    }
}

struct Fixture {
    _root: tempfile::TempDir,
    adapter: RegisteredInputTranscript,
    catalog: Rc<Catalog>,
    _pin: garcon_ledger::store::LedgerPin,
}

impl Fixture {
    async fn new() -> Self {
        let catalog = Rc::new(Catalog::default());
        let (_root, adapter, _, _pin) = fixture("queued", Some(catalog.clone())).await;
        Self {
            _root,
            adapter,
            catalog,
            _pin,
        }
    }

    fn catalog(&self, entries: Vec<Preamble>) {
        self.catalog.entries.replace(entries);
    }

    fn arm(&self, boundary: PendingPreambleBoundary, revision: u64, ids: &[&str]) {
        let epoch = match &boundary {
            PendingPreambleBoundary::NewChat { ownership_epoch }
            | PendingPreambleBoundary::Fork { ownership_epoch }
            | PendingPreambleBoundary::Continuation { ownership_epoch }
            | PendingPreambleBoundary::AgentSwitch { ownership_epoch }
            | PendingPreambleBoundary::SelectionChange {
                ownership_epoch, ..
            } => ownership_epoch.clone(),
        };
        self.adapter
            .chats
            .update_chat(
                CHAT,
                ChatRegistryPatch {
                    agent_ownership_epoch: Some(epoch),
                    pending_preamble_boundary: Some(Some(boundary)),
                    preamble_selection: Some(ChatPreambleSelection {
                        revision,
                        ordered_preamble_ids: ids.iter().map(|id| (*id).into()).collect(),
                    }),
                    ..Default::default()
                },
            )
            .unwrap();
    }

    fn pending(&self) -> Option<PendingPreambleBoundary> {
        self.adapter
            .chats
            .get_chat(CHAT)
            .unwrap()
            .pending_preamble_boundary
    }

    async fn admit(&self, id: &str, content: &str, queued: bool) -> ExecutionOperationResult<bool> {
        self.admit_with(id, content, queued, |_| {}).await
    }

    async fn admit_with(
        &self,
        id: &str,
        content: &str,
        queued: bool,
        update: impl FnOnce(&mut UserInputAdmissionOptions),
    ) -> ExecutionOperationResult<bool> {
        let (message, mut options) = input(id, content);
        update(&mut options);
        let identified = IdentifiedUserInput {
            client_request_id: id,
            options: &options,
        };
        let result = if queued {
            self.adapter.admit_queued_input(CHAT, message, identified)?
        } else {
            self.adapter.admit_input(CHAT, message, identified).await?
        };
        Ok(result.inserted)
    }

    fn prefix(&self, id: &str) -> String {
        self.adapter
            .service
            .take_prepared_input(CHAT, Some(id))
            .unwrap()
            .provider_prefix
            .clone()
    }

    fn rows(&self) -> Vec<LedgerRow> {
        self.adapter.store.current_rows(CHAT).unwrap()
    }

    fn boundaries(&self) -> Vec<Option<PendingPreambleBoundary>> {
        self.rows()
            .into_iter()
            .filter_map(|row| match row.data {
                LedgerRowData::UserInput { detail } => Some(detail.preamble_boundary),
                _ => None,
            })
            .collect()
    }
}

fn input(id: &str, content: &str) -> (UserMessage, UserInputAdmissionOptions) {
    (
        UserMessage {
            timestamp: AT.into(),
            content: content.into(),
            images: None,
            metadata: None,
            presentation: None,
        },
        UserInputAdmissionOptions {
            client_request_id: Some(id.into()),
            client_message_id: Some(id.into()),
            turn_id: Some(id.into()),
            command_type: Some(UserInputCommandType::AgentRun),
            script_profile: ScriptTurnProfile::Interactive,
            ..Default::default()
        },
    )
}

fn selection(revision: u64) -> PendingPreambleBoundary {
    PendingPreambleBoundary::SelectionChange {
        ownership_epoch: "epoch-a".into(),
        selection_revision: revision,
    }
}

#[tokio::test]
async fn human_steer_commits_rendered_preambles_while_unattended_steer_skips_selection() {
    use garcon_execution::event_bus::TurnEventMetadata;

    LocalSet::new()
        .run_until(async {
            let f = Fixture::new().await;
            f.catalog(vec![
                preamble(PREAMBLE, "first body", false),
                preamble(SECOND, "second body", false),
            ]);
            f.arm(selection(1), 1, &[PREAMBLE, SECOND]);
            f.adapter
                .registry
                .events()
                .track_turn(
                    CHAT,
                    &TurnEventMetadata {
                        turn_id: Some("active".into()),
                        ..Default::default()
                    },
                )
                .unwrap();
            assert!(
                f.admit_with("human", "human words", false, |options| {
                    options.command_type = Some(UserInputCommandType::Steer);
                })
                .await
                .unwrap()
            );
            assert!(f.pending().is_none());
            assert!(f.prefix("human").contains("first body\n\nsecond body"));
            assert_eq!(f.boundaries(), [Some(selection(1))]);
            f.arm(selection(2), 2, &[PREAMBLE, SECOND]);
            assert!(
                f.admit_with("automatic", "automatic words", false, |options| {
                    options.command_type = Some(UserInputCommandType::Steer);
                    options.script_profile = ScriptTurnProfile::Unattended;
                })
                .await
                .unwrap()
            );
            assert_eq!(f.pending(), Some(selection(2)));
            f.admit_with("answer", "answer", false, |options| {
                options.command_type = Some(UserInputCommandType::Steer);
                options.question_reply =
                    Some(garcon_contract::async_user_questions::AsyncQuestionReply {
                        question_id: "question".into(),
                        question: "Ready?".into(),
                        answer: "Yes".into(),
                        source: None,
                    });
            })
            .await
            .unwrap();
            assert_eq!(f.pending(), Some(selection(2)));
            assert_eq!(f.boundaries(), [Some(selection(1)), None, None]);
        })
        .await;
}

#[tokio::test]
async fn restoring_applies_a_consumed_addition_once_and_ignores_inputs_without_one() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::new().await;
            f.catalog(vec![
                preamble(PREAMBLE, "first body", false),
                preamble(SECOND, "second body", false),
            ]);
            f.arm(selection(1), 1, &[PREAMBLE, SECOND]);
            assert!(f.admit("steered", "steer words", false).await.unwrap());
            assert!(f.pending().is_none());
            f.adapter
                .restore_preamble_boundary(CHAT, "steered")
                .await
                .unwrap();
            assert_eq!(f.pending(), Some(selection(2)));
            assert!(f.admit("next", "next words", false).await.unwrap());
            assert!(f.pending().is_none());
            assert_eq!(f.boundaries(), [Some(selection(1)), Some(selection(2))]);
            assert!(f.prefix("next").contains("first body\n\nsecond body"));
            assert!(f.admit("plain", "plain words", false).await.unwrap());
            f.adapter
                .restore_preamble_boundary(CHAT, "plain")
                .await
                .unwrap();
            assert!(f.pending().is_none());
        })
        .await;
}

#[tokio::test]
async fn applies_the_saved_selection_order_skipping_missing_and_including_manual_only_entries() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::new().await;
            f.arm(boundary(), 1, &[MISSING, SECOND, PREAMBLE]);
            f.catalog(vec![
                preamble(PREAMBLE, "first body", true),
                preamble(SECOND, "second body", false),
            ]);
            assert!(f.admit("opening", "continue", false).await.unwrap());
            assert!(f.pending().is_none());
            assert_eq!(f.catalog.reads.get(), 1);
            let rows = f.rows();
            assert_eq!(
                rows.iter().map(|row| row.data.kind()).collect::<Vec<_>>(),
                ["notice", "user-input"]
            );
            let wire = json!(rows[0]);
            assert_eq!(
                wire["detail"]["preambles"],
                json!([
                    {"id":SECOND, "title":"second body"},
                    {"id":PREAMBLE, "title":"first body"}
                ])
            );
            assert!(f.prefix("opening").contains("second body\n\nfirst body"));
        })
        .await;
}

#[tokio::test]
async fn script_guidance_follows_the_admitted_turn_profile_and_preserves_text() {
    use ScriptTurnProfile::{EmitOnly, Interactive, Unattended};
    use garcon_base::reference_retention::ReferenceLease;
    use garcon_execution::preamble_selection::StoredPreambleSelection;
    use garcon_js::ManualClock;
    use garcon_stores::preambles::setup::initialize_preamble_store;

    LocalSet::new()
        .run_until(async {
            let mut f = Fixture::new().await;
            let clock = ManualClock::new(0);
            let store = initialize_preamble_store(f._root.path().to_str().unwrap(), &clock, None, Default::default())
                .await
                .unwrap();
            assert_eq!(store.revision(), 1);
            let catalog = store.snapshot();
            let marker = catalog.preambles.last().unwrap();
            let mut library = preamble(SECOND, "Synthetic library", false);
            library.definition.content.clear();
            library.definition.script = Some(r#"def example_role(body):
    return body

preamble(name="Synthetic library", groups={"default": {"guidance": "Role guidance", "exports": [example_role]}})
"#.parse().unwrap());
            for entry in [preamble(PREAMBLE, "Ordinary text", false), library] {
                store.create(entry, store.revision(), Rc::new(|_, _| Ok(ReferenceLease::new(|| {})))).await.unwrap();
            }
            let allow = Rc::new(Cell::new(true));
            f.adapter.preambles =
                Rc::new(StoredPreambleSelection::new(store).with_script_guidance({
                    let allow = allow.clone();
                    move |chat_id| {
                        assert_eq!(chat_id, CHAT);
                        allow.get().then(|| "return chat_id()".to_owned())
                    }
                }));
            f.arm(boundary(), 1, &[&marker.id]);
            assert!(f.admit("enabled", "Synthetic input", false).await.unwrap());
            assert!(f.prefix("enabled").contains("return chat_id()"));
            allow.set(false);
            f.arm(selection(2), 2, &[&marker.id]);
            assert!(f.admit("disabled", "Synthetic input", false).await.unwrap());
            assert!(f.prefix("disabled").is_empty());

            allow.set(true);
            for (index, (name, profile, managed, expected)) in [
                ("manual-workflow", Interactive, true, true),
                ("automatic-workflow", Unattended, true, false),
                ("unattended", Unattended, false, true),
                ("emit-only", EmitOnly, false, false),
            ]
            .into_iter()
            .enumerate()
            {
                let revision = 3 + index as u64;
                f.arm(selection(revision), revision, &[PREAMBLE, &marker.id, SECOND]);
                assert!(
                    f.admit_with(name, "Synthetic input", false, |options| {
                        options.script_profile = profile;
                        options.managed_script_origin = managed;
                    })
                    .await
                    .unwrap()
                );
                let prefix = f.prefix(name);
                assert!(prefix.contains("Ordinary text"), "{name}");
                for text in ["return chat_id()", "Role guidance", "example_role(body)"] {
                    assert_eq!(prefix.contains(text), expected, "{name}: {text}");
                }
            }
            f.arm(selection(7), 7, &[]);
            assert!(
                f.admit("not-selected", "Synthetic input", true)
                    .await
                    .unwrap()
            );
            assert!(f.prefix("not-selected").is_empty());
            f.arm(selection(8), 8, &[&marker.id]);
            assert!(
                f.admit("selected-again", "Synthetic input", false)
                    .await
                    .unwrap()
            );
            assert!(f.prefix("selected-again").contains("return chat_id()"));
            assert_eq!(
                f.adapter
                    .chats
                    .get_chat(CHAT)
                    .unwrap()
                    .preamble_selection
                    .ordered_preamble_ids,
                std::slice::from_ref(&marker.id),
            );
        })
        .await;
}

#[tokio::test]
async fn consumes_a_zero_match_boundary_and_does_not_apply_later_catalog_changes() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::new().await;
            f.arm(boundary(), 1, &[PREAMBLE]);
            assert!(f.admit("first", "/help", false).await.unwrap());
            f.catalog(vec![preamble(PREAMBLE, "later", true)]);
            assert!(f.admit("second", "continue", false).await.unwrap());
            assert_eq!(f.boundaries(), [Some(boundary()), None]);
            assert_eq!(f.rows().len(), 2);
            assert!(f.pending().is_none());
            assert_eq!(f.catalog.reads.get(), 1);
        })
        .await;
}

#[tokio::test]
async fn older_proofs_cannot_consume_newer_ownership_epochs_or_selection_revisions() {
    LocalSet::new()
        .run_until(async {
            for (old, fresh) in [
                (
                    PendingPreambleBoundary::AgentSwitch {
                        ownership_epoch: "epoch-old".into(),
                    },
                    PendingPreambleBoundary::AgentSwitch {
                        ownership_epoch: "epoch-a".into(),
                    },
                ),
                (selection(1), selection(2)),
            ] {
                let f = Fixture::new().await;
                f.arm(old.clone(), 1, &[PREAMBLE]);
                f.catalog(vec![
                    preamble(PREAMBLE, "first body", true),
                    preamble(SECOND, "second body", true),
                ]);
                assert!(f.admit("earlier", "hello", true).await.unwrap());
                assert!(f.pending().is_none());
                f.arm(fresh.clone(), 2, &[PREAMBLE, SECOND]);
                assert!(f.admit("later", "continue", true).await.unwrap());
                assert!(f.pending().is_none());
                assert_eq!(f.boundaries(), [Some(old), Some(fresh)]);
                assert!(f.prefix("later").contains("first body\n\nsecond body"));
                assert_eq!(
                    f.rows()
                        .iter()
                        .filter(|row| row.data.kind() == "notice")
                        .count(),
                    2
                );
            }
        })
        .await;
}

#[tokio::test]
async fn returns_the_original_committed_input_for_a_same_id_retry_without_resolving_newer_catalog_state()
 {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::new().await;
            f.arm(selection(1), 1, &[PREAMBLE]);
            f.catalog(vec![preamble(PREAMBLE, "first body", true)]);
            assert!(f.admit("opening", "continue", false).await.unwrap());
            f.arm(selection(1), 1, &[PREAMBLE]);
            f.catalog(vec![preamble(
                PREAMBLE,
                PREAMBLE_FILE_CONTEXT_SEPARATOR,
                true,
            )]);
            assert!(!f.admit("opening", "continue", false).await.unwrap());
            assert_eq!(f.catalog.reads.get(), 1);
            assert!(f.pending().is_none());
            assert_eq!(f.rows().len(), 2);
            assert!(f.prefix("opening").contains("first body"));
            f.arm(selection(1), 1, &[PREAMBLE]);
            assert!(f.admit("next", "continue", false).await.unwrap());
            assert_eq!(f.catalog.reads.get(), 1);
            assert_eq!(f.boundaries(), [Some(selection(1)), None]);
        })
        .await;
}

#[tokio::test]
async fn returns_a_slash_leading_duplicate_before_gating_a_newly_armed_boundary() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::new().await;
            assert!(f.admit("slash", "/provider-command", false).await.unwrap());
            f.arm(selection(1), 1, &[PREAMBLE]);
            f.catalog(vec![preamble(PREAMBLE, "newly selected", false)]);
            assert!(!f.admit("slash", "/provider-command", false).await.unwrap());
            assert_eq!(f.pending(), Some(selection(1)));
            assert_eq!(f.catalog.reads.get(), 0);
            assert_eq!(f.rows().len(), 1);
        })
        .await;
}

#[tokio::test]
async fn rejects_queued_and_direct_provider_slash_commands_until_matching_preambles_are_sent() {
    LocalSet::new()
        .run_until(async {
            for queued in [false, true] {
                for boundary in [boundary(), selection(1)] {
                    let f = Fixture::new().await;
                    f.arm(boundary.clone(), 1, &[PREAMBLE]);
                    f.catalog(vec![preamble(PREAMBLE, "manual-only", false)]);
                    let error = f
                        .admit("blocked", " \t/provider-command", queued)
                        .await
                        .unwrap_err();
                    assert_eq!(
                        as_domain_error(error.as_ref()).unwrap().code,
                        ErrorCode::PREAMBLE_SLASH_COMMAND_BLOCKED
                    );
                    assert_eq!(f.pending(), Some(boundary));
                    assert!(f.rows().is_empty());
                    assert!(f.admit("normal", "continue", queued).await.unwrap());
                    assert!(f.prefix("normal").contains("manual-only"));
                    assert!(f.pending().is_none());
                    assert!(f.admit("slash", "/provider-command", queued).await.unwrap());
                    assert_eq!(f.rows().len(), 3);
                    assert_eq!(f.prefix("slash"), "");
                }
            }
        })
        .await;
}

#[tokio::test]
async fn rejects_an_unsafe_selected_order_before_the_ledger_commits() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::new().await;
            f.arm(boundary(), 1, &[PREAMBLE]);
            f.catalog(vec![preamble(
                PREAMBLE,
                PREAMBLE_FILE_CONTEXT_SEPARATOR,
                true,
            )]);
            let error = f.admit("unsafe", "continue", false).await.unwrap_err();
            assert_eq!(
                as_domain_error(error.as_ref()).unwrap().code,
                ErrorCode::PREAMBLE_SELECTION_COMPOSITION_INVALID
            );
            assert_eq!(f.pending(), Some(boundary()));
            assert!(f.rows().is_empty());
        })
        .await;
}

#[tokio::test]
async fn checks_input_identity_without_executor_inventory() {
    LocalSet::new()
        .run_until(async {
            let (_root, mut adapter, _, _pin) = fixture("literal", None).await;
            let (message, options) = input("accepted", "finished input");
            assert!(
                adapter
                    .admit_queued_input(
                        CHAT,
                        message.clone(),
                        IdentifiedUserInput {
                            client_request_id: "accepted",
                            options: &options,
                        }
                    )
                    .unwrap()
                    .inserted
            );
            let lookups = Rc::new(RefCell::new(Vec::<Value>::new()));
            adapter.directory = Rc::new(AgentDirectory::new(Rc::new(SourceDirectory {
                integration: None,
                effects: lookups.clone(),
            })));
            assert!(
                adapter
                    .has_matching_input(CHAT, &message, &options)
                    .await
                    .unwrap()
            );
            let (_, unknown) = input("missing", &message.content);
            assert!(
                !adapter
                    .has_matching_input(CHAT, &message, &unknown)
                    .await
                    .unwrap()
            );
            let (changed, _) = input("accepted", "changed input");
            assert!(
                adapter
                    .has_matching_input(CHAT, &changed, &options)
                    .await
                    .is_err()
            );
            assert!(lookups.borrow().is_empty());
        })
        .await;
}

#[tokio::test]
async fn assigns_literal_input_format_from_the_effective_selection_not_caller_metadata() {
    LocalSet::new()
        .run_until(async {
            for (model, format) in [
                ("notes", InputFormat::Plain),
                ("notes-markdown", InputFormat::Markdown),
                ("sh", InputFormat::Plain),
            ] {
                let (_root, adapter, _, _pin) = fixture("literal", None).await;
                let (mut message, mut options) = input("accepted", "literal input");
                options.model = Some(model.into());
                message.metadata.get_or_insert_default().content_format =
                    Some(if format == InputFormat::Plain {
                        InputFormat::Markdown
                    } else {
                        InputFormat::Plain
                    });
                assert!(
                    adapter
                        .admit_queued_input(
                            CHAT,
                            message,
                            IdentifiedUserInput {
                                client_request_id: "accepted",
                                options: &options,
                            }
                        )
                        .unwrap()
                        .inserted
                );
                let rows = adapter.store.current_rows(CHAT).unwrap();
                assert_eq!(rows.len(), 1);
                let LedgerRowData::UserInput { detail } = &rows[0].data else {
                    panic!("the literal input was not committed");
                };
                let metadata = detail.message.metadata.as_ref().unwrap();
                assert_eq!(metadata.content_mode, Some(ChatContentMode::Literal));
                assert_eq!(metadata.content_format, Some(format));
            }
        })
        .await;
}

struct AuthDirectory(Rc<AgentIntegration>);

impl ExecutionIntegrationDirectory for AuthDirectory {
    fn require_integration(
        &self,
        _: &garcon_contract::executors::AgentExecutionTarget,
    ) -> ExecutionOperationResult<Rc<AgentIntegration>> {
        panic!("auth status is derived from the selected executor's inventory")
    }

    fn known_integration(
        &self,
        _: &garcon_contract::executors::AgentExecutionTarget,
    ) -> Option<Rc<AgentIntegration>> {
        None
    }

    fn integrations_for(
        &self,
        target: &str,
    ) -> ExecutionOperationResult<Vec<Rc<AgentIntegration>>> {
        self.is_ready(target)
            .then(|| vec![self.0.clone()])
            .ok_or_else(|| {
                garcon_interface::domain_error::DomainError::new(
                    ErrorCode::EXECUTOR_UNAVAILABLE,
                    "Executor is unavailable",
                    503,
                    true,
                )
                .into()
            })
    }

    fn is_ready(&self, target: &str) -> bool {
        target == "local"
    }
}

#[tokio::test]
async fn individual_and_catalog_auth_share_the_no_auth_status_and_preserve_readiness_detail() {
    use garcon_stores::api_providers::{
        access::ApiProviderAccess, assignments::ApiProviderAssignmentStore,
        endpoint_resolver::ApiProviderEndpointResolver, store::ApiProviderStore,
    };
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let path = root.path().to_str().unwrap();
            ApiProviderAssignmentStore::initialize_fresh_workspace(root.path())
                .await
                .unwrap();
            let endpoints = Rc::new(ApiProviderEndpointResolver::new(
                ApiProviderAccess::new(
                    ApiProviderStore::open(path, Rc::new(garcon_js::SystemClock))
                        .await
                        .unwrap(),
                    ApiProviderAssignmentStore::open(path).await.unwrap(),
                    Rc::new(|id| id == "local"),
                ),
                Rc::new(|_, _| Ok(vec![])),
            ));
            let directory = Rc::new(AgentDirectory::new(Rc::new(AuthDirectory(
                fixture_integration(None, None),
            ))));
            let service = AgentGenerationSource {
                directory: directory.clone(),
                catalog: Rc::new(AgentCatalogService::new(directory, endpoints)),
            };
            let mut states = service.auth_status_map(None).await.unwrap();
            let individual = service.auth_status("test", None).await.unwrap().unwrap();
            assert_eq!(states["test"], individual);
            assert_eq!(individual.source, AgentAuthSource::None);
            assert_eq!(individual.label, "Test");
            assert!(!individual.authenticated && !individual.can_reauth);
            states["test"].detail = Some("Install the provider CLI.".into());
            let ready = service.readiness_map(&states, None).await.unwrap();
            assert!(!ready["test"].ready);
            assert_eq!(ready["test"].reason, "Install the provider CLI.");
            assert!(
                service
                    .auth_status("unknown", None)
                    .await
                    .unwrap()
                    .is_none()
            );
            let error = service
                .auth_status("unknown", Some("22222222-2222-4222-8222-222222222222"))
                .await
                .unwrap_err();
            assert_eq!(
                as_domain_error(error.as_ref()).unwrap().code,
                ErrorCode::EXECUTOR_UNAVAILABLE
            );
        })
        .await;
}

struct RevokingAdoption {
    inner: Rc<dyn TranscriptViewAdoption>,
    authorized: Rc<Cell<bool>>,
}

impl TranscriptViewAdoption for RevokingAdoption {
    fn ensure<'a>(
        &'a self,
        key: &'a garcon_ledger::store::LedgerKey,
        signal: Option<TranscriptReadSignal<'a>>,
    ) -> LocalBoxFuture<'a, ExecutorResult<TranscriptView>> {
        Box::pin(async move {
            let view = self.inner.ensure(key, signal).await?;
            tokio::task::yield_now().await;
            assert!(self.authorized.replace(false));
            Ok(view)
        })
    }
}

#[tokio::test]
async fn script_revocation_during_adoption_preserves_input_and_preamble_state() {
    use garcon_base::keyed_lock::LockAborted;
    use garcon_execution::{control_state::ScriptControlCheck, event_bus::TurnEventMetadata};

    LocalSet::new()
        .run_until(async {
            for command in [
                UserInputCommandType::ChatStart,
                UserInputCommandType::AgentRun,
                UserInputCommandType::Steer,
            ] {
                let mut f = Fixture::new().await;
                f.arm(boundary(), 1, &[PREAMBLE]);
                f.catalog(vec![preamble(PREAMBLE, "selected body", false)]);
                if command == UserInputCommandType::Steer {
                    f.adapter
                        .registry
                        .events()
                        .track_turn(
                            CHAT,
                            &TurnEventMetadata {
                                turn_id: Some(ID.into()),
                                ..Default::default()
                            },
                        )
                        .unwrap();
                }
                let authorized = Rc::new(Cell::new(true));
                let adoption = f.adapter.adoption.clone();
                f.adapter.adoption = Rc::new(RevokingAdoption {
                    inner: adoption.clone(),
                    authorized: authorized.clone(),
                });
                let guard = ScriptControlCheck::new(move || authorized.get());
                assert!(guard.is_current());
                let error = f
                    .admit_with(ID, "continue", false, |options| {
                        options.command_type = Some(command);
                        options.script_profile = if command == UserInputCommandType::Steer {
                            ScriptTurnProfile::Unattended
                        } else {
                            ScriptTurnProfile::Interactive
                        };
                        options.script_control_guard = Some(guard.clone());
                    })
                    .await
                    .unwrap_err();
                assert!(!guard.is_current());
                assert!(error.is::<LockAborted>(), "{command:?}: {error}");
                assert!(f.rows().is_empty());
                assert!(
                    f.adapter
                        .service
                        .take_prepared_input(CHAT, Some(ID))
                        .is_none()
                );
                assert!(
                    !f.adapter
                        .service
                        .has_preamble_boundary_proof(CHAT, &boundary())
                        .unwrap()
                );
                assert_eq!(f.pending(), Some(boundary()));

                f.adapter.adoption = adoption;
                assert!(
                    f.admit_with(ID, "continue", false, |options| {
                        options.command_type = Some(command);
                        options.script_profile = if command == UserInputCommandType::Steer {
                            ScriptTurnProfile::Unattended
                        } else {
                            ScriptTurnProfile::Interactive
                        };
                        options.script_control_guard = Some(ScriptControlCheck::new(|| true));
                    })
                    .await
                    .unwrap()
                );
                if command == UserInputCommandType::Steer {
                    assert_eq!(f.boundaries(), [None]);
                    assert_eq!(f.pending(), Some(boundary()));
                } else {
                    assert_eq!(f.boundaries(), [Some(boundary())]);
                    assert!(f.pending().is_none());
                    assert!(f.prefix(ID).contains("selected body"));
                }
            }
        })
        .await;
}
