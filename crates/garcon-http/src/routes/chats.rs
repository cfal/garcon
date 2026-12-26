use std::{
    cell::OnceCell,
    collections::{HashMap, HashSet},
    error::Error,
    rc::Rc,
};

use async_trait::async_trait;
use garcon_chats::{
    chat_list_projector::{
        ChatListMembershipSnapshot, ChatListProjector, ChatListSettings, ProjectedChatListEntry,
    },
    last_selected_chat_state::InMemoryLastSelectedChatState,
    registry_contracts::ChatRegistrySnapshot,
    store::ChatRegistry,
    workspace_reads::chat_catalog,
};
use garcon_contract::{
    chat_list::ChatOrderGroup,
    error_codes::ErrorCode,
    strict_json,
    trimmed_string::NonEmptyTrimmedString,
    workflows::WorkflowSidebarRun,
    workspace_reads::{CHAT_CATALOG_PATH, ListChatsRequest},
};
use garcon_interface::{
    domain_error::{DomainError, as_domain_error},
    resources::ExecutorResult,
};
use garcon_js::{collation::Collation, to_iso_string};
use garcon_link::cli_protocol::{CLI_ENVELOPE_BYTES, CLI_REPLY_BYTES};
use http::{Method, StatusCode};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio_util::sync::CancellationToken;

use crate::{
    compose_routes::RouteMap,
    http_route_types::{Route, RouteResult},
    json_route::{json_response, read_json_body},
    route_error::RouteError,
};

#[async_trait(?Send)]
pub trait WorkflowSidebarSummaries {
    async fn sidebar_summaries(
        &self,
        signal: &CancellationToken,
    ) -> ExecutorResult<Vec<WorkflowSidebarRun>>;
}

pub struct ChatListRoutes {
    pub registry: Rc<ChatRegistry>,
    pub settings: Rc<dyn ChatListSettings>,
    pub projector: Rc<ChatListProjector>,
    pub last_selected: Rc<InMemoryLastSelectedChatState>,
    pub workflow_summaries: Rc<OnceCell<Rc<dyn WorkflowSidebarSummaries>>>,
}

impl ChatListRoutes {
    pub fn bind_workflow_summaries(
        &self,
        summaries: Rc<dyn WorkflowSidebarSummaries>,
    ) -> Result<(), &'static str> {
        self.workflow_summaries
            .set(summaries)
            .map_err(|_| "Workflow sidebar summaries were already bound")
    }
}

pub fn create_chat_list_routes(deps: &Rc<ChatListRoutes>) -> RouteMap<Route> {
    let catalog_deps = deps.clone();
    let catalog = Route::shared(Default::default(), move |request, context| {
        let deps = catalog_deps.clone();
        async move {
            let signal = request.cancellation().clone();
            let request: ListChatsRequest = super::workspace_reads::read_request(request).await?;
            context.assert_current()?;
            let page = chat_catalog(
                &deps.registry,
                &deps.projector,
                &request,
                context.chat_list_access(),
                CLI_REPLY_BYTES - CLI_ENVELOPE_BYTES * 2,
                &signal,
            )
            .await?;
            context.bind_page(
                &deps.registry,
                page.chats.iter().map(|chat| chat.chat_id.as_str()),
            )?;
            let reply = super::chat_messages::transcript_json_response(page).await?;
            context.assert_current()?;
            Ok(reply)
        }
    });
    let list_deps = deps.clone();
    let list = Route::shared(Default::default(), move |request, context| {
        let deps = list_deps.clone();
        let signal = request.cancellation().clone();
        async move {
            context.assert_current()?;
            let result = deps.list(&signal).await;
            context.assert_current()?;
            result.or_else(|error| RouteError::reported(error).into_response())
        }
    });
    let selected_deps = deps.clone();
    let select = Route::new(Default::default(), move |request, _, _| {
        let deps = selected_deps.clone();
        async move {
            let body = read_json_body(request).await?;
            deps.set_last_selected(&body)
                .or_else(|error| RouteError::reported(error).into_response())
        }
    })
    .workspace_mutation();
    RouteMap::from([
        ("/api/v1/chats".into(), [(Method::GET, list)].into()),
        (CHAT_CATALOG_PATH.into(), [(Method::POST, catalog)].into()),
        (
            "/api/v1/chats/last-selected".into(),
            [(Method::PUT, select)].into(),
        ),
    ])
}

