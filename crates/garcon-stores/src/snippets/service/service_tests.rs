use std::{
    cell::{Cell, RefCell},
    path::Path,
};

use garcon_base::reference_retention::{ReferenceLease, RetainReferences};
use garcon_contract::preambles::{PreambleErrorCode, normalize_preamble};
use garcon_js::{OptionalNullable, clock::ManualClock};
use serde_json::json;
use tokio::task::LocalSet;

use crate::preambles::{
    errors::PreambleDomainError,
    project_path_service::{ProjectInspectOptions, ProjectInspector},
    service::PreambleService,
};

use super::*;

const CHAT: &str = "1787471053739199";
const DRAFT: &str = "1787471053739200";
const MISSING: &str = "1787471053739201";
const REMOTE: &str = "11111111-1111-4111-8111-111111111111";
const PREAMBLE: &str = "00000000-0000-4000-8000-000000000001";
const AT: &str = "2026-01-01T00:00:00.000Z";

#[derive(Default)]
struct Observed {
    events: RefCell<Vec<(SnippetsInvalidationReason, u64)>>,
    chats: RefCell<Vec<String>>,
    inspections: RefCell<Vec<(String, Option<ExecutorId>)>>,
    exact_path: Cell<bool>,
    switch_executor: Cell<bool>,
    inspect_time: Cell<Option<i64>>,
}

pub(in crate::snippets) struct Fixture {
    pub service: Rc<SnippetService>,
    pub preambles: Rc<PreambleService>,
    clock: Rc<ManualClock>,
    observed: Rc<Observed>,
    chat_path: Rc<RefCell<String>>,
}

struct PreambleInspector;

#[async_trait::async_trait(?Send)]
impl ProjectInspector for PreambleInspector {
    async fn inspect(
        &self,
        project_path: String,
        _: OptionalNullable<ExecutorId>,
        _: Option<ProjectInspectOptions>,
    ) -> Result<ProjectResolution, Box<dyn std::error::Error>> {
        Ok(ProjectResolution::Available {
            effective_project_key: project_path,
        })
    }
}

fn retain() -> RetainReferences {
    Rc::new(|_, _| Ok(ReferenceLease::new(|| {})))
}

impl Fixture {
    pub(in crate::snippets) async fn new(root: &Path, store: Rc<SnippetStore>) -> Self {
        let preambles = PreambleStore::open(root.to_str().unwrap()).await.unwrap();
        let short_names = Rc::new(SnippetShortNameCoordinator::new(
            store.clone(),
            preambles.clone(),
        ));
        let clock = Rc::new(ManualClock::new(1_767_225_600_000));
        let observed = Rc::new(Observed::default());
        let chat_path = Rc::new(RefCell::new("/registered/repo".to_owned()));
        let chat_executor = Rc::new(RefCell::new(None));
        let service = Rc::new(SnippetService {
            store,
            preambles: preambles.clone(),
            short_names: short_names.clone(),
            clock: clock.clone(),
            new_id: Rc::new({
                let next = Cell::new(0);
                move || {
                    let index = next.get();
                    next.set(index + 1);
                    format!("snippet-{index}")
                }
            }),
            get_chat: Rc::new({
                let (observed, chat_path, chat_executor) =
                    (observed.clone(), chat_path.clone(), chat_executor.clone());
                move |chat| {
                    observed.chats.borrow_mut().push(chat.into());
                    (chat == CHAT).then(|| SnippetChat {
                        project_path: chat_path.borrow().clone(),
                        executor_id: chat_executor.borrow().clone(),
                    })
                }
            }),
            inspect_project: Rc::new({
                let (clock, observed) = (clock.clone(), observed.clone());
                move |path, executor| {
                    let (clock, observed, chat_executor) =
                        (clock.clone(), observed.clone(), chat_executor.clone());
                    Box::pin(async move {
                        observed
                            .inspections
                            .borrow_mut()
                            .push((path.clone(), executor));
                        if let Some(instant) = observed.inspect_time.get() {
                            clock.set(instant);
                        }
                        if observed.switch_executor.get() {
                            chat_executor.replace(Some(REMOTE.to_owned()));
                        }
                        Ok(ProjectResolution::Available {
                            effective_project_key: if observed.exact_path.get() {
                                path
                            } else {
                                format!("/canonical{path}")
                            },
                        })
                    })
                }
            }),
            on_invalidated: Rc::new({
                let path = root.join("snippets.json");
                let observed = observed.clone();
                move |reason| {
                    let disk: Value =
                        garcon_js::json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
                    observed
                        .events
                        .borrow_mut()
                        .push((reason, disk["revision"].as_u64().unwrap()));
                }
            }),
        });
        let preambles = Rc::new(PreambleService {
            store: preambles,
            inspect_project: Rc::new(PreambleInspector),
            short_names,
            retain: retain(),
            clock: clock.clone(),
            new_id: Rc::new(|| PREAMBLE.into()),
            on_invalidated: Rc::new(|_| {}),
        });
        Self {
            service,
            preambles,
            clock,
            observed,
            chat_path,
        }
    }

