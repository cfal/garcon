use std::{error::Error, rc::Rc};

use garcon_chats::store::ChatRegistry;
use garcon_execution::{
    generation_config_source::AgentGenerationSource, generation_services::GenerationServices,
    runtime_router::SingleQueryService, title_generator::TitleGenerator,
};
use garcon_http::{
    compose_routes::{RouteMap, compose_routes},
    http_route_types::Route,
    routes::{
        generation_model_test::create_generation_model_test_routes, git,
        prompt_refinement::create_prompt_refinement_routes,
        title_generation::create_title_generation_routes,
    },
};
use garcon_js::SystemClock;
use garcon_stores::settings::SettingsStore;

use crate::execution::ExecutionHandles;

/// Takes the execution's title generator: on-demand titles and chat start
/// share its recent-icon store and settings listener.
pub(super) fn create_generation_routes(
    settings: Rc<SettingsStore>,
    chats: Rc<ChatRegistry>,
    title_generator: Rc<TitleGenerator>,
    trust_proxy: bool,
) -> Result<RouteMap<Route>, Box<dyn Error>> {
    let generation = Rc::new(GenerationServices {
        settings,
        discovery: title_generator.discovery.clone(),
        query: title_generator.query.clone(),
        refinement_log: None,
    });
    Ok(compose_routes([
        &create_generation_model_test_routes(generation.clone()),
        &create_prompt_refinement_routes(generation, trust_proxy, SystemClock)?,
        &create_title_generation_routes(chats, title_generator),
    ])?)
}

/// Git generation reads thinking modes through the one-shot query service's
/// directory, so it builds that service from the shared handles instead of
/// taking the title generator's.
pub(super) fn create_git_generation_routes(
    execution: &ExecutionHandles,
    settings: Rc<SettingsStore>,
) -> RouteMap<Route> {
    git::create_git_generation_routes(Rc::new(git::GitGenerationRoutes {
        executors: execution.runtime.manager.clone(),
        settings,
        discovery: Rc::new(AgentGenerationSource {
            directory: execution.runtime.directory.clone(),
            catalog: execution.runtime.catalog.clone(),
        }),
        query: Rc::new(SingleQueryService {
            directory: execution.runtime.directory.clone(),
            endpoints: execution.runtime.endpoints.clone(),
        }),
    }))
}