fn invalid_workflow_summaries() -> DomainError {
    DomainError::new(
        ErrorCode::INTERNAL_ERROR,
        "The workflow sidebar snapshot is not valid.",
        500,
        false,
    )
}

fn sidebar_order(
    registry: &ChatRegistrySnapshot,
    order: &ChatListMembershipSnapshot,
    chats: &HashMap<String, ProjectedChatListEntry>,
    runs: &HashMap<String, WorkflowSidebarRun>,
) -> Result<Vec<String>, garcon_js::InvalidTimeValue> {
    let mut membership =
        HashMap::with_capacity(order.pinned.len() + order.normal.len() + order.archived.len());
    for (ids, group) in [
        (&order.pinned, ChatOrderGroup::Pinned),
        (&order.normal, ChatOrderGroup::Normal),
        (&order.archived, ChatOrderGroup::Archived),
    ] {
        for id in ids {
            membership
                .entry(id.as_str())
                .or_insert_with(|| group.clone());
        }
    }
    let run_group = |id: &str| {
        membership
            .get(id)
            .cloned()
            .unwrap_or(ChatOrderGroup::Orphan)
    };
    let collation = Collation::english();
    let mut orphans = Vec::new();
    for chat in chats.values() {
        if chat.order_group == ChatOrderGroup::Orphan {
            orphans.push((
                chat.activity.created_at.clone().unwrap_or_default(),
                chat.id.to_string(),
            ));
        }
    }
    for run in runs.values() {
        if run_group(&run.run_id) != ChatOrderGroup::Orphan {
            continue;
        }
        if let Some((id, _)) = registry.workflow_runs.get_key_value(run.run_id.as_str()) {
            orphans.push((to_iso_string(id.created_at_ms())?, run.run_id.clone()));
        }
    }
    orphans.sort_by(|first, second| {
        collation
            .compare(&second.0, &first.0)
            .then_with(|| collation.compare(&first.1, &second.1))
    });
    let orphan_ids = orphans.into_iter().map(|(_, id)| id).collect::<Vec<_>>();
    let mut ordered = Vec::with_capacity(chats.len() + runs.len());
    let mut seen = HashSet::with_capacity(chats.len() + runs.len());
    let mut append_group = |ids: &[String], group: ChatOrderGroup| {
        for id in ids {
            let chat = chats
                .get(id)
                .is_some_and(|entry| entry.order_group == group);
            let run = runs.contains_key(id) && run_group(id) == group;
            if (chat || run) && seen.insert(id.clone()) {
                ordered.push(id.clone());
            }
        }
    };
    append_group(&order.pinned, ChatOrderGroup::Pinned);
    append_group(&orphan_ids, ChatOrderGroup::Orphan);
    append_group(&order.normal, ChatOrderGroup::Normal);
    append_group(&order.archived, ChatOrderGroup::Archived);
    Ok(ordered)
}

enum RunSummaries {
    Read(Vec<WorkflowSidebarRun>),
    Unavailable,
}