    pub(in crate::snippets) fn events(&self) -> Vec<(SnippetsInvalidationReason, u64)> {
        self.observed.events.borrow().clone()
    }

    async fn create(&self, name: &str, template: &str, default: &str) -> Snippet {
        self.service
            .create(
                self.service.snapshot().revision,
                &definition(name, template, default),
            )
            .await
            .unwrap()
            .snippets
            .into_iter()
            .find(|snippet| snippet.definition.short_name == name)
            .unwrap()
    }

    async fn add_preamble(&self, name: &str, content: &str) {
        let preamble = normalize_preamble(&json!({
            "id":PREAMBLE,"enabled":false,"title":"Manual context","snippetShortName":name,
            "content":content,"scope":{"type":"project-paths","rules":[{"projectPath":"/different/project","includeNested":false}]},
            "agentIds":["codex"], "tagFilter":{"mode":"all","tags":["manual"]}, "createdAt":AT,"updatedAt":AT,
        })).unwrap();
        self.preambles
            .store
            .create(preamble, 0, retain())
            .await
            .unwrap();
    }

    async fn expand(
        &self,
        name: &str,
        arguments: Value,
        context: Value,
    ) -> Result<ExpandSnippetResponse> {
        self.service
            .expand(&json!({"shortName":name,"arguments":arguments,"context":context}))
            .await
    }
}

async fn with_fixture(check: impl AsyncFnOnce(&Fixture)) {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let store = SnippetStore::open(root.path().to_str().unwrap())
                .await
                .unwrap();
            let fixture = Fixture::new(root.path(), store).await;
            check(&fixture).await;
            fixture.service.short_names.drain().await;
        })
        .await;
}

pub(in crate::snippets) fn definition(name: &str, template: &str, default: &str) -> Value {
    json!({"shortName":name,"template":template,"defaultArguments":default})
}

pub(in crate::snippets) fn preamble_definition(name: &str) -> Value {
    json!({"enabled":true,"title":"Context","snippetShortName":name,"content":"Context","scope":{"type":"global"}})
}

pub(in crate::snippets) fn assert_snippet_error(
    error: impl Into<Box<dyn std::error::Error>>,
    code: SnippetErrorCode,
    status: u16,
) {
    let error: Box<dyn std::error::Error> = error.into();
    let error = error
        .downcast_ref::<SnippetDomainError>()
        .unwrap_or_else(|| panic!("expected snippet error, got {error}"));
    assert_eq!((error.code, error.status), (code, status));
}

pub(in crate::snippets) fn assert_preamble_conflict(error: impl Into<Box<dyn std::error::Error>>) {
    let error: Box<dyn std::error::Error> = error.into();
    let error = error
        .downcast_ref::<PreambleDomainError>()
        .unwrap_or_else(|| panic!("expected preamble error, got {error}"));
    assert_eq!(
        (error.code, error.status),
        (PreambleErrorCode::SNIPPET_NAME_CONFLICT, 409)
    );
}

fn default_arguments() -> Value {
    json!({"type":"default"})
}

fn explicit(value: &str) -> Value {
    json!({"type":"value","value":value})
}

fn registered(chat_id: &str) -> Value {
    json!({"type":"chat","chatId":chat_id})
}

