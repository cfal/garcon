use std::{path::Path, rc::Rc};

use async_trait::async_trait;
use garcon_base::{
    event_loop_stalls::ActivityTracker,
    log::{AgentLogger, Logger, create_logger},
    subscription::Subscription,
};
use garcon_chats::{
    chat_list_projector::ChatListProjector,
    store::{ChatRegistry, RegistryEvent},
};
use garcon_contract::{
    chat_search::{ChatSearchResponse, TranscriptSearchQueryStatsV1, TranscriptSearchStatusV1},
    executors::effective_executor_id,
    ws_events::TranscriptSearchStatusMessage,
};
use garcon_http::{
    compose_routes::RouteMap,
    http_route_types::Route,
    routes::chat_search_routes::{
        ChatSearchDep, ChatSearchRouteDeps, NormalizedChatSearchRequest, SearchRebuildError,
        TranscriptSearchMaintenanceDep, create_chat_search_routes,
    },
    ws::{BrowserSockets, CHAT_TOPIC},
};
use garcon_interface::{execution_runtime::ExecutorAvailability, resources::ExecutorResult};
use garcon_js::json::Opaque;
use garcon_ledger::{service::TranscriptLedgerService, store::TranscriptLedgerStore};
use garcon_remote_client::executor_manager::ExecutorManager;
use garcon_search::transcript_search_service::{
    TranscriptSearchService, TranscriptSearchServiceOptions,
};
use garcon_stores::settings::SettingsStore;
use tokio_util::sync::CancellationToken;

use super::{
    controller::{
        TranscriptSearchAdoption, TranscriptSearchController, TranscriptSearchControllerDeps,
        TranscriptSearchOptions,
    },
    settings_coordinator::{TranscriptSearchSettingsCoordinator, TranscriptSearchSettingsError},
};

pub(crate) struct SearchSurfaceOptions<'a> {
    pub workspace: &'a Path,
    pub registry: &'a Rc<ChatRegistry>,
    pub settings: Rc<SettingsStore>,
    pub store: Rc<TranscriptLedgerStore>,
    pub ledger: Rc<TranscriptLedgerService>,
    pub adoption: Rc<dyn TranscriptSearchAdoption>,
    pub executors: &'a ExecutorManager,
    pub sockets: &'a Rc<BrowserSockets>,
    pub logger: Rc<dyn AgentLogger>,
    pub activities: Rc<ActivityTracker>,
    pub opened: Box<dyn FnOnce(Rc<TranscriptSearchController>) + 'a>,
}

pub(crate) struct SearchSurface {
    pub index: Rc<TranscriptSearchController>,
    settings: Rc<TranscriptSearchSettingsCoordinator>,
    status_subscription: Subscription,
    registry_subscription: Subscription,
    off_availability: Subscription,
}

impl SearchSurface {
    pub(crate) fn settings(&self) -> Rc<TranscriptSearchSettingsCoordinator> {
        self.settings.clone()
    }

    pub(crate) async fn start(options: SearchSurfaceOptions<'_>) -> Self {
        let registry = options.registry;
        let service = TranscriptSearchService::new(TranscriptSearchServiceOptions {
            workspace_directory: options.workspace.to_owned(),
            logger: options.logger.clone(),
            reader_request_timeout: None,
        });
        let index = TranscriptSearchController::new(TranscriptSearchControllerDeps {
            list_chat_ids: Rc::new({
                let registry = registry.clone();
                move || {
                    registry
                        .list_chat_ids()
                        .into_iter()
                        .map(|id| id.to_string())
                        .collect()
                }
            }),
            has_chat: Rc::new({
                let registry = registry.clone();
                move |id| registry.has_chat(id)
            }),
            store: options.store,
            ledger: options.ledger,
            adoption: options.adoption,
            service,
            logger: options.logger.clone(),
            activities: options.activities,
            timeout: None,
        });
        (options.opened)(index.clone());
        let off_availability = observe_search_source_availability(registry, &index, |listener| {
            options.executors.on_availability_changed(listener)
        });
        if let Err(error) = index
            .initialize(
                options
                    .settings
                    .feature_settings()
                    .transcript_search
                    .enabled,
            )
            .await
        {
            options.logger.warn(
                "Transcript search admission failed; server startup will continue.",
                Some(
                    &[
                        (
                            "code".into(),
                            Opaque::from(serde_json::json!("SEARCH_INDEX_ADMISSION_FAILED")),
                        ),
                        (
                            "reason".into(),
                            Opaque::from(serde_json::json!(error.to_string())),
                        ),
                    ]
                    .into_iter()
                    .collect(),
                ),
            );
        }
        let weak = Rc::downgrade(&index);
        let registry_subscription = registry.subscribe(Rc::new(move |event| {
            let Some(index) = weak.upgrade() else {
                return Ok(());
            };
            match event {
                RegistryEvent::ChatAdded(chat_id) => {
                    index.catalog_may_have_changed(chat_id.as_str())
                }
                RegistryEvent::ChatRemoved(chat_id, _) => index.delete_chat(chat_id.as_str()),
                RegistryEvent::ChatProjectPathUpdated(change) => {
                    index.catalog_may_have_changed(&change.chat_id)
                }
                _ => (),
            }
            Ok(())
        }));
        let sockets = Rc::downgrade(options.sockets);
        let status_subscription = index.on_status_changed(Rc::new(move |status| {
            let Some(sockets) = sockets.upgrade() else {
                return;
            };
            match serde_json::to_vec(&TranscriptSearchStatusMessage::new(status.clone())) {
                Ok(payload) => {
                    sockets.publish(CHAT_TOPIC, &payload.into());
                }
                Err(error) => create_logger("server-events").warn(&format!(
                    "Transcript search status publication failed: {error}"
                )),
            }
        }));
        let settings = Rc::new(TranscriptSearchSettingsCoordinator::new(
            options.settings,
            index.clone(),
        ));
        Self {
            index,
            settings,
            status_subscription,
            registry_subscription,
            off_availability,
        }
    }