fn workflow_storage_unavailable(error: &(dyn Error + 'static)) -> bool {
    as_domain_error(error).is_some_and(|error| {
        error.code == ErrorCode::WORKFLOW_STORAGE_UNAVAILABLE
            || error.code == ErrorCode::WORKFLOW_SCHEMA_INCOMPATIBLE
    })
}

impl ChatListRoutes {
    async fn list(&self, signal: &CancellationToken) -> RouteResult {
        let registered = self.registry.snapshot();
        let initial_run_ids = registered
            .workflow_runs
            .keys()
            .map(|id| id.to_string())
            .collect::<HashSet<_>>();
        let mut workflow_runs_available = true;
        let mut summaries = Vec::new();
        if !initial_run_ids.is_empty() {
            match self.read_summaries(signal).await? {
                RunSummaries::Read(read) => summaries = read,
                RunSummaries::Unavailable => workflow_runs_available = false,
            }
        }
        let mut retried = false;
        let (registry, mut workflow_runs) = loop {
            let registry = self.registry.snapshot();
            let mut runs = HashMap::new();
            for run in summaries {
                if !registry.workflow_runs.contains_key(run.run_id.as_str()) {
                    continue;
                }
                if runs.insert(run.run_id.clone(), run).is_some() {
                    return Err(invalid_workflow_summaries().into());
                }
            }
            let missing_new = registry.workflow_runs.keys().any(|id| {
                !initial_run_ids.contains(id.as_str()) && !runs.contains_key(id.as_str())
            });
            if !missing_new {
                break (registry, runs);
            }
            if retried {
                return Err(DomainError::new(
                    ErrorCode::WORKFLOW_CONFLICT,
                    "Workflow runs changed while the sidebar was being read. Retry the request.",
                    409,
                    true,
                )
                .into());
            }
            retried = true;
            match self.read_summaries(signal).await? {
                RunSummaries::Read(read) => {
                    summaries = read;
                    workflow_runs_available = true;
                }
                RunSummaries::Unavailable => {
                    workflow_runs_available = false;
                    break (self.registry.snapshot(), HashMap::new());
                }
            }
        };
        let order = ChatListMembershipSnapshot::capture(self.settings.as_ref());
        let entries = self
            .projector
            .build_many_with_order(registry.iter(), &order)?;
        let mut chats = entries
            .into_iter()
            .map(|(id, entry)| (id.to_owned(), entry))
            .collect::<HashMap<_, _>>();
        let sidebar_order = sidebar_order(&registry, &order, &chats, &workflow_runs)?;
        let mut sessions = Vec::with_capacity(chats.len());
        let mut runs = Vec::with_capacity(workflow_runs.len());
        for id in &sidebar_order {
            if let Some(chat) = chats.remove(id) {
                sessions.push(chat);
            } else if let Some(run) = workflow_runs.remove(id) {
                runs.push(run);
            }
        }
        let mut selected = self.last_selected.get_last_selected_chat_id();
        if let Some(id) = selected.as_deref()
            && !self.registry.has_chat(id)
        {
            self.last_selected.clear_if(id);
            selected = None;
        }
        #[derive(Serialize)]
        #[serde(rename_all = "camelCase")]
        struct ChatListReply {
            sessions: Vec<ProjectedChatListEntry>,
            total: usize,
            last_selected_chat_id: Option<String>,
            workflow_runs: Vec<WorkflowSidebarRun>,
            sidebar_order: Vec<String>,
            workflow_runs_available: bool,
        }
        let reply = ChatListReply {
            total: sessions.len(),
            sessions,
            last_selected_chat_id: selected,
            workflow_runs: runs,
            sidebar_order,
            workflow_runs_available,
        };
        super::chat_messages::transcript_json_response(reply).await
    }

    async fn read_summaries(&self, signal: &CancellationToken) -> ExecutorResult<RunSummaries> {
        let reader = self.workflow_summaries.get().cloned().ok_or_else(|| {
            DomainError::new(
                ErrorCode::INTERNAL_ERROR,
                "Workflow sidebar summaries are not available.",
                500,
                false,
            )
        })?;
        match reader.sidebar_summaries(signal).await {
            Ok(summaries) => Ok(RunSummaries::Read(summaries)),
            Err(error) if workflow_storage_unavailable(error.as_ref()) => {
                Ok(RunSummaries::Unavailable)
            }
            Err(error) => Err(error),
        }
    }

    fn set_last_selected(&self, body: &Value) -> RouteResult {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Selection {
            #[serde(deserialize_with = "Deserialize::deserialize")]
            chat_id: Option<NonEmptyTrimmedString>,
        }
        let input = strict_json::decode::<Selection>(body)
            .map_err(|_| DomainError::new_validation("chatId is required"))?;
        let selected = input.chat_id.as_deref();
        if selected.is_some_and(|id| !self.registry.has_chat(id)) {
            return Err(DomainError::new(
                ErrorCode::SESSION_NOT_FOUND,
                "Session not found",
                404,
                false,
            )
            .into());
        }
        self.last_selected.set_last_selected_chat_id(selected);
        #[derive(Serialize)]
        #[serde(rename_all = "camelCase")]
        struct SelectedReply<'a> {
            success: bool,
            last_selected_chat_id: Option<&'a str>,
        }
        Ok(json_response(
            StatusCode::OK,
            &SelectedReply {
                success: true,
                last_selected_chat_id: selected,
            },
        )?)
    }
}

