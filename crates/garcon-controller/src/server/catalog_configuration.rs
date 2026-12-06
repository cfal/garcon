use std::{error::Error, rc::Rc};

use garcon_base::log::{Logger, create_logger};
use garcon_contract::{
    project_resolution::ProjectResolution,
    ws_events::{PreamblesInvalidatedMessage, SnippetsInvalidatedMessage},
};
use garcon_http::ws::CHAT_TOPIC;
use garcon_http::{
    compose_routes::{RouteMap, compose_routes},
    http_route_types::Route,
    routes::{
        chat_preambles::create_chat_preamble_routes,
        commands::create_commands_routes,
        preambles::{create_preamble_mutation_routes, create_preamble_routes},
        snippets::{create_snippet_mutation_routes, create_snippet_routes},
    },
};
use garcon_interface::resources::{ExecutorCallOptions, ExecutorResult};
use garcon_js::{Clock, OptionalNullable};
use garcon_remote_client::executor_manager::ExecutorManager;
use garcon_stores::preambles::{
    project_path_service::{ProjectInspectOptions, ProjectInspector},
    service::PreambleService,
};
use garcon_stores::snippets::{
    service::{SnippetChat, SnippetService},
    setup::{SnippetAndPreambleStores, initialize_snippet_and_preamble_stores},
    short_name_coordinator::SnippetShortNameCoordinator,
};

use crate::chat_surface::StartedChatSurface;

pub(super) struct CatalogConfiguration {
    pub stores: SnippetAndPreambleStores,
    short_names: Rc<SnippetShortNameCoordinator>,
}

impl CatalogConfiguration {
    pub async fn open(workspace_dir: &str, clock: &dyn Clock) -> Result<Self, Box<dyn Error>> {
        // Bundles introduce no executor references, and startup precedes executor mutations.
        let stores = initialize_snippet_and_preamble_stores(workspace_dir, clock, None).await?;
        let short_names = Rc::new(SnippetShortNameCoordinator::new(
            stores.snippets.clone(),
            stores.preambles.clone(),
        ));
        Ok(Self {
            stores,
            short_names,
        })
    }

    pub fn routes(
        &self,
        chats: &StartedChatSurface,
        clock: Rc<dyn Clock>,
    ) -> Result<RouteMap<Route>, Box<dyn Error>> {
        let snippets = Rc::new(SnippetService {
            store: self.stores.snippets.clone(),
            preambles: self.stores.preambles.clone(),
            short_names: self.short_names.clone(),
            get_chat: Rc::new({
                let registry = chats.registry();
                move |id| {
                    registry.get_chat(id).map(|chat| SnippetChat {
                        project_path: chat.project_path,
                        executor_id: chat.executor_id.as_option().cloned(),
                    })
                }
            }),
            inspect_project: Rc::new({
                let manager = chats.execution.runtime.manager.clone();
                move |path, executor| {
                    let manager = manager.clone();
                    Box::pin(async move {
                        manager
                            .inspect_project(path, executor.as_deref(), None)
                            .await
                    })
                }
            }),
            clock: clock.clone(),
            new_id: Rc::new(|| uuid::Uuid::new_v4().to_string()),
            on_invalidated: Rc::new({
                let sockets = Rc::downgrade(&chats.sockets);
                move |reason| {
                    let Some(sockets) = sockets.upgrade() else {
                        return;
                    };
                    match serde_json::to_vec(&SnippetsInvalidatedMessage::new(reason)) {
                        Ok(payload) => {
                            sockets.publish(CHAT_TOPIC, &payload.into());
                        }
                        Err(error) => create_logger("snippets").error(&format!(
                            "Failed to serialize snippets invalidation: {error}"
                        )),
                    }
                }
            }),
        });
        let inspect = Rc::new(CatalogProjectInspector(
            chats.execution.runtime.manager.clone(),
        ));
        let preambles = Rc::new(PreambleService {
            store: self.stores.preambles.clone(),
            inspect_project: inspect.clone(),
            short_names: self.short_names.clone(),
            retain: chats.execution.runtime.retain_executor_references.clone(),
            clock,
            new_id: Rc::new(|| uuid::Uuid::new_v4().to_string()),
            on_invalidated: Rc::new({
                let sockets = Rc::downgrade(&chats.sockets);
                move |reason| {
                    let Some(sockets) = sockets.upgrade() else {
                        return;
                    };
                    match serde_json::to_vec(&PreamblesInvalidatedMessage::new(reason)) {
                        Ok(payload) => {
                            sockets.publish(CHAT_TOPIC, &payload.into());
                        }
                        Err(error) => create_logger("preambles").error(&format!(
                            "Failed to serialize preambles invalidation: {error}"
                        )),
                    }
                }
            }),
        });
        Ok(compose_routes([
            &create_commands_routes(
                chats.registry(),
                chats.execution.runtime.manager.clone(),
                chats.execution.runtime.registry.clone(),
            ),
            &create_snippet_routes(&self.stores.snippets),
            &create_snippet_mutation_routes(&snippets),
            &create_preamble_routes(&self.stores.preambles),
            &create_preamble_mutation_routes(&preambles),
            &create_chat_preamble_routes(
                &chats.preamble_selection,
                self.stores.preambles.clone(),
                inspect,
            ),
        ])?)
    }

    pub async fn drain(&self) {
        self.short_names.drain().await;
        self.stores.snippets.drain().await;
        self.stores.preambles.drain().await;
    }

    pub fn persistence(&self) -> [garcon_base::persistence::Persistence; 3] {
        [
            self.short_names.persistence(),
            self.stores.snippets.persistence(),
            self.stores.preambles.persistence(),
        ]
    }
}

struct CatalogProjectInspector(Rc<ExecutorManager>);

#[async_trait::async_trait(?Send)]
impl ProjectInspector for CatalogProjectInspector {
    async fn inspect(
        &self,
        path: String,
        executor: OptionalNullable<String>,
        options: Option<ProjectInspectOptions>,
    ) -> ExecutorResult<ProjectResolution> {
        let options = options.map(|options| ExecutorCallOptions {
            signal: options.signal,
            timeout_ms: options.timeout_ms,
            dispatch_deadline: options.dispatch_deadline,
        });
        self.0
            .inspect_project(path, executor.as_deref(), options)
            .await
    }
}