fn prospective(path: &str) -> Value {
    json!({"type":"new-chat","chatId":DRAFT,"projectPath":path})
}

fn scheduled(target: Value) -> Value {
    json!({"type":"scheduled-prompt","target":target})
}

#[tokio::test]
async fn returns_a_typed_validation_failure_for_ambiguous_replacement_boundaries() {
    with_fixture(async |f| {
        f.create("review", "{{arguments}}{{current_date}}", "report\\")
            .await;
        let error = f
            .expand(
                "review",
                default_arguments(),
                scheduled(json!({"type":"new-chat","projectPath":"/repo"})),
            )
            .await
            .unwrap_err();
        assert_snippet_error(error, SnippetErrorCode::VALIDATION_FAILED, 422);
    })
    .await;
}

#[tokio::test]
async fn resolves_local_and_remote_paths_without_creating_a_prospective_chat() {
    with_fixture(async |f| {
        f.create(
            "review",
            "Review {{arguments}} in {{project_path}} for {{chat_id}}",
            "API",
        )
        .await;
        for executor in ["local", REMOTE] {
            let target = json!({"type":"new-chat","projectPath":"/repo","executorId":executor});
            let result = f
                .expand("review", default_arguments(), scheduled(target))
                .await
                .unwrap();
            assert_eq!(result.context_executor_id, executor);
            assert_eq!(
                result.expanded_text,
                "Review API in /canonical/repo for {{chat_id}}"
            );
        }
        assert!(f.observed.chats.borrow().is_empty());
        assert_eq!(
            *f.observed.inspections.borrow(),
            [
                ("/repo".into(), None),
                ("/repo".into(), Some(REMOTE.into()))
            ]
        );
    })
    .await;
}

#[tokio::test]
async fn resolves_the_existing_chat_authoritatively_and_rejects_a_missing_chat() {
    with_fixture(async |f| {
        f.create("review", "{{project_path}} {{chat_id}}", "").await;
        let result = f
            .expand("review", default_arguments(), scheduled(registered(CHAT)))
            .await
            .unwrap();
        assert_eq!(
            result.expanded_text,
            "/canonical/registered/repo {{chat_id}}"
        );
        let error = f
            .expand(
                "review",
                default_arguments(),
                scheduled(registered(MISSING)),
            )
            .await
            .unwrap_err();
        assert_snippet_error(error, SnippetErrorCode::CHAT_NOT_FOUND, 404);
    })
    .await;
}

#[tokio::test]
async fn captures_dates_after_resolving_the_executor_owned_project_path() {
    with_fixture(async |f| {
        f.clock.set(1_893_542_340_000);
        f.observed.inspect_time.set(Some(1_893_544_200_000));
        f.observed.exact_path.set(true);
        f.create(
            "today",
            r"{{project_path}} / {{current_date}} / \{{current_date_local}}",
            "",
        )
        .await;
        let output = f
            .expand("today", default_arguments(), prospective("/draft/repo"))
            .await
            .unwrap();
        assert_eq!(
            output.expanded_text,
            "/draft/repo / 2030-01-02 / {{current_date_local}}"
        );
    })
    .await;
}

#[tokio::test]
async fn skips_project_path_resolution_unless_the_snippet_uses_an_active_project_path_token() {
    with_fixture(async |f| {
        for (name, template, arguments) in [
            ("static", "Static text", ""),
            ("args", "Review {{arguments}}", "changes"),
            ("date", "Date {{current_date}}", ""),
            ("escaped", r"Literal \{{project_path}}", ""),
        ] {
            f.create(name, template, arguments).await;
            for context in [registered(CHAT), prospective("/draft/repo")] {
                f.expand(name, default_arguments(), context).await.unwrap();
            }
        }
        f.add_preamble(
            "preamble_path",
            "Preamble {{project_path}} on {{current_date}}",
        )
        .await;
        let preamble = f
            .expand("preamble_path", default_arguments(), registered(CHAT))
            .await
            .unwrap();
        assert_eq!(
            preamble.expanded_text,
            "Preamble {{project_path}} on 2026-01-01"
        );
        assert!(f.observed.inspections.borrow().is_empty());
        let error = f
            .expand("static", default_arguments(), registered(MISSING))
            .await
            .unwrap_err();
        assert_snippet_error(error, SnippetErrorCode::CHAT_NOT_FOUND, 404);
        f.create("with_path", "Path {{project_path}}", "").await;
        let path = f
            .expand("with_path", default_arguments(), registered(CHAT))
            .await
            .unwrap();
        assert_eq!(path.expanded_text, "Path /canonical/registered/repo");
        assert_eq!(f.observed.inspections.borrow().len(), 1);
    })
    .await;
}

