use std::{error::Error, rc::Rc};

use garcon_base::log::{Logger, create_logger};
use garcon_contract::ws_events::SnippetsInvalidatedMessage;
use garcon_http::{
    compose_routes::{RouteMap, compose_routes},
    http_route_types::Route,
    routes::{
        commands::create_commands_routes,
        preambles::create_preamble_routes,
        snippets::{create_snippet_mutation_routes, create_snippet_routes},
    },
};
use garcon_js::Clock;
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
                let manager = chats.execution.manager.clone();
                move |path, executor| {
                    let manager = manager.clone();
                    Box::pin(async move {
                        manager
                            .inspect_project(path, executor.as_deref(), None)
                            .await
                    })
                }
            }),
            clock,
            new_id: Rc::new(|| uuid::Uuid::new_v4().to_string()),
            on_invalidated: Rc::new({
                let sockets = chats.sockets.clone();
                move |reason| match serde_json::to_vec(&SnippetsInvalidatedMessage::new(reason)) {
                    Ok(payload) => {
                        sockets.publish("chat", &payload.into());
                    }
                    Err(error) => create_logger("snippets").error(&format!(
                        "Failed to serialize snippets invalidation: {error}"
                    )),
                }
            }),
        });
        Ok(compose_routes([
            &create_commands_routes(
                chats.registry(),
                chats.execution.manager.clone(),
                chats.execution.registry.clone(),
            ),
            &create_snippet_routes(&self.stores.snippets),
            &create_snippet_mutation_routes(&snippets),
            &create_preamble_routes(&self.stores.preambles),
        ])?)
    }

    pub async fn drain(&self) {
        self.short_names.drain().await;
        self.stores.snippets.drain().await;
    }
}