#[cfg(test)]
mod tests {
    mod archive;
    mod catalog;
    mod failures;
    mod read;
    mod reorder;
    mod workflows;

    use std::error::Error;

    use super::*;
    use garcon_chats::{
        chat_list_projector::ChatListProjectorDeps,
        metadata_store::{
            ExistingTranscriptPreview, MetadataIndex, MetadataIndexOptions,
            MetadataTranscriptSource,
        },
        registry_contracts::ChatRegistryEntry,
    };
    use garcon_contract::chat_id::ChatId;
    use garcon_stores::settings::SettingsStore;
    use serde_json::json;

    const A: &str = "1000000000000001";
    const B: &str = "1000000000000002";
    const C: &str = "1000000000000003";

    struct Settings;

    impl ChatListSettings for Settings {
        fn pinned_chat_ids(&self) -> Vec<String> {
            vec![A.into(), "999".into()]
        }

        fn normal_chat_ids(&self) -> Vec<String> {
            vec![]
        }

        fn archived_chat_ids(&self) -> Vec<String> {
            vec![]
        }

        fn chat_name(&self, _: &ChatId) -> Option<String> {
            None
        }
    }

    struct Groups {
        reads: std::cell::Cell<usize>,
        pinned: Vec<String>,
        normal: Vec<String>,
        archived: Vec<String>,
    }

    impl ChatListSettings for Groups {
        fn pinned_chat_ids(&self) -> Vec<String> {
            self.reads.set(self.reads.get() + 1);
            self.pinned.clone()
        }

        fn normal_chat_ids(&self) -> Vec<String> {
            self.reads.set(self.reads.get() + 1);
            self.normal.clone()
        }

        fn archived_chat_ids(&self) -> Vec<String> {
            self.reads.set(self.reads.get() + 1);
            self.archived.clone()
        }

        fn chat_name(&self, _: &ChatId) -> Option<String> {
            None
        }
    }

    struct StoredSettings(Rc<SettingsStore>);

    impl ChatListSettings for StoredSettings {
        fn pinned_chat_ids(&self) -> Vec<String> {
            self.0.snapshot().pinned_chat_ids.clone()
        }

        fn normal_chat_ids(&self) -> Vec<String> {
            self.0.snapshot().normal_chat_ids.clone()
        }

        fn archived_chat_ids(&self) -> Vec<String> {
            self.0.snapshot().archived_chat_ids.clone()
        }

        fn chat_name(&self, chat: &ChatId) -> Option<String> {
            self.0.chat_name(chat.as_str())
        }
    }

    struct NoTranscript;

    impl MetadataTranscriptSource for NoTranscript {
        fn existing_view_id(&self, _: &ChatId) -> Result<Option<String>, Box<dyn Error>> {
            Ok(None)
        }

        fn existing_preview(
            &self,
            _: &ChatRegistryEntry,
            _: &ChatId,
        ) -> Result<Option<ExistingTranscriptPreview>, Box<dyn Error>> {
            Ok(None)
        }
    }

    async fn test_routes(dir: &std::path::Path) -> ChatListRoutes {
        configure(dir, Rc::new(Settings), &[]).await
    }