#[tokio::test]
async fn preserves_exact_paths_through_inspection_expansion_and_registered_chat_context_fencing() {
    with_fixture(async |f| {
        f.observed.exact_path.set(true);
        let path = "/project ";
        f.chat_path.replace(path.into());
        f.create("review", "{{project_path}}", "").await;
        for context in [prospective(path), registered(CHAT)] {
            let output = f
                .expand("review", default_arguments(), context)
                .await
                .unwrap();
            assert_eq!(output.context_project_path, path);
            assert_eq!(output.expanded_text, path);
        }
        let error = f
            .service
            .resolve_project_path(&SnippetChat {
                project_path: "   ".into(),
                executor_id: None,
            })
            .await
            .unwrap_err();
        assert_snippet_error(error, SnippetErrorCode::PROJECT_PATH_REQUIRED, 400);
        assert_eq!(
            *f.observed.inspections.borrow(),
            [(path.into(), None), (path.into(), Some("local".into()))]
        );
    })
    .await;
}

#[tokio::test]
async fn fences_expansion_across_a_same_path_executor_handoff() {
    with_fixture(async |f| {
        f.observed.switch_executor.set(true);
        f.create("review", "{{project_path}}", "").await;
        let error = f
            .expand("review", default_arguments(), registered(CHAT))
            .await
            .unwrap_err();
        assert_snippet_error(error, SnippetErrorCode::CONTEXT_CHANGED, 409);
        assert_eq!(*f.observed.chats.borrow(), [CHAT, CHAT]);
    })
    .await;
}

#[tokio::test]
async fn creates_updates_and_removes_with_post_write_invalidations() {
    with_fixture(async |f| {
        let snippet = f.create("review", "Review {{arguments}}", "changes").await;
        f.service
            .update(
                1,
                &snippet.id,
                &definition("review", "Updated {{arguments}}", "staged changes"),
            )
            .await
            .unwrap();
        f.service.remove(2, &snippet.id).await.unwrap();
        use SnippetsInvalidationReason::{Created, Removed, Updated};
        assert_eq!(f.events(), [(Created, 1), (Updated, 2), (Removed, 3)]);
    })
    .await;
}

#[tokio::test]
async fn expands_registered_and_prospective_chat_contexts_without_emitting_invalidations() {
    with_fixture(async |f| {
        let snippet = f
            .create(
                "review",
                "Review {{arguments}} in {{project_path}}",
                "changes",
            )
            .await;
        f.observed.events.borrow_mut().clear();
        let output = f
            .expand(
                "review",
                explicit("contracts"),
                json!({"type":"chat","chatId":CHAT,"projectPath":"/ignored"}),
            )
            .await
            .unwrap();
        assert_eq!(output.source, SnippetExpansionSource::Snippet);
        assert_eq!(output.source_id, snippet.id);
        assert_eq!(output.source_updated_at, AT);
        assert_eq!(output.context_project_path, "/registered/repo");
        assert_eq!(
            output.expanded_text,
            "Review contracts in /canonical/registered/repo"
        );
        let output = f
            .expand("review", explicit("routes"), prospective("/draft/repo"))
            .await
            .unwrap();
        assert_eq!(output.context_project_path, "/draft/repo");
        assert_eq!(
            output.expanded_text,
            "Review routes in /canonical/draft/repo"
        );
        assert_eq!(*f.observed.chats.borrow(), [CHAT, CHAT]);
        assert!(f.events().is_empty());
    })
    .await;
}