    pub(crate) fn routes(
        &self,
        registry: Rc<ChatRegistry>,
        projector: Rc<ChatListProjector>,
    ) -> RouteMap<Route> {
        create_chat_search_routes(Rc::new(ChatSearchRouteDeps {
            registry,
            chat_list_projector: projector,
            search_index: Some(self.index.clone()),
            search_maintenance: Some(self.settings.clone()),
        }))
    }

    pub(crate) async fn drain(self, timeout: std::time::Duration) -> ExecutorResult<()> {
        drop(self.off_availability);
        drop(self.status_subscription);
        drop(self.registry_subscription);
        self.index.drain(timeout).await
    }
}

type SourceAvailabilityListener = dyn Fn(&str, ExecutorAvailability);

pub(super) fn observe_search_source_availability(
    registry: &Rc<ChatRegistry>,
    index: &Rc<TranscriptSearchController>,
    subscribe: impl FnOnce(Rc<SourceAvailabilityListener>) -> Subscription,
) -> Subscription {
    let registry = Rc::downgrade(registry);
    let index = Rc::downgrade(index);
    subscribe(Rc::new(move |executor_id, availability| {
        if availability != ExecutorAvailability::Ready {
            return;
        }
        let (Some(index), Some(registry)) = (index.upgrade(), registry.upgrade()) else {
            return;
        };
        for (id, session) in registry.snapshot().iter() {
            if effective_executor_id(session.executor_id.as_deref()) == executor_id {
                index.schedule_source_available(id.to_string());
            }
        }
    }))
}

#[async_trait(?Send)]
impl ChatSearchDep for TranscriptSearchController {
    fn validate_result_view(&self, chat_id: &str, view: &str) -> ExecutorResult<bool> {
        self.validate_result_view(chat_id, view)
    }

    fn enabled(&self) -> bool {
        self.enabled()
    }

    fn status(&self) -> TranscriptSearchStatusV1 {
        self.status()
    }

    fn query_stats(&self) -> TranscriptSearchQueryStatsV1 {
        self.query_stats()
    }

    async fn search(
        &self,
        request: &NormalizedChatSearchRequest,
        allowed_chat_ids: &[String],
        signal: &CancellationToken,
    ) -> ExecutorResult<ChatSearchResponse> {
        self.search(TranscriptSearchOptions {
            role: request.role,
            query: &request.effective_query,
            text_tokens: request.text_tokens.as_deref(),
            allowed_chat_ids,
            sort: request.sort,
            mode: Some(request.mode),
            offset: request.offset as f64,
            limit: request.limit.map(|limit| limit as f64),
            snippet_limit: Some(request.snippet_limit as f64),
            signal: Some(signal),
        })
        .await
    }
}

#[async_trait(?Send)]
impl TranscriptSearchMaintenanceDep for TranscriptSearchSettingsCoordinator {
    async fn rebuild(&self) -> Result<(), SearchRebuildError> {
        self.rebuild().await.map_err(|error| {
            match error.downcast::<TranscriptSearchSettingsError>() {
                Ok(error) => SearchRebuildError::Settings {
                    code: error.code.as_str(),
                    message: error.message,
                },
                Err(error) => SearchRebuildError::Other(error),
            }
        })
    }
}