    const REMOTE: &str = "33333333-3333-4333-8333-333333333333";

    async fn configure(
        dir: &std::path::Path,
        settings: Rc<dyn ChatListSettings>,
        first_messages: &[(&str, &str)],
    ) -> ChatListRoutes {
        let entry = |path, executor| {
            json!({
                "agentId": "shell",
                "agentOwnershipEpoch": "fixture-epoch",
                "agentSettingsById": {},
                "projectPath": path,
                "executorId": executor,
                "carryOverSegments": [],
                "nativeSeedReceipt": null,
                "carryOverMigrationQuarantine": null,
                "parentChatId": null,
                "lineage": null
            })
        };
        std::fs::write(
            dir.join("chats.json"),
            json!({"version": 6, "sessions": {
                (A): entry("/fixture/path-does-not-exist-a", "local"),
                (B): entry("/fixture/path-does-not-exist-b", REMOTE),
                (C): entry("/fixture/path-does-not-exist-c", "local"),
            }})
            .to_string(),
        )
        .unwrap();
        let registry = ChatRegistry::open(dir).await.unwrap();
        let metadata = MetadataIndex::open(
            registry.clone(),
            Rc::new(NoTranscript),
            MetadataIndexOptions::default(),
        )
        .await;
        for (chat, first) in first_messages {
            metadata
                .add_new_chat_metadata(&ChatId::parse_str(chat).unwrap(), first)
                .unwrap();
        }
        routes_for_registry(registry, settings, metadata)
    }

    fn routes_for_registry(
        registry: Rc<ChatRegistry>,
        settings: Rc<dyn ChatListSettings>,
        metadata: Rc<MetadataIndex>,
    ) -> ChatListRoutes {
        let projector = Rc::new(ChatListProjector::new(ChatListProjectorDeps {
            registry: registry.clone(),
            settings: settings.clone(),
            metadata,
            processing_phase: Rc::new(|_| None),
            has_pending_user_action: Rc::new(|_| false),
            can_reload_from_native_history: Rc::new(|_, _| false),
        }));
        ChatListRoutes {
            registry,
            settings,
            projector,
            last_selected: Rc::default(),
            workflow_summaries: Rc::new(OnceCell::new()),
        }
    }

    async fn request(routes: ChatListRoutes) -> Value {
        use crate::{
            http_route::invoke_raw_route,
            http_route_types::{HttpRouteContext, RouteBody},
            listener::RequestBody,
        };
        let path = "/api/v1/chats";
        let url = url::Url::parse(&format!("http://localhost{path}")).unwrap();
        let request = http::Request::get(url.as_str())
            .body(RequestBody::new(
                http_body_util::Full::new(Default::default()),
                Default::default(),
            ))
            .unwrap();
        let reply = invoke_raw_route(
            &create_chat_list_routes(&Rc::new(routes))[path][&Method::GET],
            request,
            url,
            HttpRouteContext::new(None, ([127, 0, 0, 1], 0).into()),
        )
        .await
        .unwrap();
        let RouteBody::Buffered(Some(body)) = reply.body() else {
            panic!("expected JSON");
        };
        assert_eq!(reply.status(), StatusCode::OK);
        garcon_js::json::from_slice(body).unwrap()
    }

    async fn seeded_settings(dir: &std::path::Path) -> Rc<SettingsStore> {
        SettingsStore::open(dir.to_str().unwrap(), Default::default())
            .await
            .unwrap()
    }