#[tokio::test]
async fn expands_named_preambles_with_preamble_token_semantics_regardless_of_automatic_eligibility()
{
    with_fixture(async |f| {
        let template = r"Chat {{chat_id}} / {{arguments}} / {{project_path}} / \{{chat_id}} / {{current_date}} / \{{current_date_local}}";
        f.add_preamble("context", template).await;
        let result = f.expand("context", explicit("ignored"), prospective("/draft/repo")).await.unwrap();
        assert_eq!(serde_json::to_value(result).unwrap(), json!({
            "success":true,"source":"preamble","sourceId":PREAMBLE,"sourceUpdatedAt":AT,"shortName":"context",
            "contextProjectPath":"/draft/repo","contextExecutorId":"local",
            "expandedText":format!("Chat {DRAFT} / {{{{arguments}}}} / {{{{project_path}}}} / {{{{chat_id}}}} / 2026-01-01 / {{{{current_date_local}}}}"),
        }));
        let result = f.expand("context", default_arguments(), scheduled(json!({"type":"new-chat","projectPath":"/draft/repo"}))).await.unwrap();
        assert_eq!(result.expanded_text, template);
    }).await;
}

#[tokio::test]
async fn serializes_cross_catalog_names_and_releases_them_on_clear_or_remove() {
    for snippet_first in [true, false] {
        with_fixture(async |f| {
            let snippet = definition("shared", "Snippet", "");
            let preamble = preamble_definition("shared");
            let create_snippet = f.service.create(0, &snippet);
            let create_preamble = f.preambles.create(0, &preamble);
            let (snippet_result, preamble_result) = if snippet_first {
                tokio::join!(biased; create_snippet, create_preamble)
            } else {
                let (preamble, snippet) = tokio::join!(biased; create_preamble, create_snippet);
                (snippet, preamble)
            };
            if let (Ok(snapshot), Err(error)) = (&snippet_result, preamble_result.as_ref()) {
                let crate::error::StoreError::Preamble(error) = error else {
                    panic!("expected a preamble conflict, got {error}");
                };
                assert_eq!(error.code, PreambleErrorCode::SNIPPET_NAME_CONFLICT);
                f.service.remove(1, &snapshot.snippets[0].id).await.unwrap();
                let restored = f.preambles.create(0, &preamble).await.unwrap();
                assert_eq!(
                    restored.preambles[0]
                        .definition
                        .snippet_short_name
                        .as_deref(),
                    Some("shared")
                );
            } else {
                assert_snippet_error(
                    snippet_result.unwrap_err(),
                    SnippetErrorCode::NAME_CONFLICT,
                    409,
                );
                let saved = preamble_result.unwrap();
                let mut cleared = preamble;
                cleared.as_object_mut().unwrap().remove("snippetShortName");
                let restored = f
                    .preambles
                    .update(1, &json!(saved.preambles[0].id), &cleared)
                    .await
                    .unwrap();
                assert!(
                    restored.preambles[0]
                        .definition
                        .snippet_short_name
                        .is_none()
                );
                assert_eq!(
                    f.service.create(0, &snippet).await.unwrap().snippets[0]
                        .definition
                        .short_name,
                    "shared"
                );
            }
        })
        .await;
    }
}

#[tokio::test]
async fn uses_the_saved_default_only_for_omitted_arguments() {
    with_fixture(async |f| {
        f.create(
            "review",
            "{{arguments}} / {{arguments}} / {{project_path}}",
            "{{project_path}} changes",
        )
        .await;
        for (arguments, output) in [
            (
                default_arguments(),
                "{{project_path}} changes / {{project_path}} changes / /canonical/draft/repo",
            ),
            (explicit(""), " /  / /canonical/draft/repo"),
            (explicit("  "), "   /    / /canonical/draft/repo"),
        ] {
            let result = f
                .expand("review", arguments, prospective("/draft/repo"))
                .await
                .unwrap();
            assert_eq!(result.expanded_text, output);
        }
    })
    .await;
}

#[tokio::test]
async fn rejects_unusable_defaults_and_maps_oversized_default_expansion_errors() {
    with_fixture(async |f| {
        let error = f
            .service
            .create(0, &definition("invalid", "No arguments token", "unused"))
            .await
            .unwrap_err();
        assert_snippet_error(error, SnippetErrorCode::VALIDATION_FAILED, 400);
        f.create(
            "large",
            "{{arguments}}{{arguments}}{{arguments}}",
            &"x".repeat(32_000),
        )
        .await;
        let error = f
            .expand("large", default_arguments(), prospective("/draft/repo"))
            .await
            .unwrap_err();
        assert_snippet_error(error, SnippetErrorCode::EXPANSION_TOO_LONG, 422);
    })
    .await;
}

