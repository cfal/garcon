use std::{error::Error, path::Path, rc::Rc};

use crate::chat_surface::StartedChatSurface;
use garcon_base::log::{Logger, create_logger};
use garcon_contract::{
    project_resolution::ProjectResolution, ws_events::PreamblesInvalidatedMessage,
};
use garcon_http::ws::CHAT_TOPIC;
use garcon_http::{
    compose_routes::{RouteMap, compose_routes},
    http_route_types::Route,
    routes::{
        chat_preambles::create_chat_preamble_routes,
        commands::create_commands_routes,
        preambles::{
            create_preamble_expansion_routes, create_preamble_mutation_routes,
            create_preamble_routes,
        },
    },
};
use garcon_interface::resources::{ExecutorCallOptions, ExecutorResult};
use garcon_js::{Clock, OptionalNullable};
use garcon_remote_client::executor_manager::ExecutorManager;
use garcon_stores::preambles::{
    project_path_service::{ProjectInspectOptions, ProjectInspector},
    service::PreambleService,
};
use garcon_stores::preambles::{setup::initialize_preamble_store, store::PreambleStore};

pub(super) struct CatalogConfiguration {
    pub preambles: Rc<PreambleStore>,
}

impl CatalogConfiguration {
    pub(crate) async fn open(
        workspace_dir: &Path,
        clock: &dyn Clock,
    ) -> Result<Self, Box<dyn Error>> {
        Ok(Self {
            preambles: initialize_preamble_store(workspace_dir, clock, None).await?,
        })
    }

    pub(crate) fn routes(
        &self,
        chats: &StartedChatSurface,
        clock: Rc<dyn Clock>,
    ) -> Result<RouteMap<Route>, Box<dyn Error>> {
        let inspect = Rc::new(CatalogProjectInspector(chats.executors().clone()));
        let preambles = Rc::new(PreambleService {
            store: self.preambles.clone(),
            inspect_project: inspect.clone(),
            retain: chats.retain_executor_references().clone(),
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
                chats.executors().clone(),
                chats.agent_registry().clone(),
            ),
            &create_preamble_routes(&self.preambles),
            &create_preamble_mutation_routes(&preambles),
            &create_preamble_expansion_routes(&preambles, {
                let registry = chats.registry();
                move |id| {
                    registry
                        .get_chat(id)
                        .map(|chat| (chat.project_path, chat.executor_id))
                }
            }),
            &create_chat_preamble_routes(
                &chats.preamble_selection,
                self.preambles.clone(),
                inspect,
            ),
        ])?)
    }

    pub(crate) async fn drain(&self) {
        self.preambles.drain().await;
    }

    pub(crate) fn persistence(&self) -> [garcon_stores::persistence::Persistence; 1] {
        [self.preambles.persistence()]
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