    fn for_chat<'a>(reply: &'a Value, id: &str) -> &'a Value {
        reply["sessions"]
            .as_array()
            .unwrap()
            .iter()
            .find(|entry| entry["id"] == id)
            .unwrap()
    }

    #[tokio::test]
    async fn uses_override_title_when_session_name_exists() {
        let dir = tempfile::tempdir().unwrap();
        let settings = seeded_settings(dir.path()).await;
        settings.set_session_name(A, "Custom title").await.unwrap();
        let routes = configure(
            dir.path(),
            Rc::new(StoredSettings(settings)),
            &[(A, "First message")],
        )
        .await;
        let reply = request(routes).await;
        let chat = for_chat(&reply, A);
        assert_eq!(chat["title"], "Custom title");
        assert_eq!(chat["preview"]["firstMessage"], "First message");
    }

    #[tokio::test]
    async fn falls_back_to_first_message_when_no_override_exists() {
        let dir = tempfile::tempdir().unwrap();
        let routes = configure(dir.path(), Rc::new(Settings), &[(B, "Hello world")]).await;
        let reply = request(routes).await;
        let chat = for_chat(&reply, B);
        assert_eq!(chat["title"], "Hello world");
        assert_eq!(chat["preview"]["lastMessage"], "Hello world");
    }

    #[tokio::test]
    async fn falls_back_to_new_session_when_no_override_or_metadata() {
        let dir = tempfile::tempdir().unwrap();
        let reply = request(test_routes(dir.path()).await).await;
        let chat = for_chat(&reply, C);
        assert_eq!(chat["title"], "New Session");
        assert_eq!(chat["preview"]["lastMessage"], "New Session");
    }

    #[tokio::test]
    async fn returns_orphaned_chats_without_repairing_order_lists_during_a_read() {
        let dir = tempfile::tempdir().unwrap();
        let settings = seeded_settings(dir.path()).await;
        settings
            .ensure_in_normal(&A.parse().unwrap())
            .await
            .unwrap();
        let routes = configure(dir.path(), Rc::new(StoredSettings(settings.clone())), &[]).await;
        let reply = request(routes).await;
        assert_eq!(for_chat(&reply, A)["orderGroup"], "normal");
        assert_eq!(for_chat(&reply, B)["orderGroup"], "orphan");
        assert_eq!(for_chat(&reply, C)["orderGroup"], "orphan");
        let order = settings.snapshot();
        assert_eq!(order.normal_chat_ids, [A]);
        assert!(order.pinned_chat_ids.is_empty());
        assert!(order.archived_chat_ids.is_empty());
    }

    #[tokio::test]
    async fn lists_mixed_owner_chats_without_resolving_project_paths() {
        let dir = tempfile::tempdir().unwrap();
        let settings = seeded_settings(dir.path()).await;
        settings
            .ensure_in_normal(&A.parse().unwrap())
            .await
            .unwrap();
        settings
            .ensure_in_normal(&B.parse().unwrap())
            .await
            .unwrap();
        let routes = configure(dir.path(), Rc::new(StoredSettings(settings.clone())), &[]).await;
        let reply = request(routes).await;
        let normal: Vec<_> = reply["sessions"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|entry| entry["orderGroup"] == "normal")
            .map(|entry| entry["id"].as_str().unwrap())
            .collect();
        assert_eq!(normal, settings.snapshot().normal_chat_ids);
        assert_eq!(for_chat(&reply, A)["executorId"], "local");
        assert_eq!(for_chat(&reply, B)["executorId"], REMOTE);
        for (id, path) in [
            (A, "/fixture/path-does-not-exist-a"),
            (B, "/fixture/path-does-not-exist-b"),
        ] {
            assert_eq!(for_chat(&reply, id)["projectPath"], path);
        }
    }

    #[tokio::test]
    async fn pinned_chats_precede_orphans_and_ties_follow_the_chat_id() {
        let dir = tempfile::tempdir().unwrap();
        let routes = test_routes(dir.path()).await;
        let result = routes.list(&CancellationToken::new()).await.unwrap();
        let body: Value = garcon_js::json::from_slice(result.body().as_ref().unwrap()).unwrap();
        assert_eq!(body["total"], 3);
        assert_eq!(
            body["sessions"]
                .as_array()
                .unwrap()
                .iter()
                .map(|entry| entry["id"].as_str().unwrap())
                .collect::<Vec<_>>(),
            [A, B, C]
        );
        assert_eq!(body["sessions"][0]["orderGroup"], "pinned");
        assert_eq!(body["sessions"][1]["orderGroup"], "orphan");
    }

    #[tokio::test]
    async fn every_order_group_the_route_emits_decodes_as_a_chat_list_entry() {
        use garcon_contract::chat_list::ChatListEntry;
        let ids = |ids: &[&str]| ids.iter().map(|id| id.to_string()).collect::<Vec<_>>();
        let mut read_groups = Vec::new();
        for (pinned, normal, archived) in [
            (ids(&[A]), ids(&[B]), ids(&[])),
            (ids(&[]), ids(&[]), ids(&[C])),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let settings = Rc::new(Groups {
                reads: Default::default(),
                pinned,
                normal,
                archived,
            });
            let reply = request(configure(dir.path(), settings.clone(), &[]).await).await;
            assert_eq!(settings.reads.get(), 3);
            let sessions = reply["sessions"].as_array().unwrap();
            assert_eq!(reply["total"], sessions.len());
            for wire in sessions {
                let entry = ChatListEntry::decode(wire).unwrap();
                assert_eq!(
                    serde_json::to_value(&entry.order_group).unwrap(),
                    wire["orderGroup"]
                );
                read_groups.push(entry.order_group);
            }
        }
        for group in [
            ChatOrderGroup::Pinned,
            ChatOrderGroup::Orphan,
            ChatOrderGroup::Normal,
            ChatOrderGroup::Archived,
        ] {
            assert!(read_groups.contains(&group), "{group:?}");
        }
    }

    #[tokio::test]
    async fn returns_a_remembered_chat_even_when_its_project_path_is_unavailable() {
        let dir = tempfile::tempdir().unwrap();
        let routes = test_routes(dir.path()).await;
        routes.last_selected.set_last_selected_chat_id(Some(A));
        let remembered = routes.last_selected.clone();

        let body = request(routes).await;
        assert_eq!(body["lastSelectedChatId"], A);
        let chat = body["sessions"]
            .as_array()
            .unwrap()
            .iter()
            .find(|session| session["id"] == A)
            .unwrap();
        assert_eq!(chat["projectPath"], "/fixture/path-does-not-exist-a");
        assert_eq!(remembered.get_last_selected_chat_id().as_deref(), Some(A));
    }

    #[tokio::test]
    async fn selection_changes_only_after_validation_and_falls_back_when_a_chat_is_gone() {
        let dir = tempfile::tempdir().unwrap();
        let routes = test_routes(dir.path()).await;
        routes
            .set_last_selected(&json!({"chatId":format!(" {A}\t")}))
            .unwrap();
        for (invalid, status, code) in [
            (json!({}), 400, ErrorCode::VALIDATION_FAILED),
            (json!({"chatId": false}), 400, ErrorCode::VALIDATION_FAILED),
            (json!({"chatId": "  "}), 400, ErrorCode::VALIDATION_FAILED),
            (
                json!({"chatId": "unknown"}),
                404,
                ErrorCode::SESSION_NOT_FOUND,
            ),
        ] {
            let error = routes.set_last_selected(&invalid).unwrap_err();
            let error = garcon_interface::domain_error::as_domain_error(error.as_ref()).unwrap();
            assert_eq!((error.status, error.code), (status, code));
            assert_eq!(
                routes.last_selected.get_last_selected_chat_id().as_deref(),
                Some(A)
            );
        }
        let reply = routes
            .set_last_selected(&json!({"chatId": null, "extra": true}))
            .unwrap();
        assert_eq!(
            reply.body().as_deref(),
            Some(br#"{"success":true,"lastSelectedChatId":null}"#.as_slice())
        );
        assert_eq!(routes.last_selected.get_last_selected_chat_id(), None);
        routes
            .last_selected
            .set_last_selected_chat_id(Some("removed"));
        let result = routes.list(&CancellationToken::new()).await.unwrap();
        let body: Value = garcon_js::json::from_slice(result.body().as_ref().unwrap()).unwrap();
        assert!(body["lastSelectedChatId"].is_null());
        assert_eq!(routes.last_selected.get_last_selected_chat_id(), None);
    }
}