#[tokio::test]
async fn expands_the_supplied_id_for_both_registered_and_prospective_chats() {
    with_fixture(async |f| {
        f.create("handoff", "Reply to {{chat_id}} about {{arguments}}", "")
            .await;
        for (chat, context) in [
            (CHAT, registered(CHAT)),
            (DRAFT, prospective("/draft/repo")),
        ] {
            let response = f
                .expand("handoff", explicit("the review"), context)
                .await
                .unwrap();
            assert_eq!(
                response.expanded_text,
                format!("Reply to {chat} about the review")
            );
        }
        assert_eq!(*f.observed.chats.borrow(), [CHAT]);
    })
    .await;
}

#[tokio::test]
async fn rejects_missing_chats_and_unknown_snippets() {
    with_fixture(async |f| {
        let error = f
            .expand("missing", explicit(""), registered(CHAT))
            .await
            .unwrap_err();
        assert_snippet_error(error, SnippetErrorCode::NOT_FOUND, 404);
        f.create("review", "Review", "").await;
        let error = f
            .expand("review", explicit(""), registered(MISSING))
            .await
            .unwrap_err();
        assert_snippet_error(error, SnippetErrorCode::CHAT_NOT_FOUND, 404);
    })
    .await;
}

#[tokio::test]
async fn does_not_invalidate_clients_when_a_mutation_fails() {
    with_fixture(async |f| {
        f.create("review", "Review", "").await;
        f.observed.events.borrow_mut().clear();
        let error = f
            .service
            .create(0, &definition("other", "Other", ""))
            .await
            .unwrap_err();
        assert_snippet_error(error, SnippetErrorCode::REVISION_CONFLICT, 409);
        assert!(f.events().is_empty());
    })
    .await;
}

#[tokio::test]
async fn checks_the_expected_revision_before_reporting_a_deleted_update_target() {
    with_fixture(async |f| {
        let snippet = f.create("review", "Review", "").await;
        f.service.remove(1, &snippet.id).await.unwrap();
        f.observed.events.borrow_mut().clear();
        let next = definition("review", "Updated", "");
        let stale: Box<dyn std::error::Error> = f
            .service
            .update(1, &snippet.id, &next)
            .await
            .unwrap_err()
            .into();
        assert!(
            stale
                .downcast_ref::<SnippetDomainError>()
                .unwrap()
                .retryable
        );
        assert_snippet_error(stale, SnippetErrorCode::REVISION_CONFLICT, 409);
        let missing = f.service.update(2, &snippet.id, &next).await.unwrap_err();
        assert_snippet_error(missing, SnippetErrorCode::NOT_FOUND, 404);
        assert!(f.events().is_empty());
    })
    .await;
}

#[tokio::test]
async fn snippet_update_validates_the_clock_before_revision_and_name() {
    with_fixture(async |f| {
        let snippet = f.create("review", "Original", "").await;
        f.create("taken", "Other", "").await;
        let before = f.service.snapshot();
        let conflict = definition("taken", "Updated", "");
        f.observed.events.borrow_mut().clear();
        f.clock.set(i64::MAX);
        for revision in [before.revision - 1, before.revision] {
            let error: Box<dyn std::error::Error> = f
                .service
                .update(revision, &snippet.id, &conflict)
                .await
                .unwrap_err()
                .into();
            assert!(error.is::<garcon_js::clock::InvalidTimeValue>(), "{error}");
        }
        f.clock.set(0);
        for (revision, code) in [
            (before.revision - 1, SnippetErrorCode::REVISION_CONFLICT),
            (before.revision, SnippetErrorCode::NAME_CONFLICT),
        ] {
            let error = f
                .service
                .update(revision, &snippet.id, &conflict)
                .await
                .unwrap_err();
            assert_snippet_error(error, code, 409);
        }
        assert_eq!(f.service.snapshot(), before);
        assert!(f.events().is_empty());
    })
    .await;
}
